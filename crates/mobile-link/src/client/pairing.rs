//! First pairing with a desktop from its QR: authenticate with the QR ticket,
//! negotiate, `status.get`, exchange the ticket for a token the phone
//! proposes, prove the proposal by authenticating a connection with it, and
//! only then hand the token to the caller to save. The QR ticket is never
//! saved as the credential.
//!
//! The proposal is kept (`ProposalStore`) until pairing completes, so an
//! uncertain outcome (the exchange's answer lost, the window over, the app
//! gone) is retried with the same token: the desktop accepts a repeated
//! proposal and refuses another one while it is pending.
use super::*;
use crate::{wire, CodeSource, Offer};
use rand::RngCore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The whole pairing must finish within this window.
pub const PAIRING_WINDOW: Duration = Duration::from_secs(25);
/// One `pairing.exchangeTicket` attempt; an unanswered one is sent again.
pub const EXCHANGE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(6);
/// What a desktop advertises in `status.get` when it can exchange the QR ticket.

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PairingFailure {
    /// The scanned or pasted text is not a chro pairing code.
    #[error("not a chro pairing code")]
    InvalidCode(CodeSource),
    /// The desktop refused the code (expired, already used, replaced) or is not the QR's desktop.
    #[error("the desktop refused this code")]
    CodeRejected,
    /// No connection within the pairing window.
    #[error("no connection within {seconds} seconds")]
    TimedOut { seconds: u64 },
    /// The desktop's chro speaks another `apiGeneration` or cannot exchange the ticket.
    #[error("this app and the desktop's chro are not compatible")]
    IncompatibleApi,
    /// The pending proposal could not be stored.
    #[error("the token store is unavailable: {0}")]
    CredentialsUnavailable(String),
    /// The desktop did not take the phone's token for the ticket: its reason, or
    /// why the last attempt went unanswered.
    #[error("the ticket exchange did not complete: {0}")]
    ExchangeIncomplete(String),
    #[error("{0}")]
    Failed(String),
}

/// Milestones of one pairing, for the pairing log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingPhase {
    Connecting(String),
    /// The attempt could not open the socket; the link retries within the window.
    Retrying(String),
    /// The phone's own token authenticated a connection.
    Authenticated,
}

/// Where the pending proposal lives between attempts (the Keychain on the phone).
pub trait ProposalStore: Send + Sync {
    fn load(&self) -> Result<Option<String>, String>;
    fn store(&self, value: &str) -> Result<(), String>;
    fn clear(&self);
}

/// A proposal store in memory.
#[derive(Default)]
pub struct MemoryProposalStore(Mutex<Option<String>>);

impl ProposalStore for MemoryProposalStore {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn store(&self, value: &str) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(value.to_owned());
        Ok(())
    }
    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

/// A completed pairing: the phone's own token for this desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paired {
    pub token: String,
    pub machine_name: Option<String>,
}

pub struct PairingCoordinator {
    proposals: Arc<dyn ProposalStore>,
    connector: Arc<dyn Connector>,
    timing: LinkTiming,
    runtime: tokio::runtime::Handle,
}

/// `<first 16 bytes of SHA-256(ticket), hex>:<token>`: one pending proposal
/// at a time, replaced by the next pairing, and never the ticket itself.
fn ticket_digest(offer: &Offer) -> String {
    hex(&Sha256::digest(offer.device_token.as_bytes())[..16])
}

pub fn proposal_value(token: &str, offer: &Offer) -> String {
    format!("{}:{token}", ticket_digest(offer))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl PairingCoordinator {
    pub fn new(
        proposals: Arc<dyn ProposalStore>,
        connector: Arc<dyn Connector>,
        timing: LinkTiming,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        // One rejection is final while pairing: the code itself was refused.
        let timing = LinkTiming {
            max_rejections: 1,
            ..timing
        };
        Self {
            proposals,
            connector,
            timing,
            runtime,
        }
    }

    fn kept_proposal(&self, offer: &Offer) -> Result<Option<String>, String> {
        let digest = ticket_digest(offer);
        Ok(self.proposals.load()?.and_then(|stored| {
            stored
                .split_once(':')
                .filter(|(d, _)| *d == digest)
                .map(|(_, token)| token.to_owned())
        }))
    }

    /// Decodes scanned or pasted text, then pairs.
    pub async fn pair_text<T, E: std::fmt::Display>(
        &self,
        text: &str,
        source: CodeSource,
        progress: impl Fn(PairingPhase) + Send + Sync,
        save: impl FnOnce(&Offer, &Paired) -> Result<T, E>,
    ) -> Result<T, PairingFailure> {
        let offer = Offer::decode(text, source).map_err(|_| PairingFailure::InvalidCode(source))?;
        self.pair(&offer, progress, save).await
    }

    /// Pairs with `offer`'s desktop. `save` stores the token and the host;
    /// the pending proposal is dropped only after it succeeds.
    pub async fn pair<T, E: std::fmt::Display>(
        &self,
        offer: &Offer,
        progress: impl Fn(PairingPhase) + Send + Sync,
        save: impl FnOnce(&Offer, &Paired) -> Result<T, E>,
    ) -> Result<T, PairingFailure> {
        let earlier = self
            .kept_proposal(offer)
            .map_err(PairingFailure::CredentialsUnavailable)?;
        let proposal = match &earlier {
            Some(token) => token.clone(),
            None => {
                let mut bytes = [0u8; 24];
                rand::rngs::OsRng.fill_bytes(&mut bytes);
                let token = hex(&bytes);
                self.proposals
                    .store(&proposal_value(&token, offer))
                    .map_err(PairingFailure::CredentialsUnavailable)?;
                token
            }
        };
        let ticket_link = self.link(offer, &offer.device_token);
        let proposal_link = self.link(offer, &proposal);
        let last_exchange_failure = Mutex::new(None::<String>);
        let attempt = self.attempt(
            offer,
            &ticket_link,
            &proposal_link,
            &proposal,
            earlier.is_some(),
            &progress,
            &last_exchange_failure,
        );
        let outcome = tokio::time::timeout(PAIRING_WINDOW, attempt).await;
        ticket_link.stop();
        proposal_link.stop();
        let machine_name = match outcome {
            Err(_) => {
                return Err(match last_exchange_failure.lock().unwrap().take() {
                    Some(reason) => PairingFailure::ExchangeIncomplete(reason),
                    None => PairingFailure::TimedOut {
                        seconds: PAIRING_WINDOW.as_secs(),
                    },
                })
            }
            Ok(Err(failure)) => {
                // A refusal is final for this proposal; anything else may have reached the desktop.
                if matches!(
                    failure,
                    PairingFailure::CodeRejected
                        | PairingFailure::ExchangeIncomplete(_)
                        | PairingFailure::IncompatibleApi
                ) {
                    self.proposals.clear();
                }
                return Err(failure);
            }
            Ok(Ok(machine_name)) => machine_name,
        };
        let paired = Paired {
            token: proposal,
            machine_name,
        };
        let saved = save(offer, &paired)
            .map_err(|e| PairingFailure::CredentialsUnavailable(e.to_string()))?;
        self.proposals.clear();
        Ok(saved)
    }

    #[allow(clippy::too_many_arguments)]
    async fn attempt(
        &self,
        offer: &Offer,
        ticket_link: &Link,
        proposal_link: &Link,
        proposal: &str,
        has_earlier: bool,
        progress: &(impl Fn(PairingPhase) + Send + Sync),
        last_exchange_failure: &Mutex<Option<String>>,
    ) -> Result<Option<String>, PairingFailure> {
        progress(PairingPhase::Connecting(offer.endpoint.to_string()));
        let status = async {
            connect(ticket_link, progress).await?;
            ticket_link
                .request(wire::method::STATUS, json!({}), None)
                .await
                .map_err(failure)
        }
        .await;
        let status = match status {
            Err(PairingFailure::CodeRejected) if has_earlier => {
                // An earlier attempt may have committed the proposal, which retires the ticket.
                ticket_link.stop();
                connect(proposal_link, progress).await?;
                progress(PairingPhase::Authenticated);
                let status = proposal_link
                    .request(wire::method::STATUS, json!({}), None)
                    .await
                    .map_err(failure)?;
                return Ok(machine_name(&status));
            }
            other => other?,
        };
        // This product pairs only with desktops that exchange the ticket.
        let exchanges = status["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == wire::TICKET_EXCHANGE_CAPABILITY));
        if !exchanges {
            return Err(PairingFailure::IncompatibleApi);
        }
        loop {
            match ticket_link
                .request(
                    wire::method::EXCHANGE_TICKET,
                    serde_json::to_value(wire::TicketParams {
                        device_token: proposal.to_owned(),
                    })
                    .expect("params always serialize"),
                    Some(EXCHANGE_ATTEMPT_TIMEOUT),
                )
                .await
            {
                Ok(_) => break,
                Err(LinkError::Rpc(error)) if error.is(wire::ErrorCode::Unauthorized) => {
                    return Err(PairingFailure::CodeRejected)
                }
                Err(LinkError::Rpc(error)) => {
                    return Err(PairingFailure::ExchangeIncomplete(error.message))
                }
                Err(error @ (LinkError::Timeout | LinkError::Disconnected)) => {
                    *last_exchange_failure.lock().unwrap() = Some(error.to_string());
                }
                Err(error) => return Err(failure(error)),
            }
        }
        ticket_link.stop();
        connect(proposal_link, progress).await?;
        progress(PairingPhase::Authenticated);
        Ok(machine_name(&status))
    }

    fn link(&self, offer: &Offer, token: &str) -> Link {
        Link::new(
            LinkHost::direct(offer.endpoint.clone(), offer.public_key),
            token.to_owned(),
            self.connector.clone(),
            self.timing.clone(),
            LinkLimits::default(),
            self.runtime.clone(),
        )
    }
}

fn machine_name(status: &Value) -> Option<String> {
    status["machineName"].as_str().map(str::to_owned)
}

fn failure(error: LinkError) -> PairingFailure {
    match error {
        LinkError::Rpc(e) if e.is(wire::ErrorCode::Unauthorized) => PairingFailure::CodeRejected,
        LinkError::AuthFailed => PairingFailure::CodeRejected,
        LinkError::IncompatibleApi => PairingFailure::IncompatibleApi,
        other => PairingFailure::Failed(other.to_string()),
    }
}

/// Starts the link and waits until it is connected or has given up,
/// reporting each failed attempt with its reason.
async fn connect(
    link: &Link,
    progress: &(impl Fn(PairingPhase) + Send + Sync),
) -> Result<(), PairingFailure> {
    let mut states = link.states();
    link.start();
    loop {
        let state = states.borrow_and_update().clone();
        match state {
            LinkState::Connected => return Ok(()),
            LinkState::AuthFailed => return Err(PairingFailure::CodeRejected),
            LinkState::Incompatible => return Err(PairingFailure::IncompatibleApi),
            LinkState::Stopped => {
                return Err(PairingFailure::Failed(LinkError::Stopped.to_string()))
            }
            LinkState::Waiting { .. } => {
                if let Some(reason) = link.last_connect_failure() {
                    progress(PairingPhase::Retrying(reason));
                }
            }
            LinkState::Idle | LinkState::Connecting { .. } => {}
        }
        if states.changed().await.is_err() {
            return Err(PairingFailure::Failed(LinkError::Stopped.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeDesk;
    use super::*;

    struct Saved(Mutex<Vec<Paired>>);

    fn coordinator(desk: &FakeDesk, proposals: Arc<MemoryProposalStore>) -> PairingCoordinator {
        PairingCoordinator::new(
            proposals,
            Arc::new(desk.clone()),
            LinkTiming::default(),
            tokio::runtime::Handle::current(),
        )
    }

    async fn pair(
        desk: &FakeDesk,
        proposals: &Arc<MemoryProposalStore>,
        offer: &Offer,
    ) -> Result<Paired, PairingFailure> {
        coordinator(desk, proposals.clone())
            .pair(offer, |_| {}, |_, paired| Ok::<_, String>(paired.clone()))
            .await
    }

    fn exchanged(desk: &FakeDesk) -> Vec<String> {
        desk.received("pairing.exchangeTicket")
            .iter()
            .map(|r| r.params["deviceToken"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn pairs_exchanges_the_ticket_and_hands_over_the_new_token() {
        let desk = FakeDesk::new();
        let proposals = Arc::new(MemoryProposalStore::default());
        let phases = Mutex::new(Vec::new());
        let saved = Saved(Mutex::new(Vec::new()));
        let paired = coordinator(&desk, proposals.clone())
            .pair_text(
                &desk.pairing_url(),
                CodeSource::Camera,
                |phase| phases.lock().unwrap().push(phase),
                |offer, paired| {
                    assert_eq!(offer.public_key, desk.public_key());
                    saved.0.lock().unwrap().push(paired.clone());
                    Ok::<_, String>(paired.clone())
                },
            )
            .await
            .unwrap();
        assert_eq!(paired.token.len(), 48);
        assert_ne!(paired.token, desk.offer().device_token);
        assert_eq!(paired.machine_name.as_deref(), Some("Desk"));
        assert_eq!(exchanged(&desk), std::slice::from_ref(&paired.token));
        assert_eq!(saved.0.lock().unwrap().len(), 1);
        assert_eq!(proposals.load().unwrap(), None);
        assert_eq!(
            *phases.lock().unwrap(),
            [
                PairingPhase::Connecting("ws://desk:6768".into()),
                PairingPhase::Authenticated
            ]
        );
        // The exchanged token opens the next connection; the ticket no longer does.
        let link = desk.link(&paired.token);
        link.start();
        assert!(link
            .request(wire::method::STATUS, json!({}), None)
            .await
            .is_ok());
        link.stop();
    }

    #[tokio::test(start_paused = true)]
    async fn progress_reports_why_an_attempt_failed_before_retrying() {
        let desk = FakeDesk::new();
        desk.refuse_next(1);
        let phases = Mutex::new(Vec::new());
        coordinator(&desk, Arc::default())
            .pair(
                &desk.offer().clone(),
                |phase| phases.lock().unwrap().push(phase),
                |_, p| Ok::<_, String>(p.clone()),
            )
            .await
            .unwrap();
        assert!(phases
            .lock()
            .unwrap()
            .contains(&PairingPhase::Retrying("Connection refused".into())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_desktop_that_cannot_exchange_the_ticket_is_incompatible() {
        let desk = FakeDesk::new();
        desk.answer(|r| match r.method.as_str() {
            "status.get" => vec![super::testing::ok(&r.id, json!({"capabilities": []}))],
            _ => super::testing::default_answer(r),
        });
        let proposals = Arc::new(MemoryProposalStore::default());
        assert_eq!(
            pair(&desk, &proposals, &desk.offer().clone()).await,
            Err(PairingFailure::IncompatibleApi)
        );
        assert_eq!(proposals.load().unwrap(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_exchange_answer_is_retried_with_the_same_token() {
        let desk = FakeDesk::new();
        desk.lose_exchange_answers(1);
        let paired = pair(&desk, &Arc::default(), &desk.offer().clone())
            .await
            .unwrap();
        let proposals = exchanged(&desk);
        assert_eq!(proposals.len(), 2);
        assert_eq!(proposals[0], proposals[1]);
        assert_eq!(paired.token, proposals[0]);
    }

    #[tokio::test(start_paused = true)]
    async fn trying_again_after_an_uncertain_exchange_reuses_the_proposal() {
        let desk = FakeDesk::new();
        desk.lose_exchange_answers(usize::MAX);
        let proposals = Arc::new(MemoryProposalStore::default());
        let offer = desk.offer().clone();
        let first = pair(&desk, &proposals, &offer).await.unwrap_err();
        assert!(
            matches!(first, PairingFailure::ExchangeIncomplete(_)),
            "{first:?}"
        );
        assert!(proposals.load().unwrap().is_some());
        desk.lose_exchange_answers(0);
        let paired = pair(&desk, &proposals, &offer).await.unwrap();
        assert!(exchanged(&desk).iter().all(|t| *t == paired.token));
    }

    #[tokio::test(start_paused = true)]
    async fn a_proposal_already_committed_completes_without_the_ticket() {
        let desk = FakeDesk::new();
        let proposals = Arc::new(MemoryProposalStore::default());
        let offer = desk.offer().clone();
        let paired = pair(&desk, &proposals, &offer).await.unwrap();
        // The earlier attempt stopped before saving: its proposal is still kept.
        proposals
            .store(&proposal_value(&paired.token, &offer))
            .unwrap();
        let again = pair(&desk, &proposals, &offer).await.unwrap();
        assert_eq!(again.token, paired.token);
        assert_eq!(exchanged(&desk).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn another_codes_proposal_is_replaced_not_reused() {
        let desk = FakeDesk::new();
        let proposals = Arc::new(MemoryProposalStore::default());
        let stale = "ee".repeat(24);
        proposals
            .store(&format!("0123456789abcdef0123456789abcdef:{stale}"))
            .unwrap();
        let paired = pair(&desk, &proposals, &desk.offer().clone())
            .await
            .unwrap();
        assert_ne!(paired.token, stale);
    }

    #[tokio::test(start_paused = true)]
    async fn pairing_fails_when_the_new_token_is_refused() {
        let desk = FakeDesk::new();
        desk.revoke_on_exchange();
        let proposals = Arc::new(MemoryProposalStore::default());
        assert_eq!(
            pair(&desk, &proposals, &desk.offer().clone()).await,
            Err(PairingFailure::CodeRejected)
        );
        assert_eq!(proposals.load().unwrap(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_code_is_reported_after_one_attempt() {
        let desk = FakeDesk::new();
        desk.revoke();
        assert_eq!(
            pair(&desk, &Arc::default(), &desk.offer().clone()).await,
            Err(PairingFailure::CodeRejected)
        );
        assert_eq!(desk.connects(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_key_that_is_not_the_qrs_is_rejected() {
        let desk = FakeDesk::new();
        let mut offer = desk.offer().clone();
        offer.public_key = crate::HostKey::generate().public_key();
        assert_eq!(
            pair(&desk, &Arc::default(), &offer).await,
            Err(PairingFailure::CodeRejected)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_incompatible_desktop_is_reported() {
        let desk = FakeDesk::new();
        desk.answer(|r| match r.method.as_str() {
            "runtime.clientCapabilities.update" => {
                vec![super::testing::err(&r.id, "incompatible_api", "2")]
            }
            _ => super::testing::default_answer(r),
        });
        assert_eq!(
            pair(&desk, &Arc::default(), &desk.offer().clone()).await,
            Err(PairingFailure::IncompatibleApi)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pairing_gives_up_after_twenty_five_seconds() {
        let desk = FakeDesk::new();
        desk.hang_next(usize::MAX);
        let started = tokio::time::Instant::now();
        assert_eq!(
            pair(&desk, &Arc::default(), &desk.offer().clone()).await,
            Err(PairingFailure::TimedOut { seconds: 25 })
        );
        assert_eq!(started.elapsed(), PAIRING_WINDOW);
        assert_eq!(desk.connects(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn pairing_text_is_decoded_first() {
        let desk = FakeDesk::new();
        let result = coordinator(&desk, Arc::default())
            .pair_text(
                "not a code",
                CodeSource::Paste,
                |_| {},
                |_, p| Ok::<_, String>(p.clone()),
            )
            .await;
        assert_eq!(result, Err(PairingFailure::InvalidCode(CodeSource::Paste)));
        assert_eq!(desk.connects(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_save_keeps_the_proposal_for_the_next_attempt() {
        let desk = FakeDesk::new();
        let proposals = Arc::new(MemoryProposalStore::default());
        let result = coordinator(&desk, proposals.clone())
            .pair(
                &desk.offer().clone(),
                |_| {},
                |_, _| Err::<(), _>("keychain locked"),
            )
            .await;
        assert_eq!(
            result,
            Err(PairingFailure::CredentialsUnavailable(
                "keychain locked".into()
            ))
        );
        assert!(proposals.load().unwrap().is_some());
    }
}

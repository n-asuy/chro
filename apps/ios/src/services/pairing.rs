//! Pairing with desktops and choosing which one the app talks to. Holds one
//! link for the active host, built from its stored row and token, and
//! replaces it when another host is activated.
use super::{run_on, Client};
use crate::store::{save_pairing, Defaults, HostRecord, HostStore, TokenProposals, TokenStore};
use mobile_link::client::{
    Connector, Link, LinkLimits, LinkState, LinkTiming, PairingCoordinator, PairingFailure,
    PairingPhase,
};
use mobile_link::{CodeSource, Offer};
use std::sync::Arc;
use std::time::SystemTime;

/// Which host was active last (`chro.activeHostId`).
pub const ACTIVE_HOST_KEY: &str = "chro.activeHostId";

/// How the pairing code reached the phone. The camera accepts only a
/// `chro://pair` URL; a pasted value may also be the bare code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingSource {
    Camera,
    Paste,
    Link,
}

/// The failures the pairing screen tells apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingError {
    /// The QR that installs the app, not the pairing code.
    DownloadCode,
    InvalidQrCode,
    InvalidPastedCode,
    TimedOut {
        seconds: u64,
    },
    /// Expired, already used or replaced on the desktop.
    Rejected,
    Failed(String),
}

impl PairingError {
    pub fn message(&self) -> String {
        match self {
            Self::DownloadCode => "That's the download code. Scan the pairing code in Settings → Mobile on your desktop.".into(),
            Self::InvalidQrCode => "Not a valid Chro QR code".into(),
            Self::InvalidPastedCode => "Not a valid pairing code — copy it from your computer and paste again".into(),
            Self::TimedOut { seconds } => format!("Couldn't connect within {seconds}s — see log below for where it stalled"),
            Self::Rejected => "This pairing code expired, was already used, or was replaced. Show a new code on your desktop and scan again.".into(),
            Self::Failed(error) => format!("Pairing failed: {error}"),
        }
    }

    fn from_failure(failure: PairingFailure, source: PairingSource) -> Self {
        match failure {
            PairingFailure::InvalidCode(_) => invalid(source),
            PairingFailure::CodeRejected => Self::Rejected,
            PairingFailure::TimedOut { seconds } => Self::TimedOut { seconds },
            PairingFailure::IncompatibleApi => {
                Self::Failed(mobile_link::client::LinkError::IncompatibleApi.to_string())
            }
            PairingFailure::CredentialsUnavailable(reason)
            | PairingFailure::ExchangeIncomplete(reason)
            | PairingFailure::Failed(reason) => Self::Failed(reason),
        }
    }
}

fn invalid(source: PairingSource) -> PairingError {
    match source {
        PairingSource::Paste => PairingError::InvalidPastedCode,
        PairingSource::Camera | PairingSource::Link => PairingError::InvalidQrCode,
    }
}

/// The pairing log's lines for one milestone.
pub fn log_lines(phase: &PairingPhase) -> Vec<String> {
    match phase {
        PairingPhase::Connecting(endpoint) => vec![format!("Opening connection to {endpoint}")],
        PairingPhase::Retrying(reason) => vec![format!("Couldn't connect: {reason}. Retrying…")],
        PairingPhase::Authenticated => vec![
            "Encrypted channel ready".into(),
            "Device authenticated".into(),
        ],
    }
}

/// The camera takes only a `chro://pair` URL (a web link is the app's
/// download QR); a paste may also be the bare code; a link is always the URL.
pub fn decode_offer(text: &str, source: PairingSource) -> Result<Offer, PairingError> {
    let lowered = text.trim().to_ascii_lowercase();
    if source == PairingSource::Camera
        && (lowered.starts_with("https://") || lowered.starts_with("http://"))
    {
        return Err(PairingError::DownloadCode);
    }
    let code_source = match source {
        PairingSource::Paste => CodeSource::Paste,
        PairingSource::Camera | PairingSource::Link => CodeSource::Camera,
    };
    Offer::decode(text, code_source).map_err(|_| invalid(source))
}

/// The link to the active host as the screens show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostConnection {
    Connecting,
    /// Unanswered for so long that the screens say so; the link still tries.
    Unreachable,
    Connected,
    /// Refused three times in a row: revoked on the desktop, or its pairing reset.
    AuthFailed,
    /// The desktop's chro speaks another `apiGeneration`.
    Incompatible,
}

impl HostConnection {
    pub fn from_state(state: &LinkState) -> Self {
        match state {
            LinkState::Connected => Self::Connected,
            LinkState::AuthFailed => Self::AuthFailed,
            LinkState::Incompatible => Self::Incompatible,
            LinkState::Idle
            | LinkState::Connecting { .. }
            | LinkState::Waiting { .. }
            | LinkState::Stopped => Self::Connecting,
        }
    }

    /// The host answered and will not talk to this phone until something changes.
    pub fn is_refused(self) -> bool {
        matches!(self, Self::AuthFailed | Self::Incompatible)
    }
}

/// The active host and its link.
pub struct ActiveHost {
    pub record: HostRecord,
    pub client: Client,
}

/// The paired desktops, the active one and its link.
pub struct HostLinks {
    hosts: Arc<HostStore>,
    tokens: Arc<dyn TokenStore>,
    defaults: Arc<dyn Defaults>,
    connector: Arc<dyn Connector>,
    timing: LinkTiming,
    runtime: tokio::runtime::Handle,
    active: Option<ActiveHost>,
}

impl HostLinks {
    /// Restores the host that was active last, when it is still paired.
    pub fn new(
        hosts: Arc<HostStore>,
        tokens: Arc<dyn TokenStore>,
        defaults: Arc<dyn Defaults>,
        connector: Arc<dyn Connector>,
        timing: LinkTiming,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        let mut links = Self {
            hosts,
            tokens,
            defaults,
            connector,
            timing,
            runtime,
            active: None,
        };
        let last = links.defaults.string(ACTIVE_HOST_KEY);
        links.activate(last.as_deref());
        links
    }

    pub fn hosts(&self) -> Vec<HostRecord> {
        self.hosts.hosts()
    }

    /// The phone's UserDefaults, for the settings it keeps itself.
    pub fn defaults(&self) -> Arc<dyn Defaults> {
        self.defaults.clone()
    }

    pub fn active(&self) -> Option<&ActiveHost> {
        self.active.as_ref()
    }

    /// Makes `host_id` the active host, or none. Activating the active host
    /// keeps its link.
    pub fn activate(&mut self, host_id: Option<&str>) {
        let record = host_id.and_then(|id| self.hosts.host(id));
        if record.as_ref().map(|r| &r.id) == self.active.as_ref().map(|a| &a.record.id) {
            return;
        }
        if let Some(old) = self.active.take() {
            old.client.link().stop();
        }
        self.defaults
            .set_string(ACTIVE_HOST_KEY, record.as_ref().map(|r| r.id.as_str()));
        self.active = record.and_then(|record| self.connect(record));
    }

    /// Retry: a fresh link to the active host, its refusals counted from zero.
    pub fn reconnect(&mut self) {
        if let Some(old) = self.active.take() {
            old.client.link().stop();
            self.active = self
                .hosts
                .host(&old.record.id)
                .and_then(|r| self.connect(r));
        }
    }

    /// Forgets the host on this phone: its row and its token.
    pub fn remove(&mut self, host_id: &str) {
        let was_active = self.active.as_ref().is_some_and(|a| a.record.id == host_id);
        self.hosts.remove(host_id);
        let _ = self.tokens.remove_token(host_id);
        if was_active {
            self.activate(None);
        }
    }

    /// Records a successful connection's time and machine name on the row.
    pub fn mark_connected(&self, machine_name: Option<String>) {
        if let Some(active) = &self.active {
            self.hosts
                .mark_connected(&active.record.id, SystemTime::now(), machine_name);
        }
    }

    fn connect(&self, record: HostRecord) -> Option<ActiveHost> {
        let host = record.link_host()?;
        let token = match self.tokens.token(&record.id) {
            Ok(Some(token)) => token,
            Ok(None) => {
                tracing::error!(host = %record.id, "paired host without a token");
                return None;
            }
            Err(error) => {
                tracing::error!(host = %record.id, %error, "token unavailable");
                return None;
            }
        };
        let link = Link::new(
            host,
            token,
            self.connector.clone(),
            self.timing.clone(),
            LinkLimits::default(),
            self.runtime.clone(),
        );
        link.start();
        Some(ActiveHost {
            record,
            client: Client::new(link, self.runtime.clone()),
        })
    }

    /// What `pair` needs, detached from `self` so the screen can await it
    /// without holding the host list.
    pub fn pairing(&self) -> Pairing {
        Pairing {
            hosts: self.hosts.clone(),
            tokens: self.tokens.clone(),
            coordinator: Arc::new(PairingCoordinator::new(
                Arc::new(TokenProposals(self.tokens.clone())),
                self.connector.clone(),
                self.timing.clone(),
                self.runtime.clone(),
            )),
            runtime: self.runtime.clone(),
        }
    }
}

/// One pairing attempt's dependencies.
#[derive(Clone)]
pub struct Pairing {
    hosts: Arc<HostStore>,
    tokens: Arc<dyn TokenStore>,
    coordinator: Arc<PairingCoordinator>,
    runtime: tokio::runtime::Handle,
}

impl Pairing {
    /// Decodes the offer, pairs, and stores the token and host row. `log`
    /// receives the pairing log's lines as they happen (on the runtime).
    pub async fn pair(
        &self,
        code: String,
        source: PairingSource,
        log: impl Fn(String) + Send + Sync + 'static,
    ) -> Result<HostRecord, PairingError> {
        let offer = decode_offer(&code, source)?;
        let this = self.clone();
        let paired = run_on(&self.runtime, async move {
            this.coordinator
                .pair(
                    &offer,
                    |phase| log_lines(&phase).into_iter().for_each(&log),
                    |offer, paired| {
                        save_pairing(
                            &this.hosts,
                            this.tokens.as_ref(),
                            offer,
                            paired,
                            SystemTime::now(),
                        )
                    },
                )
                .await
        });
        paired
            .await
            .map_err(|failure| PairingError::from_failure(failure, source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{MemoryDefaults, MemoryTokenStore};
    use mobile_link::client::testing::FakeDesk;
    use std::sync::Mutex;

    struct World {
        desk: FakeDesk,
        hosts: Arc<HostStore>,
        tokens: Arc<MemoryTokenStore>,
        defaults: Arc<MemoryDefaults>,
    }

    impl World {
        fn new() -> Self {
            let defaults = Arc::new(MemoryDefaults::default());
            Self {
                desk: FakeDesk::new(),
                hosts: Arc::new(HostStore::new(defaults.clone())),
                tokens: Arc::new(MemoryTokenStore::default()),
                defaults,
            }
        }

        fn links(&self) -> HostLinks {
            HostLinks::new(
                self.hosts.clone(),
                self.tokens.clone(),
                self.defaults.clone(),
                Arc::new(self.desk.clone()),
                LinkTiming::default(),
                tokio::runtime::Handle::current(),
            )
        }
    }

    #[tokio::test(start_paused = true)]
    async fn pairing_stores_the_host_and_the_next_launch_reconnects_to_it() {
        let world = World::new();
        let mut links = world.links();
        assert!(links.active().is_none());
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = log.clone();
        let host = links
            .pairing()
            .pair(
                world.desk.pairing_url(),
                PairingSource::Camera,
                move |line| lines.lock().unwrap().push(line),
            )
            .await
            .unwrap();
        assert_eq!(host.name, "Host 1");
        assert_eq!(host.machine_name.as_deref(), Some("Desk"));
        assert_eq!(
            *log.lock().unwrap(),
            [
                "Opening connection to ws://desk:6768",
                "Encrypted channel ready",
                "Device authenticated"
            ]
        );
        let token = world.tokens.token(&host.id).unwrap().unwrap();
        assert_ne!(token, world.desk.offer().device_token);

        links.activate(Some(&host.id));
        let client = links.active().unwrap().client.clone();
        assert!(client
            .request("status.get", serde_json::json!({}))
            .await
            .is_ok());
        assert_eq!(
            world.defaults.string(ACTIVE_HOST_KEY).as_deref(),
            Some(host.id.as_str())
        );
        drop(links);

        let relaunched = world.links();
        let active = relaunched.active().expect("the last host is active again");
        assert_eq!(active.record.id, host.id);
        assert!(active
            .client
            .request("status.get", serde_json::json!({}))
            .await
            .is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn removing_the_active_host_forgets_its_token_and_deactivates() {
        let world = World::new();
        let mut links = world.links();
        let host = links
            .pairing()
            .pair(world.desk.pairing_url(), PairingSource::Paste, |_| {})
            .await
            .unwrap();
        links.activate(Some(&host.id));
        links.remove(&host.id);
        assert!(links.active().is_none());
        assert!(links.hosts().is_empty());
        assert!(world.tokens.accounts().is_empty());
        assert_eq!(world.defaults.string(ACTIVE_HOST_KEY), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_revoked_host_is_reported_as_refused() {
        let world = World::new();
        let mut links = world.links();
        let host = links
            .pairing()
            .pair(world.desk.pairing_url(), PairingSource::Paste, |_| {})
            .await
            .unwrap();
        world.desk.revoke();
        links.activate(Some(&host.id));
        let link = links.active().unwrap().client.link().clone();
        let mut states = link.states();
        let state = states.wait_for(|s| s.is_terminal()).await.unwrap().clone();
        assert_eq!(
            HostConnection::from_state(&state),
            HostConnection::AuthFailed
        );
        assert!(HostConnection::from_state(&state).is_refused());
    }

    #[test]
    fn codes_are_checked_by_source_and_failures_worded() {
        assert_eq!(
            decode_offer("https://apps.apple.com/app/chro", PairingSource::Camera).unwrap_err(),
            PairingError::DownloadCode
        );
        assert_eq!(
            decode_offer("garbage", PairingSource::Camera).unwrap_err(),
            PairingError::InvalidQrCode
        );
        assert_eq!(
            decode_offer("garbage", PairingSource::Paste).unwrap_err(),
            PairingError::InvalidPastedCode
        );
        assert_eq!(
            PairingError::TimedOut { seconds: 25 }.message(),
            "Couldn't connect within 25s — see log below for where it stalled"
        );
        assert_eq!(
            PairingError::from_failure(PairingFailure::CodeRejected, PairingSource::Camera),
            PairingError::Rejected
        );
    }
}

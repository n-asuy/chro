//! The paired desktop's cloud sign-in as the composer and Settings show it
//! (lib/cloud-access-store.ts). Every call is the desktop's own route; the
//! phone never talks to the cloud itself, and the sign-in page opens in the
//! desktop's browser.
//!
//! Each action that changes the sign-in takes a new revision. An answer that
//! belongs to an earlier one is dropped, so a status or a login that was
//! still on its way cannot undo a cancellation, a sign-out or a change of
//! desktop.
use super::flags::{FeatureFlag, FeatureFlags};
use super::model::Observed;
use super::sessions::ExecutionLocation;
use super::Client;
use futures::future::BoxFuture;
use mobile_link::client::{HttpMethod, RawRequest};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

/// The desktop's cloud wording (en.ts).
pub mod text {
    pub const TITLE: &str = "Cloud sessions";
    pub const DESCRIPTION: &str =
        "Run agents in the cloud and bring their work back to this computer.";
    pub const UNAVAILABLE: &str = "Cloud sessions are not available in this build.";
    pub const CONTINUE_IN_BROWSER: &str = "Continue signing in in your browser.";
    pub const SIGN_IN: &str = "Sign in with browser";
    pub const SIGN_OUT: &str = "Sign out";
    pub const SIGNED_IN: &str = "Signed in to Cloud.";
    pub const SIGNING_IN: &str = "Signing in…";
    pub const RETRY_CONNECTION: &str = "Retry connection";
    pub const SIGN_IN_CANCELLED: &str = "Sign-in cancelled. Sign in again when you’re ready.";
    pub const SIGN_IN_TIMEOUT: &str =
        "Sign-in timed out. Start again and finish signing in in your browser.";
    pub const SIGN_IN_UNREACHABLE: &str =
        "Cannot reach the cloud service. Check your connection and try again.";
    pub const SIGN_IN_FAILED: &str = "Could not sign in to Cloud. Try signing in again.";
    pub const ACCOUNT_REFUSED: &str = "This account cannot use cloud sessions. Check Access permissions and try signing in again.";
    /// lib/cloud-messages.ts for the server's "Sign in to Cloud first".
    pub const SIGN_IN_FIRST: &str = "Sign in to Cloud first.";
}

/// How often a sign-in under way is asked about.
pub const POLL_INTERVAL: Duration = Duration::from_millis(750);
/// How often the status is read while the desktop is active.
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(15);

/// Why the last sign-in ended without an account (the desktop's codes).
pub fn sign_in_error_text(code: &str) -> &'static str {
    match code {
        "not_configured" => text::UNAVAILABLE,
        "unreachable" => text::SIGN_IN_UNREACHABLE,
        "cancelled" => text::SIGN_IN_CANCELLED,
        "timed_out" => text::SIGN_IN_TIMEOUT,
        "not_allowed" => text::ACCOUNT_REFUSED,
        // A code from a newer desktop is still a sign-in that failed.
        _ => text::SIGN_IN_FAILED,
    }
}

/// What is known of the desktop's sign-in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudState {
    /// Whether the desktop's build can use Cloud; `None` until it answered.
    pub configured: Option<bool>,
    pub signed_in: bool,
    pub busy: bool,
    pub signing_out: bool,
    pub email: Option<String>,
    pub error: Option<String>,
    revision: u64,
}

/// The Cloud sessions row of Settings › Beta features (beta-features-section.tsx).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudSignInRow {
    pub description: &'static str,
    pub toggle: Option<CloudToggle>,
    pub error: Option<String>,
    pub control: Option<CloudControl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloudToggle {
    pub on: bool,
    pub enabled: bool,
}

/// What sits under the row's description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloudControl {
    Retry,
    SignIn,
    SigningIn,
    SignedIn { label: String, can_sign_out: bool },
}

impl CloudState {
    pub fn sign_in_row(&self) -> CloudSignInRow {
        let control = match self.configured {
            None => Some(CloudControl::Retry),
            Some(false) => None,
            Some(true) if self.busy => Some(CloudControl::SigningIn),
            Some(true) if self.signed_in => Some(CloudControl::SignedIn {
                label: self
                    .email
                    .clone()
                    .filter(|e| !e.is_empty())
                    .unwrap_or_else(|| text::SIGNED_IN.to_owned()),
                can_sign_out: !self.signing_out,
            }),
            Some(true) => Some(CloudControl::SignIn),
        };
        CloudSignInRow {
            description: if self.configured == Some(false) {
                text::UNAVAILABLE
            } else if self.busy {
                text::CONTINUE_IN_BROWSER
            } else {
                text::DESCRIPTION
            },
            toggle: (self.configured == Some(true)).then_some(CloudToggle {
                on: self.signed_in,
                enabled: !self.busy && !self.signing_out,
            }),
            error: if self.configured == Some(false) {
                None
            } else {
                self.error.clone()
            },
            control,
        }
    }
}

/// `ExecutionLocation.effective(cloudEnabled:)`: the chosen location while
/// Cloud is enabled, else this computer.
pub fn effective_location(chosen: ExecutionLocation, cloud_enabled: bool) -> ExecutionLocation {
    if cloud_enabled {
        chosen
    } else {
        ExecutionLocation::Computer
    }
}

/// The active desktop's cloud sign-in. Clones share it.
#[derive(Clone)]
pub struct CloudAccess {
    inner: Arc<Inner>,
}

struct Inner {
    state: Observed<CloudState>,
    client: Client,
    flags: FeatureFlags,
    poll: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(poll) = self.poll.get_mut().ok().and_then(Option::take) {
            poll.abort();
        }
    }
}

/// Keeps the sign-in read while it is held; dropping it stops the reads.
pub struct KeepFresh(JoinHandle<()>);

impl Drop for KeepFresh {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl CloudAccess {
    pub fn new(client: Client, flags: FeatureFlags) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Observed::new(CloudState::default()),
                client,
                flags,
                poll: Mutex::new(None),
            }),
        }
    }

    pub fn state(&self) -> CloudState {
        self.inner.state.snapshot()
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.state.changes()
    }

    pub fn flags(&self) -> &FeatureFlags {
        &self.inner.flags
    }

    /// Cloud can be chosen for a new session: the feature is on and the desktop is signed in.
    pub fn is_available(&self) -> bool {
        self.inner.flags.is_enabled(FeatureFlag::CloudSessions)
            && self.inner.state.read(|s| s.signed_in)
    }

    fn revision(&self) -> u64 {
        self.inner.state.read(|s| s.revision)
    }

    /// Takes a new revision and stops a poll of the earlier one.
    fn begin(&self, change: impl FnOnce(&mut CloudState)) -> u64 {
        self.stop_polling();
        self.inner.state.update(|s| {
            s.revision += 1;
            change(s);
            s.revision
        })
    }

    fn stop_polling(&self) {
        if let Some(poll) = self.inner.poll.lock().ok().and_then(|mut p| p.take()) {
            poll.abort();
        }
    }

    fn set_cloud_flag(&self, on: bool) {
        self.inner.flags.set_enabled(FeatureFlag::CloudSessions, on);
    }

    /// Reads the status; a sign-in under way is read again shortly.
    pub fn refresh(&self) -> BoxFuture<'static, ()> {
        let this = self.clone();
        Box::pin(async move {
            let current = this.revision();
            let answer = this
                .inner
                .client
                .json::<server_contract::CloudStatus>(RawRequest::get("/rpc/cloud/status"))
                .await;
            match answer {
                Ok(status) => {
                    let applied = this.inner.state.update(|s| {
                        if s.revision != current {
                            return false;
                        }
                        s.configured = Some(status.configured);
                        s.signed_in = status.signed_in;
                        s.busy = status.busy;
                        s.email = status.email.clone();
                        s.error = status
                            .error
                            .as_ref()
                            .map(|code| sign_in_error_text(code.as_str().unwrap_or("")).to_owned());
                        true
                    });
                    if !applied {
                        return;
                    }
                    this.set_cloud_flag(status.signed_in);
                    this.stop_polling();
                    if status.busy {
                        this.schedule_poll();
                    }
                }
                Err(_) => {
                    let applied = this.inner.state.update(|s| {
                        if s.revision != current {
                            return false;
                        }
                        s.signed_in = false;
                        s.busy = false;
                        s.error = Some(text::SIGN_IN_UNREACHABLE.to_owned());
                        true
                    });
                    if applied {
                        this.set_cloud_flag(false);
                    }
                }
            }
        })
    }

    fn schedule_poll(&self) {
        let weak = Arc::downgrade(&self.inner);
        let task = self.inner.client.runtime().spawn(async move {
            tokio::time::sleep(POLL_INTERVAL).await;
            let Some(inner) = weak.upgrade() else { return };
            let this = CloudAccess { inner };
            // Fired: the read it starts is not a timer to cancel any more.
            if let Ok(mut poll) = this.inner.poll.lock() {
                poll.take();
            }
            this.refresh().await;
        });
        if let Ok(mut poll) = self.inner.poll.lock() {
            *poll = Some(task);
        }
    }

    /// Reads the flags and the sign-in now and every `REFRESH_INTERVAL` while the guard is held.
    pub fn keep_fresh(&self) -> KeepFresh {
        let weak = Arc::downgrade(&self.inner);
        KeepFresh(self.inner.client.runtime().spawn(async move {
            loop {
                let Some(inner) = weak.upgrade() else { return };
                let this = CloudAccess { inner };
                if !this.inner.flags.is_loaded() {
                    this.inner.flags.load(&this.inner.client).await;
                }
                this.refresh().await;
                drop(this);
                tokio::time::sleep(REFRESH_INTERVAL).await;
            }
        }))
    }

    async fn post(&self, action: &str) -> bool {
        let request = RawRequest::new(
            HttpMethod::Post,
            RawRequest::path(&["rpc", "cloud", action]),
        );
        self.inner.client.json::<Value>(request).await.is_ok()
    }

    pub async fn sign_in(&self) {
        let ready = self
            .inner
            .state
            .read(|s| !s.busy && s.configured == Some(true));
        if !ready {
            return;
        }
        let current = self.begin(|s| {
            s.busy = true;
            s.signed_in = false;
            s.email = None;
            s.error = None;
        });
        self.set_cloud_flag(false);
        let started = self.post("login").await;
        if self.revision() != current {
            return;
        }
        // The status says how the attempt is going, or why it could not start.
        self.refresh().await;
        if !started {
            self.inner.state.update(|s| {
                if s.error.is_none() {
                    s.error = Some(text::SIGN_IN_FAILED.to_owned());
                }
            });
        }
    }

    /// The attempt stays busy until the desktop confirms the cancellation, so
    /// a retry cannot race a transfer still running and save the old account.
    pub async fn cancel(&self) {
        let current = self.begin(|_| {});
        let cancelled = self.post("cancel").await;
        self.inner.state.update(|s| {
            if s.revision != current {
                return;
            }
            if cancelled {
                s.busy = false;
                s.error = Some(text::SIGN_IN_CANCELLED.to_owned());
            } else {
                s.error = Some(text::SIGN_IN_UNREACHABLE.to_owned());
            }
        });
    }

    pub async fn sign_out(&self) {
        let current = self.begin(|s| {
            s.signing_out = true;
            s.error = None;
        });
        let signed_out = self.post("logout").await;
        let applied = self.inner.state.update(|s| {
            if s.revision != current {
                return false;
            }
            s.signing_out = false;
            if signed_out {
                s.signed_in = false;
                s.busy = false;
                s.email = None;
            } else {
                s.error = Some(text::SIGN_IN_UNREACHABLE.to_owned());
            }
            true
        });
        if applied && signed_out {
            self.set_cloud_flag(false);
        }
    }

    /// The switch of the Settings row.
    pub async fn set_signed_in(&self, on: bool) {
        if on {
            self.sign_in().await
        } else {
            self.sign_out().await
        }
    }

    /// Another desktop: nothing is known about its sign-in yet.
    pub fn reset(&self) {
        self.begin(|s| {
            let revision = s.revision;
            *s = CloudState {
                revision,
                ..CloudState::default()
            };
        });
    }

    /// Where a new session runs, as the composer sends it (the SwiftUI app's
    /// `ExecutionLocation.effective(cloudEnabled: cloud.isAvailable && !isScratch)`):
    /// Cloud counts only while it can be chosen, and a scratch chat runs here.
    /// The composer also offers the location chip only while [`Self::is_available`].
    pub fn effective_location(
        &self,
        chosen: ExecutionLocation,
        is_scratch: bool,
    ) -> ExecutionLocation {
        effective_location(chosen, self.is_available() && !is_scratch)
    }

    /// Checks the sign-in before Cloud is chosen for a new session
    /// (execution-options-controls.tsx `selectCloud`): `None`, or why it may not be.
    pub async fn refusal_to_run_in_cloud(&self) -> Option<&'static str> {
        self.refresh().await;
        (!self.inner.state.read(|s| s.signed_in)).then_some(text::SIGN_IN_FIRST)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use serde_json::json;
    use std::sync::Mutex as StdMutex;

    async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    /// A desktop whose sign-in follows the test's script.
    fn desk(status: Arc<StdMutex<Value>>) -> FakeDesk {
        let desk = FakeDesk::new();
        desk.answer(move |r| match r.params["path"].as_str() {
            Some("/rpc/cloud/status") => vec![ok(
                &r.id,
                json!({"status": 200, "body": status.lock().unwrap().clone()}),
            )],
            Some("/rpc/cloud/login" | "/rpc/cloud/cancel" | "/rpc/cloud/logout") => {
                vec![ok(&r.id, json!({"status": 200, "body": {}}))]
            }
            _ => default_answer(r),
        });
        desk
    }

    fn status(configured: bool, signed_in: bool, busy: bool) -> Value {
        json!({"configured": configured, "signed_in": signed_in, "busy": busy, "email": if signed_in { json!("me@example.com") } else { Value::Null }})
    }

    fn access(client: Client) -> CloudAccess {
        CloudAccess::new(
            client,
            FeatureFlags::new(Arc::new(MemoryDefaults::default())),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_session_runs_in_the_cloud_only_while_cloud_can_be_chosen() {
        let script = Arc::new(StdMutex::new(status(true, false, false)));
        let desk = desk(script.clone());
        let cloud = access(client(&desk).await);
        cloud.refresh().await;
        assert_eq!(
            cloud.effective_location(ExecutionLocation::Cloud, false),
            ExecutionLocation::Computer,
            "signed out"
        );

        *script.lock().unwrap() = status(true, true, false);
        cloud.refresh().await;
        assert_eq!(
            cloud.effective_location(ExecutionLocation::Cloud, false),
            ExecutionLocation::Cloud
        );
        assert_eq!(
            cloud.effective_location(ExecutionLocation::Cloud, true),
            ExecutionLocation::Computer,
            "a scratch chat runs on this computer"
        );
        assert_eq!(
            cloud.effective_location(ExecutionLocation::Computer, false),
            ExecutionLocation::Computer
        );

        cloud.flags().set_enabled(FeatureFlag::CloudSessions, false);
        assert_eq!(
            cloud.effective_location(ExecutionLocation::Cloud, false),
            ExecutionLocation::Computer,
            "the beta switch turned off"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_in_is_polled_until_the_desktop_has_the_account() {
        let script = Arc::new(StdMutex::new(status(true, false, false)));
        let desk = desk(script.clone());
        let client = client(&desk).await;
        let cloud = access(client.clone());
        cloud.refresh().await;
        assert_eq!(
            cloud.state().sign_in_row().control,
            Some(CloudControl::SignIn)
        );

        *script.lock().unwrap() = status(true, false, true);
        cloud.sign_in().await;
        let row = cloud.state().sign_in_row();
        assert_eq!(row.control, Some(CloudControl::SigningIn));
        assert_eq!(row.description, text::CONTINUE_IN_BROWSER);
        assert_eq!(
            desk.received("request")
                .iter()
                .filter(|r| r.params["path"] == "/rpc/cloud/login")
                .count(),
            1
        );

        *script.lock().unwrap() = status(true, true, false);
        tokio::time::sleep(POLL_INTERVAL * 2).await;
        let state = cloud.state();
        assert!(state.signed_in && !state.busy);
        assert!(cloud.is_available(), "signing in switches Cloud on");
        assert_eq!(
            state.sign_in_row().control,
            Some(CloudControl::SignedIn {
                label: "me@example.com".into(),
                can_sign_out: true
            })
        );

        cloud.sign_out().await;
        assert!(!cloud.state().signed_in);
        assert!(!cloud.is_available());
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_sign_in_stays_cancelled_while_the_old_poll_would_have_run() {
        let script = Arc::new(StdMutex::new(status(true, false, true)));
        let desk = desk(script.clone());
        let client = client(&desk).await;
        let cloud = access(client.clone());
        cloud.refresh().await;
        assert!(cloud.state().busy);
        cloud.cancel().await;
        // The desktop still reports the attempt; the poll it would have read was stopped.
        tokio::time::sleep(POLL_INTERVAL * 3).await;
        let state = cloud.state();
        assert!(!state.busy);
        assert_eq!(state.error.as_deref(), Some(text::SIGN_IN_CANCELLED));
        client.link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_desktop_reads_as_unreachable_and_unknown_codes_as_failed() {
        let desk = FakeDesk::new();
        let client = client(&desk).await;
        let cloud = access(client.clone());
        // The default desk refuses the route.
        cloud.refresh().await;
        let state = cloud.state();
        assert_eq!(state.error.as_deref(), Some(text::SIGN_IN_UNREACHABLE));
        assert_eq!(state.sign_in_row().control, Some(CloudControl::Retry));
        assert_eq!(
            cloud.refusal_to_run_in_cloud().await,
            Some(text::SIGN_IN_FIRST)
        );
        assert_eq!(sign_in_error_text("brand_new_code"), text::SIGN_IN_FAILED);
        assert_eq!(sign_in_error_text("not_allowed"), text::ACCOUNT_REFUSED);
        client.link().stop();
    }

    #[test]
    fn an_unconfigured_build_has_no_switch_and_no_error() {
        let state = CloudState {
            configured: Some(false),
            error: Some("x".into()),
            ..CloudState::default()
        };
        let row = state.sign_in_row();
        assert_eq!(row.description, text::UNAVAILABLE);
        assert_eq!(row.toggle, None);
        assert_eq!(row.error, None);
        assert_eq!(row.control, None);
    }
}

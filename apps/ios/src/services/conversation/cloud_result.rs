//! A session's cloud result that waits for a choice (SwiftUI app:
//! ChroServices/CloudResultModel.swift; desktop: cloud-result-notice.tsx).
//!
//! - Read again whenever the session's turns start or end; a read starts from
//!   nothing shown, as the desktop's does.
//! - While a result waits the session takes no new turn, so the card stays
//!   until a choice is made.
//! - A merge that left conflicts lists their files until dismissed.
//! - A choice whose answer was lost is decided by reading the result again:
//!   gone means it was made.
use super::super::model::{outcome_unknown, Observed};
use super::super::Client;
use crate::api::ApiError;
use mobile_link::client::{HttpMethod, RawRequest};
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use server_contract::operator::ErrorCode;
use std::sync::LazyLock;

/// The desktop's wording (en.ts).
pub mod text {
    pub const TITLE: &str = "Cloud result on hold";
    pub const DESCRIPTION: &str = "This session’s files changed while the turn ran in Cloud, so its result was not applied. Choose what to do with it before the next message.";
    pub const DISMISS: &str = "Dismiss";
    pub const FAILED: &str = "Could not apply the choice. Try again.";

    pub fn conflicts(count: usize) -> String {
        format!("Merged. {count} files have conflicts to resolve:")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudResultChoice {
    Merge,
    Replace,
    Keep,
}

impl CloudResultChoice {
    pub const ALL: [Self; 3] = [Self::Merge, Self::Replace, Self::Keep];

    pub fn label(self) -> &'static str {
        match self {
            Self::Merge => "Merge",
            Self::Replace => "Use the result",
            Self::Keep => "Keep the changes made here",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Merge => "Combine the result with the changes made here",
            Self::Replace => "Replace the changes made here, which are saved to a Git ref",
            Self::Keep => "Leave the result unapplied in its Git ref",
        }
    }

    fn wire(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Replace => "replace",
            Self::Keep => "keep",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CloudResultState {
    #[default]
    None,
    /// The result kept aside, by the turn it came from.
    Waiting { task_run_id: String },
    /// A merge done, with the files it left with conflict markers.
    Conflicts(Vec<String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudResultView {
    pub state: CloudResultState,
    /// The choice under way.
    pub busy: Option<CloudResultChoice>,
    pub error: Option<String>,
    /// Bumped by every read and choice, so an older answer never lands over a newer one.
    generation: u64,
}

/// One session's waiting cloud result. Clones share it.
#[derive(Clone)]
pub struct CloudResult {
    client: Client,
    session_id: String,
    view: Observed<CloudResultView>,
}

#[derive(Deserialize)]
struct Waiting {
    task_run_id: String,
}

#[derive(Deserialize)]
struct Resolution {
    #[allow(dead_code)]
    outcome: String,
    conflicts: Vec<String>,
}

impl CloudResult {
    pub fn new(client: Client, session_id: String) -> Self {
        Self {
            client,
            session_id,
            view: Observed::new(CloudResultView::default()),
        }
    }

    pub fn view(&self) -> CloudResultView {
        self.view.snapshot()
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.view.changes()
    }

    fn path(&self, tail: &[&str]) -> String {
        let mut segments = vec![
            "rpc",
            "cloud",
            "sessions",
            self.session_id.as_str(),
            "waiting-result",
        ];
        segments.extend_from_slice(tail);
        RawRequest::path(&segments)
    }

    /// The waiting result; None when there is none, or the desktop keeps the
    /// choice to itself (one from before phones could choose).
    async fn waiting(client: Client, path: String) -> Result<Option<String>, ApiError> {
        let call = client.json::<Option<Waiting>>(RawRequest::get(&path));
        match call.await {
            Ok(waiting) => Ok(waiting.map(|w| w.task_run_id)),
            Err(error) if error.is(ErrorCode::Unauthorized) || error.is(ErrorCode::NotFound) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub fn refresh(&self) -> impl std::future::Future<Output = ()> + 'static {
        let mine = self.view.update(|v| {
            v.generation += 1;
            if matches!(v.state, CloudResultState::Waiting { .. }) {
                v.state = CloudResultState::None;
            }
            v.error = None;
            v.generation
        });
        let (client, path, view) = (self.client.clone(), self.path(&[]), self.view.clone());
        let task = self.client.runtime().spawn(async move {
            let Ok(Some(task_run_id)) = Self::waiting(client, path).await else {
                return;
            };
            view.update(|v| {
                if v.generation == mine && !matches!(v.state, CloudResultState::Conflicts(_)) {
                    v.state = CloudResultState::Waiting { task_run_id };
                }
            });
        });
        async move {
            task.await.ok();
        }
    }

    pub fn choose(
        &self,
        choice: CloudResultChoice,
    ) -> impl std::future::Future<Output = ()> + 'static {
        let started = self.view.update(|v| match (&v.state, v.busy) {
            (CloudResultState::Waiting { task_run_id }, None) => {
                v.generation += 1;
                v.busy = Some(choice);
                v.error = None;
                Some(task_run_id.clone())
            }
            _ => None,
        });
        let (client, view) = (self.client.clone(), self.view.clone());
        let (waiting_path, resolution_path) = (self.path(&[]), self.path(&["resolution"]));
        let task = self.client.runtime().spawn(async move {
            let Some(task_run_id) = started else {
                return;
            };
            let request = RawRequest::new(HttpMethod::Post, resolution_path)
                .body(json!({"task_run_id": task_run_id, "choice": choice.wire()}));
            let answer = client.json::<Resolution>(request).await;
            let next = match answer {
                Ok(resolution) => Ok(if resolution.conflicts.is_empty() {
                    CloudResultState::None
                } else {
                    CloudResultState::Conflicts(resolution.conflicts)
                }),
                Err(error) if outcome_unknown(&error) => {
                    match Self::waiting(client, waiting_path).await {
                        Ok(Some(still)) if still == task_run_id => Err(text::FAILED.to_owned()),
                        _ => Ok(CloudResultState::None),
                    }
                }
                Err(error) => Err(localize(&error.message).unwrap_or(text::FAILED).to_owned()),
            };
            view.update(|v| {
                v.busy = None;
                match next {
                    Ok(state) => v.state = state,
                    Err(message) => v.error = Some(message),
                }
            });
        });
        async move {
            task.await.ok();
        }
    }

    pub fn dismiss_conflicts(&self) {
        self.view.update(|v| {
            if matches!(v.state, CloudResultState::Conflicts(_)) {
                v.state = CloudResultState::None;
            }
        });
    }
}

/// lib/cloud-messages.ts: a cloud-owned status or failure as the desktop words
/// it; None for text that is not about Cloud. The first match wins.
pub fn localize(message: &str) -> Option<&'static str> {
    static TABLE: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
        [
            ("Preparing cloud environment", "Preparing cloud environment…"),
            ("Agent is running in Cloud", "Agent is running in Cloud."),
            ("Cloud result imported", "Cloud result imported into this session’s branch."),
            ("Could not deliver cloud approval", "Could not deliver the cloud approval. Sign in again and retry the turn."),
            ("This account cannot use cloud sessions", "This account cannot use cloud sessions. Check Access permissions and try signing in again."),
            ("Cloud sign-in expired", "Cloud sign-in expired. Sign in again."),
            ("Sign in to Cloud first", "Sign in to Cloud first."),
            ("Cloud instance limit", "Cloud instance limit reached. Stop another cloud session and try again."),
            ("Cannot reach cloud service", "Cannot reach the cloud service. Try again."),
            ("Cloud requires a Git repository", "Cloud requires a Git repository; image attachments are not supported yet."),
            ("Cloud image attachments", "Cloud image attachments are not supported yet."),
            ("execution location cannot change", "The execution location cannot change after a session starts."),
            ("Cloud repository upload failed", "Could not upload the repository to Cloud. Sign in again and retry."),
            ("Cloud transfer failed", "Could not exchange this session’s files with Cloud. Retry the turn."),
            ("files changed while the turn ran in Cloud", "This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it."),
            ("Choose what to do with the cloud result", "Choose what to do with the cloud result before sending another message."),
            ("runs only on this computer, not in Cloud", "This agent runs only on this computer, not in Cloud."),
            ("files are with its cloud turn", "This session’s files are with its cloud turn. Edit them when the turn ends."),
            ("Cloud.*(?:not configured|audience is missing)|Configure CHRO_CLOUD_ACCESS_AUDIENCE|Cannot locate cloud configuration", "Cloud is not configured. Check the control-plane URL and Access audience."),
            ("Cloud.*(?:timed out|took too long)", "Cloud did not respond in time. Retry this session."),
            (r"^Cloud\b|^Unknown cloud\b", "Cloud execution failed. Retry the session or check your cloud configuration."),
        ]
        .into_iter()
        .map(|(pattern, text)| (Regex::new(pattern).expect("the pattern compiles"), text))
        .collect()
    });
    TABLE
        .iter()
        .find(|(pattern, _)| pattern.is_match(message))
        .map(|(_, text)| *text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk};
    use std::sync::{Arc, Mutex};

    const PATH: &str = "/rpc/cloud/sessions/s1/waiting-result";

    async fn world(
        answers: Arc<Mutex<Vec<(String, serde_json::Value)>>>,
    ) -> (FakeDesk, CloudResult) {
        let desk = FakeDesk::new();
        desk.answer(move |r| {
            if r.method != "request" {
                return default_answer(r);
            }
            let key = format!(
                "{} {}",
                r.params["method"].as_str().unwrap_or_default(),
                r.params["path"].as_str().unwrap_or_default()
            );
            let mut answers = answers.lock().unwrap();
            match answers.iter().position(|(k, _)| *k == key) {
                Some(at) => vec![ok(&r.id, answers.remove(at).1)],
                None => vec![ok(
                    &r.id,
                    json!({"status": 404, "contentType": "text/plain", "text": "none"}),
                )],
            }
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, tokio::runtime::Handle::current());
        (desk, CloudResult::new(client, "s1".into()))
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_result_is_chosen_and_a_merge_lists_its_conflicts() {
        let answers = Arc::new(Mutex::new(vec![
            (
                format!("GET {PATH}"),
                json!({"status": 200, "body": {"task_run_id": "r9"}}),
            ),
            (
                format!("POST {PATH}/resolution"),
                json!({"status": 200, "body": {"outcome": "merged", "conflicts": ["a.rs"]}}),
            ),
        ]));
        let (desk, result) = world(answers).await;
        result.refresh().await;
        assert_eq!(
            result.view().state,
            CloudResultState::Waiting {
                task_run_id: "r9".into()
            }
        );
        result.choose(CloudResultChoice::Merge).await;
        let sent = desk
            .received("request")
            .into_iter()
            .find(|r| r.params["path"] == format!("{PATH}/resolution"))
            .unwrap();
        assert_eq!(
            sent.params["body"],
            json!({"task_run_id": "r9", "choice": "merge"})
        );
        let view = result.view();
        assert_eq!(view.state, CloudResultState::Conflicts(vec!["a.rs".into()]));
        assert_eq!(view.busy, None);
        result.dismiss_conflicts();
        assert_eq!(result.view().state, CloudResultState::None);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_waits_on_a_desktop_that_keeps_the_choice_and_a_refusal_is_worded() {
        let answers = Arc::new(Mutex::new(vec![
            (
                format!("GET {PATH}"),
                json!({"status": 200, "body": {"task_run_id": "r9"}}),
            ),
            (
                format!("POST {PATH}/resolution"),
                json!({"status": 400, "contentType": "text/plain", "text": "Cloud transfer failed: x"}),
            ),
        ]));
        let (_desk, result) = world(answers).await;
        result.refresh().await;
        result.choose(CloudResultChoice::Keep).await;
        let view = result.view();
        assert!(matches!(view.state, CloudResultState::Waiting { .. }));
        assert_eq!(
            view.error.as_deref(),
            Some("Could not exchange this session’s files with Cloud. Retry the turn.")
        );
        // The next read finds none (404): the card goes.
        result.refresh().await;
        assert_eq!(result.view().state, CloudResultState::None);
        assert_eq!(localize("disk full"), None);
    }
}

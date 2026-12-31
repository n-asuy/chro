//! The phone only reads a held result. The paired Mac decides how to apply it.
use super::super::model::Observed;
use super::super::Client;
use mobile_link::client::RawRequest;
use mobile_link::routes;
use regex::Regex;
use serde::Deserialize;
use server_contract::operator::ErrorCode;
use std::sync::LazyLock;

pub mod text {
    pub const TITLE: &str = "Cloud result on hold";
    pub const DESCRIPTION: &str =
        "Files on the Mac changed during the run. Choose what to do with the result on your Mac.";
    pub const HINT: &str = "Continue after reviewing on your Mac";
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CloudResultState {
    #[default]
    None,
    Checking,
    Waiting {
        task_run_id: String,
    },
}

impl CloudResultState {
    pub fn on_hold(&self) -> bool {
        matches!(self, Self::Waiting { .. })
    }

    pub fn blocks_send(&self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Clone)]
pub struct CloudResult {
    client: Client,
    session_id: String,
    state: Observed<CloudResultState>,
}

#[derive(Deserialize)]
struct Waiting {
    task_run_id: String,
}

impl CloudResult {
    pub fn new(client: Client, session_id: String) -> Self {
        Self {
            client,
            session_id,
            state: Observed::new(CloudResultState::default()),
        }
    }

    pub fn on_hold(&self) -> bool {
        self.state.read(CloudResultState::on_hold)
    }

    pub fn blocks_send(&self) -> bool {
        self.state.read(CloudResultState::blocks_send)
    }

    /// The session screen owns one read task at a time. Keep a known hold
    /// through reconnects and failed reads until the Mac returns JSON null.
    pub fn refresh(&self) -> impl std::future::Future<Output = ()> + 'static {
        let state = self.state.clone();
        if !self.on_hold() {
            state.update(|s| *s = CloudResultState::Checking);
        }
        let request = RawRequest::route(&routes::CLOUD_WAITING_RESULT, &[&self.session_id]);
        let call = self.client.json::<Option<Waiting>>(request);
        async move {
            let next = match call.await {
                Ok(Some(waiting)) => CloudResultState::Waiting {
                    task_run_id: waiting.task_run_id,
                },
                Ok(None) => CloudResultState::None,
                // Older desktops may not expose this read.
                Err(error)
                    if error.is(ErrorCode::NotFound) || error.is(ErrorCode::Unauthorized) =>
                {
                    if state.read(CloudResultState::on_hold) {
                        return;
                    }
                    CloudResultState::None
                }
                Err(_) => return,
            };
            state.update(|s| *s = next);
        }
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
            ("files changed while the turn ran in Cloud", text::DESCRIPTION),
            ("Choose what to do with the cloud result", text::HINT),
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
    use serde_json::json;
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
    async fn only_a_mac_review_releases_the_hold_even_across_a_failed_read() {
        let answers = [
            json!({"status": 200, "body": {"task_run_id": "r9"}}),
            json!({"status": 503, "body": {}}),
            json!({"status": 200, "body": null}),
        ];
        let (desk, result) = world(Arc::new(Mutex::new(
            answers
                .into_iter()
                .map(|answer| (format!("GET {PATH}"), answer))
                .collect(),
        )))
        .await;
        let first = result.refresh();
        assert!(result.blocks_send());
        first.await;
        assert!(result.on_hold() && result.blocks_send());
        let reading = result.refresh();
        assert!(result.on_hold() && result.blocks_send());
        reading.await;
        assert!(result.on_hold() && result.blocks_send());
        result.refresh().await;
        assert!(!result.on_hold() && !result.blocks_send());
        let requests = desk.received("request");
        assert_eq!(requests.len(), 3);
        assert!(requests
            .iter()
            .all(|r| r.params["method"] == "GET" && r.params["path"] == PATH));
        assert_eq!(
            localize("Choose what to do with the cloud result"),
            Some(text::HINT)
        );
        assert_eq!(localize("disk full"), None);
    }
}

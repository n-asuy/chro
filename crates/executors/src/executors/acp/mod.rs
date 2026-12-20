//! The Agent Client Protocol (ACP) client chro uses for every agent whose
//! own headless interface is an ACP server (`hermes acp`, `agy acp`).
//!
//! One run is one agent process: chro initializes the connection, opens (or
//! resumes, or forks) a session, applies the run's session settings (mode,
//! model), sends one prompt and ends the run when the prompt's response
//! arrives. Stopping a run cancels the turn over the protocol
//! (`session/cancel`) and waits for the agent to settle it before the process
//! is terminated, since an agent may run the turn outside the process chro
//! started.
//!
//! What differs between agents is data in an [`AcpProfile`]: how chro marks
//! its own lines in the run log, which permission requests only a person may
//! answer, how a tool call renders and how failures read.

pub mod client;
pub mod normalize_logs;
pub mod protocol;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use command_group::AsyncGroupChild;
use log_types::{ActionType, FileChange, NormalizedEntryError};
use serde_json::{Value, json};

use self::{
    client::AcpClient,
    protocol::{PROTOCOL_VERSION, PermissionRequest, RpcError, ToolCallFields},
};
use crate::{
    approvals::ExecutorApprovalService,
    executors::{
        CancellationToken, ExecutorError, OutcomeSender, RunOutcome, SpawnedChild, TurnReport,
    },
    stdout_dup::{LogWriter, create_stdout_pipe_writer},
};

/// How long a stopped run may take to settle its cancelled turn before the
/// process is terminated. The cancel is a round trip to the agent.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// What chro needs to know about one ACP agent.
pub struct AcpProfile {
    /// The agent's name as people see it ("Hermes").
    pub name: &'static str,
    /// The marker key of the line chro writes with the session it opened.
    /// Persisted in run logs, so it never changes for an agent.
    pub session_id_key: &'static str,
    /// The marker key of the lines chro writes with errors it raised.
    /// Persisted in run logs, so it never changes for an agent.
    pub error_key: &'static str,
    /// What to check when the agent's ACP server does not start.
    pub launch_hint: &'static str,
    /// What to tell a person whose agent is too old for a request.
    pub update_hint: &'static str,
    /// Whether only a person may answer a permission request (a question the
    /// model asked), rather than chro's tool approval.
    pub asks_person: fn(&PermissionRequest) -> bool,
    /// Whether the client advertises ACP form elicitation (`elicitation.form`)
    /// and routes `elicitation/create` requests through chro's question panel.
    pub form_elicitation: bool,
    /// How a tool call renders, given its merged fields and the file changes
    /// its updates carried.
    pub render_tool: fn(&ToolCallFields, &[FileChange]) -> ToolRender,
    /// The failure a stderr line reports, if it reports one.
    pub stderr_error: fn(&str) -> Option<AcpError>,
    /// The failure a protocol error stands for. `None` keeps the generic
    /// reading (`<method> failed: <message>`).
    pub classify_error: fn(&AcpClient, &RpcError) -> Option<AcpError>,
}

/// One tool call as the conversation shows it.
pub struct ToolRender {
    pub name: String,
    pub action: ActionType,
    /// The entry's one-line text (a command, a path, the tool's name).
    pub summary: String,
}

/// An error chro raised in a run, written into the run log as a marker line
/// so live normalization and replay render it the same way.
#[derive(Debug, Clone, PartialEq)]
pub struct AcpError {
    pub message: String,
    pub kind: NormalizedEntryError,
}

impl AcpError {
    pub fn other(message: impl Into<String>) -> Self {
        Self::of(NormalizedEntryError::Other, message)
    }

    /// The agent cannot run until the person sets it up (signed out, too old).
    pub fn setup_required(message: impl Into<String>) -> Self {
        Self::of(NormalizedEntryError::SetupRequired, message)
    }

    /// The model provider refused the turn (quota, rate limit).
    pub fn api(message: impl Into<String>) -> Self {
        Self::of(NormalizedEntryError::ApiError, message)
    }

    fn of(kind: NormalizedEntryError, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind,
        }
    }

    /// The marker line for this error under `profile`'s error key.
    pub fn line(&self, profile: &AcpProfile) -> String {
        let mut body = json!({ "message": self.message });
        match self.kind {
            NormalizedEntryError::SetupRequired => body["setup_required"] = json!(true),
            NormalizedEntryError::ApiError => body["api_error"] = json!(true),
            _ => {}
        }
        json!({ profile.error_key: body }).to_string()
    }

    /// Read a marker line's body back.
    fn from_body(body: &Value) -> Option<Self> {
        let message = body.get("message")?.as_str()?.to_string();
        let flag = |key: &str| body.get(key).and_then(Value::as_bool).unwrap_or(false);
        Some(if flag("setup_required") {
            Self::setup_required(message)
        } else if flag("api_error") {
            Self::api(message)
        } else {
            Self::other(message)
        })
    }
}

/// The marker line with the session a run opened.
pub fn session_id_line(profile: &AcpProfile, session_id: &str) -> String {
    json!({ profile.session_id_key: session_id }).to_string()
}

/// The marker key of the line chro writes with the person's answer to an ACP
/// form elicitation (`elicitation/create`), so live UI and replay show it on
/// the corresponding tool call even when the agent omits `rawOutput`.
pub const QUESTION_ANSWER_KEY: &str = "chro_acp_question_answer";

/// The marker line recording the outcome of a form elicitation for
/// `tool_call_id`.
pub fn question_answer_line(tool_call_id: &str, result: Value) -> String {
    json!({
        QUESTION_ANSWER_KEY: {
            "tool_call_id": tool_call_id,
            "result": result,
        }
    })
    .to_string()
}

/// Which session a run's prompt goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTarget {
    New,
    Resume(String),
    Fork(String),
}

impl SessionTarget {
    /// The request that opens this session, and the id it is known by when
    /// the response does not name one (a resumed session keeps its id).
    fn request(&self, cwd: &Path) -> (&'static str, Value, Option<&str>) {
        let cwd = cwd.to_string_lossy();
        match self {
            Self::New => ("session/new", json!({ "cwd": cwd, "mcpServers": [] }), None),
            Self::Resume(id) => (
                "session/resume",
                json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] }),
                Some(id),
            ),
            Self::Fork(id) => (
                "session/fork",
                json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] }),
                None,
            ),
        }
    }

    /// The capability `initialize` must advertise for this request.
    fn required_capability(&self) -> Option<&'static str> {
        match self {
            Self::New => None,
            Self::Resume(_) => Some("resume"),
            Self::Fork(_) => Some("fork"),
        }
    }
}

/// A request that configures an open session (`session/set_mode`,
/// `session/set_model`). chro adds the `sessionId`.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSetting {
    pub method: &'static str,
    pub params: Value,
    /// A required setting that fails fails the run; any other only warns.
    pub required: bool,
}

impl SessionSetting {
    pub fn required(method: &'static str, params: Value) -> Self {
        Self {
            method,
            params,
            required: true,
        }
    }

    pub fn optional(method: &'static str, params: Value) -> Self {
        Self {
            method,
            params,
            required: false,
        }
    }
}

/// The settings a run applies to its session, decided once the session is
/// open: the open response lists what the agent offers (its models).
pub type Configure = Box<dyn FnOnce(&Value) -> Result<Vec<SessionSetting>, AcpError> + Send>;

/// One prompt sent to one session.
pub struct Turn {
    pub cwd: PathBuf,
    pub prompt: String,
    pub target: SessionTarget,
    pub configure: Configure,
}

/// How chro answers the agent's permission requests in one run.
pub struct Approvals {
    pub service: Option<Arc<dyn ExecutorApprovalService>>,
    /// Allow every tool the agent asks about instead of asking a person.
    pub auto_approve: bool,
}

/// Drive `turn` over the ACP server running in `child` and return the run.
pub fn start(
    profile: &'static AcpProfile,
    mut child: AsyncGroupChild,
    approvals: Approvals,
    turn: Turn,
) -> Result<SpawnedChild, ExecutorError> {
    let stdout = child
        .inner()
        .stdout
        .take()
        .ok_or_else(|| io_error(profile, "stdout"))?;
    let stdin = child
        .inner()
        .stdin
        .take()
        .ok_or_else(|| io_error(profile, "stdin"))?;
    let log_writer = LogWriter::new(create_stdout_pipe_writer(&mut child)?);

    let cancel = CancellationToken::new();
    let client = AcpClient::new(profile, stdin, log_writer, approvals, &cancel);
    client.spawn_reader(stdout);

    let (outcome, outcome_rx) = OutcomeSender::channel();
    let stop = cancel.clone();
    // The driver holds the client only until the turn settles, so the
    // synthetic stdout closes once the process exits.
    tokio::spawn(async move {
        let ended = match turn.run(&client, &stop).await {
            Ok(ended) => ended,
            Err(error) => {
                client.log_error(&error).await;
                RunOutcome::Failed {
                    reason: error.message,
                }
            }
        };
        outcome.report(ended);
    });

    Ok(SpawnedChild {
        child: child.into(),
        report: TurnReport::Protocol(outcome_rx),
        cancel: Some(cancel),
        stop_grace: Some(STOP_GRACE),
    })
}

fn io_error(profile: &AcpProfile, pipe: &str) -> ExecutorError {
    ExecutorError::Io(std::io::Error::other(format!(
        "{} process missing {pipe}",
        profile.name
    )))
}

impl Turn {
    async fn run(
        self,
        client: &AcpClient,
        stop: &CancellationToken,
    ) -> Result<RunOutcome, AcpError> {
        let prompt_text = self.prompt.clone();
        // Stopped before the prompt went out: there is no turn to cancel.
        let session_id = tokio::select! {
            opened = self.open(client) => opened?,
            () = stop.cancelled() => return Ok(RunOutcome::Cancelled),
        };
        let prompt = client.prompt(json!({
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": prompt_text }],
        }));
        tokio::pin!(prompt);
        let outcome = tokio::select! {
            outcome = &mut prompt => outcome,
            () = stop.cancelled() => {
                if let Err(err) = client
                    .notify("session/cancel", json!({ "sessionId": session_id }))
                    .await
                {
                    tracing::warn!("failed to cancel the {} turn: {err}", client.profile().name);
                }
                prompt.await
            }
        };
        match outcome {
            // An agent can end a failed turn normally and print the failure
            // outside the protocol; a turn with nothing to show is that.
            Ok(_) if stop.is_cancelled() => Ok(RunOutcome::Cancelled),
            Ok(_) => match client.unreplied_report() {
                Some(report) => Err(AcpError::other(report)),
                None => Ok(RunOutcome::Succeeded),
            },
            Err(error) => Err(client.failure("session/prompt", &error)),
        }
    }

    /// Initialize the connection, open the target session and apply the
    /// run's settings. Returns the session id.
    async fn open(self, client: &AcpClient) -> Result<String, AcpError> {
        let profile = client.profile();
        let mut client_capabilities = json!({
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        });
        if profile.form_elicitation {
            client_capabilities["elicitation"] = json!({ "form": {} });
        }
        let initialized = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": client_capabilities,
                    "clientInfo": { "name": "chro", "version": env!("CARGO_PKG_VERSION") },
                }),
            )
            .await
            .map_err(|error| launch_error(client, &error))?;
        if let Some(capability) = self.target.required_capability()
            && !advertises_session_capability(&initialized, capability)
        {
            return Err(AcpError::setup_required(format!(
                "This {} cannot {capability} a session over ACP. {}",
                profile.name, profile.update_hint
            )));
        }

        let (method, params, known_id) = self.target.request(&self.cwd);
        let opened = client
            .request(method, params)
            .await
            .map_err(|error| client.failure(method, &error))?;
        let session_id = opened
            .get("sessionId")
            .and_then(Value::as_str)
            .or(known_id)
            .ok_or_else(|| AcpError::other(format!("{method} returned no session id")))?
            .to_string();
        client.log_session_id(&session_id).await;

        for setting in (self.configure)(&opened)? {
            let mut params = setting.params;
            params["sessionId"] = json!(session_id);
            match client.request(setting.method, params).await {
                Ok(_) => {}
                Err(error) if setting.required => {
                    return Err(client.failure(setting.method, &error));
                }
                Err(error) => tracing::warn!(
                    "{} {} failed: {}",
                    profile.name,
                    setting.method,
                    error.describe()
                ),
            }
        }
        Ok(session_id)
    }
}

/// An `initialize` failure: an agent without an ACP server, or one that
/// cannot start.
fn launch_error(client: &AcpClient, error: &RpcError) -> AcpError {
    (client.profile().classify_error)(client, error).unwrap_or_else(|| {
        let profile = client.profile();
        AcpError::setup_required(format!(
            "{} did not start its ACP server ({}). {}",
            profile.name,
            error.describe(),
            profile.launch_hint
        ))
    })
}

/// Whether `initialize`'s result advertises
/// `agentCapabilities.sessionCapabilities.<capability>`.
fn advertises_session_capability(initialized: &Value, capability: &str) -> bool {
    initialized
        .pointer(&format!(
            "/agentCapabilities/sessionCapabilities/{capability}"
        ))
        .is_some_and(|value| !value.is_null())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_target_opens_its_session_with_the_workspace() {
        let cwd = Path::new("/w");
        let (method, params, known) = SessionTarget::New.request(cwd);
        assert_eq!((method, known), ("session/new", None));
        assert_eq!(params["cwd"], "/w");

        let resume = SessionTarget::Resume("s1".to_string());
        let (method, params, known) = resume.request(cwd);
        assert_eq!((method, known), ("session/resume", Some("s1")));
        assert_eq!(params["sessionId"], "s1");

        let fork = SessionTarget::Fork("s1".to_string());
        let (method, _, known) = fork.request(cwd);
        assert_eq!((method, known), ("session/fork", None));
    }

    #[test]
    fn reads_session_capabilities_from_initialize() {
        let initialized =
            json!({"agentCapabilities": {"sessionCapabilities": {"resume": {}, "fork": null}}});
        assert!(advertises_session_capability(&initialized, "resume"));
        assert!(!advertises_session_capability(&initialized, "fork"));
        assert!(!advertises_session_capability(&json!({}), "resume"));
    }

    #[test]
    fn error_markers_round_trip_their_kind() {
        for error in [
            AcpError::other("boom"),
            AcpError::setup_required("sign in"),
            AcpError::api("quota"),
        ] {
            let line = error.line(&normalize_logs::tests::PROFILE);
            let value: Value = serde_json::from_str(&line).unwrap();
            let body = &value[normalize_logs::tests::PROFILE.error_key];
            assert_eq!(AcpError::from_body(body), Some(error));
        }
    }
}

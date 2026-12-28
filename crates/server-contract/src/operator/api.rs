//! Request and result bodies of the operator API.
//!
//! The CLI's nouns are the user's: a *session* is what the app lists as a
//! session, a *turn* is one agent execution inside it, and a *project* is a
//! repository or folder. Internal storage names never appear here.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Who a request acts as, decided by the server from the bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallerView {
    User,
    Agent { session: SessionRef },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusView {
    pub version: String,
    pub contract_rev: String,
    pub runtime_id: String,
    pub pid: u32,
    pub url: String,
    pub caller: CallerView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendStatusView {
    pub status: String,
    pub version: String,
    pub contract_rev: String,
    pub runtime_id: String,
    pub pid: u32,
    pub url: String,
    pub started_at: DateTime<Utc>,
    pub uptime_seconds: u64,
    pub running_turns: u32,
    pub draining: bool,
    pub connected_clients: u32,
    pub db_path: String,
    pub log_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendDrainView {
    pub status: String,
    pub running_turns: u32,
    pub draining: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendStopView {
    pub status: String,
    pub interrupted_turns: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendLogsView {
    pub log_path: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectView {
    pub id: Uuid,
    pub slug: Option<String>,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnsureProject {
    /// Absolute path of a repository or folder; registered when unknown.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    pub projects: Vec<ProjectView>,
}

/// Short reference to a session, enough to address it again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRef {
    pub id: Uuid,
    pub slug: Option<String>,
    pub title: String,
}

impl SessionRef {
    /// The shortest identifier that addresses this session.
    pub fn handle(&self) -> String {
        self.slug.clone().unwrap_or_else(|| self.id.to_string())
    }
}

/// Derived from what the session is doing right now, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// No turn in flight; a message starts one immediately.
    Idle,
    /// A turn is executing.
    Running,
    /// A turn is suspended on an unanswered approval or question.
    AwaitingInput,
}

impl SessionState {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionState::Idle => "idle",
            SessionState::Running => "running",
            SessionState::AwaitingInput => "awaiting_input",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnView {
    pub id: Uuid,
    pub slug: Option<String>,
    /// `pending`, `running`, `completed`, `failed` or `cancelled`.
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    pub id: Uuid,
    pub slug: Option<String>,
    pub title: String,
    pub project: ProjectView,
    pub state: SessionState,
    /// Outcome of the latest turn: `pending`, `in_progress`, `completed`,
    /// `failed` or `cancelled`.
    pub status: String,
    /// Agent the latest turn ran with, e.g. `CLAUDE_CODE`.
    pub agent: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    /// Present when this session borrows another session's checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegated_workspace: Option<DelegateWorkspace>,
    /// Short status line the session's agent (or a person) set.
    pub note: Option<String>,
    /// One-line outcome of the latest completed turn.
    pub summary: Option<String>,
    /// The latest turn, in flight or not.
    pub turn: Option<TurnView>,
    /// Messages waiting for the current turn to end, oldest (next) first.
    pub queue: Vec<QueuedMessage>,
    /// The session that delegated this one.
    pub parent: Option<SessionRef>,
    /// Sessions this one delegated.
    pub children: Vec<SessionRef>,
    /// Icon shown on the session's row, chosen by a person or the titling
    /// model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A message waiting in a session's queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedMessage {
    pub id: Uuid,
    pub prompt: String,
    pub created_at: DateTime<Utc>,
}

impl SessionView {
    pub fn as_ref(&self) -> SessionRef {
        SessionRef {
            id: self.id,
            slug: self.slug.clone(),
            title: self.title.clone(),
        }
    }

    pub fn handle(&self) -> String {
        self.as_ref().handle()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionList {
    pub sessions: Vec<SessionView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<SessionState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Most recently updated first; defaults to [`DEFAULT_SESSION_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

pub const DEFAULT_SESSION_LIMIT: u32 = 50;

/// Which agent runs a turn. Every field falls back to the app's settings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentChoice {
    /// `claude`, `codex` or `pi`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `low`, `medium`, `high`, `xhigh`, `max` or `ultra`; honored by agents and
    /// models that support it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl AgentChoice {
    pub fn is_default(&self) -> bool {
        self.agent.is_none() && self.model.is_none() && self.effort.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSession {
    /// Project selector: slug, id, or `path:<dir>`.
    pub project: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, flatten)]
    pub agent: AgentChoice,
    /// Sessions attached as context.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    /// Images uploaded with [`crate::operator::routes::IMAGE_UPLOAD`], shown
    /// to the agent with the first message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Uuid>,
    /// `false` creates the session without starting a turn.
    #[serde(default = "default_true")]
    pub start: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStarted {
    pub session: SessionView,
    pub turn: Option<TurnView>,
}

/// Explicitly borrow a local checkout. Omission keeps isolated delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegateWorkspace {
    Same,
    SameEdit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegate {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<DelegateWorkspace>,
    #[serde(default, flatten)]
    pub agent: AgentChoice,
    /// Where the new session runs: `computer` (the default), `cloud`, or a
    /// remote host by name or id. A remote host runs its own Hermes agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reparent {
    /// Expected delegator selector, or "none" for a session without a parent.
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fork {
    /// First message of the fork; without one the fork waits idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Forked {
    pub session: SessionView,
    /// `native` when the agent duplicated the conversation, `digest` when the
    /// fork starts from a summary of it instead.
    pub mode: String,
    pub turn: Option<TurnView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendMessage {
    pub prompt: String,
    #[serde(default)]
    pub when_busy: WhenBusy,
    /// Sessions attached as context to this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    /// Images uploaded with [`crate::operator::routes::IMAGE_UPLOAD`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Uuid>,
}

/// What a message does when its session has a turn running or messages
/// waiting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenBusy {
    /// Wait in the queue and run when the turns ahead of it have ended.
    #[default]
    Queue,
    /// Fail with `session_busy`.
    Refuse,
    /// Stop the running turn and run next, ahead of everything queued.
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAccepted {
    pub queued: bool,
    /// 1-based place in the queue when `queued`.
    pub position: Option<u32>,
    /// The turn the message started when not queued.
    pub turn: Option<TurnView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitFor {
    /// No turn in flight and nothing queued.
    Idle,
    /// A turn is suspended on an approval or question.
    Input,
    /// Whichever of `idle` and `input` comes first: someone else's move.
    Settled,
}

impl WaitFor {
    pub fn as_str(self) -> &'static str {
        match self {
            WaitFor::Idle => "idle",
            WaitFor::Input => "input",
            WaitFor::Settled => "settled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitQuery {
    #[serde(rename = "for")]
    pub condition: WaitFor,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitOutcome {
    /// `idle` or `input`: the condition that held.
    pub reason: WaitFor,
    pub session: SessionView,
    /// The approval the session is suspended on, for `input`.
    pub approval: Option<ApprovalView>,
}

/// Longest wait a server accepts.
pub const MAX_WAIT_MS: u64 = 2 * 60 * 60 * 1000;
/// Wait used when the caller names none.
pub const DEFAULT_WAIT_MS: u64 = 30 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntriesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    User,
    Assistant,
    Tool,
    Error,
    /// Marks where a turn ended; `status` holds its outcome.
    TurnEnd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryView {
    /// Pass as `since` to read only what follows this entry.
    pub cursor: String,
    /// Turn the entry belongs to.
    pub turn: String,
    pub kind: EntryKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entries {
    pub entries: Vec<EntryView>,
    /// Cursor of the last entry returned, or the `since` that was passed when
    /// nothing new exists. `None` only for a session with no entries at all.
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    pub markdown: String,
}

/// Fields to change; absent fields stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSession {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// An empty string clears the note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// A session icon name (the error for an unknown one lists them all); an
    /// empty string clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefView {
    /// `session`, `task`, `file`, `directory`, `skill`, `image`, `fork`,
    /// `delegate` or `handoff`.
    pub kind: String,
    pub session: Option<SessionRef>,
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refs {
    pub refs: Vec<RefView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefDirection {
    /// What this session references.
    #[default]
    Outbound,
    /// What references this session.
    Inbound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// What merging the session would bring into its target branch: the
/// worktree, uncommitted work included, against the merge base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffView {
    pub branch: String,
    pub target_branch: String,
    pub base_commit: String,
    pub worktree: String,
    pub files: Vec<DiffFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merged {
    pub merge_commit: String,
    pub target_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebase {
    /// Defaults to the branch the session's turn targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onto: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rebased {
    pub onto: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalView {
    pub id: String,
    pub session: Option<SessionRef>,
    pub turn: Uuid,
    pub tool: String,
    /// The tool call awaiting a decision, including AskUserQuestion's
    /// questions and options. Absent once the approval is answered.
    pub input: Option<Value>,
    /// `pending`, `approved`, `denied` or `timed_out`.
    pub status: String,
    pub requested_at: Option<DateTime<Utc>>,
    pub timeout_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalList {
    pub approvals: Vec<ApprovalView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Approve,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Respond {
    pub decision: Decision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// AskUserQuestion answers: question text to chosen option label.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Responded {
    pub status: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn new_session_starts_by_default_and_flattens_the_agent_choice() {
        let parsed: NewSession = serde_json::from_value(json!({
            "project": "path:/repo",
            "prompt": "fix it",
            "agent": "codex",
            "effort": "high"
        }))
        .unwrap();
        assert!(parsed.start);
        assert_eq!(parsed.agent.agent.as_deref(), Some("codex"));
        assert_eq!(parsed.agent.effort.as_deref(), Some("high"));
    }

    #[test]
    fn messages_queue_unless_told_otherwise() {
        let parsed: SendMessage = serde_json::from_value(json!({ "prompt": "next" })).unwrap();
        assert_eq!(parsed.when_busy, WhenBusy::Queue);
    }

    #[test]
    fn a_message_may_refuse_to_wait_or_interrupt_the_running_turn() {
        for (wire, when_busy) in [
            ("refuse", WhenBusy::Refuse),
            ("interrupt", WhenBusy::Interrupt),
        ] {
            let parsed: SendMessage =
                serde_json::from_value(json!({ "prompt": "now", "when_busy": wire })).unwrap();
            assert_eq!(parsed.when_busy, when_busy);
        }
    }

    #[test]
    fn wait_query_uses_the_for_keyword() {
        let query = WaitQuery {
            condition: WaitFor::Settled,
            timeout_ms: 1000,
        };
        assert_eq!(
            serde_json::to_value(query).unwrap(),
            json!({ "for": "settled", "timeout_ms": 1000 })
        );
    }

    #[test]
    fn caller_is_tagged_by_kind() {
        let caller = CallerView::Agent {
            session: SessionRef {
                id: Uuid::nil(),
                slug: Some("ab12cd34".into()),
                title: "t".into(),
            },
        };
        let value = serde_json::to_value(caller).unwrap();
        assert_eq!(value["kind"], json!("agent"));
        assert_eq!(value["session"]["slug"], json!("ab12cd34"));
    }

    #[test]
    fn handle_prefers_the_slug() {
        let with_slug = SessionRef {
            id: Uuid::nil(),
            slug: Some("ab12cd34".into()),
            title: String::new(),
        };
        assert_eq!(with_slug.handle(), "ab12cd34");
        let without = SessionRef {
            slug: None,
            ..with_slug
        };
        assert_eq!(without.handle(), Uuid::nil().to_string());
    }
}

// ----- automations ---------------------------------------------------------

/// When an automation runs: the same shapes the app's schedule picker sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationSchedule {
    /// Every `minutes` (at least 5).
    Interval { minutes: u32 },
    /// Every day at `HH:MM`.
    Daily { time: String },
    /// Monday to Friday at `HH:MM`.
    Weekdays { time: String },
    /// `weekday` 0 (Sunday) to 6 (Saturday) at `HH:MM`.
    Weekly { weekday: u8, time: String },
    /// Once, at this moment.
    Once { at: DateTime<Utc> },
    /// An RFC 5545 rule (FREQ, INTERVAL, BYDAY, BYHOUR, BYMINUTE, BYMONTHDAY).
    Custom { rrule: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationRunView {
    pub id: Uuid,
    pub scheduled_for: DateTime<Utc>,
    /// `schedule` or `manual`.
    pub trigger: String,
    /// `running`, `reported`, `no_report`, `failed`, `skipped_precheck`,
    /// `skipped_missed` or `skipped_overlap`.
    pub outcome: String,
    pub session: Option<SessionRef>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationView {
    pub id: Uuid,
    pub name: String,
    /// The project's name.
    pub project: String,
    pub prompt: String,
    pub schedule: AutomationSchedule,
    pub timezone: String,
    pub agent: AgentChoice,
    /// Runs continue one session; otherwise each run starts a new one.
    pub reuse_session: bool,
    pub use_worktree: bool,
    pub session: Option<SessionRef>,
    pub precheck: Option<String>,
    /// `reported`, `always`, `failed` or `never`: which runs reach the inbox.
    pub notify: String,
    pub enabled: bool,
    pub completed: bool,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_run: Option<AutomationRunView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationList {
    pub automations: Vec<AutomationView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationDetail {
    pub automation: AutomationView,
    /// Newest first.
    pub runs: Vec<AutomationRunView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAutomation {
    /// Project selector: slug, id, or `path:<dir>`.
    pub project: String,
    pub prompt: String,
    pub schedule: AutomationSchedule,
    /// IANA name; absent uses the server machine's zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub agent: AgentChoice,
    /// Continue this session instead of starting the automation's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub new_session_each_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<String>,
    #[serde(default)]
    pub disabled: bool,
}

/// Only the fields present change. An empty `precheck` removes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateAutomation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<AutomationSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationRemoved {
    pub id: Uuid,
}

// ----- images ----------------------------------------------------------------

/// An image file sent ahead of the message that shows it to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageUpload {
    /// File name, kept for the agent and the conversation.
    pub name: String,
    /// The file's bytes, standard base64.
    pub data: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageView {
    /// Pass in `images` of a new session or a message.
    pub id: Uuid,
    pub name: String,
    pub size_bytes: u64,
}

/// Largest image file accepted, before base64.
pub const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

// ----- deleting sessions -----------------------------------------------------

/// What deleting a session removes. The branch and the run logs stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletePlan {
    pub session: SessionRef,
    /// The session's branch, which the delete keeps.
    pub branch: Option<String>,
    /// Worktrees only this session uses; they are removed with it.
    pub worktrees: Vec<String>,
    /// Uncommitted and untracked files lost with those worktrees; `None` when
    /// a worktree's status could not be read.
    pub uncommitted_files: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDeleted {
    pub plan: DeletePlan,
}

// ----- agents ----------------------------------------------------------------

/// A model the agent picker offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelView {
    /// Pass as `--model`.
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Values `--effort` accepts with this model; empty when it takes none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentView {
    /// Pass as `--agent`.
    pub name: String,
    pub label: String,
    /// Whether its command line tool was found on this machine.
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Empty when the agent picks its own model.
    pub models: Vec<ModelView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentList {
    /// The agent a session runs with when none is named.
    pub default_agent: String,
    pub agents: Vec<AgentView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentListQuery {
    /// Fetch model catalogs from the agents instead of the cached copies.
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerView {
    pub name: String,
    pub connected: bool,
    /// How the agent starts or reaches the server.
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpStatus {
    pub agent: String,
    /// Whether the agent could be asked at all.
    pub ok: bool,
    pub servers: Vec<McpServerView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

// ----- settings --------------------------------------------------------------

/// What values a setting takes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Integer {
        min: i64,
        max: i64,
    },
    Number {
        min: f64,
        max: f64,
    },
    Choice {
        choices: Vec<String>,
    },
    /// Free text; `nullable` settings can be unset.
    Text {
        nullable: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingView {
    /// Dotted name, e.g. `editor.font_size`.
    pub key: String,
    #[serde(flatten)]
    pub kind: SettingKind,
    pub value: Value,
    pub default: Value,
    pub help: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingList {
    pub settings: Vec<SettingView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetSetting {
    /// The new value as typed: `true`, `14`, `dark`, any text. `None` resets
    /// the setting to its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

// ----- worktrees -------------------------------------------------------------

/// Whether a session still works in a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeUse {
    /// A pending or in-progress session uses it; it is never cleaned.
    Active,
    /// Every session that used it has ended.
    Finished,
    /// No session record points at it.
    Unowned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeView {
    pub path: String,
    pub name: String,
    pub project: Option<String>,
    #[serde(rename = "use")]
    pub usage: WorktreeUse,
    pub modified_at: Option<String>,
    /// Present when sizes were asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeList {
    pub base_dir: String,
    pub worktrees: Vec<WorktreeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_size_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeListQuery {
    /// Measure each worktree on disk; slow on large checkouts.
    #[serde(default)]
    pub sizes: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanWorktrees {
    /// Worktrees to remove; empty means every one whose sessions have all
    /// ended. A worktree no session of this server knows is never removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Report what would be removed without removing anything.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedWorktree {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreesCleaned {
    pub dry_run: bool,
    /// Removed, or that would be removed on a dry run.
    pub removed: Vec<String>,
    pub skipped: Vec<SkippedWorktree>,
    pub freed_bytes: u64,
}

// ----- remote hosts ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostView {
    pub id: Uuid,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    /// `connected`, `offline`, `needs_auth` (the key was refused) or
    /// `needs_update` (the host's agent is too old).
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostList {
    pub hosts: Vec<HostView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewHost {
    pub name: String,
    pub url: String,
    /// The host's API key; kept in the OS keychain and never shown again.
    pub key: String,
}

/// Only the fields present change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateHost {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A new API key; the host is probed with it before it is saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// A turned-off host takes no new sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRemoved {
    pub id: Uuid,
}

// ----- paired devices --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceView {
    pub id: Uuid,
    pub name: String,
    pub paired_at: DateTime<Utc>,
    pub last_seen_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub devices: Vec<DeviceView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRevoked {
    pub id: Uuid,
}

// ----- cloud results ---------------------------------------------------------

/// A cloud turn's result that came back to a checkout which changed while
/// the turn ran, waiting for a choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudResultView {
    pub session: SessionRef,
    /// Pass to `resolve`, so the choice lands on the result that was read.
    pub turn: Uuid,
    /// Files the cloud turn changed.
    pub result_files: Vec<String>,
    /// Files changed on this computer while the turn ran.
    pub local_files: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudChoice {
    /// Merge the result into this computer's changes.
    Merge,
    /// Take the result; this computer's changes are set aside under a ref.
    Replace,
    /// Keep this computer's changes; the result stays under its ref.
    Keep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveCloudResult {
    pub turn: Uuid,
    pub choice: CloudChoice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloudResolved {
    /// `merged`, `replaced` or `kept`.
    pub outcome: String,
    /// Paths a merge left with conflict markers.
    pub conflicts: Vec<String>,
}

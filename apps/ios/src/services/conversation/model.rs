//! What the session screen shows of one session's conversation.
use chrono::{DateTime, TimeDelta, Utc};
use log_types::{ActionType, ToolStatus};
use serde_json::Value;
use std::collections::HashMap;

/// One entry of a session's conversation, as the desktop's normalized log
/// entries carry it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// `<run id>:<entry index>`-style display key, unique across the conversation.
    pub id: String,
    /// The run (task run) that produced the entry; empty for an entry the
    /// phone shows before the streams carry it.
    pub run_id: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub kind: EntryKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EntryKind {
    /// The prompt as sent, including its `<context>`, `<skills_context>` and image markup.
    User(String),
    /// The reports of delegated sessions, delivered as a turn's prompt.
    DelegationReport(String),
    Assistant(String),
    Thinking(String),
    /// The trailing "agent is working" sentinel; the text is an optional progress message.
    Loading(String),
    Tool(Box<ToolUse>),
    /// A tool call's approval as the user settled it.
    Approval(Box<SettledApproval>),
    System(String),
    Error {
        text: String,
        kind: ErrorKind,
    },
}

impl EntryKind {
    pub fn user_content(&self) -> Option<&str> {
        match self {
            Self::User(text) => Some(text),
            _ => None,
        }
    }

    pub fn assistant_content(&self) -> Option<&str> {
        match self {
            Self::Assistant(text) => Some(text),
            _ => None,
        }
    }

    /// A turn begins with it: the user's prompt, or a delivered report.
    pub fn opens_turn(&self) -> bool {
        matches!(self, Self::User(_) | Self::DelegationReport(_))
    }

    /// Thinking, tool calls and the working sentinel are drawn inside a steps timeline.
    pub fn is_step(&self) -> bool {
        matches!(self, Self::Thinking(_) | Self::Tool(_) | Self::Loading(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    SetupRequired,
    MalformedToolCall,
    ApiError,
    Other,
}

impl ErrorKind {
    /// What Retry sends after an error that stopped a turn: the agent is asked
    /// to take it up again. Nil where retrying would not help.
    pub fn retry_prompt(self) -> Option<&'static str> {
        match self {
            Self::MalformedToolCall => Some(
                "Your previous tool call was malformed and did not run, so the turn stopped. Re-issue that tool call as a proper tool call and continue from where you left off.",
            ),
            Self::ApiError => Some(
                "The previous turn stopped on a server-side API error before doing any work. Continue from where you left off.",
            ),
            Self::SetupRequired | Self::Other => None,
        }
    }
}

/// One tool call: the agent's raw tool name, what it does, how it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolUse {
    /// e.g. `Bash`, `Read`, `mcp__github__create_issue`.
    pub name: String,
    pub action: ActionType,
    pub status: ToolStatus,
    /// The entry's content line (the processor's concise summary).
    pub content: String,
}

impl ToolUse {
    pub fn pending_approval_id(&self) -> Option<&str> {
        match &self.status {
            ToolStatus::PendingApproval { approval_id, .. } => Some(approval_id),
            _ => None,
        }
    }
}

/// The agent's AskUserQuestion tool.
pub mod question {
    pub const TOOL_NAME: &str = "AskUserQuestion";
    /// The denial reason when every question was skipped.
    pub const SKIPPED_MESSAGE: &str = "User skipped questions - proceed with defaults";
    pub const TIMED_OUT_MESSAGE: &str = "Timed out";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionOption {
    /// As the agent wrote it, mark included: the answer sends it back verbatim.
    pub label: String,
    pub description: String,
}

impl QuestionOption {
    /// The label as the screen shows it, and whether the agent recommends it.
    pub fn shown(&self) -> (&str, bool) {
        split_recommended(&self.label)
    }
}

pub use backend_protocol::split_recommended;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub options: Vec<QuestionOption>,
    pub multi_select: bool,
}

impl Question {
    /// The tool input's `questions`; malformed items are dropped.
    pub fn parse_all(input: Option<&Value>) -> Vec<Question> {
        let Some(items) = input
            .and_then(|i| i.get("questions"))
            .and_then(Value::as_array)
        else {
            return Vec::new();
        };
        items
            .iter()
            .filter_map(|item| {
                let question = item.get("question")?.as_str()?.to_owned();
                let options = item
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|options| {
                        options
                            .iter()
                            .filter_map(|o| {
                                Some(QuestionOption {
                                    label: o.get("label")?.as_str()?.to_owned(),
                                    description: o
                                        .get("description")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Question {
                    question,
                    header: str_field(item, "header"),
                    options,
                    multi_select: item
                        .get("multiSelect")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            })
            .collect()
    }

    /// The header, else the question, as status lines name it.
    pub fn name(&self) -> &str {
        if self.header.is_empty() {
            &self.question
        } else {
            &self.header
        }
    }
}

fn str_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// One decision an MCP tool-call approval offers; the wire value is the executor's contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpDecision {
    Allow,
    AllowSession,
    AllowAlways,
    Deny,
}

impl McpDecision {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "allow" => Self::Allow,
            "allow_session" => Self::AllowSession,
            "allow_always" => Self::AllowAlways,
            "deny" => Self::Deny,
            _ => return None,
        })
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowSession => "allow_session",
            Self::AllowAlways => "allow_always",
            Self::Deny => "deny",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::AllowSession => "Allow for this session",
            Self::AllowAlways => "Always allow",
            Self::Deny => "Deny",
        }
    }

    pub fn detail(self) -> Option<&'static str> {
        match self {
            Self::Allow => Some("Just this once"),
            Self::AllowAlways => Some("Stop asking for this tool"),
            Self::AllowSession | Self::Deny => None,
        }
    }

    pub fn approves(self) -> bool {
        self != Self::Deny
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpParam {
    pub label: String,
    pub value: String,
}

impl McpParam {
    /// Shown under its label in a monospaced block.
    pub fn is_multiline(&self) -> bool {
        self.value.contains('\n')
    }
}

/// Only the attribution belongs on the one-line approval card.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct ApprovalPolicy {
    pub title: String,
    pub plugin_id: String,
}

impl ApprovalPolicy {
    pub fn label(&self, japanese: bool) -> String {
        let prefix = if japanese {
            "承認ルール"
        } else {
            "Policy"
        };
        let title = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        format!("{prefix}: {title} ({})", self.plugin_id)
    }
}

/// The prompt of a pending tool-call approval: an MCP call, or a command or
/// file approval asked on the same card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPrompt {
    pub policy: Option<Box<ApprovalPolicy>>,
    pub server: String,
    pub title: Option<String>,
    pub message: String,
    pub risk_level: Option<String>,
    pub params: Vec<McpParam>,
    pub options: Vec<McpDecision>,
}

impl McpPrompt {
    /// The tool name the executor records on an MCP tool-call approval.
    pub const TOOL_NAME: &'static str = "codex.mcp_tool_call";

    /// None for a payload the user could not understand or answer.
    pub fn parse(input: Option<&Value>) -> Option<Self> {
        let input = input?;
        let server = input.get("server")?.as_str()?.to_owned();
        let message = input.get("message")?.as_str()?.to_owned();
        let options: Vec<McpDecision> = input
            .get("options")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|o| o.as_str().and_then(McpDecision::parse))
            .collect();
        if options.is_empty() {
            return None;
        }
        let params = input
            .get("params")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        Some(McpParam {
                            label: item.get("label")?.as_str()?.to_owned(),
                            value: item.get("value")?.as_str()?.to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            policy: None,
            server,
            title: input
                .get("title")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_owned),
            message,
            risk_level: input
                .get("risk_level")
                .and_then(Value::as_str)
                .map(str::to_owned),
            params,
            options,
        })
    }

    /// A command or file approval (findPendingToolApproval): its input's fields as parameters.
    pub fn tool(name: &str, input: Option<&Value>) -> Self {
        let mut params: Vec<McpParam> = input
            .and_then(Value::as_object)
            .map(|fields| {
                fields
                    .iter()
                    .map(|(label, value)| McpParam {
                        label: label.clone(),
                        value: value
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| value.to_string()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        params.sort_by(|a, b| a.label.cmp(&b.label));
        Self {
            policy: None,
            server: name.to_owned(),
            title: None,
            message: format!("Allow {name}?"),
            risk_level: None,
            params,
            options: vec![McpDecision::Allow, McpDecision::Deny],
        }
    }

    /// `{title} · {server}`, or the server alone.
    pub fn header_label(&self) -> String {
        match &self.title {
            Some(title) => format!("{title} · {}", self.server),
            None => self.server.clone(),
        }
    }

    /// The "Outside the sandbox" badge: any risk level other than low.
    pub fn is_outside_sandbox(&self) -> bool {
        self.risk_level.as_deref().is_some_and(|r| r != "low")
    }
}

/// The approval a session's latest run is blocked on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingApproval {
    Question {
        approval_id: String,
        questions: Vec<Question>,
    },
    Mcp {
        approval_id: String,
        prompt: McpPrompt,
    },
}

impl PendingApproval {
    pub fn approval_id(&self) -> &str {
        match self {
            Self::Question { approval_id, .. } | Self::Mcp { approval_id, .. } => approval_id,
        }
    }
}

impl PendingApproval {
    /// What a tool call waiting for the user asks, from its name and input.
    /// None for a payload the user could not understand or answer.
    pub fn parse(approval_id: String, tool: &str, input: Option<&Value>) -> Option<Self> {
        match tool {
            "" => None,
            question::TOOL_NAME => {
                let questions = Question::parse_all(input);
                (!questions.is_empty()).then_some(Self::Question {
                    approval_id,
                    questions,
                })
            }
            McpPrompt::TOOL_NAME => McpPrompt::parse(input).map(|prompt| Self::Mcp {
                approval_id,
                prompt,
            }),
            _ => Some(Self::Mcp {
                approval_id,
                prompt: McpPrompt::tool(tool, input),
            }),
        }
    }

    /// Which of several pending approvals is asked first: a question, then an
    /// MCP call, then a command or file approval.
    pub fn rank(tool: &str) -> u8 {
        match tool {
            question::TOOL_NAME => 0,
            McpPrompt::TOOL_NAME => 1,
            _ => 2,
        }
    }
}

/// A pending approval, when it was asked and when the desktop gives up
/// waiting for its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingApproval {
    pub approval: PendingApproval,
    pub requested_at: Option<DateTime<Utc>>,
    pub timeout_at: Option<DateTime<Utc>>,
}

/// How a tool call's approval was settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Approved,
    Declined,
    TimedOut,
}

/// A tool call's approval once it is settled: what it asked and the verdict.
/// A question's answer stays on its own tool call instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledApproval {
    pub prompt: McpPrompt,
    pub verdict: Verdict,
    /// What the user gave as the reason for a denial.
    pub reason: Option<String>,
}

/// The time left before `timeout_at`, in whole minutes.
pub fn time_left(timeout_at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    match backend_protocol::TimeLeft::until(timeout_at, now) {
        backend_protocol::TimeLeft::UnderAMinute => "<1 min left".to_owned(),
        backend_protocol::TimeLeft::Minutes(minutes) => format!("{minutes} min left"),
        backend_protocol::TimeLeft::Hours(hours) => format!("{hours} hr left"),
        backend_protocol::TimeLeft::HoursAndMinutes(hours, minutes) => {
            format!("{hours} hr {minutes} min left")
        }
    }
}

/// A question and the answer given to it, in question order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnswerPair {
    pub question: String,
    pub answer: String,
}

/// How the user answered a pending approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalResponse {
    Answered(Vec<AnswerPair>),
    /// Every question was skipped: the call is denied with `question::SKIPPED_MESSAGE`.
    Skipped,
    Mcp(McpDecision),
}

/// A message waiting in the session's queue; it becomes the next turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub id: String,
    pub prompt: String,
}

/// A prompt from an earlier finished turn in the run window whose full log has
/// not been replayed yet, so the message navigator can still list and jump to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierPrompt {
    pub run_id: String,
    pub prompt: String,
}

/// When a run worked, by its own record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunTime {
    pub started: DateTime<Utc>,
    /// None while the run is active.
    pub completed: Option<DateTime<Utc>>,
}

impl RunTime {
    /// How long a finished run took.
    pub fn worked(&self) -> Option<TimeDelta> {
        Some(self.completed? - self.started)
    }

    /// How long an active run has been at it.
    pub fn working(&self, now: DateTime<Utc>) -> Option<TimeDelta> {
        self.completed.is_none().then(|| now - self.started)
    }
}

/// How a referenced session relates to this one (lib/session-relations.ts),
/// strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Relation {
    DelegatedTo,
    DelegatedFrom,
    ContinuedFrom,
    ContinuedIn,
    Uses,
    ReferencedBy,
}

impl Relation {
    pub fn label(self) -> &'static str {
        match self {
            Self::DelegatedTo => "Delegated to",
            Self::DelegatedFrom => "Delegated from",
            Self::ContinuedFrom => "Continued from",
            Self::ContinuedIn => "Continued in",
            Self::Uses => "Uses",
            Self::ReferencedBy => "Referenced by",
        }
    }
}

/// The facts of a referenced session as the desktop last gave them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferencedSession {
    pub id: String,
    pub title: String,
    pub is_running: bool,
    pub awaiting_input: bool,
    /// The latest turn's outcome (`completed`, `failed`, ...).
    pub status: String,
    /// The latest turn's executor wire name.
    pub agent: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// When its latest turn started.
    pub turn_started: Option<DateTime<Utc>>,
}

/// Where a session branched off its source: after this turn, at this commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkPoint {
    pub run_id: String,
    /// None where there was no repository.
    pub commit: Option<String>,
}

/// What the session refers to: a related session or a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    Session {
        session: ReferencedSession,
        relation: Relation,
        /// When the relation came about: the delegation, the continuation.
        since: DateTime<Utc>,
        /// Where a continuation branched off.
        fork: Option<ForkPoint>,
    },
    Path {
        path: String,
        is_directory: bool,
        relation: Relation,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferencesState {
    Loading,
    Loaded,
    Failed,
}

/// Loading a conversation's history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum History {
    /// The first load has not settled.
    Loading,
    /// The entries are the history, even when there are none.
    Loaded,
    /// The history could not be loaded, for this reason.
    Failed(String),
}

/// The session's own facts (title, branch, whether a turn is in flight).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFacts {
    pub title: String,
    /// The project the session belongs to.
    pub project_id: String,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    /// A turn is in flight (running or waiting for an answer).
    pub is_running: bool,
    pub awaiting_input: bool,
    /// The latest turn's outcome.
    pub status: String,
}

/// The branch chip's numbers, and a Git operation stopped on conflicts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchStatus {
    pub additions: u32,
    pub deletions: u32,
    pub commits_behind: u32,
    /// The branch the run integrates into.
    pub target_branch: Option<String>,
    pub conflict: Option<Conflict>,
}

/// The Git operation a conflict stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictOperation {
    Rebase,
    Merge,
    CherryPick,
    Revert,
}

impl ConflictOperation {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "rebase" => Self::Rebase,
            "merge" => Self::Merge,
            "cherry_pick" => Self::CherryPick,
            "revert" => Self::Revert,
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Rebase => "Rebase",
            Self::Merge => "Merge",
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
        }
    }
}

/// A rebase or merge that stopped on conflicts, and the files to resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub operation: ConflictOperation,
    pub files: Vec<String>,
}

impl Conflict {
    /// `GET /rpc/task-runs/:id/branch-status`: conflicted files, or a rebase in progress.
    pub fn of_branch_status(status: &Value) -> Option<Self> {
        let files: Vec<String> = status
            .get("conflicted_files")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|f| f.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let rebasing = status
            .get("is_rebase_in_progress")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if files.is_empty() && !rebasing {
            return None;
        }
        let operation = status
            .get("conflict_op")
            .and_then(Value::as_str)
            .and_then(ConflictOperation::parse)
            .unwrap_or(ConflictOperation::Rebase);
        Some(Self { operation, files })
    }
}

/// The banner above the composer while a rebase or merge stopped on conflicts
/// (conflict-banner.tsx).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictBanner {
    pub operation: ConflictOperation,
    pub branch: Option<String>,
    pub target: String,
    pub files: Vec<String>,
}

impl ConflictBanner {
    pub const MAX_VISIBLE_FILES: usize = 8;

    pub fn message(&self) -> String {
        let title = self.operation.title();
        let heading = match &self.branch {
            Some(branch) => format!("{title} in progress: '{branch}' → '{}'.", self.target),
            None => "A Git operation with merge conflicts is in progress.".to_owned(),
        };
        format!(
            "{heading} Follow-ups are allowed; some actions may be temporarily unavailable until you resolve the conflicts or abort the {}.",
            title.to_lowercase()
        )
    }

    pub fn visible_files(&self) -> &[String] {
        &self.files[..self.files.len().min(Self::MAX_VISIBLE_FILES)]
    }

    pub fn files_heading(&self) -> String {
        let shown = self.visible_files().len();
        let more = if self.files.len() > shown {
            format!(" of {}", self.files.len())
        } else {
            String::new()
        };
        format!("Conflicted files ({shown}{more}):")
    }

    pub fn abort_title(&self) -> String {
        format!("Abort {}", self.operation.title())
    }

    /// What the abort's failure says when the desktop gave no reason of its own.
    pub fn abort_failed(&self) -> String {
        format!(
            "Failed to abort the {}.",
            self.operation.title().to_lowercase()
        )
    }
}

/// Where a continued session branched off its source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchPoint {
    pub source_session_id: String,
    /// The source's title when the session was continued.
    pub source_title: Option<String>,
    pub fork: Option<ForkPoint>,
    /// The prompt of the source's turn it branched off after, and that turn's end.
    pub turn_prompt: Option<String>,
    pub turn_ended: Option<DateTime<Utc>>,
    /// The agent took over a copy of the conversation, not a summary of it.
    pub copied: bool,
}

impl BranchPoint {
    /// What the agent began with.
    pub fn start(&self) -> &'static str {
        if self.copied {
            "Started from a copy of the conversation"
        } else {
            "Started from a summary"
        }
    }
}

/// Where a continued session came from (conversation-fork-origin.tsx).
#[derive(Clone, Debug, PartialEq)]
pub struct ContinuationOrigin {
    pub point: BranchPoint,
    /// The source's entries up to the branch point, where they were copied.
    pub inherited: Vec<Entry>,
}

impl ContinuationOrigin {
    /// How many of the source's runs are inlined above the boundary.
    pub const MAX_INLINED_RUNS: usize = 5;

    /// The runs inlined above the boundary: up to the anchor (the fork never
    /// saw what came after), at most the last five. An unknown anchor keeps them all.
    pub fn inlined_runs(ascending: &[String], anchor: Option<&str>) -> Vec<String> {
        let up_to = anchor
            .and_then(|a| ascending.iter().position(|r| r == a))
            .map_or(ascending, |at| &ascending[..=at]);
        up_to[up_to.len().saturating_sub(Self::MAX_INLINED_RUNS)..].to_vec()
    }
}

/// Everything the session screen shows.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionConversation {
    pub session_id: String,
    /// None until `GET /v1/sessions/:id` answered.
    pub facts: Option<SessionFacts>,
    /// The session's own entries, oldest first.
    pub entries: Vec<Entry>,
    /// The session's runs are known.
    pub is_loaded: bool,
    pub history: History,
    /// Older turns exist that are not loaded yet ("Load earlier history").
    pub has_earlier_history: bool,
    /// Prompts of older finished turns already known in the run window whose
    /// logs have not been replayed yet, oldest first.
    pub earlier_prompts: Vec<EarlierPrompt>,
    pub pending_approval: Option<PendingApproval>,
    /// When the pending approval was asked.
    pub approval_requested_at: Option<DateTime<Utc>>,
    /// When the pending approval times out.
    pub approval_timeout_at: Option<DateTime<Utc>>,
    pub queue: Vec<QueuedPrompt>,
    pub references: Vec<Reference>,
    pub references_state: ReferencesState,
    pub branch: BranchStatus,
    /// The selected run works in a worktree (the branch facts' "Execution").
    pub uses_worktree: bool,
    /// The session this one continues, once its history is read.
    pub continuation: Option<ContinuationOrigin>,
    /// The run Stop, the conflict abort and uploads address: the running or
    /// pending one, else the newest.
    pub active_run: Option<String>,
    /// When each run held worked, by run id.
    pub run_times: HashMap<String, RunTime>,
}

impl SessionConversation {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            facts: None,
            entries: Vec::new(),
            is_loaded: false,
            history: History::Loading,
            has_earlier_history: false,
            earlier_prompts: Vec::new(),
            pending_approval: None,
            approval_requested_at: None,
            approval_timeout_at: None,
            queue: Vec::new(),
            references: Vec::new(),
            references_state: ReferencesState::Loading,
            branch: BranchStatus::default(),
            uses_worktree: true,
            continuation: None,
            active_run: None,
            run_times: HashMap::new(),
        }
    }

    pub fn is_running(&self) -> bool {
        self.facts.as_ref().is_some_and(|f| f.is_running)
    }

    /// `incoming` over the runs this conversation shows: while the history is
    /// not (or could not be) loaded, each run stays in its place until
    /// `incoming` brings it, so a reopened conversation keeps its turns until
    /// their replays arrive. The facts stay until they are read again.
    pub fn keeping_loaded_turns(&self, incoming: SessionConversation) -> SessionConversation {
        let mut shown = incoming;
        if shown.facts.is_none() {
            shown.facts = self.facts.clone();
        }
        if shown.continuation.is_none() {
            shown.continuation = self.continuation.clone();
        }
        if shown.earlier_prompts.is_empty() && shown.history != History::Loaded {
            shown.earlier_prompts = self.earlier_prompts.clone();
        }
        for (run, time) in &self.run_times {
            shown.run_times.entry(run.clone()).or_insert(*time);
        }
        if shown.history != History::Loaded && !self.entries.is_empty() {
            // Only real runs survive a replay. None means still waiting, while
            // an emptied Some means we already placed this whole replacement.
            let mut replacements: HashMap<&str, Option<Vec<Entry>>> = self
                .entries
                .iter()
                .filter(|e| !e.run_id.is_empty())
                .map(|e| (e.run_id.as_str(), None))
                .collect();
            let mut new = Vec::new();
            for entry in shown.entries {
                if let Some(slot) = replacements.get_mut(entry.run_id.as_str()) {
                    slot.get_or_insert_with(Vec::new).push(entry);
                } else {
                    new.push(entry);
                }
            }
            let mut entries = Vec::with_capacity(self.entries.len() + new.len());
            for entry in &self.entries {
                match replacements.get_mut(entry.run_id.as_str()) {
                    Some(Some(arrived)) => entries.append(arrived),
                    Some(None) => entries.push(entry.clone()),
                    None => {} // An old placeholder.
                }
            }
            entries.append(&mut new);
            shown.entries = entries;
        }
        if !shown.earlier_prompts.is_empty() {
            let loaded: std::collections::HashSet<_> =
                shown.entries.iter().map(|e| e.run_id.as_str()).collect();
            shown
                .earlier_prompts
                .retain(|p| !loaded.contains(p.run_id.as_str()));
        }
        shown
    }
}

/// A follow-up the phone has sent and the streams have not answered yet (the
/// desktop's pending submission): the conversation shows its prompt and the
/// working sentinel from the moment of the send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingFollowUp {
    pub prompt: String,
    /// The run of the newest prompt when it was sent.
    newest_run: Option<String>,
}

impl PendingFollowUp {
    pub fn new(prompt: impl Into<String>, conversation: &SessionConversation) -> Self {
        Self {
            prompt: prompt.into(),
            newest_run: Self::newest_run(conversation),
        }
    }

    fn newest_run(conversation: &SessionConversation) -> Option<String> {
        conversation
            .entries
            .iter()
            .rev()
            .find(|e| e.kind.user_content().is_some())
            .map(|e| e.run_id.clone())
    }

    /// A newer prompt has arrived: from then on the streams show the turn.
    pub fn is_answered_by(&self, conversation: &SessionConversation) -> bool {
        Self::newest_run(conversation) != self.newest_run
    }

    /// `conversation` with the sent turn at its end.
    pub fn shown_in(&self, conversation: &SessionConversation) -> SessionConversation {
        let mut shown = conversation.clone();
        let id = &conversation.session_id;
        shown.entries.push(Entry {
            id: format!("{id}:pending-prompt"),
            run_id: String::new(),
            timestamp: None,
            kind: EntryKind::User(self.prompt.clone()),
        });
        shown.entries.push(Entry {
            id: format!("{id}:pending-loading"),
            run_id: String::new(),
            timestamp: None,
            kind: EntryKind::Loading(String::new()),
        });
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_prompts_need_a_server_a_message_and_a_known_option() {
        let prompt = McpPrompt::parse(Some(&json!({
            "server": "github", "title": "Create issue", "message": "Create an issue?",
            "risk_level": "high", "options": ["allow", "allow_session", "nope", "deny"],
            "params": [{"label": "repo", "value": "a/b"}, {"label": "body", "value": "x\ny"}, {"label": 1}]
        })))
        .unwrap();
        assert_eq!(prompt.header_label(), "Create issue · github");
        assert!(prompt.is_outside_sandbox());
        assert_eq!(
            prompt.options,
            [
                McpDecision::Allow,
                McpDecision::AllowSession,
                McpDecision::Deny
            ]
        );
        assert_eq!(prompt.params.len(), 2);
        assert!(prompt.params[1].is_multiline());
        assert!(
            McpPrompt::parse(Some(&json!({"server": "s", "message": "m", "options": []})))
                .is_none()
        );

        let tool = McpPrompt::tool("Bash", Some(&json!({"timeout": 5, "command": "ls"})));
        assert_eq!(tool.message, "Allow Bash?");
        assert_eq!(
            tool.params[0],
            McpParam {
                label: "command".into(),
                value: "ls".into()
            }
        );
        assert_eq!(tool.params[1].value, "5");
        assert!(!tool.is_outside_sandbox());
    }

    fn entry(id: &str, run: &str, text: &str) -> Entry {
        Entry {
            id: id.into(),
            run_id: run.into(),
            timestamp: None,
            kind: EntryKind::Assistant(text.into()),
        }
    }

    #[test]
    fn a_conflict_is_read_from_the_branch_status_and_worded_for_the_banner() {
        assert_eq!(
            Conflict::of_branch_status(&json!({"commits_behind": 2})),
            None
        );
        let rebasing = Conflict::of_branch_status(&json!({"is_rebase_in_progress": true})).unwrap();
        assert_eq!(rebasing.operation, ConflictOperation::Rebase);
        let conflict = Conflict::of_branch_status(&json!({
            "conflict_op": "cherry_pick",
            "conflicted_files": ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"]
        }))
        .unwrap();
        let banner = ConflictBanner {
            operation: conflict.operation,
            branch: Some("chro/x".into()),
            target: "main".into(),
            files: conflict.files,
        };
        assert_eq!(
            banner.message(),
            "Cherry-pick in progress: 'chro/x' → 'main'. Follow-ups are allowed; some actions may be temporarily unavailable until you resolve the conflicts or abort the cherry-pick."
        );
        assert_eq!(banner.visible_files().len(), 8);
        assert_eq!(banner.files_heading(), "Conflicted files (8 of 10):");
        assert_eq!(banner.abort_title(), "Abort Cherry-pick");
        let unnamed = ConflictBanner {
            branch: None,
            files: vec!["a".into()],
            ..banner
        };
        assert!(unnamed
            .message()
            .starts_with("A Git operation with merge conflicts is in progress."));
        assert_eq!(unnamed.files_heading(), "Conflicted files (1):");
    }

    #[test]
    fn a_continuation_inlines_the_last_runs_up_to_its_anchor() {
        let runs: Vec<String> = (1..=8).map(|n| format!("r{n}")).collect();
        assert_eq!(
            ContinuationOrigin::inlined_runs(&runs, Some("r3")),
            ["r1", "r2", "r3"]
        );
        assert_eq!(
            ContinuationOrigin::inlined_runs(&runs, Some("r7")),
            ["r3", "r4", "r5", "r6", "r7"]
        );
        assert_eq!(
            ContinuationOrigin::inlined_runs(&runs, None),
            ["r4", "r5", "r6", "r7", "r8"]
        );
    }

    #[test]
    fn a_reopened_conversation_keeps_its_turns_until_their_replays_arrive() {
        let mut shown = SessionConversation::new("s");
        shown.entries = vec![entry("1", "r1", "one"), entry("2", "r2", "two")];
        let mut incoming = SessionConversation::new("s");
        incoming.entries = vec![entry("2b", "r2", "two again"), entry("3", "r3", "three")];
        let kept = shown.keeping_loaded_turns(incoming.clone());
        let ids: Vec<&str> = kept.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["1", "2b", "3"]);
        incoming.history = History::Loaded;
        assert_eq!(shown.keeping_loaded_turns(incoming).entries.len(), 2);
    }

    #[test]
    fn partial_replay_moves_replacements_once_and_keeps_unanswered_entries_in_order() {
        let mut old = SessionConversation::new("s");
        old.entries = vec![
            entry("a", "r1", "old"),
            entry("b", "r1", "old"),
            entry("c", "r2", "keep"),
            entry("d", "r2", "keep"),
            entry("pending", "", "drop"),
        ];
        let mut incoming = SessionConversation::new("s");
        incoming.entries = vec![
            entry("x", "r3", "new"),
            entry("a2", "r1", "replacement"),
            entry("y", "", "pending"),
            entry("b2", "r1", "second"),
        ];
        incoming.earlier_prompts = ["r1", "r2", "r3", "r4"]
            .map(|run| EarlierPrompt {
                run_id: run.into(),
                prompt: run.into(),
            })
            .into();
        let text = incoming.entries[1]
            .kind
            .assistant_content()
            .unwrap()
            .as_ptr();
        let merged = old.keeping_loaded_turns(incoming);
        let ids: Vec<_> = merged.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a2", "b2", "c", "d", "x", "y"]);
        assert_eq!(merged.earlier_prompts.len(), 1);
        assert_eq!(merged.earlier_prompts[0].run_id, "r4");
        assert_eq!(
            merged.entries[0].kind.assistant_content().unwrap().as_ptr(),
            text
        );
    }

    #[test]
    fn the_recommendation_mark_leaves_the_label() {
        for (label, shown) in [
            ("Use WebP (Recommended)", ("Use WebP", true)),
            ("Use WebP (recommended) ", ("Use WebP", true)),
            ("移す（Recommended）", ("移す", true)),
            ("移す（推奨）", ("移す", true)),
            ("Keep (as is) (Recommended)", ("Keep (as is)", true)),
            ("Use WebP", ("Use WebP", false)),
            ("Keep (as is)", ("Keep (as is)", false)),
            (
                "Recommended settings (default)",
                ("Recommended settings (default)", false),
            ),
            (
                "Not (Recommended) for production",
                ("Not (Recommended) for production", false),
            ),
            ("(Recommended)", ("(Recommended)", false)),
            ("", ("", false)),
        ] {
            assert_eq!(split_recommended(label), shown, "{label}");
        }
    }

    #[test]
    fn time_left_counts_whole_minutes() {
        let now = DateTime::from_timestamp(1_000_000, 0).unwrap();
        let left = |seconds: i64| time_left(now + chrono::Duration::seconds(seconds), now);
        assert_eq!(left(3600), "60 min left");
        assert_eq!(left(57 * 60 + 59), "57 min left");
        assert_eq!(left(60), "1 min left");
        assert_eq!(left(59), "<1 min left");
        assert_eq!(left(-5), "<1 min left");
        assert_eq!(left(3660), "1 hr 1 min left");
        assert_eq!(left(7200), "2 hr left");
    }

    #[test]
    fn a_pending_follow_up_shows_until_a_newer_prompt_arrives() {
        let mut conversation = SessionConversation::new("s");
        conversation.entries.push(Entry {
            id: "r1:p".into(),
            run_id: "r1".into(),
            timestamp: None,
            kind: EntryKind::User("first".into()),
        });
        let pending = PendingFollowUp::new("second", &conversation);
        let shown = pending.shown_in(&conversation);
        assert_eq!(shown.entries.len(), 3);
        assert_eq!(shown.entries[1].kind, EntryKind::User("second".into()));
        assert_eq!(shown.entries[2].kind, EntryKind::Loading(String::new()));
        assert!(!pending.is_answered_by(&conversation));
        conversation.entries.push(Entry {
            id: "r2:p".into(),
            run_id: "r2".into(),
            timestamp: None,
            kind: EntryKind::User("second".into()),
        });
        assert!(pending.is_answered_by(&conversation));
    }
}

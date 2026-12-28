//! Pure approval/question mapping and state.
//!
//! The task-run stream owns approval truth. This module only validates the
//! tool payload and turns native UI choices back into the exact shared
//! `ApprovalResponse` command used by the original desktop and CLI.

use std::collections::{BTreeMap, HashMap};

use backend_protocol::{
    ApprovalActor, ApprovalRecord, ApprovalResponse, ApprovalStatus, AutomationId,
    AutomationOrigin, RunId, TimeLeft,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use ui_core::i18n::{Locale, MessageKey as M, TranslationKey as T};

pub const QUESTIONS_SKIPPED_MESSAGE: &str = "User skipped questions - proceed with defaults";
pub const QUESTIONS_TIMED_OUT_MESSAGE: &str = "Timed out";
pub const MCP_APPROVAL_TOOL_NAME: &str = "codex.mcp_tool_call";
/// The approval an automation started by an external event asks for before
/// it writes outside chro (a push, a pull request, a reply in the thread).
pub const EXTERNAL_WRITE_TOOL_NAME: &str = "ExternalWrite";
/// Sent with a declined write when the owner will say what to change.
pub const EXTERNAL_WRITE_REVISE_MESSAGE: &str =
    "The user declined this write and will send instructions for changes next.";

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, deserialize_with = "null_default")]
    pub description: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    #[serde(default, deserialize_with = "null_default")]
    pub question: String,
    #[serde(default, deserialize_with = "null_default")]
    pub header: String,
    #[serde(default, deserialize_with = "null_default")]
    pub options: Vec<QuestionOption>,
    #[serde(default, deserialize_with = "null_default")]
    pub multi_select: bool,
}

fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

pub fn panel_navigation_enabled(
    panel_focused: bool,
    other_text_input: bool,
    modified: bool,
) -> bool {
    panel_focused && !other_text_input && !modified
}

pub fn question_arrow_leaves_text(
    selection: std::ops::Range<usize>,
    len: usize,
    delta: isize,
) -> bool {
    if delta < 0 {
        selection.start == 0
    } else {
        selection.end == len
    }
}

pub fn move_approval_row(current: Option<usize>, count: usize, delta: isize) -> Option<usize> {
    (count > 0).then(|| {
        (current.map_or(-1, |row| row as isize) + delta).rem_euclid(count as isize) as usize
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionToolPresentation {
    Asking,
    Status {
        label: String,
        status: Option<String>,
    },
    Answers(Vec<(String, String)>),
}

/// Finds the live question prompt corresponding to an `AskUserQuestion` log
/// entry whose status has not yet moved past `Created` / `Unknown`.
pub fn matching_question_approval_id(
    arguments: Option<&Value>,
    prompts: &[ApprovalPrompt],
) -> Option<String> {
    let expected = arguments
        .and_then(|args| args.get("questions"))
        .cloned()
        .and_then(|questions| serde_json::from_value::<Vec<UserQuestion>>(questions).ok())
        .filter(|questions| !questions.is_empty())?;
    prompts.iter().find_map(|prompt| match prompt {
        ApprovalPrompt::Questions {
            approval_id,
            questions,
            ..
        } if *questions == expected => Some(approval_id.clone()),
        _ => None,
    })
}

/// Losslessly collapse AskUserQuestion's action/result/status tuple into the
/// exact terminal presentation used by the original conversation row. The
/// live approval panel remains the only interactive surface; every terminal
/// status is read-only, which also rejects late answers in the UI.
pub fn question_tool_presentation(
    locale: Locale,
    arguments: Option<&Value>,
    result: Option<&backend_protocol::ToolResult>,
    status: &backend_protocol::NormalizedToolStatus,
    panel_visible: bool,
    submitting: bool,
) -> QuestionToolPresentation {
    let questions = arguments
        .and_then(|arguments| arguments.get("questions"))
        .cloned()
        .and_then(|questions| serde_json::from_value::<Vec<UserQuestion>>(questions).ok())
        .unwrap_or_default();
    let label = questions
        .first()
        .map(|question| {
            if question.header.trim().is_empty() {
                question.question.clone()
            } else {
                question.header.clone()
            }
        })
        .filter(|label| !label.trim().is_empty())
        .unwrap_or_else(|| locale.text(M::ApprovalQuestion).into());
    let result_value = result.map(|result| &result.value);
    let result_text = result_value
        .and_then(Value::as_str)
        .map(strip_tool_use_error);

    if matches!(status, backend_protocol::NormalizedToolStatus::TimedOut)
        || result_text.as_deref() == Some(QUESTIONS_TIMED_OUT_MESSAGE)
    {
        return QuestionToolPresentation::Status {
            label,
            status: Some(locale.text(M::ApprovalTimedOut).into()),
        };
    }

    let denied_as_skip = matches!(
        status,
        backend_protocol::NormalizedToolStatus::Denied {
            reason: Some(reason)
        } if reason == QUESTIONS_SKIPPED_MESSAGE
    );
    if denied_as_skip || result_text.as_deref() == Some(QUESTIONS_SKIPPED_MESSAGE) {
        return QuestionToolPresentation::Status {
            label,
            status: Some(locale.text(M::ApprovalSkipped).into()),
        };
    }

    if matches!(status, backend_protocol::NormalizedToolStatus::Failed)
        || matches!(
            status,
            backend_protocol::NormalizedToolStatus::Denied { .. }
        )
    {
        let error = result_text
            .filter(|message| !message.is_empty())
            .or_else(|| match status {
                backend_protocol::NormalizedToolStatus::Denied { reason } => reason.clone(),
                _ => None,
            })
            .unwrap_or_else(|| locale.text(M::ApprovalError).into());
        return QuestionToolPresentation::Status {
            label: locale.text(M::ApprovalQuestion).into(),
            status: Some(error),
        };
    }

    if let Some(answers) = result_value
        .and_then(Value::as_object)
        .and_then(|result| result.get("answers"))
        .and_then(Value::as_object)
    {
        let answers = answers
            .iter()
            .filter_map(|(question, answer)| {
                answer
                    .as_str()
                    .map(|answer| (question.clone(), answer.to_string()))
            })
            .collect::<Vec<_>>();
        return if answers.is_empty() {
            QuestionToolPresentation::Status {
                label,
                status: Some(locale.text(M::ApprovalInterrupted).into()),
            }
        } else {
            QuestionToolPresentation::Answers(answers)
        };
    }

    match status {
        backend_protocol::NormalizedToolStatus::PendingApproval { .. } if submitting => {
            QuestionToolPresentation::Status {
                label,
                status: Some(locale.original_text(T::QuestionSubmitting).into()),
            }
        }
        backend_protocol::NormalizedToolStatus::PendingApproval { .. } if panel_visible => {
            QuestionToolPresentation::Status {
                label,
                status: Some(locale.text(M::ApprovalWaiting).into()),
            }
        }
        backend_protocol::NormalizedToolStatus::PendingApproval { .. } => {
            QuestionToolPresentation::Asking
        }
        backend_protocol::NormalizedToolStatus::Created
        | backend_protocol::NormalizedToolStatus::Unknown => QuestionToolPresentation::Status {
            label,
            status: Some(locale.text(M::ApprovalInterrupted).into()),
        },
        backend_protocol::NormalizedToolStatus::Success => QuestionToolPresentation::Status {
            label,
            status: Some(locale.text(M::ApprovalInterrupted).into()),
        },
        backend_protocol::NormalizedToolStatus::Failed
        | backend_protocol::NormalizedToolStatus::Denied { .. }
        | backend_protocol::NormalizedToolStatus::TimedOut => unreachable!(),
    }
}

fn strip_tool_use_error(message: &str) -> String {
    message
        .replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "")
        .trim()
        .to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpDecision {
    Allow,
    AllowSession,
    AllowAlways,
    Deny,
}

impl McpDecision {
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::AllowSession => "allow_session",
            Self::AllowAlways => "allow_always",
            Self::Deny => "deny",
        }
    }

    pub const fn hint(self, locale: Locale) -> Option<&'static str> {
        match self {
            Self::Allow => Some(locale.original_text(T::McpApprovalAllowHint)),
            Self::AllowAlways => Some(locale.original_text(T::McpApprovalAllowAlwaysHint)),
            _ => None,
        }
    }

    pub const fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Allow => locale.original_text(T::McpApprovalAllow),
            Self::AllowSession => locale.original_text(T::McpApprovalAllowSession),
            Self::AllowAlways => locale.original_text(T::McpApprovalAllowAlways),
            Self::Deny => locale.original_text(T::McpApprovalDeny),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpParam {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPrompt {
    pub server: String,
    pub title: Option<String>,
    pub message: String,
    pub risk_level: Option<String>,
    pub params: Vec<McpParam>,
    pub options: Vec<McpDecision>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalPrompt {
    Questions {
        approval_id: String,
        run_id: RunId,
        timeout_at: DateTime<Utc>,
        questions: Vec<UserQuestion>,
    },
    Mcp {
        approval_id: String,
        run_id: RunId,
        timeout_at: DateTime<Utc>,
        prompt: McpPrompt,
    },
    Guarded {
        approval_id: String,
        run_id: RunId,
        timeout_at: DateTime<Utc>,
        request: GuardedRequest,
    },
}

/// What a guarded tool asks to do, in the form the card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardedRequest {
    /// A shell command: the command itself and the agent's reason for it.
    Command {
        command: String,
        description: Option<String>,
    },
    /// Any other tool: its name and its input as sent.
    Tool { name: String, details: String },
    /// An automation's write outside chro, held for the owner.
    ExternalWrite(Box<ExternalWrite>),
}

/// What an automation proposes to write outside chro, and where its run came
/// from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalWrite {
    pub automation_id: Option<AutomationId>,
    pub origin: Option<AutomationOrigin>,
    /// What it does: "push", "PR を作成", "Slack に返信".
    pub action: String,
    /// Where: a branch and remote, a repository, a thread.
    pub destination: String,
    /// What it writes.
    pub contents: String,
}

impl ExternalWrite {
    /// `{"automation_id", "origin", "proposal": {"action", "destination",
    /// "contents"}}`, as the server holds the write. `None` without the
    /// three proposal fields.
    pub fn from_tool_input(input: &Value) -> Option<Self> {
        let proposal = input.get("proposal")?;
        let text = |key: &str| {
            proposal
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            automation_id: input
                .get("automation_id")
                .cloned()
                .and_then(|id| serde_json::from_value(id).ok()),
            origin: input
                .get("origin")
                .cloned()
                .and_then(|origin| serde_json::from_value(origin).ok()),
            action: text("action")?,
            destination: text("destination")?,
            contents: text("contents")?,
        })
    }

    /// The card's question: "「PR を作成」を実行しますか？".
    pub fn title(&self, locale: Locale) -> String {
        match locale {
            Locale::Ja => format!("「{}」を実行しますか？", self.action),
            Locale::En => format!("Run “{}”?", self.action),
        }
    }

    /// The card's header: whose write it is.
    pub fn header(&self, locale: Locale, automation_name: Option<&str>) -> String {
        match (locale, automation_name) {
            (Locale::Ja, Some(name)) => format!("承認が必要です · 自動実行「{name}」"),
            (Locale::Ja, None) => "承認が必要です · 自動実行".to_owned(),
            (Locale::En, Some(name)) => format!("Approval needed · Automation “{name}”"),
            (Locale::En, None) => "Approval needed · Automation".to_owned(),
        }
    }

    /// Why the card is there at all.
    pub fn reason(locale: Locale) -> &'static str {
        match locale {
            Locale::Ja => "外部への書き込みは、この自動実行の設定で常に承認を待ちます。",
            Locale::En => "This automation always waits for approval before writing outside chro.",
        }
    }

    /// The table's rows: label and value.
    pub fn rows(&self, locale: Locale) -> [(&'static str, &str); 3] {
        let ja = locale == Locale::Ja;
        [
            (if ja { "操作" } else { "Action" }, &self.action),
            (if ja { "宛先" } else { "Destination" }, &self.destination),
            (if ja { "内容" } else { "Contents" }, &self.contents),
        ]
    }

    /// The card's three decisions, in its order.
    pub fn decision_labels(locale: Locale) -> [&'static str; 3] {
        match locale {
            Locale::Ja => ["却下", "修正を指示", "承認して実行"],
            Locale::En => ["Decline", "Ask for changes", "Approve and run"],
        }
    }
}

impl GuardedRequest {
    pub fn from_tool(name: &str, input: &Value) -> Self {
        if name == EXTERNAL_WRITE_TOOL_NAME {
            if let Some(write) = ExternalWrite::from_tool_input(input) {
                return Self::ExternalWrite(Box::new(write));
            }
        }
        let text = |key: &str| {
            input
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        match text("command") {
            Some(command) => Self::Command {
                command,
                description: text("description"),
            },
            None => Self::Tool {
                name: name.to_owned(),
                details: serde_json::to_string_pretty(input).unwrap_or_else(|_| input.to_string()),
            },
        }
    }

    /// The card's question.
    pub fn title(&self, locale: Locale) -> String {
        match self {
            Self::Command { .. } => locale.original_text(T::ApprovalRunCommand).to_owned(),
            Self::Tool { name, .. } => locale
                .original_text(T::CloudAllowTool)
                .replace("{tool}", name),
            Self::ExternalWrite(write) => write.title(locale),
        }
    }

    /// The text in the card's box: the command, the tool's input, or what
    /// a write would write.
    pub fn body(&self) -> &str {
        match self {
            Self::Command { command, .. } => command,
            Self::Tool { details, .. } => details,
            Self::ExternalWrite(write) => &write.contents,
        }
    }

    /// The line under the question, when the agent said why.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Command { description, .. } => description.as_deref(),
            Self::Tool { .. } | Self::ExternalWrite(_) => None,
        }
    }
}

impl ApprovalPrompt {
    pub fn approval_id(&self) -> &str {
        match self {
            Self::Questions { approval_id, .. }
            | Self::Mcp { approval_id, .. }
            | Self::Guarded { approval_id, .. } => approval_id,
        }
    }

    /// When the agent stops waiting for the answer.
    pub fn timeout_at(&self) -> DateTime<Utc> {
        match self {
            Self::Questions { timeout_at, .. }
            | Self::Mcp { timeout_at, .. }
            | Self::Guarded { timeout_at, .. } => *timeout_at,
        }
    }
}

/// How long the agent still waits for an answer, as the cards say it.
pub fn time_left_text(locale: Locale, left: TimeLeft) -> String {
    let text = |key| locale.original_text(key);
    match left {
        TimeLeft::UnderAMinute => text(T::ApprovalTimeLeftUnderAMinute).to_owned(),
        TimeLeft::Minutes(minutes) => {
            text(T::ApprovalTimeLeftMinutes).replace("{minutes}", &minutes.to_string())
        }
        TimeLeft::Hours(hours) => {
            text(T::ApprovalTimeLeftHours).replace("{hours}", &hours.to_string())
        }
        TimeLeft::HoursAndMinutes(hours, minutes) => text(T::ApprovalTimeLeftHoursMinutes)
            .replace("{hours}", &hours.to_string())
            .replace("{minutes}", &minutes.to_string()),
    }
}

pub fn pending_prompt(record: &ApprovalRecord, active_run_id: RunId) -> Option<ApprovalPrompt> {
    if record.task_run_id != active_run_id || record.status != ApprovalStatus::Pending {
        return None;
    }
    if record.tool_name == "AskUserQuestion" {
        let questions = record
            .tool_input
            .get("questions")
            .cloned()
            .and_then(|value| serde_json::from_value::<Vec<UserQuestion>>(value).ok())?;
        if questions.is_empty() {
            return None;
        }
        return Some(ApprovalPrompt::Questions {
            approval_id: record.id.clone(),
            run_id: record.task_run_id,
            timeout_at: record.timeout_at,
            questions,
        });
    }
    if record.tool_name == MCP_APPROVAL_TOOL_NAME {
        return Some(ApprovalPrompt::Mcp {
            approval_id: record.id.clone(),
            run_id: record.task_run_id,
            timeout_at: record.timeout_at,
            prompt: parse_mcp_prompt(&record.tool_input)?,
        });
    }
    Some(ApprovalPrompt::Guarded {
        approval_id: record.id.clone(),
        run_id: record.task_run_id,
        timeout_at: record.timeout_at,
        request: GuardedRequest::from_tool(&record.tool_name, &record.tool_input),
    })
}

pub fn pending_prompts(
    records: &[ApprovalRecord],
    run_id: RunId,
    completed: &std::collections::HashSet<String>,
) -> Vec<ApprovalPrompt> {
    let mut prompts = records
        .iter()
        .filter(|record| !completed.contains(&record.id))
        .filter_map(|record| pending_prompt(record, run_id))
        .collect::<Vec<_>>();
    prompts.sort_by_key(|prompt| match prompt {
        ApprovalPrompt::Questions { .. } => 0,
        ApprovalPrompt::Mcp { .. } => 1,
        ApprovalPrompt::Guarded { .. } => 2,
    });
    prompts
}

fn parse_mcp_prompt(value: &Value) -> Option<McpPrompt> {
    let object = value.as_object()?;
    let server = object.get("server")?.as_str()?.to_string();
    let message = object.get("message")?.as_str()?.to_string();
    let options = object
        .get("options")?
        .as_array()?
        .iter()
        .filter_map(|value| match value.as_str()? {
            "allow" => Some(McpDecision::Allow),
            "allow_session" => Some(McpDecision::AllowSession),
            "allow_always" => Some(McpDecision::AllowAlways),
            "deny" => Some(McpDecision::Deny),
            _ => None,
        })
        .collect::<Vec<_>>();
    if options.is_empty() {
        return None;
    }
    let params = object
        .get("params")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| {
            let row = value.as_object()?;
            Some(McpParam {
                label: row.get("label")?.as_str()?.to_string(),
                value: row.get("value")?.as_str()?.to_string(),
            })
        })
        .collect();
    Some(McpPrompt {
        server,
        title: object
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .map(str::to_string),
        message,
        risk_level: object
            .get("risk_level")
            .and_then(Value::as_str)
            .map(str::to_string),
        params,
        options,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuestionAnswer {
    pub selected: Vec<String>,
    pub other: String,
    pub skipped: bool,
}

/// The one button on a question's answer row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestionAction {
    Skip,
    Next,
    Submit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionFlow {
    pub approval_id: String,
    pub index: usize,
    /// Keyboard/proximity row shared by option and Other highlighting.
    pub active_row: Option<usize>,
    pub focused_row: Option<usize>,
    pub answers: BTreeMap<usize, QuestionAnswer>,
    pub submitting: bool,
    pub error: Option<String>,
}

impl QuestionFlow {
    pub fn new(approval_id: impl Into<String>) -> Self {
        Self {
            approval_id: approval_id.into(),
            index: 0,
            active_row: None,
            focused_row: None,
            answers: BTreeMap::new(),
            submitting: false,
            error: None,
        }
    }

    pub fn select(&mut self, question: &UserQuestion, option: &str) {
        let answer = self.answers.entry(self.index).or_default();
        answer.skipped = false;
        if question.multi_select {
            if let Some(index) = answer.selected.iter().position(|value| value == option) {
                answer.selected.remove(index);
            } else {
                answer.selected.push(option.to_string());
            }
        } else {
            answer.selected.clear();
            answer.selected.push(option.to_string());
        }
    }

    pub fn set_other(&mut self, value: impl Into<String>) {
        let answer = self.answers.entry(self.index).or_default();
        answer.skipped = false;
        answer.other = value.into();
    }

    pub fn skip(&mut self) {
        // The original marks the current snapshot as skipped without erasing
        // it. Back navigation therefore restores the prior selections/Other
        // draft, while answer serialization still omits the skipped question.
        self.answers.entry(self.index).or_default().skipped = true;
    }

    pub fn move_active_row(&mut self, row_count: usize, delta: isize) -> Option<usize> {
        if row_count == 0 {
            self.active_row = None;
            return None;
        }
        self.active_row = move_approval_row(self.active_row, row_count, delta);
        self.active_row
    }

    pub fn set_active_edge(&mut self, row_count: usize, end: bool) -> Option<usize> {
        self.active_row = (row_count > 0).then_some(if end { row_count - 1 } else { 0 });
        self.active_row
    }

    pub fn change_question(&mut self, index: usize) {
        self.index = index;
        self.active_row = None;
        self.focused_row = None;
    }

    /// What the single button on the answer row does for the current
    /// question: skip while nothing counts as an answer, otherwise move on.
    pub fn action(&self, question_count: usize) -> QuestionAction {
        let answered = self.answers.get(&self.index).is_some_and(|answer| {
            !answer.skipped && (!answer.selected.is_empty() || !answer.other.trim().is_empty())
        });
        if !answered {
            QuestionAction::Skip
        } else if self.index + 1 < question_count {
            QuestionAction::Next
        } else {
            QuestionAction::Submit
        }
    }

    pub fn can_submit_other(&self) -> bool {
        !self.submitting
            && self
                .answers
                .get(&self.index)
                .is_some_and(|answer| !answer.other.trim().is_empty())
    }

    pub fn formatted_answers(&self, questions: &[UserQuestion]) -> HashMap<String, String> {
        questions
            .iter()
            .enumerate()
            .filter_map(|(index, question)| {
                let answer = self.answers.get(&index)?;
                if answer.skipped {
                    return None;
                }
                let mut parts = answer.selected.clone();
                let other = answer.other.trim();
                if !other.is_empty() {
                    parts.push(other.to_string());
                }
                (!parts.is_empty()).then(|| (question.question.clone(), parts.join(", ")))
            })
            .collect()
    }
}

pub fn approved_response(answers: HashMap<String, String>) -> ApprovalResponse {
    ApprovalResponse {
        status: ApprovalStatus::Approved,
        answers: Some(answers),
        responded_by: ApprovalActor::User,
    }
}

pub fn denied_response(reason: impl Into<String>) -> ApprovalResponse {
    ApprovalResponse {
        status: ApprovalStatus::Denied {
            reason: Some(reason.into()),
        },
        answers: None,
        responded_by: ApprovalActor::User,
    }
}

pub fn tool_response(allow: bool) -> ApprovalResponse {
    mcp_response(if allow {
        McpDecision::Allow
    } else {
        McpDecision::Deny
    })
}

pub fn mcp_response(decision: McpDecision) -> ApprovalResponse {
    ApprovalResponse {
        status: if decision == McpDecision::Deny {
            ApprovalStatus::Denied { reason: None }
        } else {
            ApprovalStatus::Approved
        },
        answers: Some(HashMap::from([(
            "decision".to_string(),
            decision.wire().to_string(),
        )])),
        responded_by: ApprovalActor::User,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn approval(tool_name: &str, input: Value) -> ApprovalRecord {
        let now = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        ApprovalRecord {
            id: "approval-1".into(),
            task_run_id: RunId::from_uuid(Uuid::from_u128(7)),
            tool_name: tool_name.into(),
            tool_input: input,
            created_at: now,
            timeout_at: now,
            status: ApprovalStatus::Pending,
        }
    }

    #[test]
    fn prompts_carry_when_the_agent_stops_waiting() {
        let mut row = approval(
            "AskUserQuestion",
            json!({"questions":[{"question":"Format?","header":"Format","options":[{"label":"WebP (Recommended)"}]}]}),
        );
        row.timeout_at = Utc.timestamp_opt(1_700_003_600, 0).unwrap();
        let prompt = pending_prompt(&row, row.task_run_id).expect("a question");
        assert_eq!(prompt.timeout_at(), row.timeout_at);
    }

    #[test]
    fn time_left_reads_in_both_languages() {
        for (left, en, ja) in [
            (TimeLeft::UnderAMinute, "<1 min left", "残り1分未満"),
            (TimeLeft::Minutes(57), "57 min left", "残り57分"),
            (TimeLeft::Hours(2), "2 hr left", "残り2時間"),
            (
                TimeLeft::HoursAndMinutes(1, 5),
                "1 hr 5 min left",
                "残り1時間5分",
            ),
        ] {
            assert_eq!(time_left_text(Locale::En, left), en);
            assert_eq!(time_left_text(Locale::Ja, left), ja);
        }
    }

    #[test]
    fn generic_cloud_tools_keep_the_input_and_send_the_decision() {
        let row = approval(
            "web_fetch",
            json!({"url":"https://example.com", "unknown": [1, true]}),
        );
        let Some(ApprovalPrompt::Guarded { request, .. }) = pending_prompt(&row, row.task_run_id)
        else {
            panic!("generic tool approval");
        };
        assert_eq!(
            request,
            GuardedRequest::Tool {
                name: "web_fetch".into(),
                details: serde_json::to_string_pretty(&row.tool_input).unwrap(),
            }
        );
        assert_eq!(request.title(Locale::En), "Allow web_fetch?");
        assert_eq!(request.reason(), None);
        for (allow, decision) in [(true, "allow"), (false, "deny")] {
            assert_eq!(tool_response(allow).answers.unwrap()["decision"], decision);
        }
        let mut finished = row.clone();
        finished.status = ApprovalStatus::Approved;
        assert!(pending_prompt(&finished, row.task_run_id).is_none());
        assert!(pending_prompt(&row, RunId::from_uuid(Uuid::nil())).is_none());
    }

    #[test]
    fn an_external_write_reads_as_its_action_destination_and_contents() {
        let row = approval(
            EXTERNAL_WRITE_TOOL_NAME,
            json!({
                "automation_id": "00000000-0000-0000-0000-000000000001",
                "origin": {
                    "trigger": {"kind": "slack_mention", "workspace": "T", "channel": "C",
                                "mention": "@chro", "continue_thread": true},
                    "author": "U1", "channel": "eng-requests",
                    "thread_url": "https://slack.com/archives/C/p1",
                    "max_minutes": 30, "max_turns": 40,
                    "require_approval_for_external_writes": true, "status": "admitted"
                },
                "proposal": {
                    "action": "PR を作成",
                    "destination": "acme/demo",
                    "contents": "ログイン後の next パラメータを保持する"
                }
            }),
        );
        let Some(ApprovalPrompt::Guarded {
            request: GuardedRequest::ExternalWrite(write),
            ..
        }) = pending_prompt(&row, row.task_run_id)
        else {
            panic!("an external write");
        };
        assert_eq!(
            write.automation_id,
            Some("00000000-0000-0000-0000-000000000001".parse().unwrap())
        );
        assert_eq!(write.origin.as_ref().unwrap().channel, "eng-requests");
        assert_eq!(write.title(Locale::Ja), "「PR を作成」を実行しますか？");
        assert_eq!(
            write.header(Locale::Ja, Some("Slack の依頼に対応")),
            "承認が必要です · 自動実行「Slack の依頼に対応」"
        );
        assert_eq!(
            write.rows(Locale::Ja),
            [
                ("操作", "PR を作成"),
                ("宛先", "acme/demo"),
                ("内容", "ログイン後の next パラメータを保持する"),
            ]
        );
        let revise = denied_response(EXTERNAL_WRITE_REVISE_MESSAGE);
        assert!(matches!(
            revise.status,
            ApprovalStatus::Denied { reason: Some(_) }
        ));
    }

    #[test]
    fn an_external_write_without_a_proposal_shows_as_a_plain_tool() {
        let row = approval(
            EXTERNAL_WRITE_TOOL_NAME,
            json!({"proposal": {"action": "push"}}),
        );
        let Some(ApprovalPrompt::Guarded { request, .. }) = pending_prompt(&row, row.task_run_id)
        else {
            panic!("a guarded approval");
        };
        assert!(matches!(request, GuardedRequest::Tool { .. }));
    }

    #[test]
    fn command_approvals_show_the_command_and_the_reason_not_the_payload() {
        let row = approval(
            "terminal",
            json!({"command": "  df -h\n", "description": "Check free disk space", "pattern_key": "df"}),
        );
        let Some(ApprovalPrompt::Guarded { request, .. }) = pending_prompt(&row, row.task_run_id)
        else {
            panic!("command approval");
        };
        assert_eq!(request.title(Locale::En), "Run this command?");
        assert_eq!(request.title(Locale::Ja), "このコマンドを実行しますか？");
        assert_eq!(request.body(), "df -h");
        assert_eq!(request.reason(), Some("Check free disk space"));

        for missing in [
            json!({"command": "pwd", "description": null}),
            json!({"command": "pwd", "description": " "}),
        ] {
            let request = GuardedRequest::from_tool("Bash", &missing);
            assert_eq!(request.body(), "pwd");
            assert_eq!(request.reason(), None);
        }
        let blank = GuardedRequest::from_tool("Bash", &json!({"command": ""}));
        assert!(matches!(blank, GuardedRequest::Tool { .. }));
    }

    #[test]
    fn question_mapping_and_answer_wire_shape_match_original() {
        assert_eq!(
            QUESTIONS_SKIPPED_MESSAGE,
            "User skipped questions - proceed with defaults"
        );
        let row = approval(
            "AskUserQuestion",
            json!({"questions": [{
                "question": "Which editor?",
                "header": "Editor",
                "options": [{"label": "Zed", "description": "Fast"}],
                "multiSelect": false
            }]}),
        );
        let ApprovalPrompt::Questions { questions, .. } =
            pending_prompt(&row, row.task_run_id).unwrap()
        else {
            panic!("expected questions");
        };
        let mut flow = QuestionFlow::new(&row.id);
        flow.select(&questions[0], "Zed");
        flow.set_other("with Vim mode");
        assert_eq!(
            flow.formatted_answers(&questions).get("Which editor?"),
            Some(&"Zed, with Vim mode".to_string())
        );
        assert_eq!(
            denied_response(QUESTIONS_SKIPPED_MESSAGE).status,
            ApprovalStatus::Denied {
                reason: Some("User skipped questions - proceed with defaults".into())
            }
        );
    }

    #[test]
    fn stdio_question_approval_reuses_the_card_and_returns_answers_by_question_text() {
        // The executor projects control_request.request.input directly into tool_input.
        let row = approval(
            "AskUserQuestion",
            json!({"questions":[
                {"question":"Which checks?","header":"Checks","multiSelect":true,"options":[{"label":"Tests"},{"label":"Lint"}]},
                {"question":"Which branch?","options":[{"label":"Current"}]}
            ]}),
        );
        let ApprovalPrompt::Questions { questions, .. } =
            pending_prompt(&row, row.task_run_id).unwrap()
        else {
            panic!("expected questions");
        };
        let mut flow = QuestionFlow::new(&row.id);
        flow.select(&questions[0], "Tests");
        flow.select(&questions[0], "Lint");
        flow.index = 1;
        flow.set_other("feature/work");
        let response =
            serde_json::to_value(approved_response(flow.formatted_answers(&questions))).unwrap();
        assert_eq!(
            response["answers"],
            json!({"Which checks?":"Tests, Lint","Which branch?":"feature/work"})
        );
        assert_eq!(response["status"]["status"], "approved");
        let answers = json!({"answers":response["answers"]});
        let result = backend_protocol::ToolResult {
            result_type: backend_protocol::ToolResultValueType::Json,
            value: answers,
        };
        assert!(matches!(
            question_tool_presentation(
                Locale::En,
                Some(&row.tool_input),
                Some(&result),
                &backend_protocol::NormalizedToolStatus::Success,
                false,
                false
            ),
            QuestionToolPresentation::Answers(_)
        ));
    }

    #[test]
    fn mcp_mapping_filters_unknown_decisions_and_preserves_params() {
        let row = approval(
            MCP_APPROVAL_TOOL_NAME,
            json!({
                "server": "github",
                "title": "Create issue",
                "message": "Allow this tool call?",
                "risk_level": "elevated",
                "params": [{"label": "body", "value": "one\ntwo"}],
                "options": ["allow", "unknown", "deny"]
            }),
        );
        let ApprovalPrompt::Mcp { prompt, .. } = pending_prompt(&row, row.task_run_id).unwrap()
        else {
            panic!("expected MCP prompt");
        };
        assert_eq!(prompt.options, vec![McpDecision::Allow, McpDecision::Deny]);
        assert_eq!(prompt.params[0].value, "one\ntwo");
        assert_eq!(
            mcp_response(McpDecision::AllowSession)
                .answers
                .unwrap()
                .get("decision")
                .map(String::as_str),
            Some("allow_session")
        );
    }

    #[test]
    fn concurrent_questions_rank_before_mcp_and_completed_responses_stay_closed() {
        let mut mcp = approval(
            MCP_APPROVAL_TOOL_NAME,
            json!({"server":"fixture", "message":"Allow?", "options":["allow", "deny"]}),
        );
        mcp.id = "mcp".into();
        let mut question = approval(
            "AskUserQuestion",
            json!({"questions":[{"question":"Choose", "header":null, "options":[{"label":"A", "description":null}]}]}),
        );
        question.id = "question".into();
        let run = question.task_run_id;
        let records = [mcp, question];
        let prompts = pending_prompts(&records, run, &Default::default());
        assert_eq!(
            prompts
                .iter()
                .map(ApprovalPrompt::approval_id)
                .collect::<Vec<_>>(),
            ["question", "mcp"]
        );
        let prompts = pending_prompts(
            &records,
            run,
            &std::collections::HashSet::from(["question".to_owned()]),
        );
        assert_eq!(
            prompts
                .iter()
                .map(ApprovalPrompt::approval_id)
                .collect::<Vec<_>>(),
            ["mcp"]
        );
    }

    #[test]
    fn pending_question_copy_distinguishes_hidden_panel_and_submitting() {
        let status = backend_protocol::NormalizedToolStatus::PendingApproval {
            approval_id: "one".into(),
            requested_at: "now".into(),
            timeout_at: "later".into(),
        };
        assert_eq!(
            question_tool_presentation(Locale::En, None, None, &status, false, false),
            QuestionToolPresentation::Asking
        );
        assert_eq!(
            question_tool_presentation(Locale::En, None, None, &status, true, true),
            QuestionToolPresentation::Status {
                label: "Question".into(),
                status: Some("Submitting…".into())
            }
        );
        assert_eq!(McpDecision::Allow.hint(Locale::En), Some("Just this once"));
        assert_eq!(
            McpDecision::AllowAlways.hint(Locale::En),
            Some("Stop asking for this tool")
        );
        assert!(McpDecision::Allow.hint(Locale::Ja).is_some());
    }

    #[test]
    fn terminal_or_other_run_approvals_do_not_render() {
        let mut row = approval("Bash", json!({"command": "rm"}));
        assert!(pending_prompt(&row, RunId::from_uuid(Uuid::from_u128(8))).is_none());
        row.status = ApprovalStatus::TimedOut;
        assert!(pending_prompt(&row, row.task_run_id).is_none());
    }

    #[test]
    fn question_tool_terminal_states_are_read_only_and_lossless() {
        let arguments = json!({"questions": [{
            "question": "Which editor?",
            "header": "Editor",
            "options": [],
            "multiSelect": false
        }]});
        let answers = backend_protocol::ToolResult {
            result_type: backend_protocol::ToolResultValueType::Json,
            value: json!({"answers": {"Which editor?": "Zed"}}),
        };
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                Some(&answers),
                &backend_protocol::NormalizedToolStatus::Success,
                true,
                false,
            ),
            QuestionToolPresentation::Answers(vec![("Which editor?".into(), "Zed".into())])
        );
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                None,
                &backend_protocol::NormalizedToolStatus::TimedOut,
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Editor".into(),
                status: Some("Timed out".into()),
            }
        );
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                None,
                &backend_protocol::NormalizedToolStatus::Denied {
                    reason: Some(QUESTIONS_SKIPPED_MESSAGE.into()),
                },
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Editor".into(),
                status: Some("Skipped".into()),
            }
        );
        let skipped_error = backend_protocol::ToolResult {
            result_type: backend_protocol::ToolResultValueType::Markdown,
            value: json!(QUESTIONS_SKIPPED_MESSAGE),
        };
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                Some(&skipped_error),
                &backend_protocol::NormalizedToolStatus::Failed,
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Editor".into(),
                status: Some("Skipped".into()),
            }
        );
    }

    #[test]
    fn question_tool_pending_interrupted_and_transport_error_match_original_labels() {
        let arguments = json!({"questions": [{
            "question": "Continue?",
            "header": "",
            "options": [],
            "multiSelect": false
        }]});
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                None,
                &backend_protocol::NormalizedToolStatus::PendingApproval {
                    approval_id: "approval".into(),
                    requested_at: "now".into(),
                    timeout_at: "later".into(),
                },
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Continue?".into(),
                status: Some("Waiting for response...".into()),
            }
        );
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                None,
                &backend_protocol::NormalizedToolStatus::Created,
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Continue?".into(),
                status: Some("Interrupted".into()),
            }
        );
        let error = backend_protocol::ToolResult {
            result_type: backend_protocol::ToolResultValueType::Markdown,
            value: json!("<tool_use_error>Session ended</tool_use_error>"),
        };
        assert_eq!(
            question_tool_presentation(
                Locale::En,
                Some(&arguments),
                Some(&error),
                &backend_protocol::NormalizedToolStatus::Failed,
                true,
                false,
            ),
            QuestionToolPresentation::Status {
                label: "Question".into(),
                status: Some("Session ended".into()),
            }
        );
    }

    #[test]
    fn keyboard_row_cursor_wraps_and_resets_between_questions() {
        let mut flow = QuestionFlow::new("approval");
        assert_eq!(flow.move_active_row(4, 1), Some(0));
        assert_eq!(flow.move_active_row(4, -1), Some(3));
        assert_eq!(flow.set_active_edge(4, false), Some(0));
        assert_eq!(flow.set_active_edge(4, true), Some(3));
        flow.change_question(1);
        assert_eq!(flow.index, 1);
        assert_eq!(flow.active_row, None);
        assert_eq!(flow.move_active_row(0, 1), None);
    }

    #[test]
    fn the_answer_row_button_skips_until_answered_then_advances_or_submits() {
        let mut flow = QuestionFlow::new("approval");
        assert_eq!(flow.action(2), QuestionAction::Skip);
        flow.set_other("   ");
        assert_eq!(flow.action(2), QuestionAction::Skip);
        flow.set_other("Use the staging data");
        assert_eq!(flow.action(2), QuestionAction::Next);
        flow.change_question(1);
        assert_eq!(flow.action(2), QuestionAction::Skip);
        let question = UserQuestion {
            question: "Which?".into(),
            header: String::new(),
            options: vec![QuestionOption {
                label: "A".into(),
                description: String::new(),
            }],
            multi_select: true,
        };
        flow.select(&question, "A");
        assert_eq!(flow.action(2), QuestionAction::Submit);
        // A skipped snapshot is omitted from the answers, so the button
        // keeps saying what pressing it would do: skip again.
        flow.skip();
        assert_eq!(flow.action(2), QuestionAction::Skip);
    }

    #[test]
    fn skip_preserves_the_answer_snapshot_for_back_navigation() {
        let mut flow = QuestionFlow::new("approval");
        flow.answers.insert(
            0,
            QuestionAnswer {
                selected: vec!["Use token".into()],
                other: "Keep this draft".into(),
                skipped: false,
            },
        );
        flow.skip();

        assert_eq!(
            flow.answers.get(&0),
            Some(&QuestionAnswer {
                selected: vec!["Use token".into()],
                other: "Keep this draft".into(),
                skipped: true,
            })
        );
    }
}

pub fn approval_native_focus(
    approval_id: &str,
    control: Option<&str>,
    other_focused: bool,
) -> Option<String> {
    let control = if other_focused {
        Some("other")
    } else {
        control
    };
    control.map(|control| format!("approval:{approval_id}:{control}"))
}

pub fn approval_shortcuts_enabled(text_input_focused: bool, modified: bool) -> bool {
    !text_input_focused && !modified
}

/// ⌘⏎ approves a held external write, the card's primary action, unless a
/// text field has the keyboard (there ⌘⏎ sends what was typed).
pub fn external_write_approve_shortcut(
    key: &str,
    platform: bool,
    other_modifiers: bool,
    text_input_focused: bool,
) -> bool {
    matches!(key, "enter" | "return") && platform && !other_modifiers && !text_input_focused
}

#[cfg(test)]
mod external_write_shortcut_tests {
    use super::external_write_approve_shortcut as shortcut;

    #[test]
    fn command_return_approves_only_outside_text_fields() {
        assert!(shortcut("enter", true, false, false));
        assert!(
            !shortcut("enter", true, false, true),
            "a field sends instead"
        );
        assert!(
            !shortcut("enter", false, false, false),
            "plain return is not it"
        );
        assert!(!shortcut("enter", true, true, false), "⇧⌘⏎ is not it");
        assert!(!shortcut("y", true, false, false));
    }
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    #[test]
    fn question_payload_keeps_valid_rows_with_nullable_optional_fields() {
        let questions: Vec<UserQuestion> = serde_json::from_value(serde_json::json!([
            {"header": null, "options": [{"label": "A", "description": null}]},
            {"question": "Continue?", "options": []}
        ]))
        .unwrap();
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].question, "");
        assert_eq!(questions[0].options[0].description, "");
    }

    #[test]
    fn empty_other_cannot_submit_a_previously_selected_answer() {
        let mut flow = QuestionFlow::new("one");
        flow.answers.entry(0).or_default().selected.push("A".into());
        assert!(!flow.can_submit_other());
        flow.set_other("  details  ");
        assert!(flow.can_submit_other());
        flow.submitting = true;
        assert!(!flow.can_submit_other());
    }

    #[test]
    fn other_arrows_cross_rows_only_at_the_document_boundary() {
        assert!(question_arrow_leaves_text(0..0, 8, -1));
        assert!(!question_arrow_leaves_text(3..3, 8, -1));
        assert!(!question_arrow_leaves_text(3..3, 8, 1));
        assert!(question_arrow_leaves_text(8..8, 8, 1));
        assert!(question_arrow_leaves_text(0..0, 0, 1));
    }

    #[test]
    fn question_navigation_requires_panel_focus_and_never_uses_pointer_hover() {
        assert!(!panel_navigation_enabled(false, false, false));
        assert!(!panel_navigation_enabled(true, true, false));
        assert!(!panel_navigation_enabled(true, false, true));
        assert!(panel_navigation_enabled(true, false, false));
        assert_eq!(move_approval_row(None, 4, -1), Some(2));
        assert_eq!(move_approval_row(Some(0), 4, -1), Some(3));
        assert_eq!(move_approval_row(Some(3), 4, 1), Some(0));
    }

    #[test]
    fn empty_created_and_success_questions_are_interrupted() {
        for status in [
            backend_protocol::NormalizedToolStatus::Created,
            backend_protocol::NormalizedToolStatus::Success,
        ] {
            assert_eq!(
                question_tool_presentation(Locale::En, None, None, &status, true, false),
                QuestionToolPresentation::Status {
                    label: "Question".into(),
                    status: Some("Interrupted".into())
                }
            );
        }
    }

    #[test]
    fn matching_question_approval_id_matches_only_equal_questions() {
        let question = serde_json::json!({
            "questions": [{
                "question": "Which account?",
                "header": "Login",
                "options": [{ "label": "Use Chrome", "description": "" }],
                "multiSelect": false
            }]
        });
        let other = serde_json::json!({
            "questions": [{
                "question": "Different?",
                "header": "Login",
                "options": [],
                "multiSelect": false
            }]
        });
        let prompts = vec![ApprovalPrompt::Questions {
            approval_id: "appr-1".into(),
            run_id: RunId::from_uuid(uuid::Uuid::from_u128(1)),
            timeout_at: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
            questions: vec![UserQuestion {
                question: "Which account?".into(),
                header: "Login".into(),
                options: vec![QuestionOption {
                    label: "Use Chrome".into(),
                    description: String::new(),
                }],
                multi_select: false,
            }],
        }];
        assert_eq!(
            matching_question_approval_id(Some(&question), &prompts).as_deref(),
            Some("appr-1")
        );
        assert_eq!(matching_question_approval_id(Some(&other), &prompts), None);
        assert_eq!(matching_question_approval_id(None, &prompts), None);
    }

    #[test]
    fn approval_focus_follows_real_controls_and_other_field() {
        assert_eq!(approval_native_focus("one", None, false), None);
        assert_eq!(
            approval_native_focus("one", Some("row:2"), false).as_deref(),
            Some("approval:one:row:2")
        );
        assert_eq!(
            approval_native_focus("one", Some("action"), false).as_deref(),
            Some("approval:one:action")
        );
        assert_eq!(
            approval_native_focus("one", None, true).as_deref(),
            Some("approval:one:other")
        );
    }

    #[test]
    fn approval_shortcuts_ignore_text_inputs_and_modified_chords() {
        assert!(!super::approval_shortcuts_enabled(true, false));
        assert!(!super::approval_shortcuts_enabled(false, true));
        assert!(super::approval_shortcuts_enabled(false, false));
    }
}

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
/// Sent with a declined write when the owner says what to change; the
/// instructions follow as the session's next message.
pub const EXTERNAL_WRITE_REVISE_MESSAGE: &str =
    "The user declined this write and will send instructions for changes next.";
/// A payload box's height before it is expanded.
pub const PAYLOAD_COLLAPSED_HEIGHT: f32 = 220.0;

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
        /// The tool as the agent named it ("Bash", "terminal").
        tool_name: String,
        /// The directory a command runs in, when the agent said.
        working_dir: Option<String>,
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

    /// Why the card is there at all, naming the automation when it is known.
    pub fn reason(locale: Locale, automation_name: Option<&str>) -> String {
        match (locale, automation_name) {
            (Locale::Ja, Some(name)) => {
                format!("自動実行「{name}」の設定により、外部への書き込みには毎回承認が必要です。")
            }
            (Locale::Ja, None) => {
                "この自動実行の設定により、外部への書き込みには毎回承認が必要です。".to_owned()
            }
            (Locale::En, Some(name)) => format!(
                "The automation “{name}” always waits for approval before writing outside chro."
            ),
            (Locale::En, None) => {
                "This automation always waits for approval before writing outside chro.".to_owned()
            }
        }
    }

    /// Where the run that proposes the write was asked for: the channel and
    /// who asked, when the run came from outside.
    pub fn requested_in(&self, locale: Locale) -> Option<String> {
        let origin = self.origin.as_ref()?;
        let channel = origin.channel.trim();
        let author = origin.author.trim();
        let channel = (!channel.is_empty()).then(|| {
            if channel.starts_with('#') {
                channel.to_owned()
            } else {
                format!("#{channel}")
            }
        });
        let author = (!author.is_empty()).then_some(author);
        let service = trigger_service(&origin.trigger);
        let place = [service.map(str::to_owned), channel]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        match (locale == Locale::Ja, place.is_empty(), author) {
            (_, true, None) => None,
            (true, false, Some(author)) => Some(format!("依頼元 {place} · {author}")),
            (true, false, None) => Some(format!("依頼元 {place}")),
            (true, true, Some(author)) => Some(format!("依頼者 {author}")),
            (false, false, Some(author)) => Some(format!("Requested in {place} by {author}")),
            (false, false, None) => Some(format!("Requested in {place}")),
            (false, true, Some(author)) => Some(format!("Requested by {author}")),
        }
    }

    /// The length of what would be posted, in characters as a reader counts
    /// them.
    pub fn character_count(&self) -> usize {
        self.contents.chars().count()
    }
}

/// The service an automation's trigger listens to, as its name reads.
fn trigger_service(trigger: &backend_protocol::AutomationTrigger) -> Option<&'static str> {
    use backend_protocol::AutomationTrigger as Trigger;
    match trigger {
        Trigger::SlackMention { .. } => Some("Slack"),
        Trigger::GithubEvent { .. } => Some("GitHub"),
        Trigger::LinearAssigned { .. } => Some("Linear"),
        Trigger::Webhook { .. } => Some("Webhook"),
        _ => None,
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

/// The words on the approval and question cards that have no shared
/// translation key. Each reads in the window's language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardText {
    Command,
    Tool,
    McpTool,
    ExternalWrite,
    ElevatedRisk,
    Deny,
    DenyHint,
    AllowForSession,
    AllowAlways,
    AllowAndRun,
    ApproveAndRun,
    RequestChanges,
    ExpandAll,
    Collapse,
    Preview,
    Markdown,
    PostedInFull,
    Copy,
    Cancel,
    RevisePlaceholder,
    ReviseHint,
    ExpandQuestion,
    SingleChoice,
    MultipleChoice,
    Skip,
    Next,
    SendAnswer,
}

impl CardText {
    pub const fn text(self, locale: Locale) -> &'static str {
        let (ja, en) = match self {
            Self::Command => ("コマンド", "Command"),
            Self::Tool => ("ツール", "Tool"),
            Self::McpTool => ("MCP ツール", "MCP tool"),
            Self::ExternalWrite => ("外部への書き込み", "External write"),
            Self::ElevatedRisk => ("高リスク", "Elevated risk"),
            Self::Deny => ("却下", "Deny"),
            Self::DenyHint => ("却下", "deny"),
            Self::AllowForSession => ("セッション中は許可", "Allow for this session"),
            Self::AllowAlways => ("常に許可", "Always allow"),
            Self::AllowAndRun => ("許可して実行", "Allow and run"),
            Self::ApproveAndRun => ("承認して実行", "Approve and run"),
            Self::RequestChanges => ("修正を指示", "Request changes"),
            Self::ExpandAll => ("全文を展開", "Expand all"),
            Self::Collapse => ("折りたたむ", "Collapse"),
            Self::Preview => ("プレビュー", "Preview"),
            Self::Markdown => ("Markdown", "Markdown"),
            Self::PostedInFull => ("投稿する全文", "The full text that will be posted"),
            Self::Copy => ("コピー", "Copy"),
            Self::Cancel => ("キャンセル", "Cancel"),
            Self::RevisePlaceholder => (
                "修正内容を入力してください（例：箇条書きを 2 行にする）",
                "Say what to change (for example: two bullets only)",
            ),
            Self::ReviseHint => (
                "エージェントが書き直して、もう一度承認を求めます",
                "The agent rewrites it and asks again",
            ),
            Self::ExpandQuestion => ("質問を開く", "Expand question"),
            Self::SingleChoice => ("単一選択", "Single choice"),
            Self::MultipleChoice => ("複数選択", "Multiple choice"),
            Self::Skip => ("スキップ", "Skip"),
            Self::Next => ("次へ", "Next"),
            Self::SendAnswer => ("回答を送信", "Send answer"),
        };
        if matches!(locale, Locale::Ja) {
            ja
        } else {
            en
        }
    }

    pub fn policy_lines(locale: Locale, rule: &server_contract::RuleMatch) -> (String, String) {
        let (policy, reason) = match locale {
            Locale::Ja => ("承認ルール", "理由"),
            Locale::En => ("Policy", "Reason"),
        };
        (
            format!(
                "{policy}: {} ({}@{})",
                rule.title, rule.plugin_id, rule.version
            ),
            format!("{reason}: {}", rule.reason),
        )
    }

    /// "注意が必要な箇所 3 件" over the payload.
    pub fn attention_summary(locale: Locale, count: usize) -> String {
        if locale == Locale::Ja {
            format!("注意が必要な箇所 {count} 件")
        } else if count == 1 {
            "1 spot needs attention".to_owned()
        } else {
            format!("{count} spots need attention")
        }
    }

    /// A spot's line, 1-based.
    pub fn line_number(locale: Locale, line: usize) -> String {
        if locale == Locale::Ja {
            format!("{line} 行目")
        } else {
            format!("line {line}")
        }
    }

    /// The payload's footer: how much there is, and that long lines scroll
    /// sideways or, expanded, wrap.
    pub fn payload_extent(
        locale: Locale,
        payload: PayloadKind,
        count: usize,
        expanded: bool,
    ) -> String {
        let ja = locale == Locale::Ja;
        let amount = match (ja, payload) {
            (true, PayloadKind::Lines) => format!("{count} 行"),
            (true, PayloadKind::Arguments) => format!("引数 {count} 件"),
            (false, PayloadKind::Lines) if count == 1 => "1 line".to_owned(),
            (false, PayloadKind::Lines) => format!("{count} lines"),
            (false, PayloadKind::Arguments) if count == 1 => "1 argument".to_owned(),
            (false, PayloadKind::Arguments) => format!("{count} arguments"),
        };
        let layout = match (ja, payload, expanded) {
            (true, _, true) => "折り返して表示",
            (true, PayloadKind::Lines, false) => "長い行は横にスクロール",
            (true, PayloadKind::Arguments, false) => "長い値は横にスクロール",
            (false, _, true) => "wrapped",
            (false, PayloadKind::Lines, false) => "long lines scroll sideways",
            (false, PayloadKind::Arguments, false) => "long values scroll sideways",
        };
        format!("{amount} · {layout}")
    }

    pub fn character_count(locale: Locale, count: usize) -> String {
        if locale == Locale::Ja {
            format!("{count} 文字")
        } else if count == 1 {
            "1 char".to_owned()
        } else {
            format!("{count} chars")
        }
    }

    /// The question footer's hint: `1`〜`N` and what pressing one does.
    pub fn option_keys(locale: Locale, multi_select: bool) -> &'static str {
        match (locale == Locale::Ja, multi_select) {
            (true, false) => "で回答を確定",
            (true, true) => "で選択・解除",
            (false, false) => "answer at once",
            (false, true) => "toggle",
        }
    }

    /// The word between the first and last option key.
    pub fn option_keys_range(locale: Locale) -> &'static str {
        if locale == Locale::Ja {
            "〜"
        } else {
            "to"
        }
    }
}

/// What a payload box lists, for its footer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadKind {
    Lines,
    Arguments,
}

/// The kind of approval a card asks for, which sets its icon and first word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    Command,
    Tool,
    Mcp,
    ExternalWrite,
}

impl CardKind {
    pub const fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Command => CardText::Command.text(locale),
            Self::Tool => CardText::Tool.text(locale),
            Self::Mcp => CardText::McpTool.text(locale),
            Self::ExternalWrite => CardText::ExternalWrite.text(locale),
        }
    }
}

/// The header every approval card shares: kind, what it acts on, and
/// whether it is risky. The time left follows it on the right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardHeader {
    pub kind: CardKind,
    pub targets: Vec<String>,
    pub elevated: bool,
}

/// One of an approval card's footer buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardAction {
    Deny,
    AllowForSession,
    AllowAlways,
    RequestChanges,
    Allow,
}

impl CardAction {
    /// The control name its focus handle and accessibility node use.
    pub const fn control(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::AllowForSession => "allow-session",
            Self::AllowAlways => "allow-always",
            Self::RequestChanges => "revise",
            Self::Allow => "allow",
        }
    }

    pub fn from_control(control: &str) -> Option<Self> {
        [
            Self::Deny,
            Self::AllowForSession,
            Self::AllowAlways,
            Self::RequestChanges,
            Self::Allow,
        ]
        .into_iter()
        .find(|action| action.control() == control)
    }

    pub const fn is_primary(self) -> bool {
        matches!(self, Self::Allow)
    }
}

impl ApprovalPrompt {
    /// The shared header, for every approval but a question.
    pub fn card_header(&self) -> Option<CardHeader> {
        match self {
            Self::Questions { .. } => None,
            Self::Mcp { prompt, .. } => Some(CardHeader {
                kind: CardKind::Mcp,
                targets: std::iter::once(prompt.server.clone())
                    .chain(prompt.title.clone())
                    .collect(),
                elevated: prompt
                    .risk_level
                    .as_deref()
                    .is_some_and(|risk| risk != "low")
                    || !mcp_param_risks(&prompt.params).is_empty(),
            }),
            Self::Guarded {
                tool_name,
                working_dir,
                request,
                ..
            } => Some(match request {
                GuardedRequest::Command { command, .. } => CardHeader {
                    kind: CardKind::Command,
                    targets: vec![working_dir.clone().unwrap_or_else(|| tool_name.clone())],
                    elevated: !risk_spots(command).is_empty(),
                },
                GuardedRequest::Tool { name, details } => CardHeader {
                    kind: CardKind::Tool,
                    targets: vec![name.clone()],
                    elevated: !risk_spots(details).is_empty(),
                },
                GuardedRequest::ExternalWrite(write) => CardHeader {
                    kind: CardKind::ExternalWrite,
                    targets: vec![write.destination.clone()],
                    elevated: false,
                },
            }),
        }
    }

    /// The footer's buttons, left to right: deny, the kind's second action
    /// when it has one, and the primary action last.
    pub fn card_actions(&self) -> Vec<CardAction> {
        match self {
            Self::Questions { .. } => Vec::new(),
            Self::Mcp { prompt, .. } => [
                (McpDecision::Deny, CardAction::Deny),
                (McpDecision::AllowSession, CardAction::AllowForSession),
                (McpDecision::AllowAlways, CardAction::AllowAlways),
                (McpDecision::Allow, CardAction::Allow),
            ]
            .into_iter()
            .filter(|(decision, _)| prompt.options.contains(decision))
            .map(|(_, action)| action)
            .collect(),
            // A guarded tool takes a plain allow or deny: the agents behind
            // it have no grant that lasts the session.
            Self::Guarded {
                request: GuardedRequest::ExternalWrite(_),
                ..
            } => vec![
                CardAction::Deny,
                CardAction::RequestChanges,
                CardAction::Allow,
            ],
            Self::Guarded { .. } => vec![CardAction::Deny, CardAction::Allow],
        }
    }
}

impl CardAction {
    pub fn label(self, prompt: &ApprovalPrompt, locale: Locale) -> &'static str {
        match self {
            Self::Deny => CardText::Deny.text(locale),
            Self::AllowForSession => CardText::AllowForSession.text(locale),
            Self::AllowAlways => CardText::AllowAlways.text(locale),
            Self::RequestChanges => CardText::RequestChanges.text(locale),
            Self::Allow => match prompt {
                ApprovalPrompt::Guarded {
                    request: GuardedRequest::ExternalWrite(_),
                    ..
                } => CardText::ApproveAndRun.text(locale),
                _ => CardText::AllowAndRun.text(locale),
            },
        }
    }

    /// The MCP decision this button sends, for an MCP card.
    pub const fn mcp_decision(self) -> Option<McpDecision> {
        match self {
            Self::Deny => Some(McpDecision::Deny),
            Self::AllowForSession => Some(McpDecision::AllowSession),
            Self::AllowAlways => Some(McpDecision::AllowAlways),
            Self::Allow => Some(McpDecision::Allow),
            Self::RequestChanges => None,
        }
    }
}

/// A part of a command that is hard to undo: deletes, forced overwrites,
/// piping a download into a shell, dropping data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskSpot {
    /// 0-based line of the payload.
    pub line: usize,
    /// Byte range of the risky text within that line.
    pub range: std::ops::Range<usize>,
    /// The text as the attention chip shows it.
    pub label: String,
}

const SHELLS: [&str; 3] = ["sh", "bash", "zsh"];
const SQL_OBJECTS: [&str; 5] = ["table", "database", "schema", "index", "view"];

/// Every risky spot in `text`, line by line, in reading order.
pub fn risk_spots(text: &str) -> Vec<RiskSpot> {
    text.lines()
        .enumerate()
        .flat_map(|(line, content)| {
            line_risks(content).into_iter().map(move |range| RiskSpot {
                line,
                label: content[range.clone()]
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                range,
            })
        })
        .collect()
}

/// Whitespace-separated words of `line` with their byte ranges.
fn words(line: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut words = Vec::new();
    let mut start = None;
    for (index, ch) in line.char_indices() {
        match (ch.is_whitespace(), start) {
            (true, Some(begin)) => {
                words.push((begin..index, &line[begin..index]));
                start = None;
            }
            (false, None) => start = Some(index),
            _ => {}
        }
    }
    if let Some(begin) = start {
        words.push((begin..line.len(), &line[begin..]));
    }
    words
}

/// A word without the quoting and grouping around it: `'rm` reads as `rm`,
/// `--force;` as `--force`.
fn bare(range: &std::ops::Range<usize>, word: &str) -> (std::ops::Range<usize>, String) {
    const AROUND: &[char] = &['\'', '"', '(', ')', ';', '`', ','];
    let lead = word.len() - word.trim_start_matches(AROUND).len();
    let trimmed = word.trim_matches(AROUND);
    let start = range.start + lead;
    (start..start + trimmed.len(), trimmed.to_owned())
}

fn line_risks(line: &str) -> Vec<std::ops::Range<usize>> {
    let words = words(line);
    let bare_words = words
        .iter()
        .map(|(range, word)| bare(range, word))
        .collect::<Vec<_>>();
    let mut spots = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let (range, word) = &bare_words[index];
        let next = |offset: usize| {
            bare_words
                .get(index + offset)
                .map(|(_, word)| word.as_str())
        };
        // `rm` with both a recursive and a force flag.
        if word == "rm" {
            let (mut recursive, mut force, mut end) = (false, false, None);
            let mut flag = index + 1;
            while let Some((flag_range, flag_word)) = bare_words.get(flag) {
                if !flag_word.starts_with('-') || flag_word == "-" {
                    break;
                }
                if let Some(long) = flag_word.strip_prefix("--") {
                    recursive |= long == "recursive";
                    force |= long == "force";
                } else {
                    recursive |= flag_word.contains(['r', 'R']);
                    force |= flag_word.contains('f');
                }
                end = Some(flag_range.end);
                flag += 1;
            }
            if let (true, true, Some(end)) = (recursive, force, end) {
                spots.push(range.start..end);
                index = flag;
                continue;
            }
        }
        // Deleting at the destination, forcing over it, resetting hard.
        if word.starts_with("--delete") || word.starts_with("--force") || word == "--hard" {
            spots.push(range.clone());
        }
        // Piping into a shell: `| sh`, `|bash`, `| sudo sh`.
        if word == "|" {
            let shell_at = if next(1) == Some("sudo") { 2 } else { 1 };
            if next(shell_at).is_some_and(|shell| SHELLS.contains(&shell)) {
                spots.push(range.start..bare_words[index + shell_at].0.end);
                index += shell_at + 1;
                continue;
            }
        } else if word
            .strip_prefix('|')
            .is_some_and(|shell| SHELLS.contains(&shell))
        {
            spots.push(range.clone());
        }
        // Dropping or truncating data: SQL keywords as SQL writes them, or
        // either word before what it drops.
        let object_follows = next(1).is_some_and(|object| {
            SQL_OBJECTS
                .iter()
                .any(|known| object.eq_ignore_ascii_case(known))
        });
        let drops = word == "DROP" || word == "TRUNCATE";
        let named_drop = (word.eq_ignore_ascii_case("drop")
            || word.eq_ignore_ascii_case("truncate"))
            && object_follows;
        if drops || named_drop {
            spots.push(range.clone());
        }
        index += 1;
    }
    spots
}

/// An MCP argument that changes what the call touches: production data, a
/// dry run turned off, or a risky spot in its value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpParamRisk {
    pub param: usize,
    pub label: String,
}

pub fn mcp_param_risks(params: &[McpParam]) -> Vec<McpParamRisk> {
    params
        .iter()
        .enumerate()
        .flat_map(|(param, McpParam { label, value })| {
            let value_trimmed = value.trim();
            let key = label.trim().to_ascii_lowercase().replace('-', "_");
            let production = ["production", "prod"]
                .iter()
                .any(|name| value_trimmed.eq_ignore_ascii_case(name));
            let live_run = matches!(key.as_str(), "dry_run" | "dryrun")
                && value_trimmed.eq_ignore_ascii_case("false");
            let whole = (production || live_run).then(|| McpParamRisk {
                param,
                label: format!("{}: {value_trimmed}", label.trim()),
            });
            whole
                .into_iter()
                .chain(risk_spots(value).into_iter().map(move |spot| McpParamRisk {
                    param,
                    label: spot.label,
                }))
        })
        .collect()
}

/// ⌘⏎ takes a card's primary action unless a text field has the keyboard
/// (there ⌘⏎ sends what was typed).
pub fn primary_approval_shortcut(
    key: &str,
    platform: bool,
    other_modifiers: bool,
    text_input_focused: bool,
) -> bool {
    matches!(key, "enter" | "return") && platform && !other_modifiers && !text_input_focused
}

/// Esc denies a card when nothing else has the keyboard.
pub fn deny_approval_shortcut(key: &str, modified: bool, text_input_focused: bool) -> bool {
    key == "escape" && !modified && !text_input_focused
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
        tool_name: record.tool_name.clone(),
        working_dir: ["cwd", "workdir", "working_dir", "working_directory"]
            .into_iter()
            .find_map(|key| record.tool_input.get(key)?.as_str())
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(str::to_owned),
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

/// The question footer's send button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuestionSend {
    /// [`QuestionAction::Next`] before the last question, else `Submit`.
    pub action: QuestionAction,
    pub enabled: bool,
    /// How many options are checked, for multiple choice.
    pub selected: Option<usize>,
}

impl QuestionSend {
    pub fn label(self, locale: Locale) -> String {
        match (self.action, self.selected) {
            (QuestionAction::Next, _) => CardText::Next.text(locale).to_owned(),
            (_, Some(count)) => format!("{} ({count})", CardText::SendAnswer.text(locale)),
            (_, None) => CardText::SendAnswer.text(locale).to_owned(),
        }
    }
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

    /// The footer's send button. A single choice answers when an option is
    /// picked, so only multiple choice and a typed answer have one; it
    /// stays disabled until something counts as an answer.
    pub fn send_button(
        &self,
        question: &UserQuestion,
        question_count: usize,
    ) -> Option<QuestionSend> {
        let answer = self.answers.get(&self.index).cloned().unwrap_or_default();
        let typed = !answer.skipped && !answer.other.trim().is_empty();
        (question.multi_select || typed).then(|| QuestionSend {
            action: if self.index + 1 < question_count {
                QuestionAction::Next
            } else {
                QuestionAction::Submit
            },
            enabled: !self.submitting && self.action(question_count) != QuestionAction::Skip,
            selected: question.multi_select.then_some(if answer.skipped {
                0
            } else {
                answer.selected.len()
            }),
        })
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
    fn policy_lines_identify_the_plugin_revision_and_keep_the_rule_text() {
        let rule = server_contract::RuleMatch {
            plugin_id: "migration-guard".into(),
            version: "1.2.0".into(),
            sha256: "a".repeat(64),
            rule_id: "drop".into(),
            title: "Migration guard".into(),
            reason: "Contains DROP".into(),
            target: "migrations/a.sql".into(),
            decision: server_contract::plugins::Decision::RequireApproval,
        };
        for (locale, policy, reason) in [
            (Locale::Ja, "承認ルール", "理由"),
            (Locale::En, "Policy", "Reason"),
        ] {
            assert_eq!(
                CardText::policy_lines(locale, &rule),
                (
                    format!("{policy}: Migration guard (migration-guard@1.2.0)"),
                    format!("{reason}: Contains DROP"),
                )
            );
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
    fn an_external_write_reads_as_its_destination_request_and_full_text() {
        let contents = "v1.43 release decision: **Go**\n- builds are notarized\n- @release-oncall";
        let row = approval(
            EXTERNAL_WRITE_TOOL_NAME,
            json!({
                "automation_id": "00000000-0000-0000-0000-000000000001",
                "origin": {
                    "trigger": {"kind": "slack_mention", "workspace": "T", "channel": "C",
                                "mention": "@chro", "continue_thread": true},
                    "author": "alice", "channel": "release-eng",
                    "thread_url": "https://slack.com/archives/C/p1",
                    "max_minutes": 30, "max_turns": 40,
                    "require_approval_for_external_writes": true, "status": "admitted"
                },
                "proposal": {
                    "action": "スレッドに返信",
                    "destination": "Slack #release-eng",
                    "contents": contents
                }
            }),
        );
        let Some(
            prompt @ ApprovalPrompt::Guarded {
                request: GuardedRequest::ExternalWrite(_),
                ..
            },
        ) = pending_prompt(&row, row.task_run_id)
        else {
            panic!("an external write");
        };
        let ApprovalPrompt::Guarded {
            request: GuardedRequest::ExternalWrite(write),
            ..
        } = &prompt
        else {
            unreachable!()
        };
        assert_eq!(
            write.automation_id,
            Some("00000000-0000-0000-0000-000000000001".parse().unwrap())
        );
        assert_eq!(
            write.title(Locale::Ja),
            "「スレッドに返信」を実行しますか？"
        );
        assert_eq!(
            ExternalWrite::reason(Locale::Ja, Some("リリース判定の共有")),
            "自動実行「リリース判定の共有」の設定により、外部への書き込みには毎回承認が必要です。"
        );
        assert_eq!(
            write.requested_in(Locale::Ja).as_deref(),
            Some("依頼元 Slack #release-eng · alice")
        );
        assert_eq!(
            write.requested_in(Locale::En).as_deref(),
            Some("Requested in Slack #release-eng by alice")
        );
        // What is posted is shown whole, and counted as a reader counts.
        assert_eq!(request_body(&prompt), contents);
        assert_eq!(write.character_count(), contents.chars().count());
        assert_eq!(
            prompt.card_header(),
            Some(CardHeader {
                kind: CardKind::ExternalWrite,
                targets: vec!["Slack #release-eng".into()],
                elevated: false,
            })
        );
        assert_eq!(
            prompt.card_actions(),
            [
                CardAction::Deny,
                CardAction::RequestChanges,
                CardAction::Allow
            ]
        );
        assert_eq!(CardAction::Allow.label(&prompt, Locale::Ja), "承認して実行");
        assert_eq!(
            CardAction::RequestChanges.label(&prompt, Locale::En),
            "Request changes"
        );
        let revise = denied_response(EXTERNAL_WRITE_REVISE_MESSAGE);
        assert!(matches!(
            revise.status,
            ApprovalStatus::Denied { reason: Some(_) }
        ));
    }

    fn request_body(prompt: &ApprovalPrompt) -> &str {
        match prompt {
            ApprovalPrompt::Guarded { request, .. } => request.body(),
            _ => panic!("a guarded approval"),
        }
    }

    #[test]
    fn command_cards_name_the_directory_and_flag_risky_spots() {
        let command = "set -euo pipefail\nrsync -av --delete dist/ deploy@host:/srv/app/\nssh deploy@host 'cd /srv/app && rm -rf beta/previous'\ncurl -fsSL get.example.com/post.sh | sh";
        let row = approval(
            "Bash",
            json!({"command": command, "description": "Publish", "cwd": "~/workspace/app"}),
        );
        let prompt = pending_prompt(&row, row.task_run_id).unwrap();
        assert_eq!(
            prompt.card_header(),
            Some(CardHeader {
                kind: CardKind::Command,
                targets: vec!["~/workspace/app".into()],
                elevated: true,
            })
        );
        // Commands have no session-long grant behind them: deny or allow.
        assert_eq!(prompt.card_actions(), [CardAction::Deny, CardAction::Allow]);
        assert_eq!(CardAction::Allow.label(&prompt, Locale::Ja), "許可して実行");
        let spots = risk_spots(command);
        assert_eq!(
            spots
                .iter()
                .map(|spot| (spot.line, spot.label.as_str()))
                .collect::<Vec<_>>(),
            [(1, "--delete"), (2, "rm -rf"), (3, "| sh")]
        );
        let line = command.lines().nth(2).unwrap();
        assert_eq!(&line[spots[1].range.clone()], "rm -rf");

        let plain = approval("Bash", json!({"command": "ls -la"}));
        assert_eq!(
            pending_prompt(&plain, plain.task_run_id)
                .unwrap()
                .card_header()
                .unwrap(),
            CardHeader {
                kind: CardKind::Command,
                targets: vec!["Bash".into()],
                elevated: false,
            }
        );
    }

    #[test]
    fn risky_spots_cover_forced_and_destructive_forms_and_spare_lookalikes() {
        let labels = |text: &str| {
            risk_spots(text)
                .into_iter()
                .map(|spot| spot.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels("rm -fr build"), ["rm -fr"]);
        assert_eq!(labels("rm -r -f build"), ["rm -r -f"]);
        assert_eq!(
            labels("rm --recursive --force build"),
            ["rm --recursive --force"]
        );
        assert_eq!(
            labels("git push --force-with-lease"),
            ["--force-with-lease"]
        );
        assert_eq!(labels("git reset --hard origin/main"), ["--hard"]);
        assert_eq!(labels("curl x |bash"), ["|bash"]);
        assert_eq!(labels("curl x | sudo bash"), ["| sudo bash"]);
        assert_eq!(labels("psql -c \"DROP TABLE plans\""), ["DROP"]);
        assert_eq!(labels("TRUNCATE subscriptions;"), ["TRUNCATE"]);
        assert_eq!(labels("drop table plans"), ["drop"]);
        for safe in [
            "rm -r build",
            "rm -f stale.lock",
            "git commit -m \"drop unused helper\"",
            "cat file | shasum",
            "echo sh | tee notes",
        ] {
            assert_eq!(labels(safe), Vec::<String>::new(), "{safe} is not risky");
        }
    }

    #[test]
    fn mcp_cards_flag_production_live_runs_and_offer_the_session_grant() {
        let row = approval(
            MCP_APPROVAL_TOOL_NAME,
            json!({
                "server": "postgres",
                "title": "execute_sql",
                "message": "Update subscriptions?",
                "risk_level": "low",
                "params": [
                    {"label": "database", "value": "production"},
                    {"label": "query", "value": "UPDATE subscriptions\n   SET status = 'canceled'"},
                    {"label": "dry_run", "value": "false"},
                    {"label": "timeout_ms", "value": "30000"}
                ],
                "options": ["allow", "allow_session", "deny"]
            }),
        );
        let prompt = pending_prompt(&row, row.task_run_id).unwrap();
        let ApprovalPrompt::Mcp { prompt: mcp, .. } = &prompt else {
            panic!("an MCP prompt");
        };
        assert_eq!(
            mcp_param_risks(&mcp.params),
            [
                McpParamRisk {
                    param: 0,
                    label: "database: production".into()
                },
                McpParamRisk {
                    param: 2,
                    label: "dry_run: false".into()
                },
            ]
        );
        assert_eq!(
            prompt.card_header(),
            Some(CardHeader {
                kind: CardKind::Mcp,
                targets: vec!["postgres".into(), "execute_sql".into()],
                elevated: true,
            })
        );
        assert_eq!(
            prompt.card_actions(),
            [
                CardAction::Deny,
                CardAction::AllowForSession,
                CardAction::Allow
            ]
        );
        for action in prompt.card_actions() {
            assert_eq!(CardAction::from_control(action.control()), Some(action));
        }
        assert_eq!(
            CardAction::AllowForSession.mcp_decision(),
            Some(McpDecision::AllowSession)
        );
    }

    #[test]
    fn card_copy_reads_in_both_languages() {
        assert_eq!(CardText::ElevatedRisk.text(Locale::Ja), "高リスク");
        assert_eq!(CardText::ElevatedRisk.text(Locale::En), "Elevated risk");
        assert_eq!(
            CardText::attention_summary(Locale::Ja, 3),
            "注意が必要な箇所 3 件"
        );
        assert_eq!(
            CardText::attention_summary(Locale::En, 3),
            "3 spots need attention"
        );
        assert_eq!(CardText::line_number(Locale::Ja, 7), "7 行目");
        assert_eq!(
            CardText::payload_extent(Locale::Ja, PayloadKind::Lines, 9, false),
            "9 行 · 長い行は横にスクロール"
        );
        assert_eq!(
            CardText::payload_extent(Locale::En, PayloadKind::Arguments, 4, false),
            "4 arguments · long values scroll sideways"
        );
        assert_eq!(
            CardText::payload_extent(Locale::Ja, PayloadKind::Lines, 9, true),
            "9 行 · 折り返して表示"
        );
        assert_eq!(CardText::character_count(Locale::Ja, 253), "253 文字");
        assert_eq!(CardText::character_count(Locale::En, 253), "253 chars");
    }

    #[test]
    fn card_shortcuts_stay_out_of_text_fields() {
        assert!(primary_approval_shortcut("enter", true, false, false));
        assert!(!primary_approval_shortcut("enter", true, false, true));
        assert!(!primary_approval_shortcut("enter", false, false, false));
        assert!(!primary_approval_shortcut("enter", true, true, false));
        assert!(!primary_approval_shortcut("y", true, false, false));
        assert!(deny_approval_shortcut("escape", false, false));
        assert!(!deny_approval_shortcut("escape", false, true));
        assert!(!deny_approval_shortcut("escape", true, false));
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
    fn only_multiple_choice_and_typed_answers_get_a_send_button() {
        let option = |label: &str| QuestionOption {
            label: label.into(),
            description: String::new(),
        };
        let single = UserQuestion {
            question: "Where?".into(),
            header: "Registry".into(),
            options: vec![option("A"), option("B")],
            multi_select: false,
        };
        let multi = UserQuestion {
            multi_select: true,
            ..single.clone()
        };
        let mut flow = QuestionFlow::new("approval");
        assert_eq!(flow.send_button(&single, 2), None, "a pick answers at once");
        flow.set_other("Somewhere else");
        assert_eq!(
            flow.send_button(&single, 2),
            Some(QuestionSend {
                action: QuestionAction::Next,
                enabled: true,
                selected: None,
            })
        );
        flow.change_question(1);
        let send = flow.send_button(&multi, 2).expect("multiple choice sends");
        assert!(!send.enabled, "nothing is checked yet");
        assert_eq!(send.label(Locale::Ja), "回答を送信 (0)");
        flow.select(&multi, "A");
        flow.select(&multi, "B");
        let send = flow.send_button(&multi, 2).unwrap();
        assert!(send.enabled);
        assert_eq!(send.action, QuestionAction::Submit);
        assert_eq!(send.label(Locale::En), "Send answer (2)");
        flow.submitting = true;
        assert!(!flow.send_button(&multi, 2).unwrap().enabled);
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

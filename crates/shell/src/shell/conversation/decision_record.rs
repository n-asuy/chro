//! Decisions kept in the transcript: answered questions and resolved
//! approvals, each a one-line record that opens onto what was decided.
//!
//! A question is its own transcript entry, so its record is read from the
//! entry's arguments and result. An approval lives on the run's approvals
//! collection instead; [`pair_decisions`] assigns each resolved one to the
//! tool call it held, so the record replaces that call's activity row.

use super::*;
use crate::approval_ui::{
    ExternalWrite, UserQuestion, EXTERNAL_WRITE_TOOL_NAME, MCP_APPROVAL_TOOL_NAME,
};
use backend_protocol::{ApprovalRecord, ApprovalStatus};
use chrono::{DateTime, Utc};

/// The question tool, whose answers the transcript entry itself carries.
const QUESTION_TOOL_NAME: &str = "AskUserQuestion";
/// Width of a record detail's label column.
const DETAIL_LABEL_WIDTH: f32 = 76.0;
/// Longest a denial note is quoted on the record's own line.
const NOTE_LINE_LIMIT: usize = 60;
/// Longest a written payload is quoted in a record's detail.
const DETAIL_TEXT_LIMIT: usize = 600;

/// How a question or an approval ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DecisionOutcome {
    Approved,
    Denied,
    Answered,
    Skipped,
    TimedOut,
    Interrupted,
    Failed,
}

impl DecisionOutcome {
    fn accepted(self) -> bool {
        matches!(self, Self::Approved | Self::Answered)
    }

    pub(super) fn verb(self, locale: Locale) -> &'static str {
        let ja = locale == Locale::Ja;
        match self {
            Self::Approved if ja => "承認・実行済み",
            Self::Approved => "Approved and ran",
            Self::Denied if ja => "却下",
            Self::Denied => "Denied",
            Self::Answered if ja => "回答済み",
            Self::Answered => "Answered",
            Self::Skipped if ja => "スキップ",
            Self::Skipped => "Skipped",
            Self::TimedOut if ja => "時間切れ",
            Self::TimedOut => "Timed out",
            Self::Interrupted if ja => "中断",
            Self::Interrupted => "Interrupted",
            Self::Failed if ja => "失敗",
            Self::Failed => "Failed",
        }
    }
}

/// One labelled line of a record's detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DecisionDetail {
    pub(super) label: String,
    pub(super) value: String,
    /// Shown in the code face: commands, arguments, destinations.
    pub(super) code: bool,
}

impl DecisionDetail {
    fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            code: false,
        }
    }

    fn code(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            code: true,
            ..Self::text(label, value)
        }
    }
}

/// A decided question or approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DecisionRecord {
    pub(super) outcome: DecisionOutcome,
    /// What was decided on, on one line.
    pub(super) subject: String,
    /// The instruction a denial came with.
    pub(super) note: Option<String>,
    /// When the agent asked. The approvals collection keeps no answer time.
    pub(super) requested_at: Option<DateTime<Utc>>,
    pub(super) details: Vec<DecisionDetail>,
}

fn clipped(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut cut = text.chars().take(limit).collect::<String>();
    cut.push('…');
    cut
}

fn first_line(text: &str) -> String {
    let mut lines = text.trim().lines();
    let first = lines.next().unwrap_or_default().trim().to_owned();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

fn input_text(input: &serde_json::Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The record of a question that is no longer waiting, or `None` while it is.
pub(super) fn question_decision(
    locale: Locale,
    arguments: Option<&serde_json::Value>,
    result: Option<&backend_protocol::ToolResult>,
    status: &backend_protocol::NormalizedToolStatus,
) -> Option<DecisionRecord> {
    if matches!(
        status,
        backend_protocol::NormalizedToolStatus::PendingApproval { .. }
    ) {
        return None;
    }
    let ja = locale == Locale::Ja;
    let questions = arguments
        .and_then(|arguments| arguments.get("questions"))
        .cloned()
        .and_then(|questions| serde_json::from_value::<Vec<UserQuestion>>(questions).ok())
        .unwrap_or_default();
    let label_of = |question: &UserQuestion| {
        if question.header.trim().is_empty() {
            question.question.clone()
        } else {
            question.header.clone()
        }
    };
    match question_tool_presentation(locale, arguments, result, status, false, false) {
        QuestionToolPresentation::Asking => None,
        QuestionToolPresentation::Answers(answers) => {
            let details = answers
                .iter()
                .map(|(asked, answer)| {
                    let label = questions
                        .iter()
                        .find(|question| question.question == *asked)
                        .map(label_of)
                        .unwrap_or_else(|| asked.clone());
                    DecisionDetail::text(label, answer.clone())
                })
                .collect::<Vec<_>>();
            let first = details.first()?;
            let mut subject = format!("{}: {}", first.label, first_line(&first.value));
            if details.len() > 1 {
                subject.push_str(&if ja {
                    format!(" ({} 問)", details.len())
                } else {
                    format!(" ({} questions)", details.len())
                });
            }
            Some(DecisionRecord {
                outcome: DecisionOutcome::Answered,
                subject,
                note: None,
                requested_at: None,
                details,
            })
        }
        QuestionToolPresentation::Status { label, status } => {
            let status = status?;
            let outcome = if status == locale.text(M::ApprovalSkipped) {
                DecisionOutcome::Skipped
            } else if status == locale.text(M::ApprovalTimedOut) {
                DecisionOutcome::TimedOut
            } else if status == locale.text(M::ApprovalInterrupted) {
                DecisionOutcome::Interrupted
            } else {
                DecisionOutcome::Failed
            };
            let mut details = questions
                .iter()
                .map(|question| DecisionDetail::text(label_of(question), question.question.clone()))
                .collect::<Vec<_>>();
            let note = (outcome == DecisionOutcome::Failed).then_some(status);
            if let Some(note) = &note {
                details.push(DecisionDetail::text(
                    if ja { "エラー" } else { "Error" },
                    note,
                ));
            }
            Some(DecisionRecord {
                outcome,
                subject: label,
                note,
                requested_at: None,
                details,
            })
        }
    }
}

/// The record of a resolved approval, or `None` while it still waits.
pub(super) fn approval_decision(locale: Locale, record: &ApprovalRecord) -> Option<DecisionRecord> {
    let ja = locale == Locale::Ja;
    let (outcome, note) = match &record.status {
        ApprovalStatus::Pending => return None,
        ApprovalStatus::Approved => (DecisionOutcome::Approved, None),
        ApprovalStatus::Denied { reason } => (
            DecisionOutcome::Denied,
            reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
                .map(str::to_owned),
        ),
        ApprovalStatus::TimedOut => (DecisionOutcome::TimedOut, None),
    };
    let input = &record.tool_input;
    let label = |ja_label: &'static str, en_label: &'static str| {
        if ja {
            ja_label
        } else {
            en_label
        }
    };
    let mut details = Vec::new();
    let (kind, subject) = if record.tool_name == MCP_APPROVAL_TOOL_NAME {
        let server = input_text(input, "server").unwrap_or_default();
        let message = input_text(input, "message");
        let subject = input_text(input, "title")
            .or_else(|| message.as_deref().map(first_line))
            .unwrap_or_else(|| server.clone());
        if let Some(message) = &message {
            details.push(DecisionDetail::text(label("内容", "Content"), message));
        }
        for param in input
            .get("params")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            if let (Some(name), Some(value)) =
                (input_text(param, "label"), input_text(param, "value"))
            {
                details.push(DecisionDetail::code(name, value));
            }
        }
        if let Some(risk) = input_text(input, "risk_level") {
            details.push(DecisionDetail::text(label("リスク", "Risk"), risk));
        }
        (
            format!("{} · {server}", label("MCP ツール", "MCP tool")),
            subject,
        )
    } else if let Some(write) = (record.tool_name == EXTERNAL_WRITE_TOOL_NAME)
        .then(|| ExternalWrite::from_tool_input(input))
        .flatten()
    {
        details.push(DecisionDetail::code(
            label("宛先", "Target"),
            &write.destination,
        ));
        details.push(DecisionDetail::text(
            label("内容", "Content"),
            clipped(&write.contents, DETAIL_TEXT_LIMIT),
        ));
        (
            label("外部への書き込み", "External write").to_owned(),
            format!("{} · {}", write.action, write.destination),
        )
    } else if let Some(command) = input_text(input, "command") {
        details.push(DecisionDetail::code(label("コマンド", "Command"), &command));
        if let Some(reason) = input_text(input, "description") {
            details.push(DecisionDetail::text(label("理由", "Reason"), reason));
        }
        (
            format!("{} · {}", label("コマンド", "Command"), record.tool_name),
            first_line(&command),
        )
    } else {
        let (kind, name) = match mcp_parts(&record.tool_name) {
            Some((server, tool)) => (label("MCP ツール", "MCP tool"), format!("{server}.{tool}")),
            None => (label("ツール", "Tool"), record.tool_name.clone()),
        };
        if input.as_object().is_some_and(|input| !input.is_empty()) {
            details.push(DecisionDetail::code(
                label("引数", "Arguments"),
                clipped(&input.to_string(), DETAIL_TEXT_LIMIT),
            ));
        }
        (format!("{kind} · {name}"), name)
    };
    details.insert(0, DecisionDetail::text(label("種類", "Type"), kind));
    if let Some(note) = &note {
        details.push(DecisionDetail::text(label("指示", "Note"), note));
    }
    details.push(DecisionDetail::text(
        label("依頼日時", "Requested"),
        record
            .created_at
            .with_timezone(&chrono::Local)
            .format("%m/%d %H:%M")
            .to_string(),
    ));
    Some(DecisionRecord {
        outcome,
        subject,
        note,
        requested_at: Some(record.created_at),
        details,
    })
}

/// The server of a Codex MCP call, named `mcp:<server>:<tool>`.
fn codex_mcp_server(tool_name: &str) -> Option<&str> {
    tool_name.strip_prefix("mcp:")?.split(':').next()
}

/// Hooks keep `mcp__server__tool` while the transcript uses `mcp:server:tool`.
fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = if let Some(rest) = name.strip_prefix("mcp__") {
        rest.split_once("__")?
    } else {
        name.strip_prefix("mcp:")?.split_once(':')?
    };
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

/// Whether `record` asked about this exact tool call.
fn approval_matches(
    record: &ApprovalRecord,
    tool_name: &str,
    action: &backend_protocol::ActionType,
) -> bool {
    use backend_protocol::ActionType;
    let input = &record.tool_input;
    let same_tool = record.tool_name == tool_name;
    match action {
        ActionType::CommandRun { command, .. } => {
            input_text(input, "command").as_deref() == Some(command.trim())
        }
        ActionType::Tool {
            tool_name: action_name,
            arguments,
            ..
        } => {
            if record.tool_name == MCP_APPROVAL_TOOL_NAME {
                return codex_mcp_server(tool_name)
                    .is_some_and(|server| input_text(input, "server").as_deref() == Some(server));
            }
            let same_mcp = mcp_parts(&record.tool_name).is_some_and(|requested| {
                [tool_name, action_name.as_str()]
                    .iter()
                    .any(|name| mcp_parts(name) == Some(requested))
            });
            (same_tool || record.tool_name == *action_name || same_mcp)
                && arguments
                    .as_ref()
                    .is_some_and(|arguments| arguments == input)
        }
        ActionType::FileEdit { path, .. } | ActionType::FileRead { path } => {
            same_tool
                && ["file_path", "path", "notebook_path"]
                    .iter()
                    .any(|key| input_text(input, key).as_deref() == Some(path.as_str()))
        }
        ActionType::WebFetch { url } => {
            same_tool && input_text(input, "url").as_deref() == Some(url.as_str())
        }
        ActionType::Search { query } => {
            same_tool
                && ["pattern", "query"]
                    .iter()
                    .any(|key| input_text(input, key).as_deref() == Some(query.as_str()))
        }
        _ => false,
    }
}

fn entry_time(entry: &backend_protocol::DisplayEntry) -> Option<DateTime<Utc>> {
    let timestamp = entry.normalized()?.timestamp.as_deref()?;
    DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

/// Assigns every resolved approval to the tool call it held, keyed by entry.
///
/// An approval that names its call (a command, a tool's exact input, a file)
/// goes to the first matching call of its run that has none yet, in request
/// order. One that names no call, such as an automation's external write,
/// goes to the call that was running when it was asked: the last call of its
/// run that started before it. Questions keep their answers on their own
/// entry and are not paired.
pub(super) fn pair_decisions(
    entries: &[backend_protocol::DisplayEntry],
    records: &[ApprovalRecord],
) -> HashMap<String, Vec<usize>> {
    let mut resolved = records
        .iter()
        .enumerate()
        .filter(|(_, record)| {
            record.status != ApprovalStatus::Pending && record.tool_name != QUESTION_TOOL_NAME
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    resolved.sort_by_key(|index| records[*index].created_at);
    let tools = entries
        .iter()
        .filter_map(|entry| match &entry.normalized()?.entry_type {
            backend_protocol::NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                ..
            } if tool_name != QUESTION_TOOL_NAME => {
                Some((entry, tool_name.as_str(), action_type.as_ref()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut pairs: HashMap<String, Vec<usize>> = HashMap::new();
    let mut used = vec![false; records.len()];
    for (entry, tool_name, action) in &tools {
        let found = resolved.iter().copied().find(|index| {
            !used[*index]
                && records[*index].task_run_id == entry.run_id
                && approval_matches(&records[*index], tool_name, action)
        });
        if let Some(index) = found {
            used[index] = true;
            pairs.entry(entry.key.clone()).or_default().push(index);
        }
    }
    for index in resolved {
        if used[index] {
            continue;
        }
        let record = &records[index];
        // A named MCP request must never attach to an unrelated active call.
        if mcp_parts(&record.tool_name).is_some() {
            continue;
        }
        let running = tools
            .iter()
            .filter(|(entry, ..)| entry.run_id == record.task_run_id)
            .filter_map(|(entry, ..)| Some((entry, entry_time(entry)?)))
            .filter(|(_, started)| *started <= record.created_at)
            .max_by_key(|(_, started)| *started);
        if let Some((entry, _)) = running {
            pairs.entry(entry.key.clone()).or_default().push(index);
        }
    }
    pairs
}

/// The pairing of one task's approvals, kept until its transcript or its
/// approvals change.
pub(in crate::shell) struct DecisionPairs {
    entries: Arc<Vec<backend_protocol::DisplayEntry>>,
    approvals: u64,
    pairs: HashMap<String, Vec<usize>>,
    records: Arc<Vec<ApprovalRecord>>,
}

fn approvals_fingerprint(records: &[ApprovalRecord]) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    records.len().hash(&mut hasher);
    for record in records {
        record.id.hash(&mut hasher);
        std::mem::discriminant(&record.status).hash(&mut hasher);
        if let ApprovalStatus::Denied { reason } = &record.status {
            reason.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// `1:24`, or `1:02:03` past the hour.
fn elapsed_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// How long a question has waited. It redraws itself once a second while it
/// is on screen and stops once it is not.
#[derive(IntoElement)]
struct WaitingFor {
    approval_id: String,
    since: DateTime<Utc>,
}

struct WaitingTicker {
    _task: Task<()>,
}

impl WaitingTicker {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            _task: cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }),
        }
    }
}

impl RenderOnce for WaitingFor {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        window.use_keyed_state(
            SharedString::from(format!("question-waiting-for-{}", self.approval_id)),
            cx,
            |_, cx| WaitingTicker::new(cx),
        );
        let now = crate::shell::host::utc_now(&*ShellHost::clock(cx));
        div().flex_none().child(format!(
            "· {}",
            elapsed_label((now - self.since).num_seconds())
        ))
    }
}

/// Where a question tool entry stands.
enum QuestionState {
    /// Still waiting for the reader, on this approval.
    Waiting(String),
    /// The answer is on its way.
    Submitting,
    /// Answered, skipped or ended.
    Decided(DecisionRecord),
    /// Neither waiting nor recorded: nothing to show.
    Unknown,
}

impl ChroShell {
    /// Pairs an `AskUserQuestion` entry with its live prompt, if it has one.
    /// Claude keeps the entry at `Created` until the user answers while the
    /// live question arrives on the approvals feed.
    fn question_state(
        &self,
        tab_id: TabId,
        arguments: Option<&serde_json::Value>,
        result: Option<&backend_protocol::ToolResult>,
        status: &backend_protocol::NormalizedToolStatus,
        cx: &App,
    ) -> QuestionState {
        let live = match status {
            backend_protocol::NormalizedToolStatus::PendingApproval { approval_id, .. } => {
                Some(approval_id.clone())
            }
            backend_protocol::NormalizedToolStatus::Created
            | backend_protocol::NormalizedToolStatus::Unknown
                if result.is_none() =>
            {
                let prompts = self.approvals_for_tab(tab_id, cx);
                crate::approval_ui::matching_question_approval_id(arguments, &prompts)
            }
            _ => None,
        };
        if let Some(approval_id) = live {
            return if self.session_ui.approval_submitting.contains(&approval_id)
                || self.session_ui.approval_completed.contains(&approval_id)
            {
                QuestionState::Submitting
            } else {
                QuestionState::Waiting(approval_id)
            };
        }
        match question_decision(self.locale(), arguments, result, status) {
            Some(record) => QuestionState::Decided(record),
            None => QuestionState::Unknown,
        }
    }

    /// The resolved approvals that held the tool call `display`.
    pub(super) fn entry_decisions(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        cx: &App,
    ) -> Vec<DecisionRecord> {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return Vec::new();
        };
        let sessions = self.sessions.read(cx);
        let Some(records) = sessions
            .approvals()
            .get(&task_id)
            .filter(|records| !records.is_empty())
        else {
            return Vec::new();
        };
        let entries = self.conversation_model.read(cx).snapshot(Some(task_id));
        let approvals = approvals_fingerprint(records);
        let mut cache = self.conversation_views.decision_pairs.borrow_mut();
        let fresh = cache.get(&task_id).is_some_and(|pairs| {
            Arc::ptr_eq(&pairs.entries, &entries) && pairs.approvals == approvals
        });
        if !fresh {
            cache.insert(
                task_id,
                DecisionPairs {
                    pairs: pair_decisions(&entries, records),
                    entries,
                    approvals,
                    records: Arc::new(records.clone()),
                },
            );
        }
        let pairs = &cache[&task_id];
        pairs
            .pairs
            .get(&display.key)
            .into_iter()
            .flatten()
            .filter_map(|index| approval_decision(self.locale(), &pairs.records[*index]))
            .collect()
    }

    /// Whether a work section folded under its heading still shows `display`
    /// as a decision record.
    fn entry_is_decided(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        cx: &App,
    ) -> bool {
        let Some(backend_protocol::NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        }) = display.normalized().map(|entry| &entry.entry_type)
        else {
            return false;
        };
        if tool_name == QUESTION_TOOL_NAME {
            if let backend_protocol::ActionType::Tool {
                arguments, result, ..
            } = action_type.as_ref()
            {
                return matches!(
                    self.question_state(
                        tab_id,
                        arguments.as_ref(),
                        result.as_ref(),
                        &tool_status_in_turn(status, false),
                        cx
                    ),
                    QuestionState::Decided(_)
                );
            }
        }
        !self.entry_decisions(tab_id, display, cx).is_empty()
    }

    /// The decision records of a folded work section, kept under its heading
    /// so what was allowed, denied or answered stays in sight.
    pub(super) fn folded_decision_rows(
        &self,
        tab_id: TabId,
        entries: &[backend_protocol::DisplayEntry],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let decided = entries
            .iter()
            .filter(|entry| self.entry_is_decided(tab_id, entry, cx))
            .collect::<Vec<_>>();
        decided
            .into_iter()
            .map(|entry| self.rich_working_entry(tab_id, entry, false, cx))
            .collect()
    }

    /// The labelled lines a record opens onto.
    fn decision_details(&self, details: &[DecisionDetail]) -> AnyElement {
        div()
            .ml(px(8.0))
            .mb(px(6.0))
            .flex()
            .child(div().flex_none().w(px(2.0)).bg(p::card_border()))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .pl(px(16.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .text_size(px(self.conversation_size(12.5)))
                    .line_height(px(self.conversation_size(19.0)))
                    .children(details.iter().map(|detail| {
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(DETAIL_LABEL_WIDTH))
                                    .text_color(p::quiet_text())
                                    .child(detail.label.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(p::text())
                                    .whitespace_normal()
                                    .when(detail.code, |value| {
                                        value
                                            .font_family(p::MONO_FONT)
                                            .text_size(px(self.conversation_size(11.5)))
                                    })
                                    .child(detail.value.clone()),
                            )
                    })),
            )
            .into_any_element()
    }

    /// A decision on one line, as dense as the work heading above it: the
    /// outcome's mark and verb, what it was about, its time, and a chevron
    /// that opens the details.
    #[allow(clippy::too_many_arguments)]
    fn decision_row(
        &self,
        key: &str,
        outcome: DecisionOutcome,
        subject: AnyElement,
        record: &DecisionRecord,
        trailing: Option<AnyElement>,
        detail: Option<AnyElement>,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_key = key.to_owned();
        let shell = cx.weak_entity();
        let focus = self.transcript_control_focus(&format!("decision-{key}"), cx);
        let group = SharedString::from(format!("decision-{key}"));
        let time = record.requested_at.map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%H:%M")
                .to_string()
        });
        let note = record.note.as_deref().map(|note| {
            let note = clipped(&first_line(note), NOTE_LINE_LIMIT);
            if self.locale() == Locale::Ja {
                format!("（指示: {note}）")
            } else {
                format!("(note: {note})")
            }
        });
        let (mark, color) = if outcome.accepted() {
            ("check", p::added())
        } else {
            ("x", p::deleted())
        };
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("decision-{key}")))
                    .debug_selector(|| format!("decision-{key}"))
                    .group(group.clone())
                    .track_focus(&focus)
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .w_full()
                    .min_w_0()
                    .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
                    .ml(px(-4.0))
                    .px(px(4.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                    .line_height(px(self.conversation_size(ACTIVITY_ROW_LINE_HEIGHT)))
                    .text_color(p::muted())
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !transcript_control_click(event) {
                            return;
                        }
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toggle_tool_detail(&toggle_key, expanded, cx);
                        });
                    })
                    .child(div().flex_none().child(icon(mark, 14.0, color)))
                    .child(
                        div()
                            .flex_none()
                            .text_color(p::text())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(outcome.verb(self.locale())),
                    )
                    .child(div().flex_none().child("·"))
                    .child(div().min_w_0().child(subject))
                    .when_some(note, |row, note| {
                        row.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .line_clamp(1)
                                .text_ellipsis()
                                .child(note),
                        )
                    })
                    .child(div().flex_1())
                    .when_some(trailing, |row, trailing| row.child(trailing))
                    .when_some(time, |row, time| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(self.conversation_size(12.0)))
                                .text_color(p::quiet_text())
                                .child(time),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .when(!expanded, |chevron| {
                                chevron
                                    .opacity(0.6)
                                    .group_hover(group, |style| style.opacity(1.0))
                            })
                            .child(crate::icons::disclosure_chevron(
                                expanded,
                                14.0,
                                p::quiet_text(),
                                crate::motion::Motion::new(150, crate::motion::ui_standard_ease),
                            )),
                    ),
            )
            .when_some(detail.filter(|_| expanded), |row, detail| {
                row.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .pt(px(ACTIVITY_DETAIL_GAP))
                        .child(detail),
                )
            })
            .into_any_element()
    }

    /// The subject of a record that claims no text: a question's row is its
    /// own control.
    fn plain_subject(&self, subject: &str) -> AnyElement {
        div()
            .min_w_0()
            .overflow_hidden()
            .line_clamp(1)
            .text_ellipsis()
            .child(subject.to_owned())
            .into_any_element()
    }

    /// A tool call that waited on an approval, drawn as the decision's record.
    /// The call's own summary stays selectable, and its usual detail (output,
    /// arguments, result) opens under the decision's lines.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn decided_tool_entry(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        tool_name: &str,
        action: &backend_protocol::ActionType,
        status: &backend_protocol::NormalizedToolStatus,
        decisions: Vec<DecisionRecord>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let (summary, detail) = tool_action_summary(action, tool_name, locale);
        let expanded =
            self.activity_step_expanded(&display.key, tool_should_default_expand(action, status));
        let (status_label, status_color) = tool_status_presentation(status, locale);
        let trailing = show_tool_status(action, status).then(|| {
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(status_color)
                .child(status_label.to_string())
                .into_any_element()
        });
        let mut decisions = decisions.into_iter();
        let Some(first) = decisions.next() else {
            return gpui::Empty.into_any_element();
        };
        let subject = activity_step_detail(self.selectable_styled_text_beside(tab_id, &summary))
            .into_any_element();
        let body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.decision_details(&first.details))
            .when(expanded && !detail.trim().is_empty(), |body| {
                body.child(self.tool_detail_card(tab_id, display, action, &detail, cx))
            })
            .into_any_element();
        let first_row = self.decision_row(
            &display.key,
            first.outcome,
            subject,
            &first,
            trailing,
            Some(body),
            expanded,
            cx,
        );
        let more = decisions
            .enumerate()
            .map(|(index, record)| {
                let key = format!("{}:decision:{}", display.key, index + 1);
                let open = self.activity_step_expanded(&key, false);
                let details = self.decision_details(&record.details);
                self.decision_row(
                    &key,
                    record.outcome,
                    self.plain_subject(&record.subject),
                    &record,
                    None,
                    Some(details),
                    open,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        if more.is_empty() {
            return first_row;
        }
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(first_row)
            .children(more)
            .into_any_element()
    }

    /// The question's row in the transcript: waiting, with a quiet stop for
    /// the turn; sending; or the record of how it ended.
    pub(super) fn rich_question_tool_entry(
        &self,
        tab_id: TabId,
        key: &str,
        arguments: Option<&serde_json::Value>,
        result: Option<&backend_protocol::ToolResult>,
        status: &backend_protocol::NormalizedToolStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.question_state(tab_id, arguments, result, status, cx) {
            QuestionState::Waiting(approval_id) => {
                self.question_waiting_row(tab_id, &approval_id, arguments, cx)
            }
            QuestionState::Submitting => div()
                .min_w_0()
                .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
                .flex()
                .items_center()
                .gap(px(ACTIVITY_VERB_GAP))
                .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                .child(div().flex_none().child(self.shimmer_label(
                    "submitting-question",
                    self.locale().original_text(T::QuestionSubmitting),
                    Duration::from_millis(1_500),
                )))
                .into_any_element(),
            QuestionState::Decided(record) => {
                let expanded = self.activity_step_expanded(key, false);
                let details = self.decision_details(&record.details);
                self.decision_row(
                    key,
                    record.outcome,
                    self.plain_subject(&record.subject),
                    &record,
                    None,
                    Some(details),
                    expanded,
                    cx,
                )
            }
            QuestionState::Unknown => gpui::Empty.into_any_element(),
        }
    }

    /// `● 回答を待っています · 1:24  登録先 ほか 1 件   [■ 中断]`.
    fn question_waiting_row(
        &self,
        tab_id: TabId,
        approval_id: &str,
        arguments: Option<&serde_json::Value>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ja = self.locale() == Locale::Ja;
        let since = self.task_id_for_tab(tab_id).and_then(|task_id| {
            self.sessions
                .read(cx)
                .approvals()
                .get(&task_id)?
                .iter()
                .find(|record| record.id == approval_id)
                .map(|record| record.created_at)
        });
        let running = self.tab_is_sending(tab_id, cx);
        let stopping = self.tab_is_stopping(tab_id, cx);
        let stop = running.then(|| {
            let shell = cx.weak_entity();
            div()
                .id(SharedString::from(format!("question-stop-{tab_id}")))
                .debug_selector(|| format!("question-stop-{tab_id}"))
                .flex_none()
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p::card_border())
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .when(stopping, |button| button.opacity(0.6).cursor_not_allowed())
                .when(!stopping, |button| {
                    button
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                        .on_click(move |event: &ClickEvent, _window, cx| {
                            if !event.standard_click() {
                                return;
                            }
                            cx.stop_propagation();
                            let _ =
                                shell.update(cx, |shell, cx| shell.cancel_tab_prompt(tab_id, cx));
                        })
                })
                .child(if stopping {
                    crate::icons::spinner(10.0, p::muted()).into_any_element()
                } else {
                    div()
                        .size(px(8.0))
                        .rounded(px(2.0))
                        .bg(p::muted())
                        .into_any_element()
                })
                .child(if ja { "中断" } else { "Stop" })
        });
        div()
            .id(SharedString::from(format!(
                "question-waiting-{approval_id}"
            )))
            .debug_selector(|| format!("question-waiting-{approval_id}"))
            .w_full()
            .min_w_0()
            .h(px(self.conversation_size(30.0)))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
            .text_color(p::muted())
            .child(div().flex_none().size(px(7.0)).rounded_full().bg(p::blue()))
            .child(
                div()
                    .flex_none()
                    .text_color(p::text())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(if ja {
                        "回答を待っています"
                    } else {
                        "Waiting for your answer"
                    }),
            )
            .when_some(since, |row, since| {
                row.child(WaitingFor {
                    approval_id: approval_id.to_owned(),
                    since,
                })
            })
            .when_some(
                plan::question_summary(arguments, self.locale()),
                |row, summary| {
                    row.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(p::quiet_text())
                            .child(summary),
                    )
                },
            )
            .child(div().flex_1())
            .children(stop)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::{
        DisplayEntry, DisplayEntryKind, NormalizedEntry, NormalizedEntryType, NormalizedToolStatus,
        RunId, ToolResult,
    };
    use serde_json::json;

    fn run() -> RunId {
        RunId::from_uuid(Uuid::from_u128(41))
    }

    fn at(minute: u32) -> DateTime<Utc> {
        use chrono::TimeZone as _;
        Utc.with_ymd_and_hms(2026, 12, 28, 19, minute, 0).unwrap()
    }

    fn tool(
        key: &str,
        tool_name: &str,
        action: backend_protocol::ActionType,
        minute: u32,
    ) -> DisplayEntry {
        DisplayEntry {
            key: key.into(),
            run_id: run(),
            source_index: 0,
            kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                timestamp: Some(at(minute).to_rfc3339()),
                entry_type: NormalizedEntryType::ToolUse {
                    tool_name: tool_name.into(),
                    action_type: Box::new(action),
                    status: NormalizedToolStatus::Success,
                },
                content: String::new(),
                metadata: None,
            }))
            .into(),
            wire: serde_json::Value::Null.into(),
        }
    }

    fn command(text: &str) -> backend_protocol::ActionType {
        backend_protocol::ActionType::CommandRun {
            command: text.into(),
            description: None,
            result: None,
        }
    }

    fn approval(
        id: &str,
        tool_name: &str,
        input: serde_json::Value,
        status: ApprovalStatus,
        minute: u32,
    ) -> ApprovalRecord {
        ApprovalRecord {
            id: id.into(),
            task_run_id: run(),
            tool_name: tool_name.into(),
            tool_input: input,
            created_at: at(minute),
            timeout_at: at(minute + 30),
            status,
        }
    }

    #[test]
    fn identical_commands_pair_with_their_approvals_in_request_order() {
        let entries = [
            tool("a", "Bash", command("git push origin main"), 1),
            tool("b", "Bash", command("ls"), 2),
            tool("c", "Bash", command("git push origin main"), 3),
        ];
        let records = [
            approval(
                "second",
                "Bash",
                json!({"command": "git push origin main"}),
                ApprovalStatus::Denied {
                    reason: Some("Check on staging first".into()),
                },
                3,
            ),
            approval(
                "first",
                "Bash",
                json!({"command": "git push origin main"}),
                ApprovalStatus::Approved,
                1,
            ),
            approval(
                "pending",
                "Bash",
                json!({"command": "ls"}),
                ApprovalStatus::Pending,
                2,
            ),
        ];
        let pairs = pair_decisions(&entries, &records);
        assert_eq!(pairs.get("a"), Some(&vec![1]));
        assert_eq!(pairs.get("c"), Some(&vec![0]));
        assert_eq!(
            pairs.get("b"),
            None,
            "a pending approval stays on its live card"
        );
    }

    #[test]
    fn mcp_hook_decisions_require_the_same_server_tool_and_arguments() {
        let call = |key, name: &str, id| {
            tool(
                key,
                name,
                backend_protocol::ActionType::Tool {
                    tool_name: name.into(),
                    arguments: Some(json!({"id": id})),
                    result: None,
                },
                1,
            )
        };
        let entries = [
            call("other", "mcp:other:read_issue", 1),
            call("write", "mcp:tracker:write_issue", 1),
            call("second", "mcp:tracker:read_issue", 2),
            call("first", "mcp:tracker:read_issue", 1),
        ];
        let request = |key, id, status| {
            approval(
                key,
                "mcp__tracker__read_issue",
                json!({"id": id}),
                status,
                2,
            )
        };
        let records = [
            request("allow", 1, ApprovalStatus::Approved),
            request("deny", 2, ApprovalStatus::Denied { reason: None }),
            request("missing", 3, ApprovalStatus::Approved),
        ];
        let pairs = pair_decisions(&entries, &records);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs["first"], [0]);
        assert_eq!(pairs["second"], [1]);
    }

    #[test]
    fn mcp_calls_pair_by_input_and_writes_by_the_call_running_when_asked() {
        let arguments = json!({"database": "production", "dry_run": false});
        let entries = [
            tool(
                "sql",
                "mcp__postgres__execute_sql",
                backend_protocol::ActionType::Tool {
                    tool_name: "mcp__postgres__execute_sql".into(),
                    arguments: Some(arguments.clone()),
                    result: None,
                },
                1,
            ),
            tool("push", "Bash", command("scripts/publish"), 5),
            tool("later", "Bash", command("ls"), 9),
        ];
        let records = [
            approval(
                "mcp",
                "mcp__postgres__execute_sql",
                arguments,
                ApprovalStatus::Denied { reason: None },
                1,
            ),
            approval(
                "write",
                EXTERNAL_WRITE_TOOL_NAME,
                json!({"proposal": {"action": "Push", "destination": "acme/app", "contents": "3 commits"}}),
                ApprovalStatus::Approved,
                6,
            ),
        ];
        let pairs = pair_decisions(&entries, &records);
        assert_eq!(pairs.get("sql"), Some(&vec![0]));
        assert_eq!(pairs.get("push"), Some(&vec![1]));
        assert_eq!(pairs.get("later"), None);
    }

    #[test]
    fn a_denied_command_records_its_note_and_what_it_ran() {
        let record = approval(
            "deny",
            "Bash",
            json!({"command": "psql -c 'UPDATE plans'", "description": "Fix the plan rows"}),
            ApprovalStatus::Denied {
                reason: Some("Check on staging first".into()),
            },
            8,
        );
        let decision = approval_decision(Locale::Ja, &record).unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Denied);
        assert_eq!(decision.outcome.verb(Locale::Ja), "却下");
        assert_eq!(decision.subject, "psql -c 'UPDATE plans'");
        assert_eq!(decision.note.as_deref(), Some("Check on staging first"));
        let labels = decision
            .details
            .iter()
            .map(|detail| detail.label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["種類", "コマンド", "理由", "指示", "依頼日時"]);
        assert!(decision.details[1].code);
        assert_eq!(
            approval_decision(
                Locale::Ja,
                &approval("p", "Bash", json!({}), ApprovalStatus::Pending, 1)
            ),
            None
        );
    }

    #[test]
    fn an_external_write_record_names_its_action_and_destination() {
        let record = approval(
            "write",
            EXTERNAL_WRITE_TOOL_NAME,
            json!({"proposal": {"action": "Reply in thread", "destination": "#release", "contents": "Beta is a go"}}),
            ApprovalStatus::Approved,
            4,
        );
        let decision = approval_decision(Locale::En, &record).unwrap();
        assert_eq!(decision.outcome.verb(Locale::En), "Approved and ran");
        assert_eq!(decision.subject, "Reply in thread · #release");
        assert_eq!(decision.details[0].value, "External write");
    }

    #[test]
    fn an_answered_question_records_each_answer_under_its_header() {
        let arguments = json!({"questions": [
            {"question": "How far should the submission go?", "header": "Registry", "options": [], "multiSelect": false},
            {"question": "Add badges?", "header": "Follow-up", "options": [], "multiSelect": false}
        ]});
        let result = ToolResult::json(json!({"answers": {
            "How far should the submission go?": "Acme and two more",
            "Add badges?": "Yes"
        }}));
        let decision = question_decision(
            Locale::En,
            Some(&arguments),
            Some(&result),
            &NormalizedToolStatus::Success,
        )
        .unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Answered);
        assert!(
            decision.subject.ends_with("(2 questions)"),
            "{}",
            decision.subject
        );
        let mut labels = decision
            .details
            .iter()
            .map(|detail| (detail.label.as_str(), detail.value.as_str()))
            .collect::<Vec<_>>();
        labels.sort();
        assert_eq!(
            labels,
            [("Follow-up", "Yes"), ("Registry", "Acme and two more")]
        );
        assert_eq!(
            question_decision(
                Locale::En,
                Some(&arguments),
                None,
                &NormalizedToolStatus::PendingApproval {
                    approval_id: "q".into(),
                    requested_at: String::new(),
                    timeout_at: String::new(),
                },
            ),
            None,
            "a waiting question has no record yet"
        );
    }

    #[test]
    fn a_skipped_question_is_recorded_as_skipped() {
        let arguments = json!({"questions": [{"question": "Ship it?", "header": "Release", "options": [], "multiSelect": false}]});
        let decision = question_decision(
            Locale::Ja,
            Some(&arguments),
            Some(&ToolResult::markdown(
                crate::approval_ui::QUESTIONS_SKIPPED_MESSAGE,
            )),
            &NormalizedToolStatus::Success,
        )
        .unwrap();
        assert_eq!(decision.outcome, DecisionOutcome::Skipped);
        assert_eq!(decision.subject, "Release");
    }

    #[test]
    fn waiting_time_reads_minutes_and_seconds() {
        assert_eq!(elapsed_label(84), "1:24");
        assert_eq!(elapsed_label(5), "0:05");
        assert_eq!(elapsed_label(3723), "1:02:03");
        assert_eq!(elapsed_label(-3), "0:00");
    }

    fn message(key: &str, entry_type: NormalizedEntryType, content: &str) -> DisplayEntry {
        DisplayEntry {
            key: key.into(),
            run_id: run(),
            source_index: 0,
            kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                timestamp: Some(at(0).to_rfc3339()),
                entry_type,
                content: content.into(),
                metadata: None,
            }))
            .into(),
            wire: serde_json::Value::Null.into(),
        }
    }

    #[gpui::test]
    fn decided_calls_and_answers_stay_as_records_under_a_folded_turn(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        use gpui::Modifiers;

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        cx.simulate_resize(gpui::size(px(980.0), px(900.0)));
        let project = open_fixture_project(&shell, cx);
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        if let Some(feed) = shell.feed.take() {
                            shell.apply_ui_feed(feed, cx);
                        }
                    })
                });
                cx.run_until_parked();
            }
        };
        let task_id = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let task = crate::shell::session::optimistic_new_task_row(
                    TabId(Uuid::new_v4()),
                    project,
                    "Registry".into(),
                    shell.utc_now(),
                );
                shell.api.publish_tasks(vec![task.clone()]);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                shell.open_session(task.id, task.title.clone(), cx);
                task.id
            })
        });
        settle(cx);
        let mut task_run = crate::shell::tests::run_fixture(
            41,
            backend_protocol::RunStatus::Completed,
            1_700_000_000,
        );
        task_run.task_id = task_id;
        assert_eq!(task_run.id, run());
        let arguments = json!({"team": "ACME", "state": "open"});
        let questions = json!({"questions": [
            {"question": "How far should the submission go?", "header": "Registry", "options": [], "multiSelect": false}
        ]});
        let entries = vec![
            message("prompt", NormalizedEntryType::UserMessage, "Check the issues and push"),
            DisplayEntry {
                kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                    timestamp: Some(at(1).to_rfc3339()),
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: "mcp:tracker:list_issues".into(),
                        action_type: Box::new(backend_protocol::ActionType::Tool {
                            tool_name: "mcp:tracker:list_issues".into(),
                            arguments: Some(arguments.clone()),
                            result: Some(ToolResult::json(json!([
                                {"identifier": "ACME-12", "title": "Fix the sign-in redirect", "state": "In progress"},
                                {"identifier": "ACME-9", "title": "Add table copy", "state": "Todo"}
                            ]))),
                        }),
                        status: NormalizedToolStatus::Success,
                    },
                    content: String::new(),
                    metadata: None,
                }))
                .into(),
                ..tool("issues", "", command(""), 1)
            },
            tool("push", "Bash", command("git push origin main"), 2),
            DisplayEntry {
                kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                    timestamp: Some(at(3).to_rfc3339()),
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: QUESTION_TOOL_NAME.into(),
                        action_type: Box::new(backend_protocol::ActionType::Tool {
                            tool_name: QUESTION_TOOL_NAME.into(),
                            arguments: Some(questions),
                            result: Some(ToolResult::json(json!({"answers": {
                                "How far should the submission go?": "Acme only"
                            }}))),
                        }),
                        status: NormalizedToolStatus::Success,
                    },
                    content: String::new(),
                    metadata: None,
                }))
                .into(),
                ..tool("question", "", command(""), 3)
            },
            message("answer", NormalizedEntryType::AssistantMessage, "Pushed to main."),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, mut entry)| {
            entry.source_index = index;
            entry
        })
        .collect::<Vec<_>>();
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_task_runs(task_id, vec![task_run]);
            api.publish_run_conversation(task_id, run(), at(0), entries);
            api.publish_run_approvals(
                task_id,
                run(),
                vec![
                    approval(
                        "tracker",
                        "mcp__tracker__list_issues",
                        arguments,
                        ApprovalStatus::Approved,
                        1,
                    ),
                    approval(
                        "push",
                        "Bash",
                        json!({"command": "git push origin main"}),
                        ApprovalStatus::Denied {
                            reason: Some("Push to a branch".into()),
                        },
                        2,
                    ),
                ],
            );
        });
        settle(cx);
        for key in ["issues", "push", "question"] {
            let selector: &'static str = Box::leak(format!("decision-{key}").into_boxed_str());
            assert!(
                cx.debug_bounds(selector).is_some(),
                "{key} reads as a record under the folded turn"
            );
        }
        assert!(
            cx.debug_bounds("tool-result-issues").is_none(),
            "records start closed"
        );

        let row = cx.debug_bounds("decision-issues").unwrap();
        cx.simulate_click(row.center(), Modifiers::none());
        settle(cx);
        assert!(
            cx.debug_bounds("tool-result-table-issues").is_some(),
            "the opened record shows the call's result as a table"
        );
        let json_toggle = cx.debug_bounds("tool-result-view-json-issues").unwrap();
        cx.simulate_click(json_toggle.center(), Modifiers::none());
        settle(cx);
        assert!(cx.debug_bounds("tool-result-json-issues").is_some());
        assert!(cx.debug_bounds("tool-result-table-issues").is_none());
        let copy = cx.debug_bounds("tool-result-copy-issues").unwrap();
        cx.simulate_click(copy.center(), Modifiers::none());
        settle(cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(copied.contains("\"identifier\": \"ACME-12\""), "{copied}");
    }

    #[gpui::test]
    fn a_waiting_question_says_so_and_offers_a_quiet_stop(cx: &mut gpui::TestAppContext) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        use gpui::Modifiers;

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        cx.simulate_resize(gpui::size(px(980.0), px(900.0)));
        let project = open_fixture_project(&shell, cx);
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        if let Some(feed) = shell.feed.take() {
                            shell.apply_ui_feed(feed, cx);
                        }
                    })
                });
                cx.run_until_parked();
            }
        };
        let (task_id, tab) = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let mut task = crate::shell::session::optimistic_new_task_row(
                    TabId(Uuid::new_v4()),
                    project,
                    "Registry".into(),
                    shell.utc_now(),
                );
                task.status = backend_protocol::TaskStatus::InProgress;
                shell.api.publish_tasks(vec![task.clone()]);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                shell.open_session(task.id, task.title.clone(), cx);
                let tab = shell
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .find(|tab| {
                        matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task.id)
                    })
                    .expect("a session tab")
                    .id;
                (task.id, tab)
            })
        });
        settle(cx);
        let mut task_run = crate::shell::tests::run_fixture(
            41,
            backend_protocol::RunStatus::Running,
            1_700_000_000,
        );
        task_run.task_id = task_id;
        let questions = json!({"questions": [
            {"question": "How far should the submission go?", "header": "Registry", "options": [{"label": "Acme only", "description": ""}], "multiSelect": false},
            {"question": "Add badges?", "header": "Follow-up", "options": [{"label": "Yes", "description": ""}], "multiSelect": false}
        ]});
        let now = cx.update(|_, cx| shell.read(cx).utc_now());
        let entries = vec![
            message(
                "prompt",
                NormalizedEntryType::UserMessage,
                "Check the registries",
            ),
            DisplayEntry {
                source_index: 1,
                kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: QUESTION_TOOL_NAME.into(),
                        action_type: Box::new(backend_protocol::ActionType::Tool {
                            tool_name: QUESTION_TOOL_NAME.into(),
                            arguments: Some(questions.clone()),
                            result: None,
                        }),
                        status: NormalizedToolStatus::Created,
                    },
                    content: String::new(),
                    metadata: None,
                }))
                .into(),
                ..tool("question", "", command(""), 1)
            },
        ];
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_task_runs(task_id, vec![task_run]);
            api.publish_run_conversation(task_id, run(), at(0), entries);
            api.publish_run_approvals(
                task_id,
                run(),
                vec![ApprovalRecord {
                    id: "waiting".into(),
                    task_run_id: run(),
                    tool_name: QUESTION_TOOL_NAME.into(),
                    tool_input: questions,
                    created_at: now - chrono::Duration::seconds(84),
                    timeout_at: now + chrono::Duration::hours(1),
                    status: ApprovalStatus::Pending,
                }],
            );
        });
        settle(cx);
        // A live step grows in over a real-time animation; let it finish so
        // the row is hit-testable.
        std::thread::sleep(Duration::from_millis(400));
        cx.update(|window, _| window.refresh());
        settle(cx);
        assert!(
            cx.debug_bounds("question-waiting-waiting").is_some(),
            "the transcript says the question waits"
        );
        let stop: &'static str = Box::leak(format!("question-stop-{tab}").into_boxed_str());
        let stop_bounds = cx
            .debug_bounds(stop)
            .expect("a running turn offers its stop beside the waiting line");
        cx.simulate_click(stop_bounds.center(), Modifiers::none());
        cx.run_until_parked();
        let stopping = cx.update(|_, cx| {
            shell
                .read(cx)
                .sessions
                .read(cx)
                .local()
                .pending_prompts
                .get(&tab)
                .map(|pending| pending.phase.clone())
        });
        let cancels = cx.update(|_, cx| shell.read(cx).api.drain_prompt_cancels());
        assert!(
            matches!(
                stopping,
                Some(crate::shell::PendingPromptPhase::Stopping { run_id: Some(id) }) if id == run()
            ) && cancels.iter().any(|cancel| cancel.run_id == Some(run())),
            "stop asks the tab's run to end: {stopping:?} {cancels:?}"
        );
    }
}

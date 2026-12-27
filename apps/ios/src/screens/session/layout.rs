//! How a conversation is laid out: user turns, the steps timelines inside them,
//! and how each tool call reads (desktop: conversation-view.tsx).
use crate::services::conversation::{question, Entry, EntryKind, McpPrompt, Question, ToolUse};
use chrono::{DateTime, TimeDelta, Utc};
use log_types::{ActionType, CommandExitStatus, FileChange, ToolStatus};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// One user turn: the prompt (pinned while its response scrolls) and the
/// segments that follow it.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// The prompt's entry id, or the first entry's for entries before any prompt.
    pub id: String,
    pub prompt: Option<Entry>,
    pub segments: Vec<Segment>,
    /// The turn's final assistant message: only it carries the message actions.
    pub last_assistant: Option<String>,
    /// When the final message was written: its own time, else the prompt's.
    pub reply_time: Option<DateTime<Utc>>,
}

impl Turn {
    /// The run the turn is; None for one the phone shows before its run exists.
    pub fn run_id(&self) -> Option<&str> {
        let first = match self.segments.first() {
            Some(Segment::Entry(entry)) => Some(entry),
            Some(Segment::Steps(steps)) => steps.entries.first(),
            None => None,
        };
        self.prompt
            .as_ref()
            .or(first)
            .map(|entry| entry.run_id.as_str())
            .filter(|run| !run.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Entry(Entry),
    Steps(Steps),
}

impl Segment {
    pub fn id(&self) -> &str {
        match self {
            Self::Entry(entry) => &entry.id,
            Self::Steps(steps) => &steps.id,
        }
    }
}

/// A run of consecutive working entries (thinking, tool calls, the working
/// sentinel) drawn as one collapsible timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Steps {
    pub id: String,
    pub entries: Vec<Entry>,
    /// The latest snapshot across all timelines of the turn, if it is here.
    pub latest_plan: Option<usize>,
    /// Includes earlier timelines of the running turn, even before prose.
    pub running: bool,
    /// The agent is still working inside this run: it ends in loading, or a tool waits for approval.
    pub is_live: bool,
    /// A tool waits for approval: the timeline opens by itself.
    pub awaiting_approval: bool,
    /// Reasoning prose, else the latest tool summary; None shows "Thinking".
    pub label: Option<String>,
}

impl Steps {
    pub fn header_text(&self) -> &str {
        self.label.as_deref().unwrap_or("Thinking")
    }
}

/// Groups entries into user turns; entries before the first prompt form a turn
/// of their own. `approval_on_card` is the MCP approval the card under the
/// conversation answers: the card stands for that tool call.
pub fn turns(entries: &[Entry], approval_on_card: Option<&str>) -> Vec<Turn> {
    let mut groups: Vec<(Option<&Entry>, Vec<&Entry>)> = Vec::new();
    let mut prompt_open = false;
    for entry in entries {
        if entry.kind.opens_turn() {
            groups.push((Some(entry), Vec::new()));
            prompt_open = true;
        } else if prompt_open {
            groups
                .last_mut()
                .expect("a prompt opened a group")
                .1
                .push(entry);
        } else {
            groups.push((None, vec![entry]));
        }
    }
    groups
        .into_iter()
        .map(|(prompt, following)| {
            let last_assistant = following
                .iter()
                .rev()
                .find(|e| e.kind.assistant_content().is_some())
                .copied();
            Turn {
                id: prompt
                    .or(following.first().copied())
                    .expect("a group has an entry")
                    .id
                    .clone(),
                prompt: prompt.cloned(),
                segments: segments(&following, approval_on_card),
                last_assistant: last_assistant.map(|e| e.id.clone()),
                reply_time: last_assistant
                    .and_then(|e| e.timestamp.or(prompt.and_then(|p| p.timestamp))),
            }
        })
        .collect()
}

/// Splits a turn's entries into passthrough entries and timelines.
pub fn segments(entries: &[&Entry], approval_on_card: Option<&str>) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut run: Vec<Entry> = Vec::new();
    let mut run_has_card_approval = false;
    let mut carried_thinking: Option<String> = None;

    let mut flush = |run: &mut Vec<Entry>, has_card: &mut bool, segments: &mut Vec<Segment>| {
        let card = std::mem::take(has_card);
        let (Some(first), Some(last)) = (run.first(), run.last()) else {
            return;
        };
        let awaiting_approval = card
            || run.iter().any(|e| matches!(&e.kind, EntryKind::Tool(t) if matches!(t.status, ToolStatus::PendingApproval { .. })));
        let mut thinking_summary = None;
        let mut tool_summary = None;
        for entry in run.iter().rev() {
            let Some(summary) = step_summary(&entry.kind) else {
                continue;
            };
            if matches!(entry.kind, EntryKind::Thinking(_)) {
                thinking_summary = Some(summary);
                break;
            }
            tool_summary.get_or_insert(summary);
        }
        if let Some(thinking) = &thinking_summary {
            carried_thinking = Some(thinking.clone());
        }
        let loading_only = run.iter().all(|e| matches!(e.kind, EntryKind::Loading(_)));
        let is_loading = matches!(last.kind, EntryKind::Loading(_));
        segments.push(Segment::Steps(Steps {
            id: format!("steps:{}", first.id),
            entries: std::mem::take(run),
            latest_plan: None,
            running: false,
            is_live: is_loading || awaiting_approval,
            awaiting_approval,
            label: thinking_summary
                .or(if loading_only {
                    None
                } else {
                    carried_thinking.clone()
                })
                .or(tool_summary),
        }));
    };

    for entry in entries {
        if entry.kind.is_step() {
            if let EntryKind::Thinking(text) = &entry.kind {
                if text.trim().is_empty() {
                    continue;
                }
            }
            if let (Some(card), EntryKind::Tool(tool)) = (approval_on_card, &entry.kind) {
                if tool.name == McpPrompt::TOOL_NAME && tool.pending_approval_id() == Some(card) {
                    run_has_card_approval = true;
                    continue;
                }
            }
            run.push((*entry).clone());
            continue;
        }
        flush(&mut run, &mut run_has_card_approval, &mut segments);
        segments.push(Segment::Entry((*entry).clone()));
    }
    flush(&mut run, &mut run_has_card_approval, &mut segments);
    for segment in segments.iter_mut().rev() {
        if let Segment::Steps(steps) = segment {
            steps.latest_plan = steps
                .entries
                .iter()
                .rposition(|entry| super::activity::todos(entry).is_some());
            if steps.latest_plan.is_some() {
                break;
            }
        }
    }
    segments
}

/// The one-line label of a working entry; None when it has nothing to show.
pub fn step_summary(kind: &EntryKind) -> Option<String> {
    match kind {
        EntryKind::Tool(tool) => {
            let fallback = (!tool.name.is_empty()).then(|| tool.name.clone());
            match &tool.action {
                ActionType::CommandRun {
                    command,
                    description,
                    ..
                } => description
                    .as_deref()
                    .and_then(first_non_empty_line)
                    .or_else(|| first_non_empty_line(command).map(|l| format!("$ {l}")))
                    .or(fallback),
                ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => {
                    non_empty(path).or(fallback)
                }
                ActionType::TodoManagement { todos, .. } => Some(format!(
                    "Updated plan · {} done",
                    super::activity::done(todos)
                )),
                ActionType::Search { query } => non_empty(query).or(fallback),
                ActionType::WebFetch { url } => non_empty(url).or(fallback),
                _ => fallback,
            }
        }
        EntryKind::Thinking(text) => {
            let line = first_non_empty_line(text)?;
            let stripped = strip_markdown_markers(&line);
            (!stripped.is_empty()).then_some(stripped)
        }
        EntryKind::Loading(text) => first_non_empty_line(text),
        _ => None,
    }
}

fn non_empty(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

/// The working sentinel's shimmer: its progress message, else the placeholder.
pub fn loading_step_text(content: &str) -> &str {
    if content.is_empty() {
        "In Progress..."
    } else {
        content
    }
}

pub fn first_non_empty_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned)
}

static BOLD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*([^*]+)\*\*").expect("pattern"));
static ITALIC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*([^*]+)\*").expect("pattern"));
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"`([^`]+)`").expect("pattern"));
static LEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[#>\-*\s]+").expect("pattern"));

/// Drops the emphasis, code and heading/list/quote markers that lead a thinking line.
pub fn strip_markdown_markers(line: &str) -> String {
    let text = BOLD.replace_all(line, "$1");
    let text = ITALIC.replace_all(&text, "$1");
    let text = CODE.replace_all(&text, "$1");
    LEADING.replace(&text, "").trim().to_owned()
}

/// The message actions wait until the turn has finished.
pub fn shows_message_actions(turn_index: usize, turn_count: usize, is_running: bool) -> bool {
    !(is_running && turn_index + 1 == turn_count)
}

/// How long the running turn has been at it: `1:54`, `1:02:03`.
pub fn working_time(elapsed: TimeDelta) -> String {
    let (hours, minutes, seconds) = clock(elapsed);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// How long a finished turn took: `Worked for 7m 56s`.
pub fn worked_for(elapsed: TimeDelta) -> String {
    let (hours, minutes, seconds) = clock(elapsed);
    match (hours, minutes) {
        (0, 0) => format!("Worked for {seconds}s"),
        (0, _) => format!("Worked for {minutes}m {seconds}s"),
        _ => format!("Worked for {hours}h {minutes}m"),
    }
}

/// Whole hours, minutes and seconds; a phone clock behind the desktop's reads zero.
fn clock(elapsed: TimeDelta) -> (i64, i64, i64) {
    let seconds = elapsed.num_seconds().max(0);
    (seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// A delegation report's headline and the reports under it.
pub fn report_parts(text: &str) -> (&str, &str) {
    let text = text.trim();
    match text.split_once('\n') {
        Some((headline, body)) => (headline.trim_end(), body.trim_start()),
        None => (text, ""),
    }
}

/// The "Run with <model> reasoning effort: <effort>" system line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunWithLine {
    pub model: String,
    pub effort: Option<String>,
}

static RUN_WITH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Run with (.+?)(?:\s+reasoning effort:\s*(.+))?$").expect("pattern")
});

impl RunWithLine {
    pub fn parse(content: &str) -> Option<Self> {
        let captures = RUN_WITH.captures(content)?;
        Some(Self {
            model: captures[1].to_owned(),
            effort: captures.get(2).map(|e| e.as_str().to_owned()),
        })
    }
}

/// A message that collapses to its first line.
pub struct CollapsibleNotice<'a> {
    pub text: &'a str,
}

impl CollapsibleNotice<'_> {
    pub fn is_collapsible(&self) -> bool {
        self.text.contains('\n')
    }

    pub fn shown(&self, is_open: bool) -> &str {
        if is_open || !self.is_collapsible() {
            self.text
        } else {
            self.text.split('\n').next().unwrap_or_default()
        }
    }
}

// Tool rows

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolIcon {
    Terminal,
    Eye,
    SquarePen,
    SquareCheck,
    Globe,
    Search,
    Hammer,
}

impl ToolIcon {
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Eye => "eye",
            Self::SquarePen => "square-pen",
            Self::SquareCheck => "square-check-big",
            Self::Globe => "globe",
            Self::Search => "search",
            Self::Hammer => "hammer",
        }
    }
}

/// One titled box of the expanded command detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub title: &'static str,
    pub body: SectionBody,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectionBody {
    /// Monospaced, as the command and its output.
    Code(String),
    /// Muted prose, as the exit status or the empty-output note.
    Note(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    Command(Vec<Section>),
    FileChanges {
        path: String,
        changes: Vec<FileChange>,
    },
    Structured {
        arguments: Option<Value>,
        result: Option<Value>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusNote {
    Pending(String),
    /// Shown in the destructive colour: the only red a tool row carries.
    Denied(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanTone {
    Proposed,
    Denied,
    TimedOut,
}

/// How one tool call reads inside a timeline (ToolCallEntryContent).
pub struct ToolRow<'a> {
    pub tool: &'a ToolUse,
}

impl<'a> ToolRow<'a> {
    pub fn new(tool: &'a ToolUse) -> Self {
        Self { tool }
    }

    /// AskUserQuestion renders its own status line or answer card instead of a row.
    pub fn is_question(&self) -> bool {
        matches!(self.tool.action, ActionType::Tool { .. }) && self.tool.name == question::TOOL_NAME
    }

    pub fn plan(&self) -> Option<(&'a str, PlanTone)> {
        let ActionType::PlanPresentation { plan } = &self.tool.action else {
            return None;
        };
        let tone = match self.tool.status {
            ToolStatus::Denied { .. } => PlanTone::Denied,
            ToolStatus::TimedOut => PlanTone::TimedOut,
            _ => PlanTone::Proposed,
        };
        Some((plan, tone))
    }

    pub fn icon(&self) -> ToolIcon {
        match self.tool.action {
            ActionType::CommandRun { .. } => ToolIcon::Terminal,
            ActionType::FileRead { .. } => ToolIcon::Eye,
            ActionType::FileEdit { .. } => ToolIcon::SquarePen,
            ActionType::TodoManagement { .. } | ActionType::PlanPresentation { .. } => {
                ToolIcon::SquareCheck
            }
            ActionType::WebFetch { .. } => ToolIcon::Globe,
            ActionType::Search { .. } => ToolIcon::Search,
            _ => ToolIcon::Hammer,
        }
    }

    pub fn label(&self) -> &'a str {
        if self.tool.name.is_empty() {
            "Command"
        } else {
            &self.tool.name
        }
    }

    fn command(&self) -> &'a str {
        match &self.tool.action {
            ActionType::CommandRun { command, .. } => command.trim(),
            _ => "",
        }
    }

    fn content_lines(&self) -> Vec<&'a str> {
        let raw = self.tool.content.trim();
        if raw.is_empty() {
            return Vec::new();
        }
        raw.lines().map(str::trim).collect()
    }

    /// The summary is the file's path and opens the file.
    pub fn linked_path(&self) -> Option<String> {
        match &self.tool.action {
            ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => non_empty(path),
            _ => None,
        }
    }

    /// The monospaced text after the label.
    pub fn summary(&self) -> Option<String> {
        match &self.tool.action {
            ActionType::CommandRun { description, .. } => {
                if let Some(first) = description.as_deref().and_then(first_non_empty_line) {
                    return Some(first);
                }
                let command = self.command();
                let first = first_non_empty_line(command)?;
                Some(format!(
                    "$ {first}{}",
                    if command.contains('\n') { " …" } else { "" }
                ))
            }
            ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => non_empty(path),
            ActionType::Search { query } => non_empty(query),
            ActionType::WebFetch { url } => non_empty(url),
            _ => {
                let raw = self.tool.content.trim();
                if raw.is_empty() || raw.contains('\n') {
                    return None;
                }
                let candidate = self
                    .content_lines()
                    .into_iter()
                    .find(|l| !l.is_empty() && !l.starts_with("[Tool]"))
                    .unwrap_or_default();
                let label = self.label();
                let repeats =
                    candidate == label || candidate == format!("{label} (approval pending)");
                (!(candidate.is_empty() || candidate == "{" || candidate == "[" || repeats))
                    .then(|| candidate.to_owned())
            }
        }
    }

    fn command_result(&self) -> Option<&'a log_types::CommandRunResult> {
        match &self.tool.action {
            ActionType::CommandRun { result, .. } => result.as_ref(),
            _ => None,
        }
    }

    pub fn can_expand(&self) -> bool {
        match &self.tool.action {
            ActionType::CommandRun { .. } => {
                let result = self.command_result();
                !self.command().is_empty()
                    || result
                        .and_then(|r| r.output.as_deref())
                        .is_some_and(|o| !o.is_empty())
                    || result.is_some_and(|r| r.exit_status.is_some())
                    || self
                        .content_lines()
                        .iter()
                        .any(|l| !l.is_empty() && !l.starts_with("[Tool]"))
            }
            ActionType::Tool {
                arguments, result, ..
            } => arguments.is_some() || result.is_some(),
            ActionType::FileEdit { changes, .. } => !changes.is_empty(),
            _ => false,
        }
    }

    /// A command that failed, was denied or timed out opens to show its output.
    pub fn starts_expanded(&self) -> bool {
        matches!(self.tool.action, ActionType::CommandRun { .. })
            && matches!(
                self.tool.status,
                ToolStatus::Failed | ToolStatus::Denied { .. } | ToolStatus::TimedOut
            )
    }

    pub fn detail(&self) -> Option<Detail> {
        match &self.tool.action {
            ActionType::CommandRun { .. } => {
                let mut sections = Vec::new();
                let command = self.command();
                if !command.is_empty() {
                    sections.push(Section {
                        title: "Command",
                        body: SectionBody::Code(command.to_owned()),
                    });
                }
                let result = self.command_result();
                if let Some(output) = result.and_then(|r| r.output.as_deref()) {
                    sections.push(Section {
                        title: "Output",
                        body: if output.trim().is_empty() {
                            SectionBody::Note("No output produced.".into())
                        } else {
                            SectionBody::Code(output.to_owned())
                        },
                    });
                }
                match result.and_then(|r| r.exit_status.as_ref()) {
                    Some(CommandExitStatus::ExitCode { code }) => sections.push(Section {
                        title: "Status",
                        body: SectionBody::Note(format!("Exit Code {code}")),
                    }),
                    Some(CommandExitStatus::Success { success }) => sections.push(Section {
                        title: "Status",
                        body: SectionBody::Note(if *success { "Success" } else { "Failed" }.into()),
                    }),
                    None => {}
                }
                (!sections.is_empty()).then_some(Detail::Command(sections))
            }
            ActionType::FileEdit { path, changes } => {
                (!changes.is_empty()).then(|| Detail::FileChanges {
                    path: path.clone(),
                    changes: changes.clone(),
                })
            }
            ActionType::Tool {
                arguments, result, ..
            } => {
                let result = result.as_ref().map(|r| r.value.clone());
                (arguments.is_some() || result.is_some()).then(|| Detail::Structured {
                    arguments: arguments.clone(),
                    result,
                })
            }
            _ => None,
        }
    }

    pub fn status_note(&self) -> Option<StatusNote> {
        match &self.tool.status {
            ToolStatus::PendingApproval { timeout_at, .. } => {
                let timeout = if timeout_at.is_empty() {
                    "--"
                } else {
                    timeout_at
                };
                Some(StatusNote::Pending(format!(
                    "Pending approval (timeout: {timeout})"
                )))
            }
            ToolStatus::Denied {
                reason: Some(reason),
            } if !reason.is_empty() => Some(StatusNote::Denied(format!("Denial Reason: {reason}"))),
            _ => None,
        }
    }
}

/// One line of a tool's unified diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Added,
    Removed,
    Hunk,
    Context,
}

/// A line beginning with +++ or --- inside a hunk is content, not a file header.
pub fn diff_lines(diff: &str) -> impl Iterator<Item = (&str, DiffLineKind)> {
    let mut in_hunk = false;
    diff.split('\n').map(move |line| {
        let line = line.trim_end_matches('\r');
        let kind = if line.starts_with("@@") {
            in_hunk = true;
            DiffLineKind::Hunk
        } else if line.starts_with('+') && (in_hunk || !line.starts_with("+++ ")) {
            DiffLineKind::Added
        } else if line.starts_with('-') && (in_hunk || !line.starts_with("--- ")) {
            DiffLineKind::Removed
        } else {
            if line.starts_with("diff --git ") {
                in_hunk = false;
            }
            DiffLineKind::Context
        };
        (line, kind)
    })
}

pub fn edit_counts(changes: &[FileChange]) -> (usize, usize) {
    let (mut added, mut removed) = (0, 0);
    for change in changes {
        match change {
            FileChange::Write { content } => added += content.lines().count(),
            FileChange::Edit { unified_diff, .. } => {
                for (_, kind) in diff_lines(unified_diff) {
                    match kind {
                        DiffLineKind::Added => added += 1,
                        DiffLineKind::Removed => removed += 1,
                        _ => {}
                    }
                }
            }
            FileChange::Delete | FileChange::Rename { .. } => {}
        }
    }
    (added, removed)
}

/// renderStructuredValue: keys in small caps, scalars in mono.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructuredValue {
    /// Nothing to show: `null`, `""`, `[]`, `{}`.
    Muted(String),
    Scalar(String),
    /// Several lines, boxed.
    Block(String),
    Headed(String, Box<StructuredValue>),
    Items(Vec<StructuredValue>),
    Fields(Vec<(String, StructuredValue)>),
}

impl StructuredValue {
    pub fn new(value: &Value) -> Self {
        match value {
            Value::Null => Self::Muted("null".into()),
            Value::Bool(flag) => Self::Scalar(flag.to_string()),
            Value::Number(number) => Self::Scalar(number.to_string()),
            Value::Array(items) if items.is_empty() => Self::Muted("[]".into()),
            Value::Array(items) => Self::Items(items.iter().map(Self::new).collect()),
            Value::Object(object) if object.is_empty() => Self::Muted("{}".into()),
            Value::Object(object) => {
                let mut keys: Vec<&String> = object.keys().collect();
                keys.sort();
                Self::Fields(
                    keys.into_iter()
                        .map(|k| (k.clone(), Self::new(&object[k])))
                        .collect(),
                )
            }
            Value::String(text) => Self::string(text),
        }
    }

    fn string(text: &str) -> Self {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Self::Muted("\"\"".into());
        }
        if let Some(value) = json(trimmed) {
            return Self::new(&value);
        }
        if !text.contains('\n') {
            return Self::Scalar(text.to_owned());
        }
        let normalized = text.replace("\r\n", "\n");
        let mut lines = normalized.split('\n');
        let first = lines.next().unwrap_or_default();
        let rest = lines.collect::<Vec<_>>().join("\n");
        match json(rest.trim()) {
            Some(value) if first.trim().is_empty() => Self::new(&value),
            Some(value) => Self::Headed(first.to_owned(), Box::new(Self::new(&value))),
            None => Self::Block(text.to_owned()),
        }
    }
}

fn json(text: &str) -> Option<Value> {
    let bracketed = (text.starts_with('{') && text.ends_with('}'))
        || (text.starts_with('[') && text.ends_with(']'));
    bracketed.then(|| serde_json::from_str(text).ok()).flatten()
}

/// A question and the answer given to it, in question order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answered {
    pub question: String,
    pub answer: String,
}

/// The AskUserQuestion row inside the conversation: read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestionTranscript {
    /// "Asking question..." while the questions stream in.
    Asking,
    /// `{label} • {status}`
    Status {
        label: String,
        status: String,
    },
    Answered(Vec<Answered>),
    /// "Question answered"
    AnsweredWithoutEntries,
}

impl QuestionTranscript {
    pub fn card_title(&self) -> &'static str {
        match self {
            Self::Answered(pairs) if pairs.len() > 1 => "Answers",
            _ => "Answer",
        }
    }

    /// `dialog_shown`: the answer card for this call is on screen.
    pub fn derive(tool: &ToolUse, dialog_shown: bool) -> Self {
        let (arguments, result) = match &tool.action {
            ActionType::Tool {
                arguments, result, ..
            } => (arguments.as_ref(), result.as_ref().map(|r| &r.value)),
            _ => (None, None),
        };
        let questions = Question::parse_all(arguments);
        let is_pending = matches!(tool.status, ToolStatus::PendingApproval { .. });
        let is_error = matches!(tool.status, ToolStatus::Failed | ToolStatus::Denied { .. });
        if is_pending && (questions.is_empty() || !dialog_shown) {
            return Self::Asking;
        }
        let label = questions
            .first()
            .map(|q| q.name().to_owned())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| "Question".to_owned());
        let error_text = result.and_then(Value::as_str);
        if !is_pending
            && (error_text == Some(question::SKIPPED_MESSAGE)
                || error_text == Some(question::TIMED_OUT_MESSAGE))
        {
            let status = if error_text == Some(question::TIMED_OUT_MESSAGE) {
                "Timed out"
            } else {
                "Skipped"
            };
            return Self::Status {
                label,
                status: status.into(),
            };
        }
        if !is_pending && is_error {
            let message = error_text
                .unwrap_or_default()
                .replace("<tool_use_error>", "")
                .replace("</tool_use_error>", "")
                .trim()
                .to_owned();
            return Self::Status {
                label: "Question".into(),
                status: if message.is_empty() {
                    "Error".into()
                } else {
                    message
                },
            };
        }
        if !is_pending {
            if let Some(answers) = result
                .and_then(|r| r.get("answers"))
                .and_then(Value::as_object)
            {
                if answers.is_empty() {
                    return Self::AnsweredWithoutEntries;
                }
                let mut pairs: Vec<Answered> = questions
                    .iter()
                    .filter_map(|q| {
                        answers
                            .get(&q.question)
                            .and_then(Value::as_str)
                            .map(|a| Answered {
                                question: q.question.clone(),
                                answer: a.to_owned(),
                            })
                    })
                    .collect();
                let mut extra: Vec<&String> = answers
                    .keys()
                    .filter(|k| !questions.iter().any(|q| &q.question == *k))
                    .collect();
                extra.sort();
                pairs.extend(extra.into_iter().filter_map(|k| {
                    answers[k].as_str().map(|a| Answered {
                        question: k.clone(),
                        answer: a.to_owned(),
                    })
                }));
                return Self::Answered(pairs);
            }
        }
        Self::Status {
            label,
            status: if is_pending {
                "Waiting for response..."
            } else {
                "Interrupted"
            }
            .into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.into(),
            run_id: "r".into(),
            timestamp: None,
            kind,
        }
    }

    fn tool(name: &str, action: ActionType, status: ToolStatus) -> EntryKind {
        EntryKind::Tool(Box::new(ToolUse {
            name: name.into(),
            action,
            status,
            content: String::new(),
        }))
    }

    fn bash(command: &str, status: ToolStatus) -> EntryKind {
        tool(
            "Bash",
            ActionType::CommandRun {
                command: command.into(),
                description: None,
                result: None,
            },
            status,
        )
    }

    #[test]
    fn times_read_as_a_clock_while_working_and_in_words_once_done() {
        let seconds = TimeDelta::seconds;
        assert_eq!(working_time(seconds(0)), "0:00");
        assert_eq!(working_time(seconds(114)), "1:54");
        assert_eq!(working_time(seconds(3723)), "1:02:03");
        assert_eq!(working_time(seconds(-3)), "0:00", "the clocks differ");
        assert_eq!(worked_for(seconds(9)), "Worked for 9s");
        assert_eq!(worked_for(seconds(476)), "Worked for 7m 56s");
        assert_eq!(worked_for(seconds(3723)), "Worked for 1h 2m");
    }

    #[test]
    fn a_report_opens_a_turn_and_splits_into_its_headline_and_body() {
        let entries = [
            entry("a", EntryKind::User("Go".into())),
            entry("r", EntryKind::DelegationReport("Done.\n\nTask one".into())),
            entry("b", EntryKind::Assistant("Merged.".into())),
        ];
        let turns = turns(&entries, None);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].id, "r");
        assert_eq!(turns[1].last_assistant.as_deref(), Some("b"));
        assert_eq!(report_parts("Done.\n\nTask one"), ("Done.", "Task one"));
        assert_eq!(report_parts("Done."), ("Done.", ""));
    }

    #[test]
    fn turns_group_entries_under_their_prompts_and_steps_under_one_header() {
        let entries = vec![
            entry("sys", EntryKind::System("Run with Haiku".into())),
            entry("p1", EntryKind::User("Fix it".into())),
            entry("t1", EntryKind::Thinking("**Reading** the code".into())),
            entry("b1", bash("cargo test", ToolStatus::Success)),
            entry("a1", EntryKind::Assistant("Fixed.".into())),
            entry("b2", bash("git diff", ToolStatus::Success)),
            entry("l", EntryKind::Loading(String::new())),
        ];
        let turns = turns(&entries, None);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].id, "sys");
        assert!(turns[0].prompt.is_none());
        let turn = &turns[1];
        assert_eq!(turn.last_assistant.as_deref(), Some("a1"));
        assert_eq!(turn.segments.len(), 3);
        let Segment::Steps(first) = &turn.segments[0] else {
            panic!()
        };
        assert_eq!(first.id, "steps:t1");
        assert_eq!(first.header_text(), "Reading the code");
        assert!(!first.is_live);
        let Segment::Steps(working) = &turn.segments[2] else {
            panic!()
        };
        assert!(working.is_live);
        // The reasoning carries over to the next timeline of the turn.
        assert_eq!(working.header_text(), "Reading the code");
    }

    #[test]
    fn the_card_stands_for_its_mcp_call_and_opens_the_timeline() {
        let pending = ToolStatus::PendingApproval {
            approval_id: "a1".into(),
            requested_at: String::new(),
            timeout_at: String::new(),
        };
        let mcp = tool(
            McpPrompt::TOOL_NAME,
            ActionType::Other {
                description: String::new(),
            },
            pending,
        );
        let entries = [entry("p", EntryKind::User("x".into())), entry("m", mcp)];
        let with_card = turns(&entries, Some("a1"));
        assert!(
            with_card[0].segments.is_empty(),
            "nothing else to show in the run"
        );
        let entries = [
            entry("p", EntryKind::User("x".into())),
            entry("b", bash("ls", ToolStatus::Success)),
            entries[1].clone(),
        ];
        let Segment::Steps(steps) = &turns(&entries, Some("a1"))[0].segments[0] else {
            panic!()
        };
        assert_eq!(steps.entries.len(), 1);
        assert!(steps.awaiting_approval && steps.is_live);
    }

    #[test]
    fn tool_rows_summarize_and_expand_as_the_desktop_does() {
        let EntryKind::Tool(failed) = tool(
            "Bash",
            ActionType::CommandRun {
                command: "cargo test\n--all".into(),
                description: None,
                result: serde_json::from_value(
                    json!({"exit_status": {"type": "exit_code", "code": 101}, "output": " "}),
                )
                .ok(),
            },
            ToolStatus::Failed,
        ) else {
            panic!()
        };
        let row = ToolRow::new(&failed);
        assert_eq!(row.summary().as_deref(), Some("$ cargo test …"));
        assert!(row.can_expand() && row.starts_expanded());
        let Some(Detail::Command(sections)) = row.detail() else {
            panic!()
        };
        assert_eq!(
            sections.iter().map(|s| s.title).collect::<Vec<_>>(),
            ["Command", "Output", "Status"]
        );
        assert_eq!(
            sections[1].body,
            SectionBody::Note("No output produced.".into())
        );
        assert_eq!(sections[2].body, SectionBody::Note("Exit Code 101".into()));

        let read = ToolUse {
            name: "Read".into(),
            action: ActionType::FileRead {
                path: "src/a.rs".into(),
            },
            status: ToolStatus::PendingApproval {
                approval_id: "x".into(),
                requested_at: String::new(),
                timeout_at: "2026-12-04T10:00:00Z".into(),
            },
            content: "Read (approval pending)".into(),
        };
        let row = ToolRow::new(&read);
        assert_eq!(row.icon(), ToolIcon::Eye);
        assert_eq!(row.summary().as_deref(), Some("src/a.rs"));
        assert!(!row.can_expand());
        assert_eq!(
            row.status_note(),
            Some(StatusNote::Pending(
                "Pending approval (timeout: 2026-12-04T10:00:00Z)".into()
            ))
        );
        let other = ToolUse {
            name: "mcp__x".into(),
            action: ActionType::Tool {
                tool_name: "x".into(),
                arguments: None,
                result: None,
            },
            status: ToolStatus::Success,
            content: "mcp__x".into(),
        };
        assert_eq!(
            ToolRow::new(&other).summary(),
            None,
            "the label is not repeated"
        );
    }

    #[test]
    fn structured_values_read_embedded_json() {
        assert_eq!(
            StructuredValue::new(&json!(null)),
            StructuredValue::Muted("null".into())
        );
        assert_eq!(
            StructuredValue::new(&json!({"b": 1, "a": "[1]"})),
            StructuredValue::Fields(vec![
                (
                    "a".into(),
                    StructuredValue::Items(vec![StructuredValue::Scalar("1".into())])
                ),
                ("b".into(), StructuredValue::Scalar("1".into())),
            ])
        );
        assert_eq!(
            StructuredValue::new(&json!("Result:\n{\"ok\": true}")),
            StructuredValue::Headed(
                "Result:".into(),
                Box::new(StructuredValue::Fields(vec![(
                    "ok".into(),
                    StructuredValue::Scalar("true".into())
                )]))
            )
        );
        assert_eq!(
            StructuredValue::new(&json!("a\nb")),
            StructuredValue::Block("a\nb".into())
        );
    }

    #[test]
    fn the_question_row_says_how_it_ended() {
        let question = |status: ToolStatus, result: Option<Value>| ToolUse {
            name: question::TOOL_NAME.into(),
            action: ActionType::Tool {
                tool_name: question::TOOL_NAME.into(),
                arguments: Some(
                    json!({"questions": [{"question": "Which?", "header": "Pick", "options": []}]}),
                ),
                result: result.map(log_types::ToolResult::json),
            },
            status,
            content: String::new(),
        };
        let pending = ToolStatus::PendingApproval {
            approval_id: "a".into(),
            requested_at: String::new(),
            timeout_at: String::new(),
        };
        assert_eq!(
            QuestionTranscript::derive(&question(pending.clone(), None), false),
            QuestionTranscript::Asking
        );
        assert_eq!(
            QuestionTranscript::derive(&question(pending, None), true),
            QuestionTranscript::Status {
                label: "Pick".into(),
                status: "Waiting for response...".into()
            }
        );
        assert_eq!(
            QuestionTranscript::derive(
                &question(
                    ToolStatus::Denied { reason: None },
                    Some(json!(question::SKIPPED_MESSAGE))
                ),
                false
            ),
            QuestionTranscript::Status {
                label: "Pick".into(),
                status: "Skipped".into()
            }
        );
        let answered = QuestionTranscript::derive(
            &question(
                ToolStatus::Success,
                Some(json!({"answers": {"Which?": "A", "Extra": "B"}})),
            ),
            false,
        );
        assert_eq!(answered.card_title(), "Answers");
        assert_eq!(
            answered,
            QuestionTranscript::Answered(vec![
                Answered {
                    question: "Which?".into(),
                    answer: "A".into()
                },
                Answered {
                    question: "Extra".into(),
                    answer: "B".into()
                },
            ])
        );
    }

    #[test]
    fn small_rules() {
        assert_eq!(
            RunWithLine::parse("Run with Haiku 5.5 reasoning effort: High"),
            Some(RunWithLine {
                model: "Haiku 5.5".into(),
                effort: Some("High".into())
            })
        );
        assert_eq!(RunWithLine::parse("Run with Opus").unwrap().effort, None);
        assert!(!shows_message_actions(1, 2, true));
        assert!(shows_message_actions(0, 2, true));
        assert_eq!(
            strip_markdown_markers("## **Plan** `x` *now*"),
            "Plan x now"
        );
        assert_eq!(loading_step_text(""), "In Progress...");
        assert_eq!(
            diff_lines("+++ b/a").next().unwrap().1,
            DiffLineKind::Context
        );
        assert_eq!(diff_lines("+a").next().unwrap().1, DiffLineKind::Added);
        let notice = CollapsibleNotice { text: "one\ntwo" };
        assert_eq!(notice.shown(false), "one");
        assert_eq!(notice.shown(true), "one\ntwo");
    }
}

//! How a conversation is laid out: user turns, the steps timelines inside them,
//! and how each tool call reads (desktop: conversation-view.tsx).
use crate::services::conversation::{
    question, Entry, EntryKind, McpPrompt, Question, SettledApproval, ToolUse, Verdict,
};
use crate::services::diff::{self, Token, TokenKind};
use chrono::{DateTime, TimeDelta, Utc};
use domain_rules::line_diff::{DiffLine, DiffLineKind};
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
    /// The turn once it has finished: its answer under one folded timeline
    /// that stands for all the work before it; see [`settle`].
    pub fn settled(mut self) -> Self {
        self.segments = settle(self.segments);
        self
    }

    /// The run the turn is; None for one the phone shows before its run exists.
    pub fn run_id(&self) -> Option<&str> {
        let first = match self.segments.first() {
            Some(Segment::Entry(entry)) => Some(entry.run_id.as_str()),
            Some(Segment::Steps(steps)) => steps.entries.first().map(|e| e.run_id.as_str()),
            Some(Segment::Decision(decision)) => Some(decision.run_id.as_str()),
            None => None,
        };
        self.prompt
            .as_ref()
            .map(|entry| entry.run_id.as_str())
            .or(first)
            .filter(|run| !run.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Segment {
    Entry(Entry),
    Steps(Steps),
    /// An approval or a question the user settled, on a line of its own.
    Decision(Decision),
}

impl Segment {
    pub fn id(&self) -> &str {
        match self {
            Self::Entry(entry) => &entry.id,
            Self::Steps(steps) => &steps.id,
            Self::Decision(decision) => &decision.id,
        }
    }
}

/// How the user settled what the agent waited on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Approved,
    Declined,
    Answered,
    Skipped,
    TimedOut,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Approved => "Approved",
            Self::Declined => "Declined",
            Self::Answered => "Answered",
            Self::Skipped => "Skipped",
            Self::TimedOut => "Timed out",
        }
    }
}

/// One line of a decision's detail: `Command  git push`, `Registry  LobeHub`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionDetail {
    pub label: String,
    pub value: String,
}

/// The record a settled approval or question leaves in the conversation:
/// `Approved · Bash: git push`, opening to what was asked and answered.
#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    /// The entry it records.
    pub id: String,
    pub run_id: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub outcome: Outcome,
    /// What was decided on, after the outcome.
    pub subject: String,
    pub details: Vec<DecisionDetail>,
}

/// The parameters that name a tool call best, in the order they are tried.
const SUBJECT_PARAMS: [&str; 5] = ["description", "command", "file_path", "path", "url"];

impl Decision {
    /// The record of a settled approval or of an AskUserQuestion that ended
    /// with an answer, a skip or a timeout; None for anything else.
    pub fn from_entry(entry: &Entry) -> Option<Self> {
        let (outcome, subject, details) = match &entry.kind {
            EntryKind::Approval(settled) => approval_record(settled),
            EntryKind::Tool(tool) if ToolRow::new(tool).is_question() => question_record(tool)?,
            _ => return None,
        };
        Some(Self {
            id: entry.id.clone(),
            run_id: entry.run_id.clone(),
            timestamp: entry.timestamp,
            outcome,
            subject,
            details,
        })
    }
}

fn detail(label: impl Into<String>, value: impl Into<String>) -> DecisionDetail {
    DecisionDetail {
        label: label.into(),
        value: value.into(),
    }
}

/// `Bash: git push` for a command, `Create issue · github` for an MCP call.
fn approval_subject(prompt: &McpPrompt) -> String {
    if prompt.title.is_some() {
        return prompt.header_label();
    }
    SUBJECT_PARAMS
        .iter()
        .find_map(|key| prompt.params.iter().find(|param| param.label == *key))
        .and_then(|param| first_non_empty_line(&param.value))
        .map_or_else(
            || prompt.server.clone(),
            |target| format!("{}: {target}", prompt.server),
        )
}

fn approval_record(settled: &SettledApproval) -> (Outcome, String, Vec<DecisionDetail>) {
    let prompt = &settled.prompt;
    let outcome = match settled.verdict {
        Verdict::Approved => Outcome::Approved,
        Verdict::Declined => Outcome::Declined,
        Verdict::TimedOut => Outcome::TimedOut,
    };
    // A command approval's message only repeats the tool's name.
    let asked = (prompt.message != McpPrompt::tool(&prompt.server, None).message)
        .then(|| detail("Request", prompt.message.clone()));
    let details = asked
        .into_iter()
        .chain(
            prompt
                .params
                .iter()
                .map(|param| detail(param.label.clone(), param.value.clone())),
        )
        .chain(
            settled
                .reason
                .iter()
                .map(|reason| detail("Reason", reason.clone())),
        )
        .collect();
    (outcome, approval_subject(prompt), details)
}

/// `Registry: LobeHub (2 questions)` once answered; the asked questions once skipped.
fn question_record(tool: &ToolUse) -> Option<(Outcome, String, Vec<DecisionDetail>)> {
    let asked = |questions: &[Question]| -> Vec<DecisionDetail> {
        questions
            .iter()
            .map(|q| detail(q.name().to_owned(), q.question.clone()))
            .collect()
    };
    let questions = match &tool.action {
        ActionType::Tool { arguments, .. } => Question::parse_all(arguments.as_ref()),
        _ => Vec::new(),
    };
    let count = |n: usize| match n {
        1 => String::new(),
        n => format!(" ({n} questions)"),
    };
    Some(match QuestionTranscript::derive(tool, false) {
        QuestionTranscript::Answered(pairs) => {
            let first = pairs.first()?;
            // Use the choice's display name in the summary. The expanded
            // answer retains the agent's full label and any recommendation.
            let summary = questions
                .iter()
                .find(|q| q.question == first.question)
                .and_then(|q| q.options.iter().find(|option| option.label == first.answer))
                .map_or(first.answer.as_str(), |option| option.shown().0);
            (
                Outcome::Answered,
                format!("{}: {}{}", first.label, summary, count(pairs.len())),
                pairs
                    .iter()
                    .map(|pair| detail(pair.label.clone(), pair.answer.clone()))
                    .collect(),
            )
        }
        QuestionTranscript::AnsweredWithoutEntries => (
            Outcome::Answered,
            questions
                .first()
                .map_or("Question", |q| q.name())
                .to_owned(),
            asked(&questions),
        ),
        QuestionTranscript::Status { label, status } if status == "Skipped" => {
            (Outcome::Skipped, label, asked(&questions))
        }
        QuestionTranscript::Status { label, status } if status == "Timed out" => {
            (Outcome::TimedOut, label, asked(&questions))
        }
        _ => return None,
    })
}

/// A run of consecutive working entries (thinking, tool calls, the working
/// sentinel) drawn as one collapsible timeline. A settled turn's timeline
/// also holds the interim replies and notices that came between its steps.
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
    /// A tool waits for approval: the header says the run waits for the user.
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

    let mut decisions = Vec::new();
    for entry in entries {
        if let Some(decision) = Decision::from_entry(entry) {
            decisions.push(decision);
            continue;
        }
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
    place_decisions(&mut segments, decisions);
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

/// Where a turn's decisions go: together, in the order they were made (an
/// undated one last), above the timeline that is still working, else after
/// what the turn shows. The log does not say where an approval fell among
/// its entries, so they are not spread through it.
fn place_decisions(segments: &mut Vec<Segment>, mut decisions: Vec<Decision>) {
    decisions.sort_by_key(|decision| (decision.timestamp.is_none(), decision.timestamp));
    let at = match segments.last() {
        Some(Segment::Steps(steps)) if steps.is_live => segments.len() - 1,
        _ => segments.len(),
    };
    segments.splice(at..at, decisions.into_iter().map(Segment::Decision));
}

/// The rows a settled turn leaves outside its timeline: the trailing run of
/// non-empty replies, with any error or system notice among it.
fn is_outcome(segment: &Segment) -> bool {
    match segment {
        Segment::Entry(entry) => match &entry.kind {
            EntryKind::Assistant(text) => !text.trim().is_empty(),
            EntryKind::Error { .. } | EntryKind::System(_) => true,
            _ => false,
        },
        Segment::Steps(_) | Segment::Decision(_) => false,
    }
}

/// A finished turn reads as its answer under one `Worked for …` timeline that
/// folds reasoning, tool calls and interim replies alike, in their order.
/// Left as separate timelines, every interim reply would split the work in
/// two, each half titled with the same duration. What the user decided stays
/// in view: the decisions follow the timeline, one line each.
///
/// A turn with a live timeline (working or waiting for approval) is left as
/// it is, and so is one with no working step before its answer. A turn that
/// never answered folds entirely.
pub fn settle(segments: Vec<Segment>) -> Vec<Segment> {
    let live = segments
        .iter()
        .any(|segment| matches!(segment, Segment::Steps(steps) if steps.is_live));
    if live {
        return segments;
    }
    let (decisions, mut segments): (Vec<Segment>, Vec<Segment>) = segments
        .into_iter()
        .partition(|segment| matches!(segment, Segment::Decision(_)));
    let answer = segments
        .iter()
        .rposition(|segment| !is_outcome(segment))
        .map_or(0, |index| index + 1);
    let has_work = segments[..answer]
        .iter()
        .any(|segment| matches!(segment, Segment::Steps(_)));
    if !has_work {
        segments.splice(answer..answer, decisions);
        return segments;
    }
    let outcome = segments.split_off(answer);
    let entries: Vec<Entry> = segments
        .into_iter()
        .flat_map(|segment| match segment {
            Segment::Entry(entry) => vec![entry],
            Segment::Steps(steps) => steps.entries,
            Segment::Decision(_) => Vec::new(),
        })
        .filter(
            |entry| !matches!(&entry.kind, EntryKind::Assistant(text) if text.trim().is_empty()),
        )
        .collect();
    let label = entries
        .iter()
        .rev()
        .filter(|entry| matches!(entry.kind, EntryKind::Thinking(_)))
        .find_map(|entry| step_summary(&entry.kind))
        .or_else(|| {
            entries
                .iter()
                .rev()
                .find_map(|entry| step_summary(&entry.kind))
        });
    let steps = Steps {
        // Its own id: what the reader opened while the turn ran does not
        // keep the finished turn open.
        id: format!("work:{}", entries[0].id),
        latest_plan: entries
            .iter()
            .rposition(|entry| super::activity::todos(entry).is_some()),
        entries,
        running: false,
        is_live: false,
        awaiting_approval: false,
        label,
    };
    std::iter::once(Segment::Steps(steps))
        .chain(decisions)
        .chain(outcome)
        .collect()
}

/// The one-line label of a working entry; None when it has nothing to show.
pub fn step_summary(kind: &EntryKind) -> Option<String> {
    match kind {
        // The agent's question is named by what it asks, never by the tool.
        EntryKind::Tool(tool) if ToolRow::new(tool).is_question() => {
            let ActionType::Tool { arguments, .. } = &tool.action else {
                return None;
            };
            Question::parse_all(arguments.as_ref())
                .first()
                .map(|question| question.name().to_owned())
        }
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
                    non_empty(path).map(|path| step_path(&path)).or(fallback)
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

/// One hunk of a tool's patch as the card shows it: rows of code with their
/// line numbers, without the patch's file headers or range line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchHunk {
    /// The enclosing scope a range line names after its second `@@`.
    pub heading: Option<String>,
    pub lines: Vec<DiffLine>,
}

impl PatchHunk {
    /// Whether a quiet divider goes above the hunk: between hunks always,
    /// above the first only to name the scope it opens in, never when it
    /// starts at the top of the file.
    pub fn divided(&self, index: usize) -> bool {
        index > 0
            || (self.heading.is_some()
                && self
                    .lines
                    .first()
                    .and_then(|line| line.new_line.or(line.old_line))
                    .is_some_and(|line| line > 1))
    }
}

/// Lines git and `diff -u` print about a file rather than its contents. Only
/// outside a hunk's counted rows: inside one, `--- x` is a deleted `-- x`.
const PATCH_FILE_HEADERS: [&str; 15] = [
    "diff ",
    "index ",
    "--- ",
    "+++ ",
    "old mode ",
    "new mode ",
    "new file mode ",
    "deleted file mode ",
    "similarity index ",
    "dissimilarity index ",
    "rename from ",
    "rename to ",
    "copy from ",
    "copy to ",
    "Binary files ",
];

/// `@@ -old[,count] +new[,count] @@ heading`: starts, counts and heading.
fn hunk_range(line: &str) -> Option<(usize, usize, usize, usize, Option<String>)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, heading) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(' ')?;
    let range = |text: &str| -> Option<(usize, usize)> {
        match text.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = range(old.strip_prefix('-')?)?;
    let (new_start, new_count) = range(new.strip_prefix('+')?)?;
    let heading = heading.trim();
    Some((
        old_start,
        old_count,
        new_start,
        new_count,
        (!heading.is_empty()).then(|| heading.to_owned()),
    ))
}

/// The hunk being read: where its next rows fall and how many it promised.
struct OpenHunk {
    hunk: PatchHunk,
    old: usize,
    new: usize,
    numbered: bool,
    /// Rows the range line promised and not yet read, None when it gave no
    /// counts (a bare `@@`, or rows before any range line).
    left: Option<(usize, usize)>,
}

impl OpenHunk {
    fn counting(&self) -> bool {
        self.left.is_some_and(|(old, new)| old > 0 || new > 0)
    }

    fn push(&mut self, kind: DiffLineKind, text: &str) {
        let on_old = kind != DiffLineKind::Addition;
        let on_new = kind != DiffLineKind::Deletion;
        let number = |at: &mut usize, on: bool| {
            on.then(|| {
                *at += 1;
                *at - 1
            })
        };
        let old_line = number(&mut self.old, on_old).filter(|_| self.numbered);
        let new_line = number(&mut self.new, on_new).filter(|_| self.numbered);
        if let Some((old, new)) = &mut self.left {
            *old = old.saturating_sub(usize::from(on_old));
            *new = new.saturating_sub(usize::from(on_new));
        }
        self.hunk.lines.push(DiffLine {
            kind,
            old_line,
            new_line,
            text: text.to_owned(),
        });
    }

    fn finish(mut self, hunks: &mut Vec<PatchHunk>) {
        // A row the patch's trailing blank line made, where nothing counted it.
        if self.left.is_none() {
            while self
                .hunk
                .lines
                .last()
                .is_some_and(|line| line.kind == DiffLineKind::Context && line.text.is_empty())
            {
                self.hunk.lines.pop();
            }
        }
        if !self.hunk.lines.is_empty() {
            hunks.push(self.hunk);
        }
    }
}

/// The hunks of a unified diff with each row's old and new line numbers (the
/// desktop's transcript reads patches the same way). File headers and
/// `\ No newline at end of file` are dropped. A patch without range lines
/// (`-one\n+three`) is one hunk without numbers, as is every hunk when the
/// tool says its numbers are unreliable.
pub fn parse_unified_diff(patch: &str, has_line_numbers: bool) -> Vec<PatchHunk> {
    let mut hunks = Vec::new();
    let mut open: Option<OpenHunk> = None;
    for line in patch.lines() {
        let counting = open.as_ref().is_some_and(OpenHunk::counting);
        if line.starts_with("@@") {
            if let Some(hunk) = open.take() {
                hunk.finish(&mut hunks);
            }
            let range = hunk_range(line);
            let heading = match &range {
                Some((.., heading)) => heading.clone(),
                // A bare `@@ context` line, as `apply_patch` writes it.
                None => Some(line.trim_start_matches('@').trim().to_owned())
                    .filter(|heading| !heading.is_empty()),
            };
            open = Some(OpenHunk {
                hunk: PatchHunk {
                    heading,
                    lines: Vec::new(),
                },
                old: range.as_ref().map_or(1, |range| range.0),
                new: range.as_ref().map_or(1, |range| range.2),
                numbered: has_line_numbers && range.is_some(),
                left: range.map(|(_, old, _, new, _)| (old, new)),
            });
            continue;
        }
        if line.starts_with('\\') {
            continue;
        }
        if !counting
            && PATCH_FILE_HEADERS
                .iter()
                .any(|header| line.starts_with(header))
        {
            if line.starts_with("diff ") {
                if let Some(hunk) = open.take() {
                    hunk.finish(&mut hunks);
                }
            }
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => (DiffLineKind::Addition, &line[1..]),
            Some('-') => (DiffLineKind::Deletion, &line[1..]),
            Some(' ') => (DiffLineKind::Context, &line[1..]),
            // An editor that trims trailing spaces leaves a blank context row empty.
            None if counting || open.as_ref().is_some_and(|hunk| hunk.left.is_none()) => {
                (DiffLineKind::Context, "")
            }
            _ if counting => (DiffLineKind::Context, line),
            _ => continue,
        };
        open.get_or_insert_with(|| OpenHunk {
            hunk: PatchHunk {
                heading: None,
                lines: Vec::new(),
            },
            old: 1,
            new: 1,
            numbered: false,
            left: None,
        })
        .push(kind, text);
    }
    if let Some(hunk) = open {
        hunk.finish(&mut hunks);
    }
    hunks
}

/// The rows a file change shows: a patch's hunks, or a written file as
/// additions numbered from its first line; a deletion or rename shows none.
pub fn file_change_hunks(change: &FileChange) -> Vec<PatchHunk> {
    match change {
        FileChange::Edit {
            unified_diff,
            has_line_numbers,
        } => parse_unified_diff(unified_diff, *has_line_numbers),
        FileChange::Write { content } => vec![PatchHunk {
            heading: None,
            lines: content
                .lines()
                .enumerate()
                .map(|(index, text)| DiffLine {
                    kind: DiffLineKind::Addition,
                    old_line: None,
                    new_line: Some(index + 1),
                    text: text.to_owned(),
                })
                .collect(),
        }],
        FileChange::Delete | FileChange::Rename { .. } => Vec::new(),
    }
}

pub fn edit_counts(changes: &[FileChange]) -> (usize, usize) {
    let (mut added, mut removed) = (0, 0);
    for line in changes
        .iter()
        .flat_map(file_change_hunks)
        .flat_map(|hunk| hunk.lines)
    {
        match line.kind {
            DiffLineKind::Addition => added += 1,
            DiffLineKind::Deletion => removed += 1,
            DiffLineKind::Context => {}
        }
    }
    (added, removed)
}

/// A file as a step heading names it: the short way when that is relative,
/// else by its name, as the row's pill does (a checkout's absolute path says
/// nothing on the phone).
pub fn step_path(path: &str) -> String {
    let shown = shown_path(path, None);
    if shown.starts_with('/') {
        shown
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(&shown)
            .to_owned()
    } else {
        shown
    }
}

/// Monospace cells a line of code takes: a tab is four, East Asian wide
/// characters and emoji two, everything else one.
pub fn code_columns(text: &str) -> usize {
    text.chars()
        .map(|c| match u32::from(c) {
            0x09 => 4,
            0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1F64F
            | 0x1F900..=0x1F9FF
            | 0x20000..=0x3FFFD => 2,
            _ => 1,
        })
        .sum()
}

/// A file a tool touched, named the short way: relative to its checkout when
/// the phone has resolved it there, else from `~` when it is under a home
/// directory (`/Users/<name>`, `/home/<name>`), else as the tool gave it.
pub fn shown_path(path: &str, checkout_relative: Option<&str>) -> String {
    if let Some(relative) = checkout_relative.filter(|relative| !relative.is_empty()) {
        return relative.to_owned();
    }
    for root in ["/Users/", "/home/"] {
        if let Some((_, rest)) = path
            .strip_prefix(root)
            .and_then(|rest| rest.split_once('/'))
            .filter(|(user, rest)| !user.is_empty() && !rest.is_empty())
        {
            return format!("~/{rest}");
        }
    }
    path.to_owned()
}

/// Each row's tokens for code read in order, carrying `/* … */` comments
/// across rows (the line tokenizer sees one line at a time). The old side
/// (context and deletions) and the new side (context and additions) each
/// keep their own state, as the two files did.
pub fn hunk_tokens(lines: &[DiffLine], path: &str) -> Vec<Vec<Token>> {
    let block_comments = diff::is_code(path) && !path.ends_with(".py");
    // A hunk may start inside a doc comment whose opening is above it.
    let side = |skip: DiffLineKind| {
        let rows = lines
            .iter()
            .filter(|line| line.kind != skip)
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();
        opens_inside_block_comment(&rows)
    };
    let (mut old_open, mut new_open) = (side(DiffLineKind::Addition), side(DiffLineKind::Deletion));
    lines
        .iter()
        .map(|line| {
            if !block_comments {
                return diff::tokenize(&line.text, path);
            }
            let open = match line.kind {
                DiffLineKind::Deletion => old_open,
                _ => new_open,
            };
            let (tokens, still_open) = tokens_with_block_comments(&line.text, path, open);
            match line.kind {
                DiffLineKind::Deletion => old_open = still_open,
                DiffLineKind::Addition => new_open = still_open,
                DiffLineKind::Context => (old_open, new_open) = (still_open, still_open),
            }
            tokens
        })
        .collect()
}

/// Whether rows begin inside a `/* … */` comment whose opening is above
/// them: they read as its continuation (` * …`) up to a row that closes it.
fn opens_inside_block_comment(rows: &[&str]) -> bool {
    for row in rows {
        let row = row.trim_start();
        if row.contains("/*") || !row.starts_with('*') {
            return false;
        }
        if row.contains("*/") {
            return true;
        }
    }
    false
}

/// One line's tokens when it may open, continue or close a block comment;
/// also whether a comment is still open at its end.
fn tokens_with_block_comments(line: &str, path: &str, mut open: bool) -> (Vec<Token>, bool) {
    let comment = |range: std::ops::Range<usize>| Token {
        kind: TokenKind::Comment,
        range,
    };
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < line.len() {
        if open {
            match line[at..].find("*/") {
                Some(end) => {
                    tokens.push(comment(at..at + end + 2));
                    at += end + 2;
                    open = false;
                }
                None => {
                    tokens.push(comment(at..line.len()));
                    return (tokens, true);
                }
            }
            continue;
        }
        let shifted: Vec<Token> = diff::tokenize(&line[at..], path)
            .into_iter()
            .map(|token| Token {
                kind: token.kind,
                range: token.range.start + at..token.range.end + at,
            })
            .collect();
        // A `/*` in code (not in a string or after `//`) opens a block comment.
        let opening = shifted
            .iter()
            .take_while(|token| token.kind != TokenKind::Comment)
            .filter(|token| matches!(token.kind, TokenKind::Plain | TokenKind::Type))
            .find_map(|token| {
                line[token.range.clone()]
                    .find("/*")
                    .map(|offset| token.range.start + offset)
            });
        let Some(start) = opening else {
            tokens.extend(shifted);
            break;
        };
        tokens.extend(shifted.into_iter().filter_map(|token| {
            (token.range.start < start).then(|| Token {
                range: token.range.start..token.range.end.min(start),
                kind: token.kind,
            })
        }));
        match line[start + 2..].find("*/") {
            Some(end) => {
                let end = start + 2 + end + 2;
                tokens.push(comment(start..end));
                at = end;
            }
            None => {
                tokens.push(comment(start..line.len()));
                return (tokens, true);
            }
        }
    }
    (tokens, open)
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
    /// The question's header, else the question.
    pub label: String,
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
                                label: q.name().to_owned(),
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
                        label: k.clone(),
                        answer: a.to_owned(),
                    })
                }));
                return Self::Answered(pairs);
            }
        }
        Self::Status {
            label,
            status: if is_pending {
                "Waiting for your answer"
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

    fn patch_rows(hunk: &PatchHunk) -> Vec<(DiffLineKind, Option<usize>, Option<usize>, &str)> {
        hunk.lines
            .iter()
            .map(|line| (line.kind, line.old_line, line.new_line, line.text.as_str()))
            .collect()
    }

    #[test]
    fn a_patch_reads_as_numbered_rows_without_its_file_headers() {
        let patch = "diff --git a/x.mjs b/x.mjs\nindex 1..2 100644\n\
                     --- a//Users/me/x.mjs\n+++ b//Users/me/x.mjs\n\
                     @@ -10,3 +10,3 @@ export function decode(html)\n keep\n--- i;\n+++ i;\n end\n\
                     \\ No newline at end of file\n\
                     @@ -40,1 +40,2 @@\n tail\n+--flag\n";
        let hunks = parse_unified_diff(patch, true);
        assert_eq!(hunks.len(), 2);
        assert_eq!(
            hunks[0].heading.as_deref(),
            Some("export function decode(html)")
        );
        assert_eq!(
            patch_rows(&hunks[0]),
            vec![
                (DiffLineKind::Context, Some(10), Some(10), "keep"),
                (DiffLineKind::Deletion, Some(11), None, "-- i;"),
                (DiffLineKind::Addition, None, Some(11), "++ i;"),
                (DiffLineKind::Context, Some(12), Some(12), "end"),
            ]
        );
        assert_eq!(
            patch_rows(&hunks[1]),
            vec![
                (DiffLineKind::Context, Some(40), Some(40), "tail"),
                (DiffLineKind::Addition, None, Some(41), "--flag"),
            ]
        );
        assert!(hunks[0].divided(0) && hunks[1].divided(1));
    }

    #[test]
    fn a_patch_without_range_lines_or_reliable_numbers_has_no_numbers() {
        let hunks = parse_unified_diff("-one\n+three", false);
        assert_eq!(
            patch_rows(&hunks[0]),
            vec![
                (DiffLineKind::Deletion, None, None, "one"),
                (DiffLineKind::Addition, None, None, "three"),
            ]
        );
        let hunks = parse_unified_diff("@@ -1,1 +1,1 @@ top\n-a\n+b\n", false);
        assert!(hunks[0].lines.iter().all(|line| line.new_line.is_none()));
        assert!(!hunks[0].divided(0));
    }

    #[test]
    fn a_written_file_is_numbered_additions() {
        let hunks = file_change_hunks(&FileChange::Write {
            content: "a\n\nb\n".into(),
        });
        assert_eq!(
            patch_rows(&hunks[0]),
            vec![
                (DiffLineKind::Addition, None, Some(1), "a"),
                (DiffLineKind::Addition, None, Some(2), ""),
                (DiffLineKind::Addition, None, Some(3), "b"),
            ]
        );
    }

    #[test]
    fn code_columns_count_tabs_and_wide_characters() {
        assert_eq!(code_columns("let a = 1;"), 10);
        assert_eq!(code_columns("\tx"), 5);
        assert_eq!(code_columns("変更 ok"), 7);
    }

    #[test]
    fn paths_read_from_the_checkout_then_the_home_directory() {
        assert_eq!(
            shown_path("/Users/me/workspace/app/src/a.rs", Some("src/a.rs")),
            "src/a.rs"
        );
        assert_eq!(
            shown_path("/Users/me/workspace/curino/radar/parsers.mjs", None),
            "~/workspace/curino/radar/parsers.mjs"
        );
        assert_eq!(shown_path("/home/me/a.rs", None), "~/a.rs");
        assert_eq!(shown_path("/Users/me", None), "/Users/me");
        assert_eq!(shown_path("/etc/hosts", None), "/etc/hosts");
        assert_eq!(shown_path("src/a.rs", None), "src/a.rs");
        assert_eq!(
            step_path("/var/folders/x/worktrees/ch/app/src/a.rs"),
            "a.rs"
        );
        assert_eq!(step_path("/Users/me/notes/a.md"), "~/notes/a.md");
        assert_eq!(step_path("src/a.rs"), "src/a.rs");
    }

    #[test]
    fn a_block_comment_colours_every_row_it_spans_on_its_own_side() {
        let lines = parse_unified_diff(
            "@@ -1,5 +1,5 @@\n /**\n- * old\n+ * new\n  */\n-/* a */ const b = 1;\n+let c = 2;\n",
            true,
        )
        .remove(0)
        .lines;
        let tokens = hunk_tokens(&lines, "parsers.mjs");
        let kind_at = |row: usize, byte: usize| {
            tokens[row]
                .iter()
                .find(|token| token.range.contains(&byte))
                .map(|token| token.kind)
        };
        assert_eq!(kind_at(0, 0), Some(TokenKind::Comment));
        assert_eq!(
            kind_at(1, 3),
            Some(TokenKind::Comment),
            "the deleted row is inside"
        );
        assert_eq!(
            kind_at(2, 3),
            Some(TokenKind::Comment),
            "so is the added one"
        );
        assert_eq!(kind_at(3, 1), Some(TokenKind::Comment));
        assert_eq!(kind_at(4, 0), Some(TokenKind::Comment));
        let keyword = lines[4].text.find("const").unwrap();
        assert_eq!(
            kind_at(4, keyword),
            Some(TokenKind::Keyword),
            "closed mid-row"
        );
        assert_eq!(kind_at(5, 0), Some(TokenKind::Keyword), "nothing left open");
        let inside = parse_unified_diff("@@ -2,3 +2,3 @@\n * parsers for:\n */\n-a\n+b\n", true)
            .remove(0)
            .lines;
        let tokens = hunk_tokens(&inside, "parsers.mjs");
        assert_eq!(
            tokens[0][0].kind,
            TokenKind::Comment,
            "opened above the hunk"
        );
        assert_eq!(tokens[0].len(), 1, "`for` is not a keyword in a comment");
        let plain = hunk_tokens(&lines, "notes.txt");
        assert_eq!(plain[0][0].kind, TokenKind::Plain);
    }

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

    fn settled(verdict: Verdict, reason: Option<&str>) -> EntryKind {
        EntryKind::Approval(Box::new(SettledApproval {
            prompt: McpPrompt::tool(
                "Bash",
                Some(&json!({"command": "git push origin fix\n--force", "timeout": 5})),
            ),
            verdict,
            reason: reason.map(str::to_owned),
        }))
    }

    fn answered_question(answers: Value) -> EntryKind {
        tool(
            question::TOOL_NAME,
            ActionType::Tool {
                tool_name: question::TOOL_NAME.into(),
                arguments: Some(json!({"questions": [
                    {"question": "Where to list it?", "header": "Registry", "options": [{"label": "Acme registry (Recommended)"}]},
                    {"question": "What else?", "header": "Extras", "options": []}
                ]})),
                result: Some(log_types::ToolResult::json(answers)),
            },
            ToolStatus::Success,
        )
    }

    #[test]
    fn a_settled_approval_or_question_reads_as_one_decision_line() {
        let approved = Decision::from_entry(&entry("a", settled(Verdict::Approved, None))).unwrap();
        assert_eq!(approved.outcome, Outcome::Approved);
        assert_eq!(approved.subject, "Bash: git push origin fix");
        assert_eq!(
            approved
                .details
                .iter()
                .map(|d| (d.label.as_str(), d.value.as_str()))
                .collect::<Vec<_>>(),
            [
                ("command", "git push origin fix\n--force"),
                ("timeout", "5")
            ],
            "a command approval's message only repeats the tool"
        );
        let declined =
            Decision::from_entry(&entry("d", settled(Verdict::Declined, Some("Use staging"))))
                .unwrap();
        assert_eq!(declined.outcome.label(), "Declined");
        assert_eq!(
            declined
                .details
                .last()
                .map(|d| (d.label.as_str(), d.value.as_str())),
            Some(("Reason", "Use staging"))
        );
        let mcp = SettledApproval {
            prompt: McpPrompt::parse(Some(&json!({
                "server": "github", "title": "Create issue", "message": "Create an issue?",
                "options": ["allow", "deny"], "params": [{"label": "repo", "value": "acme/app"}]
            })))
            .unwrap(),
            verdict: Verdict::TimedOut,
            reason: None,
        };
        let timed_out =
            Decision::from_entry(&entry("m", EntryKind::Approval(Box::new(mcp)))).unwrap();
        assert_eq!(timed_out.subject, "Create issue · github");
        assert_eq!(timed_out.details[0].value, "Create an issue?");

        let answered = Decision::from_entry(&entry(
            "q",
            answered_question(json!({"answers": {
                "Where to list it?": "Acme registry (Recommended)", "What else?": "A badge"
            }})),
        ))
        .unwrap();
        assert_eq!(answered.outcome.label(), "Answered");
        assert_eq!(answered.subject, "Registry: Acme registry (2 questions)");
        assert_eq!(
            answered
                .details
                .iter()
                .map(|d| (d.label.as_str(), d.value.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Registry", "Acme registry (Recommended)"),
                ("Extras", "A badge")
            ]
        );
        assert_eq!(
            Decision::from_entry(&entry("b", bash("ls", ToolStatus::Success))),
            None,
            "a tool call is not a decision"
        );
    }

    #[test]
    fn a_finished_turn_keeps_its_decisions_in_view_after_its_folded_work() {
        let entries = [
            entry("p", EntryKind::User("Fix the redirect and push".into())),
            entry("t", EntryKind::Thinking("Reading".into())),
            entry("b1", bash("git commit", ToolStatus::Success)),
            entry("push", settled(Verdict::Approved, None)),
            entry(
                "i",
                EntryKind::Assistant("Pushed; the database next.".into()),
            ),
            entry("b2", bash("psql", ToolStatus::Denied { reason: None })),
            entry("db", settled(Verdict::Declined, Some("Use staging"))),
            entry("a", EntryKind::Assistant("Checked on staging.".into())),
        ];
        let unsettled = &turns(&entries, None)[0];
        let ids: Vec<&str> = unsettled.segments.iter().map(Segment::id).collect();
        assert_eq!(
            ids,
            ["steps:t", "i", "steps:b2", "a", "push", "db"],
            "the decisions stay together and do not split the work"
        );
        let mut live = entries.to_vec();
        live.push(entry("l", EntryKind::Loading(String::new())));
        let ids: Vec<String> = turns(&live, None)
            .remove(0)
            .settled()
            .segments
            .iter()
            .map(|segment| segment.id().to_owned())
            .collect();
        assert_eq!(
            ids,
            ["steps:t", "i", "steps:b2", "a", "push", "db", "steps:l"],
            "while the turn works, they sit above its live timeline"
        );
        let settled = turns(&entries, None).remove(0).settled();
        let ids: Vec<&str> = settled.segments.iter().map(Segment::id).collect();
        assert_eq!(ids, ["work:t", "push", "db", "a"]);
        let Segment::Steps(work) = &settled.segments[0] else {
            panic!()
        };
        assert_eq!(
            work.entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["t", "b1", "i", "b2"]
        );
        assert_eq!(settled.run_id(), Some("r"));
    }

    #[test]
    fn a_question_step_is_named_by_its_question_not_the_tool() {
        let pending = tool(
            question::TOOL_NAME,
            ActionType::Tool {
                tool_name: question::TOOL_NAME.into(),
                arguments: Some(json!({"questions": [
                    {"question": "Where to list it?", "header": "Registry", "options": [{"label": "Acme registry (Recommended)"}]}
                ]})),
                result: None,
            },
            ToolStatus::PendingApproval {
                approval_id: "q".into(),
                requested_at: String::new(),
                timeout_at: String::new(),
            },
        );
        assert_eq!(step_summary(&pending).as_deref(), Some("Registry"));
        assert_eq!(Decision::from_entry(&entry("q", pending)), None);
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
                status: "Waiting for your answer".into()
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
        assert_eq!(
            answered,
            QuestionTranscript::Answered(vec![
                Answered {
                    question: "Which?".into(),
                    label: "Pick".into(),
                    answer: "A".into()
                },
                Answered {
                    question: "Extra".into(),
                    label: "Extra".into(),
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
        let notice = CollapsibleNotice { text: "one\ntwo" };
        assert_eq!(notice.shown(false), "one");
        assert_eq!(notice.shown(true), "one\ntwo");
    }
}

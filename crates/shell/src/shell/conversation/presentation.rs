use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, px, relative, Animation, AnimationExt as _, AnyElement, Div, FontStyle, HighlightStyle,
    SharedString, StrikethroughStyle, StyledText, UnderlineStyle,
};
use ui_core::i18n::{Locale, TranslationKey as T};

use super::plan;
use crate::motion::{framer_ease_out, framer_spring_no_bounce_progress};
use crate::palette as p;
use crate::shell::conversation::markdown::{looks_like_conversation_file_path, safe_external_url};
use crate::shell::{
    ApprovalRowGeometry, ApprovalSelectionBoundaryKind, ApprovalSelectionBoundaryTransition,
    ConversationLinkAction, ConversationMarkdownDocument, CONVERSATION_BODY_FONT_SIZE,
    CONVERSATION_BODY_LINE_HEIGHT,
};

#[derive(Clone)]
pub(in crate::shell) struct RichConversationRow {
    pub(in crate::shell) group_key: String,
    pub(in crate::shell) kind: RichConversationRowKind,
    pub(in crate::shell) search_text: String,
    pub(in crate::shell) spacing_after: f32,
}

impl PartialEq for RichConversationRow {
    fn eq(&self, other: &Self) -> bool {
        let assistant_blocks = matches!(
            (&self.kind, &other.kind),
            (
                RichConversationRowKind::AssistantBlock { .. },
                RichConversationRowKind::AssistantBlock { .. }
            )
        );
        self.group_key == other.group_key
            && self.kind == other.kind
            && self.spacing_after == other.spacing_after
            // The first assistant block's search text contains the complete
            // answer. Comparing it would invalidate the message from block
            // zero on every append; find state is recomputed separately.
            && (assistant_blocks || self.search_text == other.search_text)
    }
}

#[derive(Clone)]
pub(in crate::shell) enum RichConversationRowKind {
    User(Arc<backend_protocol::DisplayEntry>),
    Entry {
        entry: Arc<backend_protocol::DisplayEntry>,
        show_actions: bool,
        allow_fork: bool,
        turn_timestamp: Option<String>,
    },
    AssistantBlock {
        entry: Arc<backend_protocol::DisplayEntry>,
        markdown: Arc<ConversationMarkdownDocument>,
        block_index: Option<usize>,
        actions_owner: bool,
        show_actions: bool,
        allow_fork: bool,
        turn_timestamp: Option<String>,
    },
    ThinkingSteps {
        key: String,
        entries: Vec<backend_protocol::DisplayEntry>,
        live: bool,
        awaiting_approval: bool,
        label: Option<String>,
    },
    /// A row an automation's runs add: a divider, a folded run, a failure.
    AutomationRun(crate::shell::automations::AutomationTimelineRow),
    /// The centered time above a request that starts a new stretch of the
    /// conversation; holds the request's wire timestamp.
    TurnTime(String),
}

impl PartialEq for RichConversationRowKind {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::User(left), Self::User(right)) => left == right,
            (
                Self::Entry {
                    entry: left_entry,
                    show_actions: left_show_actions,
                    allow_fork: left_allow_fork,
                    turn_timestamp: left_turn_timestamp,
                },
                Self::Entry {
                    entry: right_entry,
                    show_actions: right_show_actions,
                    allow_fork: right_allow_fork,
                    turn_timestamp: right_turn_timestamp,
                },
            ) => {
                left_entry == right_entry
                    && left_show_actions == right_show_actions
                    && left_allow_fork == right_allow_fork
                    && left_turn_timestamp == right_turn_timestamp
            }
            (
                Self::AssistantBlock {
                    entry: left_entry,
                    markdown: left_markdown,
                    block_index: left_block_index,
                    actions_owner: left_actions_owner,
                    show_actions: left_show_actions,
                    allow_fork: left_allow_fork,
                    turn_timestamp: left_turn_timestamp,
                },
                Self::AssistantBlock {
                    entry: right_entry,
                    markdown: right_markdown,
                    block_index: right_block_index,
                    actions_owner: right_actions_owner,
                    show_actions: right_show_actions,
                    allow_fork: right_allow_fork,
                    turn_timestamp: right_turn_timestamp,
                },
            ) => {
                let left_block = left_block_index.and_then(|index| left_markdown.blocks.get(index));
                let right_block =
                    right_block_index.and_then(|index| right_markdown.blocks.get(index));
                left_entry.key == right_entry.key
                    && left_entry.run_id == right_entry.run_id
                    && left_block_index == right_block_index
                    && left_block == right_block
                    && left_actions_owner == right_actions_owner
                    && left_show_actions == right_show_actions
                    && left_allow_fork == right_allow_fork
                    && left_turn_timestamp == right_turn_timestamp
                    // The action row copies the complete answer, so it must
                    // still update when an append creates no new visual block.
                    && (!*left_show_actions
                        || left_markdown.content == right_markdown.content)
            }
            (
                Self::ThinkingSteps {
                    key: left_key,
                    entries: left_entries,
                    live: left_live,
                    awaiting_approval: left_awaiting_approval,
                    label: left_label,
                },
                Self::ThinkingSteps {
                    key: right_key,
                    entries: right_entries,
                    live: right_live,
                    awaiting_approval: right_awaiting_approval,
                    label: right_label,
                },
            ) => {
                left_key == right_key
                    && left_entries == right_entries
                    && left_live == right_live
                    && left_awaiting_approval == right_awaiting_approval
                    && left_label == right_label
            }
            (Self::AutomationRun(left), Self::AutomationRun(right)) => left == right,
            (Self::TurnTime(left), Self::TurnTime(right)) => left == right,
            _ => false,
        }
    }
}

pub(in crate::shell) fn archive_relative_time(
    then: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let minutes = (now - then).num_minutes().max(0);
    if minutes < 1 {
        "now".into()
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if minutes < 60 * 24 {
        format!("{}h", minutes / 60)
    } else if minutes < 60 * 24 * 7 {
        format!("{}d", minutes / (60 * 24))
    } else if minutes < 60 * 24 * 30 {
        format!("{}w", minutes / (60 * 24 * 7))
    } else if minutes < 60 * 24 * 365 {
        format!("{}mo", minutes / (60 * 24 * 30))
    } else {
        format!("{}y", minutes / (60 * 24 * 365))
    }
}

pub(in crate::shell) fn selection_highlight_style() -> HighlightStyle {
    HighlightStyle {
        background_color: Some(p::primary_alpha(0.28).into()),
        ..Default::default()
    }
}

/// Fold the selection band into `runs`, which must be sorted and
/// non-overlapping, keeping the result sorted and non-overlapping.
///
/// `StyledText::with_highlights` turns its input into consecutive text runs by
/// walking the ranges in order, so an out-of-order or overlapping range makes
/// the run lengths disagree with the text: the shaper then slices the string at
/// offsets that need not be character boundaries.
pub(in crate::shell) fn highlights_with_selection(
    runs: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    highlights_with_overlay(runs, selected, selection_highlight_style())
}

pub(in crate::shell) fn highlights_with_overlay(
    runs: Vec<(Range<usize>, HighlightStyle)>,
    selected: Option<Range<usize>>,
    selection_style: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let Some(selected) = selected.filter(|range| !range.is_empty()) else {
        return runs;
    };
    let mut merged = Vec::with_capacity(runs.len() + 2);
    // Start of the selected bytes no emitted run covers yet.
    let mut pending = selected.start;
    for (range, style) in runs {
        if range.is_empty() {
            continue;
        }
        let overlap = range.start.max(selected.start)..range.end.min(selected.end);
        let gap_end = if overlap.is_empty() {
            range.start.min(selected.end)
        } else {
            overlap.start
        };
        if pending < gap_end {
            merged.push((pending..gap_end, selection_style));
            pending = gap_end;
        }
        if overlap.is_empty() {
            merged.push((range, style));
            continue;
        }
        if range.start < overlap.start {
            merged.push((range.start..overlap.start, style));
        }
        merged.push((
            overlap.clone(),
            HighlightStyle {
                background_color: selection_style.background_color,
                ..style
            },
        ));
        pending = overlap.end;
        if overlap.end < range.end {
            merged.push((overlap.end..range.end, style));
        }
    }
    if pending < selected.end {
        merged.push((pending..selected.end, selection_style));
    }
    merged
}

pub(in crate::shell) fn ansi_log_highlight_runs(
    parsed: &terminal_core::AnsiText,
    fallback_foreground: gpui::Rgba,
    fallback_background: gpui::Rgba,
) -> Vec<(Range<usize>, HighlightStyle)> {
    parsed
        .spans
        .iter()
        .filter_map(|span| {
            if span.range.is_empty() {
                return None;
            }
            let mut foreground =
                ansi_log_color(span.style.foreground).unwrap_or(fallback_foreground);
            let mut background = ansi_log_color(span.style.background);
            if span.style.inverse {
                let original_foreground = foreground;
                foreground = background.unwrap_or(fallback_background);
                background = Some(original_foreground);
            }
            Some((
                span.range.clone(),
                HighlightStyle {
                    color: Some(foreground.into()),
                    font_weight: span.style.bold.then_some(gpui::FontWeight::BOLD),
                    font_style: span.style.italic.then_some(FontStyle::Italic),
                    background_color: background.map(Into::into),
                    underline: span.style.underline.then_some(UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(foreground.into()),
                        wavy: false,
                    }),
                    strikethrough: span.style.strikethrough.then_some(StrikethroughStyle {
                        thickness: px(1.0),
                        color: Some(foreground.into()),
                    }),
                    fade_out: span.style.dim.then_some(0.35),
                },
            ))
        })
        .collect::<Vec<_>>()
}

pub(in crate::shell) fn ansi_log_color(color: terminal_core::Color) -> Option<gpui::Rgba> {
    match color {
        terminal_core::Color::Default => None,
        terminal_core::Color::Indexed(index) => Some(ansi_log_indexed_color(index)),
        terminal_core::Color::Rgb(red, green, blue) => Some(p::hex(
            (u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue),
        )),
    }
}

pub(in crate::shell) fn ansi_log_indexed_color(index: u8) -> gpui::Rgba {
    const ANSI: [u32; 16] = [
        0x1B1D23, 0xE06C75, 0x98C379, 0xE5C07B, 0x61AFEF, 0xC678DD, 0x56B6C2, 0xD7DAE0, 0x5C6370,
        0xFF7A85, 0xB3D68C, 0xF2D38A, 0x78B9F2, 0xD79AE8, 0x76CDD5, 0xFFFFFF,
    ];
    if let Some(color) = ANSI.get(usize::from(index)) {
        return p::hex(*color);
    }
    if index >= 232 {
        let channel = 8 + u32::from(index - 232) * 10;
        return p::hex((channel << 16) | (channel << 8) | channel);
    }
    let cube = index.saturating_sub(16);
    let channel = |value: u8| {
        if value == 0 {
            0
        } else {
            55 + u32::from(value) * 40
        }
    };
    let red = cube / 36;
    let green = (cube % 36) / 6;
    let blue = cube % 6;
    p::hex((channel(red) << 16) | (channel(green) << 8) | channel(blue))
}

pub(in crate::shell) fn message_action_transition_opacity(visible: bool, progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    if visible {
        progress
    } else {
        1.0 - progress
    }
}

pub(in crate::shell) fn archive_press_scale(from: f32, to: f32, progress: f32) -> f32 {
    from + (to - from) * progress.clamp(0.0, 1.0)
}

pub(in crate::shell) fn approval_selection_boundary(
    before: &[bool],
    after: &[bool],
) -> Option<(ApprovalSelectionBoundaryKind, usize)> {
    if before.len() != after.len() || before.len() < 3 {
        return None;
    }
    let mut changed = before
        .iter()
        .zip(after)
        .enumerate()
        .filter_map(|(index, (before, after))| (before != after).then_some(index));
    let gap_index = changed.next()?;
    if changed.next().is_some() || gap_index == 0 || gap_index + 1 >= before.len() {
        return None;
    }
    if !before[gap_index] && after[gap_index] && before[gap_index - 1] && before[gap_index + 1] {
        Some((ApprovalSelectionBoundaryKind::Merge, gap_index))
    } else if before[gap_index] && !after[gap_index] && after[gap_index - 1] && after[gap_index + 1]
    {
        Some((ApprovalSelectionBoundaryKind::Split, gap_index))
    } else {
        None
    }
}

pub(in crate::shell) fn approval_selected_row_flags(
    question: &crate::approval_ui::UserQuestion,
    selected: &[String],
    other: &str,
) -> Vec<bool> {
    question
        .options
        .iter()
        .map(|option| selected.contains(&option.label))
        .chain(std::iter::once(!other.is_empty()))
        .collect()
}

pub(in crate::shell) fn approval_selection_boundary_values(
    kind: ApprovalSelectionBoundaryKind,
    from_coverage: f32,
    from_inner_radius: f32,
    elapsed_ms: f32,
) -> (f32, f32) {
    const EDGE_DURATION_MS: f32 = 160.0;
    const MERGE_CORNER_DELAY_MS: f32 = 70.0;
    const CORNER_RADIUS: f32 = 6.0;
    let edge_progress = framer_spring_no_bounce_progress(elapsed_ms / EDGE_DURATION_MS);
    let (coverage_target, radius_target, corner_delay) = match kind {
        ApprovalSelectionBoundaryKind::Merge => (1.0, 0.0, MERGE_CORNER_DELAY_MS),
        ApprovalSelectionBoundaryKind::Split => (0.0, CORNER_RADIUS, 0.0),
    };
    let corner_progress =
        framer_spring_no_bounce_progress((elapsed_ms - corner_delay).max(0.0) / EDGE_DURATION_MS);
    (
        from_coverage + (coverage_target - from_coverage) * edge_progress,
        from_inner_radius + (radius_target - from_inner_radius) * corner_progress,
    )
}

pub(in crate::shell) fn approval_selection_boundary_background(
    approval_id: &str,
    question_index: usize,
    transition: ApprovalSelectionBoundaryTransition,
    alpha: f32,
) -> AnyElement {
    let duration_ms = match transition.kind {
        ApprovalSelectionBoundaryKind::Merge => 230,
        ApprovalSelectionBoundaryKind::Split => 160,
    };
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .with_animation(
            SharedString::from(format!(
                "approval-merge-split-{approval_id}-{question_index}-{}-{}",
                transition.gap_index, transition.generation
            )),
            Animation::new(Duration::from_millis(duration_ms)),
            move |background, progress| {
                let (coverage, inner_radius) = approval_selection_boundary_values(
                    transition.kind,
                    transition.from_coverage,
                    transition.from_inner_radius,
                    progress * duration_ms as f32,
                );
                let half = relative(coverage.clamp(0.0, 1.0) * 0.5);
                background
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top_0()
                            .h(half)
                            .rounded_b(px(inner_radius.max(0.0)))
                            .bg(p::primary_alpha(alpha)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(half)
                            .rounded_t(px(inner_radius.max(0.0)))
                            .bg(p::primary_alpha(alpha)),
                    )
            },
        )
        .into_any_element()
}

pub(in crate::shell) fn approval_hover_geometry(
    from: ApprovalRowGeometry,
    to: ApprovalRowGeometry,
    progress: f32,
) -> ApprovalRowGeometry {
    let progress = framer_spring_no_bounce_progress(progress);
    ApprovalRowGeometry {
        top: from.top + (to.top - from.top) * progress,
        left: from.left + (to.left - from.left) * progress,
        width: from.width + (to.width - from.width) * progress,
        height: from.height + (to.height - from.height) * progress,
    }
}

pub(in crate::shell) fn approval_hover_opacity(
    from: f32,
    target_visible: bool,
    progress: f32,
) -> f32 {
    let target = if target_visible { 1.0 } else { 0.0 };
    from + (target - from) * framer_ease_out(progress)
}

pub(in crate::shell) fn approval_question_spring_progress(progress: f32) -> f32 {
    crate::motion::framer_spring_bounce_progress(progress)
}

pub(in crate::shell) fn approval_question_transition_height(
    from: f32,
    to: f32,
    progress: f32,
) -> f32 {
    from + (to - from) * approval_question_spring_progress(progress)
}

pub(in crate::shell) fn thinking_shimmer_color(
    base: gpui::Rgba,
    highlight: gpui::Rgba,
    character_index: usize,
    character_count: usize,
    progress: f32,
) -> gpui::Rgba {
    let position = (character_index as f32 + 0.5) / character_count.max(1) as f32;
    // chro-orig animates a 250%-wide background from 100% to 0%. In container
    // coordinates that moves the highlight center from -25% to 125%, left to
    // right. Its spread is `character_count * 2px`; 0.285 is the equivalent
    // normalized spread for the 13px Inter label used by ThinkingSteps.
    let center = -0.25 + progress.clamp(0.0, 1.0) * 1.5;
    let distance = (position - center).abs();
    let amount = (1.0 - distance / 0.285).clamp(0.0, 1.0);
    gpui::Rgba {
        r: base.r + (highlight.r - base.r) * amount,
        g: base.g + (highlight.g - base.g) * amount,
        b: base.b + (highlight.b - base.b) * amount,
        a: base.a + (highlight.a - base.a) * amount,
    }
}

/// The shimmer as one highlight per character over a single string, so the
/// label is shaped as one line that wraps, clamps and ellipsizes like any
/// other activity text instead of a row of glyph boxes that overflow the
/// column.
pub(in crate::shell) fn shimmer_highlights(
    text: &str,
    base: gpui::Rgba,
    highlight: gpui::Rgba,
    progress: f32,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let character_count = text.chars().count().max(1);
    text.char_indices()
        .enumerate()
        .map(|(index, (start, character))| {
            let color = thinking_shimmer_color(base, highlight, index, character_count, progress);
            (
                start..start + character.len_utf8(),
                HighlightStyle {
                    color: Some(color.into()),
                    ..Default::default()
                },
            )
        })
        .collect()
}

pub(in crate::shell) fn transcript_control_click(event: &gpui::ClickEvent) -> bool {
    match event {
        gpui::ClickEvent::Keyboard(event) => thinking_toggle_key(match event.button {
            gpui::KeyboardButton::Enter => "enter",
            gpui::KeyboardButton::Space => "space",
        }),
        _ => event.standard_click(),
    }
}

pub(in crate::shell) fn thinking_toggle_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "enter" | "return" | "space" | " "
    )
}

pub(in crate::shell) fn run_with_model_info(content: &str) -> Option<(&str, Option<&str>)> {
    let detail = content.strip_prefix("Run with ")?;
    let (model, effort) = detail
        .split_once(" reasoning effort: ")
        .map_or((detail, None), |(model, effort)| (model, Some(effort)));
    (!model.is_empty() && effort.is_none_or(|effort| !effort.is_empty())).then_some((model, effort))
}

pub(in crate::shell) fn is_compact_system_annotation(content: &str) -> bool {
    content.trim().eq_ignore_ascii_case("Context compacted")
}

/// Strip the transport shell from the one-line tool summary. The untouched
/// command remains available in the expanded detail.
pub(in crate::shell) fn command_preview(command: &str) -> Option<String> {
    let first_line = command.lines().find(|line| !line.trim().is_empty())?.trim();
    let first_line = first_line.strip_prefix("$ ").unwrap_or(first_line).trim();
    let mut preview = first_line;
    for prefix in [
        "/bin/zsh -lc ",
        "/bin/bash -lc ",
        "/bin/sh -lc ",
        "zsh -lc ",
        "bash -lc ",
        "sh -lc ",
        "/bin/zsh -c ",
        "/bin/bash -c ",
        "/bin/sh -c ",
        "zsh -c ",
        "bash -c ",
        "sh -c ",
    ] {
        if let Some(inner) = preview.strip_prefix(prefix) {
            preview = inner.trim();
            break;
        }
    }

    let quote = preview.as_bytes().first().copied();
    if preview.len() >= 2
        && matches!(quote, Some(b'\'' | b'"'))
        && preview.as_bytes().last().copied() == quote
    {
        preview = &preview[1..preview.len() - 1];
    }

    let preview = preview.trim();
    (!preview.is_empty()).then(|| preview.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivitySummaryKind {
    Thought,
    Command,
    FileEdit,
    FileRead,
    Search,
    PlanStep,
    ToolCall,
}

fn activity_summary_kind(entry: &backend_protocol::NormalizedEntry) -> Option<ActivitySummaryKind> {
    use backend_protocol::{ActionType, NormalizedEntryType};

    match &entry.entry_type {
        NormalizedEntryType::Thinking => Some(ActivitySummaryKind::Thought),
        NormalizedEntryType::ToolUse { action_type, .. } => Some(match action_type.as_ref() {
            ActionType::CommandRun { .. } => ActivitySummaryKind::Command,
            ActionType::FileEdit { .. } => ActivitySummaryKind::FileEdit,
            ActionType::FileRead { .. } => ActivitySummaryKind::FileRead,
            ActionType::Search { .. } | ActionType::WebFetch { .. } => ActivitySummaryKind::Search,
            ActionType::PlanPresentation { .. } | ActionType::TodoManagement { .. } => {
                ActivitySummaryKind::PlanStep
            }
            ActionType::TaskCreate { .. }
            | ActionType::Tool { .. }
            | ActionType::Other { .. }
            | ActionType::Unknown => ActivitySummaryKind::ToolCall,
        }),
        _ => None,
    }
}

fn activity_summary_noun(kind: ActivitySummaryKind, count: usize, locale: Locale) -> &'static str {
    if locale == Locale::Ja {
        return match kind {
            ActivitySummaryKind::Thought => "思考",
            ActivitySummaryKind::Command => "コマンド",
            ActivitySummaryKind::FileEdit => "ファイルの編集",
            ActivitySummaryKind::FileRead => "ファイル読み込み",
            ActivitySummaryKind::Search => "検索",
            ActivitySummaryKind::PlanStep => "計画のステップ",
            ActivitySummaryKind::ToolCall => "ツールの呼び出し",
        };
    }
    match (kind, count == 1) {
        (ActivitySummaryKind::Thought, true) => "thought",
        (ActivitySummaryKind::Thought, false) => "thoughts",
        (ActivitySummaryKind::Command, true) => "command",
        (ActivitySummaryKind::Command, false) => "commands",
        (ActivitySummaryKind::FileEdit, true) => "file edit",
        (ActivitySummaryKind::FileEdit, false) => "file edits",
        (ActivitySummaryKind::FileRead, true) => "file read",
        (ActivitySummaryKind::FileRead, false) => "file reads",
        (ActivitySummaryKind::Search, true) => "search",
        (ActivitySummaryKind::Search, false) => "searches",
        (ActivitySummaryKind::PlanStep, true) => "plan step",
        (ActivitySummaryKind::PlanStep, false) => "plan steps",
        (ActivitySummaryKind::ToolCall, true) => "tool call",
        (ActivitySummaryKind::ToolCall, false) => "tool calls",
    }
}

/// The verb an activity row is scanned by, at the stronger of the two greys:
/// the leading word of `Run <summary>` or of `Ran 20 commands`.
pub(in crate::shell) fn activity_step_verb(label: StyledText) -> Div {
    div().flex_none().text_color(p::muted()).child(label)
}

/// Everything after the verb, one line, quieter, truncated when it overflows.
///
/// The pointer resolves against the glyphs that were actually shaped, so a
/// summary wider than its column selects and copies as the truncated line the
/// reader sees. The whole command stays reachable in the step's detail card.
///
/// The one-line limit comes from clamping a wrapping line rather than from
/// turning wrapping off. A line that never wraps is shaped once, at the width
/// its first measurement sees, and that shaping is reused for every later
/// measurement, so the narrower box the row finally gives it paints the whole
/// summary and cuts it mid-glyph with no ellipsis. A wrapping line is reshaped
/// whenever its width changes, which is what lets the ellipsis land inside the
/// column; the clamp keeps it to the single line the row is tall enough for.
pub(in crate::shell) fn activity_step_detail(label: StyledText) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .line_clamp(1)
        .text_ellipsis()
        .text_color(p::quiet_text())
        .child(label)
}

/// A step label split into the verb the reader scans for and the detail that
/// follows it, so the two can be painted at different weights of grey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::shell) struct ActivityLabel {
    pub verb: String,
    pub detail: String,
}

/// The status a tool step shows within its turn. A step a finished turn left
/// without a result is not running any more: it reads as run, as its group
/// heading does, and an approval it was waiting on as timed out.
pub(in crate::shell) fn tool_status_in_turn(
    status: &backend_protocol::NormalizedToolStatus,
    live: bool,
) -> backend_protocol::NormalizedToolStatus {
    match status {
        backend_protocol::NormalizedToolStatus::Created if !live => {
            backend_protocol::NormalizedToolStatus::Success
        }
        backend_protocol::NormalizedToolStatus::PendingApproval { .. } if !live => {
            backend_protocol::NormalizedToolStatus::TimedOut
        }
        status => status.clone(),
    }
}

/// Whether a tool step has not reached a result yet: still executing or
/// waiting on an approval.
fn tool_step_in_flight(status: &backend_protocol::NormalizedToolStatus) -> bool {
    matches!(
        status,
        backend_protocol::NormalizedToolStatus::Created
            | backend_protocol::NormalizedToolStatus::PendingApproval { .. }
    )
}

/// Activity cluster title. Loading sentinels do not count as work; the
/// remaining activity kinds are counted in their first-seen order.
///
/// The verb follows the group's own steps, not the turn: a live turn whose
/// listed commands have all returned reads "Ran", the same tense as each row
/// under it. A step a finished turn left without a result is not running.
pub(in crate::shell) fn activity_group_summary(
    entries: &[backend_protocol::DisplayEntry],
    live: bool,
    locale: Locale,
) -> Option<ActivityLabel> {
    let mut counts: Vec<(ActivitySummaryKind, usize)> = Vec::new();
    for kind in entries
        .iter()
        .filter_map(backend_protocol::DisplayEntry::normalized)
        .filter_map(activity_summary_kind)
    {
        if let Some((_, count)) = counts.iter_mut().find(|(candidate, _)| *candidate == kind) {
            *count += 1;
        } else {
            counts.push((kind, 1));
        }
    }
    if counts.is_empty() {
        return None;
    }

    if counts.iter().all(|(kind, _)| {
        matches!(
            kind,
            ActivitySummaryKind::FileRead | ActivitySummaryKind::Search
        )
    }) {
        let ja = locale == Locale::Ja;
        counts.sort_by_key(|(kind, _)| *kind == ActivitySummaryKind::Search);
        let detail = counts
            .into_iter()
            .map(
                |(kind, n)| match (ja, kind == ActivitySummaryKind::FileRead) {
                    (true, true) => format!("{n} ファイル"),
                    (true, false) => format!("検索 {n} 件"),
                    (false, true) => format!("{n} file{}", if n == 1 { "" } else { "s" }),
                    (false, false) => format!("{n} search{}", if n == 1 { "" } else { "es" }),
                },
            )
            .collect::<Vec<_>>()
            .join(if ja { "・" } else { ", " });
        return Some(ActivityLabel {
            verb: if ja { "を確認" } else { "Explored" }.into(),
            detail,
        });
    }
    let activities = counts
        .into_iter()
        .map(|(kind, count)| {
            let noun = activity_summary_noun(kind, count, locale);
            if locale == Locale::Ja {
                format!("{noun} {count} 件")
            } else {
                format!("{count} {noun}")
            }
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let live = live
        && entries
            .iter()
            .filter_map(backend_protocol::DisplayEntry::normalized)
            .any(|entry| {
                matches!(
                    &entry.entry_type,
                    backend_protocol::NormalizedEntryType::ToolUse { status, .. }
                        if tool_step_in_flight(status)
                )
            });
    let verb = if locale == Locale::Ja {
        if live {
            "実行中"
        } else {
            "実行済み"
        }
    } else if live {
        locale.original_text(T::StateRunning)
    } else {
        "Ran"
    };
    Some(ActivityLabel {
        verb: verb.to_string(),
        detail: activities,
    })
}

/// Verb that opens a step line. A finished step is narrated in the past
/// tense so it reads with the group heading above it ("Ran 10 commands" over
/// "Ran pwd"); a step still in flight keeps the present tense.
pub(in crate::shell) fn tool_action_label(
    action: &backend_protocol::ActionType,
    tool_name: &str,
    status: &backend_protocol::NormalizedToolStatus,
    locale: Locale,
) -> String {
    let settled = !tool_step_in_flight(status);
    let standard = |english: &str, japanese: &str| {
        if locale == Locale::Ja {
            japanese
        } else {
            english
        }
        .to_string()
    };
    match action {
        backend_protocol::ActionType::FileRead { .. } => standard("Read", "読み込み"),
        backend_protocol::ActionType::FileEdit { .. } => {
            standard(if settled { "Edited" } else { "Edit" }, "編集")
        }
        backend_protocol::ActionType::CommandRun { .. } => {
            if locale == Locale::Ja {
                if settled { "実行" } else { "実行中" }.to_string()
            } else if settled {
                "Ran".to_string()
            } else {
                locale.original_text(T::StateRunning).to_string()
            }
        }
        backend_protocol::ActionType::Search { .. }
        | backend_protocol::ActionType::WebFetch { .. } => {
            locale.original_text(T::OpenCommandPalette).to_string()
        }
        backend_protocol::ActionType::TodoManagement { .. }
        | backend_protocol::ActionType::PlanPresentation { .. } => {
            if locale == Locale::Ja {
                "計画".into()
            } else {
                locale.original_text(T::PlanLabel).to_string()
            }
        }
        backend_protocol::ActionType::TaskCreate { .. } => standard("Use", "使用"),
        backend_protocol::ActionType::Tool {
            tool_name: inner_name,
            ..
        } => {
            let name = if inner_name.trim().is_empty() {
                tool_name
            } else {
                inner_name
            };
            name.rsplit([':', '.', '/'])
                .next()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(if locale == Locale::Ja {
                    "使用"
                } else {
                    "Use"
                })
                .to_string()
        }
        backend_protocol::ActionType::Other { .. } | backend_protocol::ActionType::Unknown => {
            if tool_name.trim().is_empty() {
                standard("Use", "使用")
            } else {
                tool_name.to_string()
            }
        }
    }
}

/// A wire timestamp in the reader's time zone.
pub(in crate::shell) fn local_message_time(
    timestamp: &str,
) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|parsed| parsed.with_timezone(&chrono::Local))
}

/// The time beside a message's actions: `May 25, 4:53 PM` / `5月25日 16:53`.
/// The year is written only when it is not the current one.
pub(in crate::shell) fn message_time_label<Tz: chrono::TimeZone>(
    time: &chrono::DateTime<Tz>,
    now: &chrono::DateTime<Tz>,
    locale: Locale,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike as _;
    let this_year = time.year() == now.year();
    match (locale, this_year) {
        (Locale::En, true) => time.format("%b %-d, %-I:%M %p"),
        (Locale::En, false) => time.format("%b %-d, %Y, %-I:%M %p"),
        (Locale::Ja, true) => time.format("%-m月%-d日 %H:%M"),
        (Locale::Ja, false) => time.format("%Y年%-m月%-d日 %H:%M"),
    }
    .to_string()
}

/// The centered line above a turn that starts after a pause:
/// `Tue, Nov 17 at 11:57 PM` / `11月17日(火) 23:57`.
pub(in crate::shell) fn turn_time_label<Tz: chrono::TimeZone>(
    time: &chrono::DateTime<Tz>,
    now: &chrono::DateTime<Tz>,
    locale: Locale,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    use chrono::Datelike as _;
    let this_year = time.year() == now.year();
    match locale {
        Locale::En if this_year => time.format("%a, %b %-d at %-I:%M %p").to_string(),
        Locale::En => time.format("%a, %b %-d, %Y at %-I:%M %p").to_string(),
        Locale::Ja => {
            const WEEKDAYS: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];
            let weekday = WEEKDAYS[time.weekday().num_days_from_monday() as usize];
            let date = if this_year {
                time.format("%-m月%-d日")
            } else {
                time.format("%Y年%-m月%-d日")
            };
            format!("{date}({weekday}) {}", time.format("%H:%M"))
        }
    }
}

/// A pause this long between two requests earns the next one a time line.
const TURN_TIME_GAP: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// Whether a request starts a new stretch of the conversation: the first one,
/// one on a later calendar day, or one after an hour or more of quiet.
pub(in crate::shell) fn starts_conversation_stretch<Tz: chrono::TimeZone>(
    previous: Option<&chrono::DateTime<Tz>>,
    current: &chrono::DateTime<Tz>,
) -> bool {
    let Some(previous) = previous else {
        return true;
    };
    previous.date_naive() != current.date_naive()
        || current.clone().signed_duration_since(previous.clone()) >= TURN_TIME_GAP
}

/// Places a time line before each request that starts a new stretch.
/// Requests without a readable timestamp neither get one nor reset the gap.
pub(in crate::shell) fn with_turn_times(
    rows: Vec<RichConversationRow>,
) -> Vec<RichConversationRow> {
    let mut previous = None;
    let mut placed = Vec::with_capacity(rows.len() + 1);
    for row in rows {
        let time = match &row.kind {
            RichConversationRowKind::User(entry) => entry
                .normalized()
                .and_then(|entry| entry.timestamp.as_deref())
                .and_then(|timestamp| {
                    local_message_time(timestamp).map(|time| (timestamp.to_string(), time))
                }),
            _ => None,
        };
        if let Some((timestamp, time)) = time {
            if starts_conversation_stretch(previous.as_ref(), &time) {
                placed.push(RichConversationRow {
                    group_key: row.group_key.clone(),
                    kind: RichConversationRowKind::TurnTime(timestamp),
                    search_text: String::new(),
                    spacing_after: 0.0,
                });
            }
            previous = Some(time);
        }
        placed.push(row);
    }
    placed
}

/// The top of the turn a request opens: the time line directly above it, or
/// the request itself. Landing, anchoring and turn navigation scroll here so
/// a request is never shown cut off from its own time.
pub(in crate::shell) fn turn_top_row(rows: &[RichConversationRow], request_row: usize) -> usize {
    match request_row
        .checked_sub(1)
        .map(|previous| (previous, rows.get(previous).map(|row| &row.kind)))
    {
        Some((previous, Some(RichConversationRowKind::TurnTime(_)))) => previous,
        _ => request_row,
    }
}

pub(in crate::shell) fn conversation_markdown_theme() -> scene::Theme {
    fn color(value: gpui::Rgba) -> scene::Color {
        scene::Color::rgba(value.r, value.g, value.b, value.a)
    }
    scene::Theme {
        background: color(p::card_bg()),
        foreground: color(p::text()),
        muted: color(p::muted()),
        selection: color(p::primary_alpha(0.25)),
        caret: color(p::text()),
        accent: color(p::blue()),
        code_bg: color(p::bubble_bg()),
        code_fg: color(p::text()),
        quote_bg: color(p::primary_alpha(0.035)),
        quote_border: color(p::card_border()),
        highlight_bg: color(p::warning()),
        font_family: p::FONT.into(),
        mono_font_family: p::MONO_FONT.into(),
        font_size: CONVERSATION_BODY_FONT_SIZE,
        line_height: CONVERSATION_BODY_LINE_HEIGHT,
        ..scene::Theme::default()
    }
}

pub(in crate::shell) fn pretty_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                if parsed.is_object() || parsed.is_array() {
                    return pretty_json(&parsed);
                }
            }
            if let Some((heading, rest)) = text.split_once('\n') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(rest.trim()) {
                    if parsed.is_object() || parsed.is_array() {
                        return format!("{heading}\n{}", pretty_json(&parsed));
                    }
                }
            }
            if text.is_empty() {
                "\"\"".into()
            } else {
                text.clone()
            }
        }
        serde_json::Value::Object(values) if !values.is_empty() => values
            .iter()
            .map(|(key, value)| format!("{key}: {}", pretty_json(value)))
            .collect::<Vec<_>>()
            .join("\n"),
        serde_json::Value::Array(values) if !values.is_empty() => values
            .iter()
            .map(pretty_json)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => value.to_string(),
    }
}

/// macOS links `/var`, `/tmp` and `/etc` into `/private`; a run may name its
/// workspace one way and its files the other.
fn without_private_alias(path: &str) -> &str {
    match path.strip_prefix("/private") {
        Some(rest)
            if ["/var/", "/tmp/", "/etc/"]
                .iter()
                .any(|dir| rest.starts_with(dir)) =>
        {
            rest
        }
        _ => path,
    }
}

/// `path` below `root`, or None when it lies elsewhere (or is the root).
fn below<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let root = without_private_alias(root.trim_end_matches('/'));
    if root.is_empty() {
        return None;
    }
    without_private_alias(path)
        .strip_prefix(root)?
        .strip_prefix('/')
        .filter(|rest| !rest.is_empty())
}

/// `path` relative to the run's workspace when it lies inside it.
pub(in crate::shell) fn workspace_relative_path<'a>(
    path: &'a str,
    workspace: Option<&str>,
) -> Option<&'a str> {
    below(path, workspace?)
}

/// How the transcript names a file a tool read or edited: relative to the
/// run's workspace inside it, from `~` elsewhere under the home directory,
/// else as the tool gave it. Links and tooltips keep the full path.
pub(in crate::shell) fn display_file_path(
    path: &str,
    workspace: Option<&str>,
    home: Option<&str>,
) -> String {
    if let Some(relative) = workspace_relative_path(path, workspace) {
        return relative.to_owned();
    }
    match home.and_then(|home| below(path, home)) {
        Some(rest) => format!("~/{rest}"),
        None => path.to_owned(),
    }
}

/// This user's home directory, read once.
pub(in crate::shell) fn home_directory() -> Option<&'static str> {
    static HOME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    HOME.get_or_init(|| {
        std::env::var("HOME")
            .ok()
            .filter(|home| home.starts_with('/'))
    })
    .as_deref()
}

/// The last component of a path, as the edit card's heading names it.
pub(in crate::shell) fn file_name_of(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

/// The row an edit card shows for a change without code: a deletion, or a
/// rename (by file name when the file stays in its directory).
pub(in crate::shell) fn file_change_note(
    path: &str,
    change: &backend_protocol::FileChange,
    locale: Locale,
) -> Option<String> {
    match change {
        backend_protocol::FileChange::Delete => Some(format!(
            "\u{2212} {}",
            locale.original_text(T::DeletedFileLabel)
        )),
        backend_protocol::FileChange::Rename { new_path } => {
            let parent = |path: &str| {
                path.rsplit_once(['/', '\\'])
                    .map(|(parent, _)| parent.to_owned())
            };
            let target = if parent(path) == parent(new_path) {
                file_name_of(new_path)
            } else {
                new_path.as_str()
            };
            Some(format!("\u{2192} {target}"))
        }
        backend_protocol::FileChange::Write { .. } | backend_protocol::FileChange::Edit { .. } => {
            None
        }
    }
}

pub(in crate::shell) fn file_change_header(
    path: &str,
    change: &backend_protocol::FileChange,
    locale: Locale,
) -> String {
    match change {
        backend_protocol::FileChange::Write { .. } => format!("+ {path}"),
        backend_protocol::FileChange::Delete => {
            format!("− {} {path}", locale.original_text(T::DeletedFileLabel))
        }
        backend_protocol::FileChange::Rename { new_path } => format!("→ {path} → {new_path}"),
        backend_protocol::FileChange::Edit { .. } => path.to_string(),
    }
}

pub(in crate::shell) fn file_change_detail(
    path: &str,
    change: &backend_protocol::FileChange,
    locale: Locale,
) -> String {
    let header = file_change_header(path, change, locale);
    match change {
        backend_protocol::FileChange::Write { content } => format!("{header}\n{content}"),
        backend_protocol::FileChange::Edit { unified_diff, .. } => {
            format!("{header}\n{unified_diff}")
        }
        _ => header,
    }
}

/// Header markers only have special meaning before a hunk. A line of
/// source beginning with ++ or -- still contributes to the hunk.
pub(super) fn edit_counts(changes: &[backend_protocol::FileChange]) -> (usize, usize) {
    use backend_protocol::FileChange;
    let (mut added, mut deleted) = (0, 0);
    for change in changes {
        match change {
            FileChange::Write { content } => added += content.lines().count(),
            FileChange::Edit { unified_diff, .. } => {
                let mut in_hunk = false;
                for line in unified_diff.lines() {
                    if line.starts_with("@@") {
                        in_hunk = true;
                    } else if line.starts_with("diff --git ") {
                        in_hunk = false;
                    } else if line.starts_with('+') && (in_hunk || !line.starts_with("+++ ")) {
                        added += 1;
                    } else if line.starts_with('-') && (in_hunk || !line.starts_with("--- ")) {
                        deleted += 1;
                    }
                }
            }
            FileChange::Rename { .. } | FileChange::Delete => {}
        }
    }
    (added, deleted)
}

pub(in crate::shell) fn tool_action_summary(
    action: &backend_protocol::ActionType,
    tool_name: &str,
    locale: Locale,
) -> (String, String) {
    use backend_protocol::ActionType;
    match action {
        ActionType::FileRead { path } => (path.clone(), String::new()),
        ActionType::FileEdit { path, changes } => {
            let detail = changes
                .iter()
                .map(|change| file_change_detail(path, change, locale))
                .collect::<Vec<_>>()
                .join("\n\n");
            (path.clone(), detail)
        }
        ActionType::CommandRun {
            command,
            description,
            result,
        } => {
            // The agent's own description of the step reads better in the
            // one-line summary than the invocation, which the expanded
            // terminal card shows in full anyway.
            let preview = description
                .as_deref()
                .map(str::trim)
                .filter(|description| !description.is_empty())
                .map(str::to_string)
                .or_else(|| command_preview(command))
                .unwrap_or_else(|| tool_name.to_string());
            let mut detail = command.clone();
            if let Some(result) = result {
                // A successful exit says nothing the transcript does not
                // already show, so only failures earn a line of their own.
                let failure = match result.exit_status.as_ref() {
                    Some(backend_protocol::CommandExitStatus::ExitCode { code }) if *code != 0 => {
                        Some(if locale == Locale::Ja {
                            format!("終了コード {code}")
                        } else {
                            format!("exit code {code}")
                        })
                    }
                    Some(backend_protocol::CommandExitStatus::Success { success }) if !*success => {
                        Some(
                            if locale == Locale::Ja {
                                "失敗"
                            } else {
                                "failed"
                            }
                            .to_string(),
                        )
                    }
                    _ => None,
                };
                if let Some(failure) = failure {
                    detail.push_str(&format!("\n\n{failure}"));
                }
                let output = result
                    .output
                    .as_deref()
                    .map(str::trim_end)
                    .filter(|output| !output.is_empty());
                if let Some(output) = output {
                    detail.push_str("\n\n");
                    detail.push_str(output);
                }
            }
            (preview, detail)
        }
        ActionType::Search { query } => (query.clone(), String::new()),
        ActionType::WebFetch { url } => (url.clone(), String::new()),
        ActionType::Tool {
            tool_name: inner_name,
            arguments,
            result,
        } => {
            let mut detail = arguments.as_ref().map(pretty_json).unwrap_or_default();
            if let Some(result) = result {
                if !detail.is_empty() {
                    detail.push_str(if locale == Locale::Ja {
                        "\n\n結果\n"
                    } else {
                        "\n\nresult\n"
                    });
                }
                detail.push_str(&pretty_json(&result.value));
            }
            (
                if inner_name.is_empty() {
                    tool_name.to_string()
                } else {
                    inner_name.clone()
                },
                detail,
            )
        }
        ActionType::TaskCreate { description } => (description.clone(), description.clone()),
        ActionType::PlanPresentation { plan } => {
            (locale.original_text(T::PlanLabel).into(), plan.clone())
        }
        ActionType::TodoManagement { todos, .. } => (
            plan::summary(todos, locale),
            todos
                .iter()
                .map(|todo| todo.content.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        ActionType::Other { description } => (tool_name.to_string(), description.clone()),
        ActionType::Unknown => (
            tool_name.to_string(),
            if locale == Locale::Ja {
                "不明なツール操作"
            } else {
                "Unknown tool action"
            }
            .into(),
        ),
    }
}

pub(in crate::shell) fn conversation_tool_link_action(
    action: &backend_protocol::ActionType,
) -> Option<ConversationLinkAction> {
    match action {
        backend_protocol::ActionType::FileRead { path }
        | backend_protocol::ActionType::FileEdit { path, .. }
            if looks_like_conversation_file_path(path) =>
        {
            Some(ConversationLinkAction::File(path.clone()))
        }
        backend_protocol::ActionType::WebFetch { url } => {
            safe_external_url(url).map(ConversationLinkAction::External)
        }
        _ => None,
    }
}

pub(in crate::shell) fn tool_should_default_expand(
    action: &backend_protocol::ActionType,
    status: &backend_protocol::NormalizedToolStatus,
) -> bool {
    matches!(action, backend_protocol::ActionType::CommandRun { .. })
        && matches!(
            status,
            backend_protocol::NormalizedToolStatus::Failed
                | backend_protocol::NormalizedToolStatus::Denied { .. }
                | backend_protocol::NormalizedToolStatus::TimedOut
        )
}

/// Search providers can leave a successful query at Created for the
/// entire turn. Do not show a stale running badge beside the query.
pub(super) fn show_tool_status(
    action: &backend_protocol::ActionType,
    status: &backend_protocol::NormalizedToolStatus,
) -> bool {
    use backend_protocol::{ActionType, NormalizedToolStatus};
    !matches!(
        (action, status),
        (_, NormalizedToolStatus::Success)
            | (
                ActionType::Search { .. } | ActionType::WebFetch { .. },
                NormalizedToolStatus::Created
            )
    )
}

pub(in crate::shell) fn tool_status_detail(
    status: &backend_protocol::NormalizedToolStatus,
    locale: Locale,
) -> Option<String> {
    match status {
        backend_protocol::NormalizedToolStatus::Denied {
            reason: Some(reason),
        } if !reason.trim().is_empty() => Some(format!(
            "{}: {}",
            locale.original_text(T::DeniedReasonLabel),
            reason.trim()
        )),
        backend_protocol::NormalizedToolStatus::PendingApproval { timeout_at, .. }
            if !timeout_at.trim().is_empty() =>
        {
            Some(
                locale
                    .original_text(T::PendingApprovalMessage)
                    .replace("{timeout}", timeout_at),
            )
        }
        _ => None,
    }
}

pub(in crate::shell) fn tool_status_presentation(
    status: &backend_protocol::NormalizedToolStatus,
    locale: Locale,
) -> (&'static str, gpui::Rgba) {
    match status {
        backend_protocol::NormalizedToolStatus::Created => {
            (locale.original_text(T::StatusCreated), p::muted())
        }
        backend_protocol::NormalizedToolStatus::Success => {
            (locale.original_text(T::StatusSuccess), p::added())
        }
        backend_protocol::NormalizedToolStatus::Failed => {
            (locale.original_text(T::StatusFailed), p::deleted())
        }
        backend_protocol::NormalizedToolStatus::Denied { .. } => {
            (locale.original_text(T::StatusDenied), p::deleted())
        }
        backend_protocol::NormalizedToolStatus::PendingApproval { .. } => {
            (locale.original_text(T::StatusPending), p::blue())
        }
        backend_protocol::NormalizedToolStatus::TimedOut => {
            (locale.original_text(T::StatusTimedOut), p::deleted())
        }
        backend_protocol::NormalizedToolStatus::Unknown => {
            (locale.original_text(T::AgentProfileUnknown), p::muted())
        }
    }
}

// ── Work section ────────────────────────────────────────────────────────────

/// One stretch of a turn's work that shares a heading.
///
/// Consecutive tool calls collapse into a single countable group; every
/// reasoning step keeps its own heading because its prose is shown under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ActivityRunKind {
    Thought,
    Browser,
    Standalone,
    Exploration,
    Tools,
    /// Interim commentary or a notice a settled turn folded in with its work.
    Message,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct ActivityRun {
    pub(in crate::shell) kind: ActivityRunKind,
    pub(in crate::shell) start: usize,
    pub(in crate::shell) end: usize,
}

impl ActivityRun {
    pub(super) fn grouped(&self) -> bool {
        self.kind == ActivityRunKind::Exploration
            || (self.kind == ActivityRunKind::Tools && self.end - self.start > 1)
    }

    pub(super) fn key(&self, section: &str) -> String {
        let kind = if self.kind == ActivityRunKind::Exploration {
            "explore"
        } else {
            "tools"
        };
        format!("{section}:{kind}:{}", self.start)
    }
}

pub(in crate::shell) fn activity_runs(
    entries: &[backend_protocol::DisplayEntry],
) -> Vec<ActivityRun> {
    use backend_protocol::NormalizedEntryType;

    let mut runs: Vec<ActivityRun> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let kind = match entry.normalized().map(|entry| &entry.entry_type) {
            Some(NormalizedEntryType::Thinking) => ActivityRunKind::Thought,
            _ if super::captures::is_browser(entry) => ActivityRunKind::Browser,
            Some(NormalizedEntryType::ToolUse {
                action_type,
                tool_name,
                ..
            }) => {
                use backend_protocol::ActionType;
                match action_type.as_ref() {
                    ActionType::FileRead { .. }
                    | ActionType::Search { .. }
                    | ActionType::WebFetch { .. } => ActivityRunKind::Exploration,
                    ActionType::FileEdit { .. }
                    | ActionType::TodoManagement { .. }
                    | ActionType::PlanPresentation { .. } => ActivityRunKind::Standalone,
                    _ if tool_name == "AskUserQuestion" => ActivityRunKind::Standalone,
                    _ => ActivityRunKind::Tools,
                }
            }
            Some(NormalizedEntryType::Loading) => ActivityRunKind::Tools,
            _ => ActivityRunKind::Message,
        };
        match runs.last_mut() {
            Some(run) if run.kind == kind && kind != ActivityRunKind::Thought => {
                run.end = index + 1
            }
            _ => runs.push(ActivityRun {
                kind,
                start: index,
                end: index + 1,
            }),
        }
    }
    runs
}

/// Whether the work section at `row` stands for its whole settled turn: no
/// section of the same turn is still live. The segmenter folds a settled
/// turn's work into one section, so a non-live section beside a live one is
/// an earlier stretch of a turn that is still running.
pub(in crate::shell) fn settled_work_section(rows: &[RichConversationRow], row: usize) -> bool {
    let Some(RichConversationRow {
        group_key,
        kind: RichConversationRowKind::ThinkingSteps { live: false, .. },
        ..
    }) = rows.get(row)
    else {
        return false;
    };
    let start = rows[..row]
        .iter()
        .rposition(|other| &other.group_key != group_key)
        .map_or(0, |index| index + 1);
    let end = rows[row..]
        .iter()
        .position(|other| &other.group_key != group_key)
        .map_or(rows.len(), |index| row + index);
    !rows[start..end].iter().any(|other| {
        matches!(
            other.kind,
            RichConversationRowKind::ThinkingSteps { live: true, .. }
        )
    })
}

/// Heading for the whole work section: `Worked for 19s` once the run has
/// finished, `Working` while it is still producing steps.
pub(in crate::shell) fn work_section_summary(
    live: bool,
    elapsed: Option<Duration>,
    locale: Locale,
) -> String {
    if locale == Locale::Ja {
        return match (live, elapsed) {
            (true, _) => "作業中".into(),
            (false, Some(elapsed)) => format!("作業時間 {}", format_work_duration(elapsed)),
            (false, None) => "作業完了".into(),
        };
    }
    match (live, elapsed) {
        (true, _) => "Working".into(),
        (false, Some(elapsed)) => format!("Worked for {}", format_work_duration(elapsed)),
        (false, None) => "Worked".into(),
    }
}

/// Title of a work section. A folded running section shows its newest step,
/// since nothing else on screen says what is happening. Unfolded, that step is
/// already the last row of the list, so repeating it in the heading would put
/// the newest work above the older steps; the heading then just says the
/// section is working.
pub(in crate::shell) fn work_section_heading(
    live: bool,
    expanded: bool,
    latest_step: Option<&str>,
    elapsed: Option<Duration>,
    locale: Locale,
) -> String {
    latest_step
        .filter(|_| live && !expanded)
        .map(str::to_string)
        .unwrap_or_else(|| work_section_summary(live, elapsed, locale))
}

/// Terminal-style elapsed time: seconds under a minute, then `1m 30s`, then
/// whole hours. Anything under a second reads as `<1s` because a rounded `0s`
/// would claim the step took no time at all. The units read the same in every
/// locale.
pub(in crate::shell) fn format_work_duration(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds == 0 {
        return "<1s".into();
    }
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    let seconds = seconds % 60;
    if minutes < 60 {
        return if seconds == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {seconds}s")
        };
    }
    let hours = minutes / 60;
    let minutes = minutes % 60;
    if minutes == 0 {
        format!("{hours}h")
    } else {
        format!("{hours}h {minutes}m")
    }
}

// ── Shell command syntax ────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ShellToken {
    Program,
    Number,
    Argument,
}

/// Split a command line into colored word spans.
///
/// The first word of the line, and of every stage after a `|`, `&&`, `||` or
/// `;`, is the program being run. Words that are numeric literals (including a
/// leading sign, so `-5` counts) are called out separately. Everything else is
/// an ordinary argument. Byte ranges are returned so the caller can highlight
/// one text layout instead of splitting it into elements.
pub(in crate::shell) fn shell_command_spans(command: &str) -> Vec<(Range<usize>, ShellToken)> {
    const SEPARATORS: [&str; 5] = ["|", "&&", "||", ";", "&"];

    let mut spans = Vec::new();
    let mut expect_program = true;
    let mut start = None;
    for (index, character) in command.char_indices().chain([(command.len(), ' ')]) {
        if character.is_whitespace() {
            let Some(word_start) = start.take() else {
                continue;
            };
            let word = &command[word_start..index];
            if SEPARATORS.contains(&word) {
                expect_program = true;
                continue;
            }
            let token = if expect_program {
                expect_program = false;
                ShellToken::Program
            } else if is_shell_number(word) {
                ShellToken::Number
            } else {
                ShellToken::Argument
            };
            spans.push((word_start..index, token));
        } else if start.is_none() {
            start = Some(index);
        }
    }
    spans
}

fn is_shell_number(word: &str) -> bool {
    let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
    !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit())
}

/// A command line the way a terminal shows it: a dim prompt, then the command
/// with its program name, numbers and arguments each in their own hue.
pub(in crate::shell) fn shell_command_text(
    command: &str,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    const PROMPT: &str = "$ ";
    let highlights = shell_command_spans(command)
        .into_iter()
        .map(|(range, token)| {
            (
                range.start + PROMPT.len()..range.end + PROMPT.len(),
                HighlightStyle {
                    color: Some(
                        match token {
                            ShellToken::Program => p::shell_program(),
                            ShellToken::Number => p::shell_number(),
                            ShellToken::Argument => p::shell_argument(),
                        }
                        .into(),
                    ),
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>();
    (format!("{PROMPT}{command}"), highlights)
}
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn normalized(
        key: &str,
        entry_type: backend_protocol::NormalizedEntryType,
    ) -> backend_protocol::DisplayEntry {
        backend_protocol::DisplayEntry {
            key: key.into(),
            run_id: backend_protocol::RunId::from_uuid(uuid::Uuid::nil()),
            source_index: 0,
            kind: Arc::new(backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type,
                    content: "text".into(),
                    metadata: None,
                },
            ))),
            wire: Arc::new(serde_json::Value::Null),
        }
    }

    fn work_row(group: &str, live: bool) -> RichConversationRow {
        RichConversationRow {
            group_key: group.into(),
            kind: RichConversationRowKind::ThinkingSteps {
                key: format!("steps:{group}"),
                entries: Vec::new(),
                live,
                awaiting_approval: false,
                label: None,
            },
            search_text: String::new(),
            spacing_after: 0.0,
        }
    }

    #[test]
    fn a_work_section_is_settled_only_when_nothing_in_its_turn_is_live() {
        let rows = [
            work_row("done", false),
            work_row("running", false),
            work_row("running", true),
            work_row("next", false),
        ];
        assert!(settled_work_section(&rows, 0));
        assert!(
            !settled_work_section(&rows, 1),
            "an earlier stretch of a running turn"
        );
        assert!(!settled_work_section(&rows, 2));
        assert!(settled_work_section(&rows, 3));
        assert!(!settled_work_section(&rows, 4));
    }

    #[test]
    fn folded_interim_commentary_keeps_its_place_between_tool_runs() {
        use backend_protocol::NormalizedEntryType;
        let command = |key: &str| {
            normalized(
                key,
                NormalizedEntryType::ToolUse {
                    tool_name: "Bash".into(),
                    action_type: Box::new(backend_protocol::ActionType::CommandRun {
                        command: "cargo test".into(),
                        description: None,
                        result: None,
                    }),
                    status: backend_protocol::NormalizedToolStatus::Success,
                },
            )
        };
        let entries = [
            command("c0"),
            command("c1"),
            normalized("a", NormalizedEntryType::AssistantMessage),
            command("c2"),
        ];
        let runs = activity_runs(&entries)
            .into_iter()
            .map(|run| (run.kind, run.start, run.end))
            .collect::<Vec<_>>();
        assert_eq!(
            runs,
            [
                (ActivityRunKind::Tools, 0, 2),
                (ActivityRunKind::Message, 2, 3),
                (ActivityRunKind::Tools, 3, 4),
            ]
        );
    }

    #[test]
    fn file_paths_read_relative_to_the_workspace_then_the_home_directory() {
        let home = Some("/Users/me");
        let workspace = Some("/Users/me/workspace/app/");
        assert_eq!(
            display_file_path("/Users/me/workspace/app/src/lib.rs", workspace, home),
            "src/lib.rs"
        );
        assert_eq!(
            display_file_path(
                "/Users/me/workspace/curino/radar/parsers.mjs",
                workspace,
                home
            ),
            "~/workspace/curino/radar/parsers.mjs"
        );
        assert_eq!(
            display_file_path("/etc/hosts", workspace, home),
            "/etc/hosts"
        );
        assert_eq!(
            display_file_path("src/lib.rs", workspace, home),
            "src/lib.rs"
        );
        assert_eq!(
            display_file_path("/Users/me/workspace/application/x", workspace, home),
            "~/workspace/application/x",
            "a sibling sharing the workspace's prefix is not inside it"
        );
        assert_eq!(display_file_path("/Users/me", workspace, home), "/Users/me");
        assert_eq!(display_file_path("/a/b", None, None), "/a/b");
    }

    #[test]
    fn the_private_alias_of_a_temporary_workspace_still_matches() {
        let workspace = Some("/private/var/folders/k1/T/chro/worktrees/ch/x");
        assert_eq!(
            display_file_path(
                "/var/folders/k1/T/chro/worktrees/ch/x/src/a.rs",
                workspace,
                None
            ),
            "src/a.rs"
        );
        assert_eq!(
            workspace_relative_path(
                "/private/var/folders/k1/T/chro/worktrees/ch/x/src/a.rs",
                Some("/var/folders/k1/T/chro/worktrees/ch/x")
            ),
            Some("src/a.rs")
        );
        assert_eq!(
            display_file_path("/private/home/x", Some("/home"), None),
            "/private/home/x",
            "only the directories macOS links are aliases"
        );
    }

    #[test]
    fn changes_without_code_name_what_happened() {
        assert_eq!(file_name_of("/a/b/parsers.mjs"), "parsers.mjs");
        assert_eq!(file_name_of("parsers.mjs"), "parsers.mjs");
        let rename = |new_path: &str| backend_protocol::FileChange::Rename {
            new_path: new_path.into(),
        };
        assert_eq!(
            file_change_note("/a/old.rs", &rename("/a/new.rs"), Locale::En).as_deref(),
            Some("\u{2192} new.rs")
        );
        assert_eq!(
            file_change_note("/a/old.rs", &rename("/b/new.rs"), Locale::En).as_deref(),
            Some("\u{2192} /b/new.rs")
        );
        assert!(file_change_note(
            "a.rs",
            &backend_protocol::FileChange::Write {
                content: String::new()
            },
            Locale::En
        )
        .is_none());
    }

    fn at(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
    ) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc
            .with_ymd_and_hms(year, month, day, hour, minute, 0)
            .unwrap()
    }

    #[test]
    fn message_times_read_as_month_day_and_clock_time() {
        let now = at(2026, 12, 4, 12, 0);
        assert_eq!(
            message_time_label(&at(2026, 5, 25, 16, 53), &now, Locale::En),
            "May 25, 4:53 PM"
        );
        assert_eq!(
            message_time_label(&at(2026, 5, 25, 16, 53), &now, Locale::Ja),
            "5月25日 16:53"
        );
        assert_eq!(
            message_time_label(&at(2025, 5, 25, 9, 5), &now, Locale::En),
            "May 25, 2025, 9:05 AM"
        );
        assert_eq!(
            message_time_label(&at(2025, 5, 25, 9, 5), &now, Locale::Ja),
            "2025年5月25日 09:05"
        );
    }

    #[test]
    fn turn_times_name_the_weekday() {
        let now = at(2026, 12, 4, 12, 0);
        assert_eq!(
            turn_time_label(&at(2026, 11, 17, 23, 57), &now, Locale::En),
            "Tue, Nov 17 at 11:57 PM"
        );
        assert_eq!(
            turn_time_label(&at(2026, 11, 17, 23, 57), &now, Locale::Ja),
            "11月17日(火) 23:57"
        );
        assert_eq!(
            turn_time_label(&at(2025, 11, 17, 0, 7), &now, Locale::En),
            "Mon, Nov 17, 2025 at 12:07 AM"
        );
        assert_eq!(
            turn_time_label(&at(2025, 11, 17, 0, 7), &now, Locale::Ja),
            "2025年11月17日(月) 00:07"
        );
    }

    #[test]
    fn a_stretch_starts_with_the_first_request_a_new_day_or_an_hour_of_quiet() {
        let first = at(2026, 11, 17, 10, 0);
        assert!(starts_conversation_stretch(None, &first));
        assert!(!starts_conversation_stretch(
            Some(&first),
            &at(2026, 11, 17, 10, 59)
        ));
        assert!(starts_conversation_stretch(
            Some(&first),
            &at(2026, 11, 17, 11, 0)
        ));
        assert!(starts_conversation_stretch(
            Some(&at(2026, 11, 17, 23, 50)),
            &at(2026, 11, 18, 0, 5)
        ));
    }

    #[test]
    fn ses_17_structured_strings_do_not_escape_text_and_expand_embedded_json() {
        assert_eq!(
            pretty_json(&serde_json::json!("hello\nworld")),
            "hello\nworld"
        );
        assert_eq!(
            pretty_json(&serde_json::json!("{\"key\":true}")),
            "key: true"
        );
    }

    fn bold() -> HighlightStyle {
        HighlightStyle {
            font_weight: Some(gpui::FontWeight::SEMIBOLD),
            ..Default::default()
        }
    }

    fn code() -> HighlightStyle {
        HighlightStyle {
            background_color: Some(p::warning().into()),
            font_weight: Some(gpui::FontWeight::MEDIUM),
            ..Default::default()
        }
    }

    /// The contract `StyledText::with_highlights` relies on: ranges arrive in
    /// order, never overlap, and stay inside the text.
    fn assert_consecutive(highlights: &[(Range<usize>, HighlightStyle)], len: usize) {
        let mut previous_end = 0;
        for (range, _) in highlights {
            assert!(!range.is_empty(), "empty run in {highlights:?}");
            assert!(
                range.start >= previous_end,
                "out of order in {highlights:?}"
            );
            assert!(range.end <= len, "past the text in {highlights:?}");
            previous_end = range.end;
        }
    }

    #[test]
    fn without_a_selection_the_style_runs_pass_through() {
        let runs = vec![(2..5, bold()), (7..9, code())];
        assert_eq!(highlights_with_selection(runs.clone(), None), runs);
        assert_eq!(highlights_with_selection(runs.clone(), Some(4..4)), runs);
    }

    #[test]
    fn a_selection_splits_the_style_runs_it_partially_covers() {
        let merged = highlights_with_selection(vec![(2..8, bold())], Some(4..6));
        assert_consecutive(&merged, 10);
        assert_eq!(
            merged
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![2..4, 4..6, 6..8]
        );
        assert_eq!(merged[0].1, bold());
        assert_eq!(merged[2].1, bold());
        assert_eq!(
            merged[1].1,
            HighlightStyle {
                background_color: selection_highlight_style().background_color,
                ..bold()
            }
        );
    }

    #[test]
    fn a_selection_paints_the_bytes_no_style_run_covers() {
        // Unstyled prose before, between, and after the styled runs.
        let merged = highlights_with_selection(vec![(4..6, bold()), (10..12, code())], Some(2..14));
        assert_consecutive(&merged, 16);
        assert_eq!(
            merged
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![2..4, 4..6, 6..10, 10..12, 12..14]
        );
        assert_eq!(merged[0].1, selection_highlight_style());
        assert_eq!(merged[2].1, selection_highlight_style());
        assert_eq!(merged[4].1, selection_highlight_style());
    }

    #[test]
    fn a_selection_between_two_style_runs_stays_in_order() {
        let merged = highlights_with_selection(vec![(0..2, bold()), (8..10, code())], Some(4..6));
        assert_consecutive(&merged, 10);
        assert_eq!(
            merged
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..2, 4..6, 8..10]
        );
    }

    #[test]
    fn a_selection_outside_every_style_run_is_still_emitted_once() {
        let before = highlights_with_selection(vec![(6..8, bold())], Some(0..2));
        assert_consecutive(&before, 8);
        assert_eq!(
            before
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..2, 6..8]
        );

        let after = highlights_with_selection(vec![(0..2, bold())], Some(6..8));
        assert_consecutive(&after, 8);
        assert_eq!(
            after
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..2, 6..8]
        );
    }

    #[test]
    fn a_selection_covering_every_style_run_keeps_their_styles() {
        let merged = highlights_with_selection(vec![(0..3, bold()), (3..6, code())], Some(0..6));
        assert_consecutive(&merged, 6);
        assert_eq!(
            merged
                .iter()
                .map(|(range, _)| range.clone())
                .collect::<Vec<_>>(),
            vec![0..3, 3..6]
        );
        assert_eq!(merged[0].1.font_weight, bold().font_weight);
        assert_eq!(merged[1].1.font_weight, code().font_weight);
        for (_, style) in &merged {
            assert_eq!(
                style.background_color,
                selection_highlight_style().background_color
            );
        }
    }
}

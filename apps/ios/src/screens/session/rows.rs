//! The conversation's rows: the prompt card, assistant text and notices, the
//! steps timeline with its tool rows, and the message actions under a turn's
//! final reply.
use super::activity;
use super::colors::{alpha, ConversationColors};
use super::layout::{
    self, CollapsibleNotice, Decision, Detail, Outcome, PatchHunk, PlanTone, QuestionTranscript,
    RunWithLine, SectionBody, StatusNote, Steps, StructuredValue, ToolRow,
};
use super::markdown::{rich_markdown, Extras, MarkdownStyle, ReplyHost};
use super::media::PromptLink;
use super::motion::{braille_spinner, TextShimmer};
use super::prompt_content::{self, Attachment, DisplayText, PromptContent, Shown};
use super::question_flow::view::emerald;
use super::{is_loading, MessageActions, SessionScreen};
use crate::services::conversation::{Entry, EntryKind, ToolUse};
use crate::theme::{TextStyle, TextStyled, ThemeExt, FAMILY};
use crate::ui::code_palette::CodePalette;
use crate::ui::icon;
use chrono::{DateTime, Local, Utc};
use domain_rules::line_diff::DiffLineKind;
use gpui::{
    div, prelude::*, px, AnyElement, App, ClipboardItem, Context, ElementId, FontWeight,
    HighlightStyle, Hsla, IntoElement, Pixels, SharedString, StyledText, TextRun, Window,
};
use log_types::{ActionType, FileChange};
use std::time::Duration;

fn markdown(
    screen: &SessionScreen,
    id: impl Into<SharedString>,
    source: &str,
    style: MarkdownStyle,
    cx: &App,
) -> AnyElement {
    rich_markdown(
        id,
        source,
        style,
        &Extras {
            shell: Some(screen.shell.clone()),
            ..Extras::default()
        },
        cx,
    )
}

/// The margin beside every row.
pub const GUTTER: f32 = 18.;
/// A reply's text.
const REPLY_SIZE: f32 = 15.5;
/// A collapsed prompt keeps this many lines.
const COLLAPSED_LINES: usize = 6;
const PROMPT_SIZE: f32 = 15.5;
const PROMPT_LINE_HEIGHT: f32 = 1.5;
/// How much of the column a prompt's bubble may take, and its side padding.
const BUBBLE_SHARE: f32 = 0.84;
const BUBBLE_PADDING: f32 = 14.;
/// The pinned prompt: up to two lines of small text and the space around them.
const PINNED_LINES: usize = 2;
const PINNED_SIZE: f32 = 13.5;
const PINNED_LINE_HEIGHT: f32 = 1.4;
const PINNED_PADDING: f32 = 6.;
pub(super) const PINNED_MAX_HEIGHT: f32 =
    PINNED_LINES as f32 * PINNED_SIZE * PINNED_LINE_HEIGHT + 2. * PINNED_PADDING;

/// When a message was sent or answered, in the phone's clock (hours and minutes).
pub fn message_time(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%-H:%M").to_string()
}

pub fn history_loader(screen: &SessionScreen, cx: &mut Context<SessionScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let loading = screen.is_loading_earlier;
    div()
        .w_full()
        .pt(px(6.))
        .pb(px(14.))
        .flex()
        .justify_center()
        .child(
            div()
                .id("load-earlier")
                .min_h(px(36.))
                .px(px(14.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .rounded_full()
                .bg(p.bg80)
                .border_1()
                .border_color(p.border)
                .text_style(TextStyle::new(12.5).weight(500.))
                .text_color(p.t200)
                .when(!loading, |b| {
                    b.active(|s| s.bg(p.pressed))
                        .on_click(cx.listener(|this, _, _, cx| this.load_earlier(cx)))
                })
                .child(if loading {
                    fluid_ui::spinner::spinner(p.t300, 13.).into_any_element()
                } else {
                    icon("arrow-up", 13.5, p.t200).into_any_element()
                })
                .child(if loading {
                    "Loading earlier messages…"
                } else {
                    "Load earlier messages"
                }),
        )
        .into_any_element()
}

/// The pinned prompt's one paragraph: its text, else what it attached.
fn pinned_text(screen: &SessionScreen, entry: &Entry) -> String {
    let content = PromptContent::parse(entry.kind.user_content().unwrap_or_default());
    if content.text.trim().is_empty() {
        let labels: Vec<String> = content.pills().map(Attachment::label).collect();
        return labels.join(", ");
    }
    let shown = prompt_text(screen, &content, false).display.text;
    shown.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The turn's prompt under the header while its reply scrolls, one or two
/// lines as the text needs, and its height. A tap goes back to the prompt.
pub fn pinned_prompt(
    screen: &SessionScreen,
    entry: &Entry,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> (AnyElement, Pixels) {
    let p = cx.palette().clone();
    let text = pinned_text(screen, entry);
    let style = TextStyle::new(PINNED_SIZE)
        .weight(500.)
        .line_height(PINNED_LINE_HEIGHT);
    let width = window.viewport_size().width - px(2. * GUTTER);
    let lines = line_count(&text, style, width, window).clamp(1, PINNED_LINES);
    let height = px(lines as f32 * PINNED_SIZE * PINNED_LINE_HEIGHT + 2. * PINNED_PADDING);
    let id = entry.id.clone();
    let element = div()
        .id("pinned-prompt")
        .w_full()
        .h(height)
        .px(px(GUTTER))
        .py(px(PINNED_PADDING))
        .text_style(style)
        .text_color(p.t200)
        .child(
            div()
                .w_full()
                .overflow_hidden()
                .text_ellipsis()
                .line_clamp(PINNED_LINES)
                .child(text),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.jump_to(&id, cx)))
        .into_any_element();
    (element, height)
}

/// How many lines `text` takes in `style` at `width`.
fn line_count(text: &str, style: TextStyle, width: Pixels, window: &mut Window) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut font = gpui::font(FAMILY);
    font.weight = FontWeight(style.weight);
    let run = TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_owned()),
            style.size(),
            &[run],
            Some(width),
            None,
        )
        .map(|lines| lines.iter().map(|l| 1 + l.wrap_boundaries().len()).sum())
        .unwrap_or(1)
}

/// The turn's prompt in a bubble at the right, pills above the text. A long
/// prompt collapses to its pills and first lines, fading into the bubble; the
/// chevron that opens or closes it has its own strip at the bubble's foot.
pub fn prompt_card(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let colors = ConversationColors::of(cx);
    let content = PromptContent::parse(entry.kind.user_content().unwrap_or_default());
    let shown = prompt_text(screen, &content, true);
    let style = TextStyle::new(PROMPT_SIZE).line_height(PROMPT_LINE_HEIGHT);
    let bubble = (window.viewport_size().width - px(2. * GUTTER)) * BUBBLE_SHARE;
    let width = bubble - px(2. * BUBBLE_PADDING);
    let overflows = line_count(&shown.display.text, style, width, window) > COLLAPSED_LINES
        || content.annotation_cards().next().is_some();
    let open = screen.memory.prompts_open.contains(&entry.id);
    let collapsed = overflows && !open;
    // A picture that has arrived shows itself above the bubble; until then its pill does.
    let (mut thumbnails, mut pills) = (Vec::new(), Vec::new());
    for pill in content.pills() {
        let thumbnail = match (pill, &screen.media) {
            (Attachment::Image { path, .. }, Some(media)) => {
                media.prompt_thumbnail(&format!("{}-{}", entry.id, thumbnails.len()), path, cx)
            }
            _ => None,
        };
        match thumbnail {
            Some(thumbnail) => thumbnails.push(thumbnail),
            None => pills.push(pill.clone()),
        }
    }
    let id = entry.id.clone();
    let card = div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .max_w(bubble)
        .px(px(BUBBLE_PADDING))
        .pt(px(9.))
        .pb(px(if overflows { 3. } else { 9. }))
        .rounded(px(20.))
        .bg(p.muted)
        .when(!pills.is_empty(), |card| {
            card.child(
                div()
                    .pt(px(2.))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(
                        pills
                            .iter()
                            .enumerate()
                            .map(|(n, pill)| pill_button(screen, &entry.id, n, pill, &colors)),
                    ),
            )
        })
        .when(open, |card| {
            card.children(
                content
                    .annotation_cards()
                    .map(|(path, notes)| annotation_card(path, notes, &p, &colors)),
            )
        })
        .when(!content.text.is_empty(), |card| {
            card.child(
                div()
                    .relative()
                    .text_style(style)
                    .text_color(p.fg)
                    .when(collapsed, |text| {
                        // The kept lines and the gap below them, clipped: the text still wraps.
                        text.h(px(COLLAPSED_LINES as f32
                            * PROMPT_SIZE
                            * PROMPT_LINE_HEIGHT
                            + 6.))
                            .overflow_hidden()
                    })
                    .child(prompt_body(
                        screen,
                        SharedString::from(format!("prompt-text-{}", entry.id)),
                        &shown,
                        screen.find_highlight(&entry.id, cx).as_ref(),
                        &colors,
                        cx,
                    ))
                    .when(collapsed, |text| {
                        text.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(12.))
                                .bg(gpui::linear_gradient(
                                    180.,
                                    gpui::linear_color_stop(alpha(p.muted, 0.), 0.),
                                    gpui::linear_color_stop(p.muted, 1.),
                                )),
                        )
                    }),
            )
        })
        .when(overflows, |card| {
            card.child(
                div()
                    .id(SharedString::from(format!("prompt-chevron-{id}")))
                    .w_full()
                    .min_h(px(18.))
                    .flex()
                    .justify_center()
                    .child(rotated_icon(
                        "chevron-down",
                        16.,
                        p.t300,
                        if open { std::f32::consts::PI } else { 0. },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let id = id.clone();
                        this.toggle(
                            row,
                            move |memory| {
                                if !memory.prompts_open.remove(&id) {
                                    memory.prompts_open.insert(id);
                                }
                            },
                            cx,
                        );
                    })),
            )
        });
    let t = super::motion::progress(&screen.arrivals.prompt, &entry.id, 220, window);
    div()
        .relative()
        .top(px(28. * (1. - t)))
        .opacity(0.45 + 0.55 * t)
        .w_full()
        .px(px(GUTTER))
        .pt(px(8.))
        .pb(px(12.))
        .flex()
        .flex_col()
        .items_end()
        .gap(px(14.))
        .when(!thumbnails.is_empty(), |column| {
            column.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(6.))
                    .children(thumbnails),
            )
        })
        .when(!pills.is_empty() || !content.text.is_empty(), |column| {
            column.child(card)
        })
        .into_any_element()
}

/// Delegated sessions reported back: an event of the conversation, not the
/// user's words. A tap opens the reports.
pub fn report_row(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    text: &str,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let (headline, body) = layout::report_parts(text);
    let open = screen.memory.tools_open.contains(&entry.id);
    let id = entry.id.clone();
    div()
        .w_full()
        .px(px(GUTTER))
        .pt(px(8.))
        .pb(px(12.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .id(SharedString::from(format!("report-{}", entry.id)))
                .max_w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .min_h(px(30.))
                .pl(px(10.))
                .pr(px(12.))
                .rounded(px(15.))
                .bg(p.bg90)
                .active(|s| s.bg(p.pressed))
                .text_style(TextStyle::new(12.5))
                .text_color(p.t300)
                .child(icon("circle-check", 14., p.done))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(headline.to_owned()),
                )
                .child(rotated_icon(
                    "chevron-right",
                    13.,
                    p.t300,
                    if open {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = id.clone();
                    this.toggle(
                        row,
                        move |memory| toggle_set(&mut memory.tools_open, id),
                        cx,
                    );
                })),
        )
        .when(open && !body.is_empty(), |column| {
            column.child(div().w_full().child(markdown(
                screen,
                entry.id.clone(),
                body,
                MarkdownStyle::new(14., p.t200),
                cx,
            )))
        })
        .into_any_element()
}

/// A prompt's text as shown: each mention known to exist in its short name,
/// with what it opens.
struct PromptText {
    original: String,
    display: DisplayText,
    opens: Vec<PromptLink>,
}

/// What `content`'s text shows. With `ask`, what it names is asked for (only
/// whether each exists: a skill's instructions are read when it is opened).
fn prompt_text(screen: &SessionScreen, content: &PromptContent, ask: bool) -> PromptText {
    let text = &content.text;
    let mentions = prompt_content::mentions(text);
    let mut resolved: Vec<(std::ops::Range<usize>, PromptLink)> = Vec::new();
    if let Some(media) = &screen.media {
        if ask {
            let spellings: Vec<String> = mentions
                .iter()
                .flat_map(|m| m.spellings.iter().map(|r| text[r.clone()].to_owned()))
                .collect();
            let names_skills = spellings
                .iter()
                .any(|s| crate::services::skills::names_skill_file(s))
                || content
                    .attachments
                    .iter()
                    .any(|a| matches!(a, Attachment::Skill { .. }));
            let attached = content
                .attachments
                .iter()
                .filter_map(|a| match a {
                    Attachment::File { path, .. } => Some(path.clone()),
                    _ => None,
                })
                .collect();
            media.want_prompt(spellings, attached, names_skills);
        }
        resolved = mentions
            .iter()
            .filter_map(|m| {
                m.spellings.iter().find_map(|r| {
                    media
                        .mention_link(&text[r.clone()])
                        .map(|link| (r.clone(), link))
                })
            })
            .collect();
    }
    let labels = prompt_content::short_labels(
        &resolved
            .iter()
            .map(|(range, _)| &text[range.clone()])
            .collect::<Vec<_>>(),
    );
    let shown: Vec<Shown> = resolved
        .iter()
        .zip(labels)
        .map(|((range, _), label)| Shown {
            range: range.clone(),
            label,
        })
        .collect();
    PromptText {
        original: text.clone(),
        display: DisplayText::new(text, &shown),
        opens: resolved.into_iter().map(|(_, link)| link).collect(),
    }
}

/// A prompt's text: its mentions tinted like the pills and tappable, its find
/// matches (counted in the prompt as written) over what shows them.
fn prompt_body(
    screen: &SessionScreen,
    id: SharedString,
    shown: &PromptText,
    find: Option<&super::find::FindHighlight>,
    colors: &ConversationColors,
    cx: &App,
) -> AnyElement {
    let display = &shown.display;
    let mut layers: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)> = display
        .links
        .iter()
        .map(|range| {
            (
                range.clone(),
                gpui::HighlightStyle {
                    color: Some(colors.text_link),
                    background_color: Some(colors.pill_fill),
                    ..Default::default()
                },
            )
        })
        .collect();
    if let Some(find) = find {
        let primary = cx.palette().primary;
        layers.extend(
            super::find::ranges(&find.query, &shown.original)
                .into_iter()
                .enumerate()
                .map(|(n, range)| {
                    let shade = if find.active == Some(n) { 0.5 } else { 0.25 };
                    (
                        display.display_range(range),
                        gpui::HighlightStyle {
                            background_color: Some(alpha(primary, shade)),
                            ..Default::default()
                        },
                    )
                }),
        );
    }
    let styled = gpui::StyledText::new(display.text.clone())
        .with_highlights(super::markdown::flatten(&layers, display.text.len()));
    let Some(media) = screen.media.clone().filter(|_| !display.links.is_empty()) else {
        return styled.into_any_element();
    };
    let opens = shown.opens.clone();
    super::markdown::tappable_text(
        ElementId::Name(id),
        styled,
        display.links.clone(),
        move |index, window, cx| {
            if let Some(link) = opens.get(index) {
                media.open_link(link.clone(), window, cx);
            }
        },
    )
}

/// A prompt's attachment: an image opens on the whole screen, a file on its
/// screen, a folder in the dock's Files and a registered skill read only.
/// A file, folder or skill the desktop does not know is not tappable.
fn pill_button(
    screen: &SessionScreen,
    entry_id: &str,
    n: usize,
    pill: &Attachment,
    colors: &ConversationColors,
) -> AnyElement {
    let label = pill_label(pill, colors);
    let Some(media) = screen.media.clone() else {
        return label;
    };
    let tappable = || {
        div()
            .id(SharedString::from(format!("pill-{entry_id}-{n}")))
            .min_h(px(30.))
            .flex()
            .items_center()
            .child(label)
    };
    let link = match pill {
        Attachment::Image { name, path } => {
            let (name, path) = (name.clone(), path.clone());
            return tappable()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    media.view_prompt_image(name.clone(), path.clone(), cx);
                })
                .into_any_element();
        }
        Attachment::File { path, .. } => media.attached_link(path),
        Attachment::Skill { id, name } => media.skill_link(id, name),
        Attachment::Session { .. } | Attachment::Annotations { .. } => None,
    };
    match link {
        Some(link) => tappable()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                media.open_link(link.clone(), window, cx);
            })
            .into_any_element(),
        None => pill_label(pill, colors),
    }
}

/// `.upill`: a prompt's attachment.
fn pill_label(pill: &Attachment, colors: &ConversationColors) -> AnyElement {
    let skill = matches!(pill, Attachment::Skill { .. });
    let glyph = match pill {
        Attachment::Image { .. } => "image",
        Attachment::Skill { .. } => "hammer",
        Attachment::Session { .. } => "message-square",
        Attachment::File {
            is_directory: true, ..
        } => "folder",
        _ => "file-text",
    };
    let (fg, bg) = if skill {
        (colors.skill_pill_text, colors.skill_pill_fill)
    } else {
        (colors.text_link, colors.pill_fill)
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(bg)
        .text_style(TextStyle::new(12.5))
        .text_color(fg)
        .child(icon(glyph, 12., fg))
        .child(div().whitespace_nowrap().child(pill.label()))
        .into_any_element()
}

/// Comments pinned on a rendered page, as sent with a message.
fn annotation_card(
    path: &str,
    notes: &[domain_rules::prompt_markup::PageAnnotation],
    p: &crate::theme::Palette,
    colors: &ConversationColors,
) -> AnyElement {
    let heading = Attachment::Annotations {
        path: path.to_owned(),
        notes: notes.to_vec(),
    }
    .label();
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(6.))
        .border_1()
        .border_color(p.border)
        .bg(p.bg)
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .text_style(TextStyle::new(12.5))
                .text_color(p.t300)
                .child(icon("mouse-pointer-click", 12., p.t300))
                .child(heading),
        )
        .children(notes.iter().enumerate().map(|(n, note)| {
            div()
                .border_t_1()
                .border_color(p.border)
                .flex()
                .flex_row()
                .gap(px(8.))
                .px(px(10.))
                .py(px(6.))
                .child(
                    div()
                        .mt(px(2.))
                        .size(px(16.))
                        .flex_none()
                        .rounded_full()
                        .bg(colors.note_badge)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_style(TextStyle::new(10.).weight(600.))
                        .text_color(gpui::white())
                        .child(format!("{}", n + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .text_style(TextStyle::new(14.))
                                .text_color(p.fg)
                                .child(note.comment.clone()),
                        )
                        .child(
                            div()
                                .text_style(TextStyle::new(11.).mono())
                                .text_color(p.t300)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!("{} · {}", note.element, note.selector)),
                        ),
                )
        }))
        .into_any_element()
}

/// A segment that is not a timeline: assistant text, the Run with line,
/// system and error messages.
pub fn entry_row(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    actions: Option<MessageActions>,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let t = super::motion::progress(&screen.arrivals.reply, &entry.id, 240, window);
    div()
        .opacity(0.28 + 0.72 * t)
        .w_full()
        .px(px(GUTTER))
        .pb(px(8.))
        .flex()
        .flex_col()
        .child(entry_body(screen, row, entry, cx))
        .when_some(actions, |column, actions| {
            column.child(message_actions(screen, &entry.id, actions, cx))
        })
        .into_any_element()
}

/// What an entry outside the steps timeline shows, without its row's inset.
fn entry_body(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    match &entry.kind {
        EntryKind::Assistant(text) => {
            let extras = screen.reply_extras(row, &entry.id, text, cx);
            div()
                .py(px(4.))
                .child(rich_markdown(
                    entry.id.clone(),
                    text,
                    MarkdownStyle::new(REPLY_SIZE, p.fg),
                    &extras,
                    cx,
                ))
                .into_any_element()
        }
        EntryKind::System(text) => match RunWithLine::parse(text) {
            Some(line) => run_with(&line, cx),
            None => collapsible(screen, row, entry, text, cx),
        },
        EntryKind::Error { text, kind } => {
            error_card(screen, row, entry, text, kind.retry_prompt(), cx)
        }
        EntryKind::User(text) => div()
            .text_style(TextStyle::new(15.).weight(500.))
            .child(PromptContent::parse(text).text)
            .into_any_element(),
        EntryKind::DelegationReport(_)
        | EntryKind::Thinking(_)
        | EntryKind::Loading(_)
        | EntryKind::Tool(_)
        | EntryKind::Approval(_) => div().into_any_element(),
    }
}

/// `.runwith`: "Run with  Haiku 5.5  reasoning effort:  High".
fn run_with(line: &RunWithLine, cx: &mut Context<SessionScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let medium = |text: String| div().font_weight(FontWeight(500.)).child(text);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(6.))
        .py(px(6.))
        .text_style(TextStyle::new(13.))
        .text_color(p.t300)
        .child("Run with")
        .child(medium(line.model.clone()))
        .when_some(line.effort.clone(), |row, effort| {
            row.child("reasoning effort:").child(medium(effort))
        })
        .into_any_element()
}

/// A multi-line system message collapses to its first line.
fn collapsible(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    text: &str,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let notice = CollapsibleNotice { text };
    let open = screen.memory.tools_open.contains(&entry.id);
    div()
        .py(px(4.))
        .child(collapsible_row(
            &entry.id,
            row,
            notice.is_collapsible(),
            open,
            p.t300,
            markdown(
                screen,
                entry.id.clone(),
                notice.shown(open),
                MarkdownStyle::new(14., p.t300),
                cx,
            ),
            cx,
        ))
        .into_any_element()
}

/// A notice and the chevron that opens it; tapping the notice toggles it too.
fn collapsible_row(
    id: &str,
    row: usize,
    is_collapsible: bool,
    open: bool,
    chevron: Hsla,
    content: AnyElement,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let key = id.to_owned();
    div()
        .id(SharedString::from(format!("collapsible-{id}")))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(6.))
        .child(div().flex_1().min_w_0().child(content))
        .when(is_collapsible, |row_el| {
            row_el
                .child(
                    div()
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(rotated_icon(
                            "chevron-down",
                            16.,
                            chevron,
                            if open {
                                0.
                            } else {
                                -std::f32::consts::FRAC_PI_2
                            },
                        )),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let key = key.clone();
                    this.toggle(
                        row,
                        move |memory| toggle_set(&mut memory.tools_open, key),
                        cx,
                    );
                }))
        })
        .into_any_element()
}

/// A glyph turned by `angle` radians (a disclosure chevron).
pub fn rotated_icon(name: &'static str, size: f32, color: Hsla, angle: f32) -> impl IntoElement {
    gpui::svg()
        .path(SharedString::from(format!("lucide/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
        .with_transformation(gpui::Transformation::rotate(gpui::radians(angle)))
}

pub(super) fn toggle_set(set: &mut std::collections::HashSet<String>, key: String) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// `.errcard`: an error message is the one red row of a conversation. A turn
/// it stopped can be taken up again with Retry.
fn error_card(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    text: &str,
    retry: Option<&'static str>,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let colors = ConversationColors::of(cx);
    let notice = CollapsibleNotice { text };
    let open = screen.memory.tools_open.contains(&entry.id);
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(14.))
        .py(px(6.))
        .rounded(px(4.))
        .bg(alpha(p.destructive, 0.1))
        .border_1()
        .border_color(alpha(p.destructive, 0.4))
        .child(collapsible_row(
            &entry.id,
            row,
            notice.is_collapsible(),
            open,
            colors.red500,
            rich_markdown(
                entry.id.clone(),
                notice.shown(open),
                MarkdownStyle::new(15., p.destructive),
                &screen.reply_extras(row, &entry.id, notice.shown(open), cx),
                cx,
            ),
            cx,
        ))
        .when_some(
            retry.filter(|_| screen.feed.is_some() && !screen.cloud_result.on_hold()),
            |card, prompt| {
                card.child(
                    div()
                        .id(SharedString::from(format!("retry-{}", entry.id)))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .px(px(10.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(alpha(p.destructive, 0.4))
                        .text_style(TextStyle::new(13.).weight(500.))
                        .text_color(p.destructive)
                        .child(icon("refresh-cw", 14., p.destructive))
                        .child("Retry")
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.retry(prompt, window, cx)),
                        ),
                )
            },
        )
        .into_any_element()
}

/// `.mact`: Copy, "Continue in a new session from here", how long the turn
/// worked and when it was answered, always visible on touch.
fn message_actions(
    screen: &SessionScreen,
    entry_id: &str,
    actions: MessageActions,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let copied = screen.copied.as_deref() == Some(entry_id);
    let id = entry_id.to_owned();
    let continue_run = actions
        .continue_run
        .clone()
        .filter(|_| screen.feed.is_some() && screen.can_continue(cx));
    let button = |id: SharedString, glyph: &'static str| {
        div()
            .id(id)
            .size(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .active(|s| s.bg(p.pressed))
            .child(icon(glyph, 15., p.t400))
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        // The glyphs, not their 44pt targets, start at the text's edge.
        .ml(px(-14.5))
        .child(
            button(
                SharedString::from(format!("copy-{entry_id}")),
                if copied { "check" } else { "copy" },
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(actions.copy.clone()));
                this.copied = Some(id.clone());
                cx.notify();
                let id = id.clone();
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1500))
                        .await;
                    this.update(cx, |this, cx| {
                        if this.copied.as_deref() == Some(id.as_str()) {
                            this.copied = None;
                            cx.notify();
                        }
                    })
                    .ok();
                });
                this._tasks.push(task);
            })),
        )
        .when_some(continue_run, |row, run| {
            row.child(
                button(
                    SharedString::from(format!("continue-{entry_id}")),
                    "git-branch",
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.continue_from(run.clone(), window, cx)
                })),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .text_style(TextStyle::new(12.5))
                .text_color(p.t400)
                .children(actions.worked.map(layout::worked_for))
                .children(actions.time.map(message_time)),
        )
        .into_any_element()
}

/// `.steps`: a run of working entries behind one header.
pub fn steps(
    screen: &SessionScreen,
    row: usize,
    steps: &Steps,
    dialog: Option<&str>,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let default_open = steps.expanded_by_default();
    let open = screen
        .memory
        .steps_open
        .get(&steps.id)
        .copied()
        .unwrap_or(default_open);
    let key = steps.id.clone();
    let pinned = steps.pinned_plan();
    let header = div()
        .id(SharedString::from(format!("steps-{}", steps.id)))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .min_h(px(44.))
        .active(|s| s.opacity(0.6))
        .map(|header| {
            if steps.is_live || steps.running && default_open {
                return header.child(working(screen, steps, open, cx)).child(icon(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.,
                    p.t400,
                ));
            }
            header
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_style(TextStyle::new(14.).weight(if open { 500. } else { 400. }))
                        .text_color(if open { p.fg } else { p.t300 })
                        // A finished turn is titled by how long it took.
                        .child(if pinned.is_some() || !steps.running {
                            steps
                                .entries
                                .first()
                                .and_then(|e| screen.streamed.run_times.get(&e.run_id))
                                .and_then(|time| time.worked())
                                .map(layout::worked_for)
                                .unwrap_or_else(|| "Worked".into())
                        } else {
                            steps.header_text().to_owned()
                        }),
                )
                .child(rotated_icon(
                    "chevron-right",
                    15.,
                    p.t300,
                    if open {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                ))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            let key = key.clone();
            this.toggle(
                row,
                move |memory| {
                    memory.steps_open.insert(key, !open);
                },
                cx,
            );
        }));
    div()
        .w_full()
        .px(px(GUTTER))
        .pb(px(8.))
        .flex()
        .flex_col()
        .child(header)
        .map(|column| {
            if !open {
                return column.children(
                    pinned.map(|(id, items)| activity::plan(screen, id, items, true, cx)),
                );
            }
            // The open Working header already conveys a blank loading sentinel.
            // Keep named progress messages and the ordinary thinking timeline.
            let entries = match steps.entries.as_slice() {
                [entries @ .., Entry {
                    kind: EntryKind::Loading(text),
                    ..
                }] if default_open && text.is_empty() && !entries.is_empty() => entries,
                entries => entries,
            };
            column.children(activity::groups(entries).map(|group| {
                let entry = &group[0];
                if !entry.kind.is_step() {
                    // An interim reply or notice a finished turn folded in.
                    entry_body(screen, row, entry, cx)
                } else if activity::explores(entry) {
                    activity::exploration(screen, row, group, cx)
                } else if let Some(items) = activity::todos(entry) {
                    activity::plan(
                        screen,
                        &entry.id,
                        items,
                        pinned.is_some_and(|(id, _)| id == entry.id),
                        cx,
                    )
                } else {
                    step_row(
                        screen,
                        row,
                        entry,
                        entries.last().is_some_and(|last| std::ptr::eq(last, entry)),
                        dialog,
                        cx,
                    )
                }
            }))
        })
        .into_any_element()
}

/// The running turn: the agent's mark, "Working" and how long it has been,
/// over the step it is at. Waiting for the user is not working: see [`waiting`].
fn working(
    screen: &SessionScreen,
    steps: &Steps,
    open: bool,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let style = TextStyle::new(14.).weight(550.);
    let run_time = steps
        .entries
        .last()
        .and_then(|entry| screen.streamed.run_times.get(&entry.run_id));
    if steps.awaiting_approval || screen.streamed.pending_approval.is_some() {
        let since = screen.streamed.approval_requested_at.or_else(|| {
            run_time
                .filter(|run| run.completed.is_none())
                .map(|run| run.started)
        });
        return waiting(screen, since, cx);
    }
    let time = run_time
        .and_then(|run| run.working(Utc::now()))
        .map(layout::working_time);
    let agent = &screen.composer.read(cx).runtime.agent;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(crate::ui::glyphs::agent_logo(agent, 16., p.t300))
                .child(
                    TextShimmer::new(
                        SharedString::from(format!("shimmer-{}", steps.id)),
                        "Working",
                    )
                    .style(style),
                )
                .children(time.map(|time| {
                    div()
                        .text_style(TextStyle::new(14.))
                        .text_color(p.t400)
                        .child(time)
                })),
        )
        .children(steps.label.clone().filter(|_| !open).map(|step| {
            div()
                .pl(px(24.))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(TextStyle::new(13.5))
                .text_color(p.t400)
                .child(step)
        }))
        .into_any_element()
}

/// The turn waiting on the card below: `Waiting for your answer · 1:24`, how
/// long it has waited, and Stop at the end, quieter than the card's choices.
fn waiting(
    screen: &SessionScreen,
    since: Option<DateTime<Utc>>,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let stopping = screen.is_stopping;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .justify_center()
                .child(div().size(px(8.)).rounded_full().bg(p.primary)),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(TextStyle::new(14.).weight(550.))
                .text_color(p.t200)
                .debug_selector(|| "waiting-label".into())
                .child("Waiting for your answer"),
        )
        .children(since.map(|since| {
            div()
                .flex_none()
                .flex()
                .flex_row()
                .gap(px(8.))
                .text_style(TextStyle::new(14.))
                .text_color(p.t400)
                .child("·")
                .child(Elapsed { since })
        }))
        .child(div().flex_1())
        .child(
            div()
                .id("waiting-stop")
                .debug_selector(|| "waiting-stop".into())
                .flex_none()
                .h(px(28.))
                .px(px(10.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .rounded(px(8.))
                .border_1()
                .border_color(p.border)
                .text_style(TextStyle::new(12.5).weight(500.))
                .text_color(p.t300)
                .when(stopping, |button| button.opacity(0.5))
                .active(|s| s.bg(p.pressed))
                .child(div().size(px(8.)).rounded(px(1.5)).bg(p.t300))
                .child("Stop")
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.stop(cx);
                })),
        )
        .into_any_element()
}

/// How long ago `since` was, as a clock, kept current by itself.
#[derive(IntoElement)]
struct Elapsed {
    since: DateTime<Utc>,
}

/// Redraws the view around an [`Elapsed`] each second.
struct SecondTicker {
    _task: gpui::Task<()>,
}

impl SecondTicker {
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

impl RenderOnce for Elapsed {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = format!("elapsed-{}", self.since.timestamp_millis());
        window.use_keyed_state(ElementId::Name(key.into()), cx, |_, cx| {
            SecondTicker::new(cx)
        });
        div().child(layout::working_time(Utc::now() - self.since))
    }
}

/// A settled approval or question on one line, as dense as `Worked for 18s ›`:
/// `✓ Approved · Bash: git push`. A tap opens what was asked and answered.
pub fn decision_row(
    screen: &SessionScreen,
    row: usize,
    decision: &Decision,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let open = screen.memory.tools_open.contains(&decision.id);
    let (glyph, tint) = match decision.outcome {
        Outcome::Approved | Outcome::Answered => ("check", emerald(cx)),
        Outcome::Declined => ("x", p.destructive),
        Outcome::Skipped => ("x", p.t300),
        Outcome::TimedOut => ("clock", p.t300),
    };
    let can_open = !decision.details.is_empty();
    let key = decision.id.clone();
    let header = div()
        .id(SharedString::from(format!("decision-{}", decision.id)))
        .debug_selector(|| "decision-header".into())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .min_h(px(44.))
        .child(div().flex_none().child(icon(glyph, 15., tint)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.))
                .text_style(TextStyle::new(14.))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight(550.))
                        .text_color(p.t200)
                        .child(decision.outcome.label()),
                )
                .child(div().flex_none().text_color(p.t400).child("·"))
                .child(
                    div()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(p.t300)
                        .debug_selector(|| "decision-subject".into())
                        .child(decision.subject.clone()),
                ),
        )
        .when(can_open, |header| {
            header
                .active(|s| s.opacity(0.6))
                .child(rotated_icon(
                    "chevron-right",
                    15.,
                    p.t300,
                    if open {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let key = key.clone();
                    this.toggle(
                        row,
                        move |memory| toggle_set(&mut memory.tools_open, key),
                        cx,
                    );
                }))
        });
    div()
        .w_full()
        .px(px(GUTTER))
        .pb(px(4.))
        .flex()
        .flex_col()
        .child(header)
        .when(open && can_open, |column| {
            column.child(
                div()
                    .ml(px(7.))
                    .mb(px(8.))
                    .pl(px(14.))
                    .border_l_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .debug_selector(|| "decision-details".into())
                    .children(decision.details.iter().map(|detail| {
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .text_style(TextStyle::new(13.5).line_height(1.45))
                            .child(
                                div()
                                    .w(px(84.))
                                    .flex_none()
                                    .text_color(p.t400)
                                    .child(detail.label.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(p.t200)
                                    .child(detail.value.clone()),
                            )
                    })),
            )
        })
        .into_any_element()
}

/// `.step`: the icon column with its connector, then the step's body.
fn step_row(
    screen: &SessionScreen,
    row: usize,
    entry: &Entry,
    is_last: bool,
    dialog: Option<&str>,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    if let EntryKind::Tool(tool) = &entry.kind {
        if matches!(tool.action, ActionType::FileEdit { .. }) {
            return tool_row_view(screen, row, &entry.id, tool, cx);
        }
    }
    let marker = if is_loading(entry) {
        div()
            .h(px(22.))
            .flex()
            .items_center()
            .child(braille_spinner(
                SharedString::from(format!("braille-{}", entry.id)),
                cx,
            ))
            .into_any_element()
    } else {
        div()
            .mt(px(7.))
            .size(px(6.))
            .rounded_full()
            .bg(alpha(p.t300, 0.6))
            .into_any_element()
    };
    let content = match &entry.kind {
        EntryKind::Loading(text) => TextShimmer::new(
            SharedString::from(format!("shimmer-{}", entry.id)),
            layout::loading_step_text(text).to_owned(),
        )
        .into_any_element(),
        EntryKind::Thinking(text) => markdown(
            screen,
            entry.id.clone(),
            text,
            MarkdownStyle::new(14., p.t300),
            cx,
        ),
        EntryKind::Tool(tool) => {
            let tool_row = ToolRow::new(tool);
            if let Some((plan, tone)) = tool_row.plan() {
                plan_card(screen, row, &entry.id, plan, tone, cx)
            } else if tool_row.is_question() {
                let shown = tool
                    .pending_approval_id()
                    .is_some_and(|id| Some(id) == dialog);
                question_row(tool, shown, cx)
            } else {
                tool_row_view(screen, row, &entry.id, tool, cx)
            }
        }
        _ => div().into_any_element(),
    };
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(10.))
        .px(px(8.))
        .py(px(6.))
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .self_stretch()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .child(marker)
                .when(!is_last, |column| {
                    column.child(div().w(px(1.)).flex_1().bg(alpha(p.border, 0.6)))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(1.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(content),
        )
        .into_any_element()
}

/// `.toolrow`: label, summary and, when it has detail, the disclosure.
pub(super) fn tool_row_view(
    screen: &SessionScreen,
    row: usize,
    entry_id: &str,
    tool: &ToolUse,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let tool_row = ToolRow::new(tool);
    let open = screen.memory.tools_open.contains(entry_id) != tool_row.starts_expanded();
    let can_expand = tool_row.can_expand();
    let key = entry_id.to_owned();
    // Keep the full path as the link target, even when only its filename fits.
    let linked = tool_row.linked_path();
    if let (Some(path), Some(media)) = (&linked, &screen.media) {
        media.want_paths(vec![path.clone()]);
    }
    let target = linked
        .as_deref()
        .and_then(|path| screen.media.as_ref()?.path_target(path))
        .zip(screen.media.clone());
    // The detail names the file the short way: from its checkout once known.
    let shown = linked.as_deref().map(|path| {
        layout::shown_path(
            path,
            target.as_ref().map(|(target, _)| target.path.as_str()),
        )
    });
    let mut header = div()
        .id(SharedString::from(format!("tool-{entry_id}")))
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(44.))
        .text_style(TextStyle::new(14.))
        .text_color(p.t300);
    if let Some(path) = linked {
        let filename = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_owned();
        let pill = div()
            .min_w_0()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(6.))
            .bg(p.muted)
            .text_color(p.t200)
            .text_style(TextStyle::new(12.5).mono())
            .truncate()
            .child(filename);
        let edit = matches!(tool.action, ActionType::FileEdit { .. });
        header = header.child(if edit { "Edited" } else { "Read" }).child(
            div()
                .id(SharedString::from(format!("path-link-{entry_id}")))
                .min_w_0()
                .min_h(px(44.))
                .flex()
                .items_center()
                .child(pill)
                .when_some(target, |link, (target, media)| {
                    link.on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        media.open(target.clone(), window, cx);
                    })
                }),
        );
        if let ActionType::FileEdit { changes, .. } = &tool.action {
            let (added, removed) = layout::edit_counts(changes);
            header = header
                .child(
                    div()
                        .flex_none()
                        .text_style(TextStyle::new(13.))
                        .text_color(p.done)
                        .child(format!("+{added}")),
                )
                .child(
                    div()
                        .flex_none()
                        .text_style(TextStyle::new(13.))
                        .text_color(p.destructive)
                        .child(format!("−{removed}")),
                );
        }
    } else {
        let search = matches!(
            tool.action,
            ActionType::Search { .. } | ActionType::WebFetch { .. }
        );
        header = header
            .child(icon(tool_row.icon().glyph(), 13., p.t300))
            .child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(13.).weight(500.))
                    .child(tool_row.label().to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .map(|text| {
                        if search {
                            text.text_color(p.t400)
                        } else {
                            text.text_style(TextStyle::new(12.).mono())
                        }
                    })
                    .children(tool_row.summary()),
            );
    }
    let header = header.when(can_expand, |header| {
        header
            .child(rotated_icon(
                "chevron-down",
                13.,
                p.t300,
                if !open {
                    -std::f32::consts::FRAC_PI_2
                } else {
                    0.
                },
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle(
                    row,
                    |memory| toggle_set(&mut memory.tools_open, key.clone()),
                    cx,
                );
            }))
    });
    let note = tool_row.status_note().map(|note| {
        let (text, color) = match note {
            StatusNote::Pending(text) => (text, p.t300),
            StatusNote::Denied(text) => (text, p.destructive),
        };
        div()
            .text_style(TextStyle::new(12.))
            .text_color(color)
            .child(text)
    });
    let detail = (open && can_expand).then(|| tool_row.detail()).flatten();
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(header)
        .children(note)
        .when_some(detail, |column, detail| {
            column.child(tool_detail(entry_id, &detail, shown.as_deref(), cx))
        })
        .into_any_element()
}

/// The expanded body of a command, file change or structured tool.
fn tool_detail(
    id: &str,
    detail: &Detail,
    shown_path: Option<&str>,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    match detail {
        Detail::Command(sections) => div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(alpha(p.border, 0.5))
            .overflow_hidden()
            .children(sections.iter().enumerate().map(|(n, section)| {
                let body = match &section.body {
                    SectionBody::Code(code) => div()
                        .id(SharedString::from(format!("section-{id}-{n}")))
                        .max_h(px(190.))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .py(px(8.))
                        .text_style(TextStyle::new(12.5).mono())
                        .text_color(p.fg)
                        .child(code.clone())
                        .into_any_element(),
                    SectionBody::Note(text) => div()
                        .px(px(12.))
                        .py(px(8.))
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(text.clone())
                        .into_any_element(),
                };
                div()
                    .flex()
                    .flex_col()
                    .child(section_title(section.title, false, &p))
                    .child(body)
            }))
            .into_any_element(),
        Detail::FileChanges { path, changes } => {
            let shown = shown_path.map_or_else(|| layout::shown_path(path, None), str::to_owned);
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(
                    changes
                        .iter()
                        .enumerate()
                        .map(|(n, change)| file_change(id, n, path, &shown, change, cx)),
                )
                .into_any_element()
        }
        Detail::Structured { arguments, result } => div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(4.))
            .border_1()
            .border_color(p.border)
            .when_some(arguments.as_ref(), |column, arguments| {
                column.child(section_title("Arguments", true, &p)).child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .child(structured(&StructuredValue::new(arguments), &p)),
                )
            })
            .when_some(result.as_ref(), |column, result| {
                column.child(section_title("Result", true, &p)).child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .child(structured(&StructuredValue::new(result), &p)),
                )
            })
            .into_any_element(),
    }
}

fn section_title(text: &str, strong: bool, p: &crate::theme::Palette) -> AnyElement {
    div()
        .w_full()
        .px(px(12.))
        .py(px(3.))
        .bg(alpha(p.muted, if strong { 0.6 } else { 0.4 }))
        .text_style(TextStyle::new(10.).weight(if strong { 600. } else { 500. }))
        .text_color(p.t300)
        .child(text.to_uppercase())
        .into_any_element()
}

/// Rows of a change's code: the diff screen's line height and face.
const PATCH_LINE_HEIGHT: f32 = 20.;
const PATCH_CODE_SIZE: f32 = 11.5;
const PATCH_GUTTER: f32 = 14.;

/// A patch, a written file, a deletion or a rename: the file named the short
/// way above numbered rows with a `+`/`−` gutter, tinted additions and
/// deletions and code in its token colours.
fn file_change(
    id: &str,
    n: usize,
    path: &str,
    shown: &str,
    change: &FileChange,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let colors = ConversationColors::of(cx);
    let heading = |text: String, color: Hsla| {
        div()
            .min_w_0()
            .truncate()
            .text_style(TextStyle::new(12.).weight(500.))
            .text_color(color)
            .child(text)
    };
    match change {
        FileChange::Edit { .. } | FileChange::Write { .. } => {
            let (title, color) = match change {
                FileChange::Write { .. } => (format!("+ {shown}"), colors.file_written),
                _ => (shown.to_owned(), p.t300),
            };
            let hunks = layout::file_change_hunks(change);
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(heading(title, color))
                .child(
                    div()
                        .w_full()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(alpha(p.border, 0.5))
                        .bg(p.bg)
                        .overflow_hidden()
                        .child(patch_rows(
                            SharedString::from(format!("diff-{id}-{n}")),
                            path,
                            &hunks,
                            cx,
                        )),
                )
                .into_any_element()
        }
        FileChange::Delete => {
            heading(format!("\u{2212} Deleted {shown}"), colors.file_deleted).into_any_element()
        }
        FileChange::Rename { new_path } => heading(
            format!(
                "\u{2192} Renamed {shown} \u{2192} {}",
                layout::shown_path(new_path, None)
            ),
            colors.text_link,
        )
        .into_any_element(),
    }
}

/// A change's hunks as rows: line numbers (the old one for a deletion), the
/// gutter, the tinted row and its coloured code; a quiet divider, naming the
/// enclosing scope when the patch gives one, between hunks.
fn patch_rows(id: SharedString, path: &str, hunks: &[PatchHunk], cx: &App) -> AnyElement {
    let p = cx.palette().clone();
    let code = CodePalette::current(cx);
    let colors = ConversationColors::of(cx);
    let widest = hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .filter_map(|line| line.old_line.max(line.new_line))
        .max();
    let number_width = widest.map(|widest| widest.to_string().len().max(2) as f32 * 7. + 12.);
    // Rows are as wide as the widest line, so their tints reach the end of
    // every line when the card scrolls sideways.
    let columns = hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .map(|line| layout::code_columns(&line.text))
        .max()
        .unwrap_or(0);
    let content_width =
        number_width.unwrap_or(0.) + PATCH_GUTTER + columns as f32 * PATCH_CODE_SIZE * 0.6 + 16.;
    let mut column = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(content_width))
        .py(px(4.));
    for (index, hunk) in hunks.iter().enumerate() {
        if hunk.divided(index) {
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .w_full()
                    .h(px(PATCH_LINE_HEIGHT))
                    .bg(p.bg90)
                    .pl(px(number_width.unwrap_or(0.) + PATCH_GUTTER))
                    .pr(px(10.))
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(PATCH_CODE_SIZE).mono())
                    .text_color(p.t400)
                    .child("\u{22ef}")
                    .children(
                        hunk.heading
                            .clone()
                            .map(|heading| div().min_w_0().truncate().child(heading)),
                    ),
            );
        }
        for (line, tokens) in hunk
            .lines
            .iter()
            .zip(layout::hunk_tokens(&hunk.lines, path))
        {
            let (tint, number_color, marker, marker_color) = match line.kind {
                DiffLineKind::Addition => (
                    Some(code.added_line),
                    code.added_number,
                    "+",
                    colors.diff_added_text,
                ),
                DiffLineKind::Deletion => (
                    Some(code.removed_line),
                    code.removed_number,
                    "\u{2212}",
                    colors.diff_removed_text,
                ),
                DiffLineKind::Context => (None, p.t400, "", p.t400),
            };
            let number = match line.kind {
                DiffLineKind::Deletion => line.old_line,
                _ => line.new_line,
            };
            let highlights = tokens
                .into_iter()
                .map(|token| {
                    (
                        token.range,
                        HighlightStyle {
                            color: Some(code.syntax(token.kind)),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .h(px(PATCH_LINE_HEIGHT))
                    .when_some(tint, |row, tint| row.bg(tint))
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(PATCH_CODE_SIZE).mono())
                    .when_some(number_width, |row, width| {
                        row.child(
                            div()
                                .flex_none()
                                .w(px(width))
                                .pr(px(6.))
                                .flex()
                                .justify_end()
                                .text_color(number_color)
                                .child(number.map(|n| n.to_string()).unwrap_or_default()),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .w(px(PATCH_GUTTER))
                            .flex()
                            .justify_center()
                            .text_color(marker_color)
                            .child(marker),
                    )
                    .child(
                        div().pr(px(10.)).text_color(p.fg).child(
                            StyledText::new(SharedString::from(line.text.clone()))
                                .with_highlights(highlights),
                        ),
                    ),
            );
        }
    }
    div()
        .id(id)
        .w_full()
        .max_h(px(256.))
        .overflow_scroll()
        // Code reads as typed: `!==` and `---` stay three characters.
        .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![
            ("calt".into(), 0),
            ("liga".into(), 0),
        ])))
        .child(column)
        .into_any_element()
}

/// renderStructuredValue: keys in small caps, scalars in mono.
fn structured(value: &StructuredValue, p: &crate::theme::Palette) -> AnyElement {
    let mono = |text: &str, color: Hsla| {
        div()
            .text_style(TextStyle::new(11.).mono())
            .text_color(color)
            .child(text.to_owned())
            .into_any_element()
    };
    let boxed = |inner: AnyElement| {
        div()
            .w_full()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .border_1()
            .border_color(alpha(p.border, 0.4))
            .child(inner)
            .into_any_element()
    };
    match value {
        StructuredValue::Muted(text) => mono(text, p.t300),
        StructuredValue::Scalar(text) => mono(text, p.fg),
        StructuredValue::Block(text) => boxed(mono(text, p.fg)),
        StructuredValue::Headed(line, inner) => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(mono(line, p.t300))
            .child(structured(inner, p))
            .into_any_element(),
        StructuredValue::Items(items) => div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(items.iter().map(|item| boxed(structured(item, p))))
            .into_any_element(),
        StructuredValue::Fields(fields) => div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(fields.iter().map(|(key, value)| {
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w(px(88.))
                            .text_style(TextStyle::new(10.))
                            .text_color(p.t300)
                            .child(key.to_uppercase()),
                    )
                    .child(div().flex_1().min_w_0().child(structured(value, p)))
            }))
            .into_any_element(),
    }
}

/// A plan the agent proposed, folded under its title.
fn plan_card(
    screen: &SessionScreen,
    row: usize,
    entry_id: &str,
    plan: &str,
    tone: PlanTone,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let colors = ConversationColors::of(cx);
    let (border, fill, text) = colors.plan[match tone {
        PlanTone::Proposed => 0,
        PlanTone::Denied => 1,
        PlanTone::TimedOut => 2,
    }];
    let open = screen.memory.tools_open.contains(entry_id);
    let key = entry_id.to_owned();
    div()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(4.))
        .bg(fill)
        .border_1()
        .border_color(alpha(border, 0.4))
        .text_color(text)
        .child(
            div()
                .id(SharedString::from(format!("plan-{entry_id}")))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .min_h(px(44.))
                .child(
                    div()
                        .flex_1()
                        .text_style(TextStyle::new(13.).weight(600.))
                        .child("Plan"),
                )
                .child(rotated_icon(
                    "chevron-down",
                    16.,
                    text,
                    if !open {
                        -std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let key = key.clone();
                    this.toggle(
                        row,
                        move |memory| toggle_set(&mut memory.tools_open, key),
                        cx,
                    );
                })),
        )
        .when(open, |card| {
            card.child(div().px(px(12.)).pb(px(8.)).child(markdown(
                screen,
                format!("plan-{entry_id}"),
                plan,
                MarkdownStyle::new(14., text),
                cx,
            )))
        })
        .into_any_element()
}

/// The AskUserQuestion row inside a timeline: a status line or the answer card.
fn question_row(tool: &ToolUse, dialog_shown: bool, cx: &mut Context<SessionScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let state = QuestionTranscript::derive(tool, dialog_shown);
    match &state {
        QuestionTranscript::Asking => div()
            .px(px(8.))
            .child(
                TextShimmer::new("asking-question", "Asking question...")
                    .style(TextStyle::new(13.)),
            )
            .into_any_element(),
        QuestionTranscript::Status { label, status } => div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .min_h(px(28.))
            .px(px(8.))
            .text_style(TextStyle::new(13.))
            .text_color(p.t300)
            .child(label.clone())
            .child(div().text_color(alpha(p.t300, 0.5)).child("•"))
            .child(
                div()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(status.clone()),
            )
            .into_any_element(),
        // A settled question is a decision row of its own (`layout::Decision`).
        QuestionTranscript::Answered(_) | QuestionTranscript::AnsweredWithoutEntries => div()
            .min_h(px(28.))
            .px(px(8.))
            .flex()
            .items_center()
            .text_style(TextStyle::new(13.))
            .text_color(p.t300)
            .child("Question answered")
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_times_read_as_the_phones_clock() {
        let at = DateTime::parse_from_rfc3339("2026-12-04T10:05:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let text = message_time(at);
        assert!(!text.contains('M'), "{text}");
        assert!(text.contains(":05"), "{text}");
    }
}

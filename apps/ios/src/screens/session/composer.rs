//! What the conversation puts into the app's one composer: the
//! cleaned-workspace notice and the waiting messages above the editor, and
//! Send, Add to queue or Stop in place of Send; and the chips above it, the
//! sessions it delegated and those that continue it, its branch and its
//! references.
use super::colors::ConversationColors;
use super::relations::{self, DelegationCounts};
use super::sheets::BranchFacts;
use super::SessionScreen;
use crate::screens::dock::{self, DockContext, DockPanel};
use crate::screens::home::composer::{round_button, ComposerParts, RoundButton};
use crate::screens::sessions::list::needs_you;
use crate::services::conversation::{ReferencesState, Relation, SessionConversation};
use crate::theme::{TextStyle, TextStyled, ThemeExt, FAMILY, MONO_FAMILY};
use crate::ui::elevation::control_fill;
use crate::ui::{glyphs, icon};
use gpui::{div, prelude::*, px, AnyElement, AnyView, App, Context, IntoElement, Window};

/// What the send controls show (SendControls).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendControls {
    /// Idle: the solid Send, disabled while the prompt is empty.
    Send { enabled: bool },
    /// A turn runs: Stop, with Add to queue beside it once there is a prompt.
    Running { can_queue: bool },
    /// Stop was pressed: the disabled spinner.
    Stopping,
}

impl SendControls {
    /// Nothing is sent while the prompt is empty or held: its photos still
    /// upload, or the desktop does not answer.
    pub fn resolve(is_running: bool, is_stopping: bool, is_empty: bool, is_held: bool) -> Self {
        let ready = !is_empty && !is_held;
        if is_stopping {
            Self::Stopping
        } else if is_running {
            Self::Running { can_queue: ready }
        } else {
            Self::Send { enabled: ready }
        }
    }
}

/// The conversation's parts of the composer, built each time it is drawn.
pub fn parts(
    screen: &SessionScreen,
    window: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> ComposerParts {
    let dictation = crate::bridge::dictation::Dictation::shared(cx);
    let shown = screen.effective_shown(cx);
    let ime_open = window.insets().ime.bottom > px(0.);
    let composer = screen.composer.read(cx);
    // Words being dictated into this composer can be sent before they are in the draft.
    let dictation = dictation.read(cx);
    let dictating = dictation.phase().target() == Some(composer.dictation_target().as_ref())
        && !dictation.live_text().is_empty();
    let is_empty = composer.is_empty(cx) && !dictating;
    let controls = SendControls::resolve(
        shown.is_running(),
        screen.is_stopping,
        is_empty,
        composer.is_uploading() || screen.is_offline(cx) || screen.cloud_result.blocks_send(),
    );
    let mut header: Vec<_> = super::queue::composer_header(screen, &shown, ime_open, cx)
        .into_iter()
        .collect();
    if screen.cloud_result.on_hold() {
        header.push(
            div()
                .debug_selector(|| "cloud-review-hint".into())
                .px(px(8.))
                .text_style(TextStyle::new(14.))
                .text_color(cx.palette().t300)
                .child(crate::services::conversation::cloud_result::text::HINT)
                .into_any_element(),
        );
    }
    ComposerParts {
        header,
        trailing: Some(send_controls(screen, controls, cx)),
    }
}

fn send_controls(
    screen: &SessionScreen,
    controls: SendControls,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let submit = |id, glyph, enabled, cx: &mut Context<SessionScreen>| {
        let enabled = enabled && !screen.is_submitting;
        let face = if enabled {
            RoundButton::Solid(glyph)
        } else {
            RoundButton::Disabled(glyph)
        };
        round_button(id, face, cx).when(enabled, |b| {
            b.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
        })
    };
    match controls {
        SendControls::Send { enabled } => {
            submit("composer-send", "arrow-up-sw3", enabled, cx).into_any_element()
        }
        SendControls::Running { can_queue } => div()
            .flex_none()
            .items_end()
            .flex()
            .flex_row()
            .when(can_queue, |row| {
                row.child(submit("queue", "list-plus", true, cx))
            })
            .child(
                round_button("stop", RoundButton::Stop, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
            .into_any_element(),
        SendControls::Stopping => round_button("stop", RoundButton::Busy, cx).into_any_element(),
    }
}

const CHIP_TEXT: TextStyle = TextStyle::new(13.);

/// A chip above the composer: a flat fill, no edge and no shadow.
fn chip(id: &'static str, glyph: &'static str, cx: &App) -> gpui::Stateful<gpui::Div> {
    plain_chip(id, cx).child(icon(glyph, 14., cx.palette().t200))
}

fn plain_chip(id: &'static str, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(id)
        .flex_none()
        .h(px(30.))
        .pl(px(10.))
        .pr(px(11.))
        .rounded(px(15.))
        .bg(control_fill(cx))
        .active(|s| s.opacity(0.6))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .text_style(CHIP_TEXT)
        .text_color(p.t200)
}

/// A chip with the width it takes.
struct Chip {
    element: AnyElement,
    width: f32,
}

/// The space beside and between chips.
const CHIP_MARGIN: f32 = 14.;
const CHIP_GAP: f32 = 6.;
const MAX_BRANCH_WIDTH: f32 = 180.;

impl Chip {
    /// `glyph` and each text are what the chip lays out in a row.
    fn new(
        element: impl IntoElement,
        glyph: f32,
        texts: &[(&str, TextStyle)],
        window: &Window,
    ) -> Self {
        Self {
            element: element.into_any_element(),
            width: chip_width(glyph, texts, window),
        }
    }
}

fn chip_width(glyph: f32, texts: &[(&str, TextStyle)], window: &Window) -> f32 {
    let texts: f32 = texts
        .iter()
        .map(|(text, style)| CHIP_GAP + text_width(text, *style, window))
        .sum();
    // The chip's own padding on both sides.
    21. + glyph + texts
}

fn text_width(text: &str, style: TextStyle, window: &Window) -> f32 {
    let mut font = gpui::font(if style.mono { MONO_FAMILY } else { FAMILY });
    font.weight = gpui::FontWeight(style.weight);
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_owned().into(), style.size(), &[run], None);
    f32::from(line.width)
}

/// Which chips show, most important first: each one that still fits whole.
fn fitting(widths: &[f32], available: f32) -> Vec<bool> {
    let mut used = -CHIP_GAP;
    widths
        .iter()
        .map(|width| {
            let fits = used + CHIP_GAP + width <= available;
            if fits {
                used += CHIP_GAP + width;
            }
            fits
        })
        .collect()
}

/// What the session relates to and works on: the sessions it delegated, those
/// that continue it, the branch it integrates into with its changes, and the
/// count of its references. Where they do not all fit, the later ones give
/// way: the right panel has the branch, and the header's menu the references.
pub fn context_chips(
    screen: &SessionScreen,
    shown: &SessionConversation,
    window: &Window,
    cx: &mut Context<SessionScreen>,
) -> Option<AnyElement> {
    let mut chips = relation_chips(screen, window, cx);
    chips.extend(branch_chip(screen, shown, window, cx));
    chips.extend(references_chip(screen, shown, window, cx));
    if chips.is_empty() {
        return None;
    }
    let widths: Vec<f32> = chips.iter().map(|chip| chip.width).collect();
    let available = f32::from(window.viewport_size().width) - 2. * CHIP_MARGIN;
    let fits = fitting(&widths, available);
    Some(
        div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(CHIP_GAP))
            .px(px(CHIP_MARGIN))
            .children(
                chips
                    .into_iter()
                    .zip(fits)
                    .filter_map(|(chip, fits)| fits.then_some(chip.element)),
            )
            .into_any_element(),
    )
}

/// Those of its delegated sessions that wait on the user or are at work, all
/// of them, and the sessions that continue this one.
fn relation_chips(
    screen: &SessionScreen,
    window: &Window,
    cx: &mut Context<SessionScreen>,
) -> Vec<Chip> {
    let p = cx.palette().clone();
    let counts = DelegationCounts::of(&screen.relatives);
    let continued = relations::with(&screen.relatives, Relation::ContinuedIn).count();
    let mut chips = Vec::new();
    let text = CHIP_TEXT;
    if counts.waiting > 0 {
        let label = needs_you(counts.waiting);
        chips.push(Chip::new(
            plain_chip("delegations-waiting", cx)
                .bg(p.waiting_fill)
                .font_weight(gpui::FontWeight(600.))
                .text_color(p.fg)
                .child(glyphs::waiting_dot(&p))
                .child(label.clone())
                .on_click(cx.listener(|this, _, _, cx| this.show_delegations(cx))),
            8.,
            &[(&label, text.weight(600.))],
            window,
        ));
    }
    if counts.working > 0 {
        let label = format!("{} working", counts.working);
        chips.push(Chip::new(
            plain_chip("delegations-working", cx)
                .child(glyphs::working(13., p.t200))
                .child(label.clone())
                .on_click(cx.listener(|this, _, _, cx| this.show_delegations(cx))),
            13.,
            &[(&label, text)],
            window,
        ));
    }
    if counts.total > 0 {
        let label = format!("{} delegated", counts.total);
        chips.push(Chip::new(
            chip(
                "delegations",
                glyphs::relation_mark(Relation::DelegatedTo),
                cx,
            )
            .child(label.clone())
            .on_click(cx.listener(|this, _, _, cx| this.show_delegations(cx))),
            14.,
            &[(&label, text)],
            window,
        ));
    }
    if continued > 0 {
        let label = format!("{} {continued}", Relation::ContinuedIn.label());
        chips.push(Chip::new(
            plain_chip("continued-in", cx)
                .bg(p.fork_fill)
                .text_color(p.fork_text)
                .child(relations::mark(Relation::ContinuedIn, 13., cx))
                .child(label.clone())
                .on_click(cx.listener(|this, _, _, cx| this.show_references(cx))),
            13.,
            &[(&label, text)],
            window,
        ));
    }
    chips
}

/// A tap opens Source Control, which names the working branch; a long press
/// shows the branch's facts. A chat has none.
fn branch_chip(
    screen: &SessionScreen,
    shown: &SessionConversation,
    window: &Window,
    cx: &mut Context<SessionScreen>,
) -> Option<Chip> {
    if screen.is_scratch(cx) {
        return None;
    }
    let p = cx.palette().clone();
    let colors = ConversationColors::of(cx);
    let branch = shown.facts.as_ref()?.branch.clone()?;
    let status = &shown.branch;
    let target = status.target_branch.clone();
    let source_control =
        screen
            .panels
            .clone()
            .zip(screen.project_id(cx))
            .map(|(panels, project)| {
                let session = screen.session_id.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let context = DockContext::new(
                        project.clone(),
                        Some(session.clone()),
                        Some(DockPanel::SourceControl),
                    );
                    dock::present(&panels, context, cx);
                }
            });
    let facts = BranchFacts {
        branch: branch.clone(),
        uses_worktree: shown.uses_worktree,
        from: target.clone(),
        short_id: screen
            .session_id
            .replace('-', "")
            .chars()
            .take(8)
            .collect::<String>()
            .to_lowercase(),
    };
    let sheets = screen.shell.sheets.clone();
    let name = target.unwrap_or(branch);
    let count = TextStyle::new(12.);
    let changes = (status.additions > 0 || status.deletions > 0).then(|| {
        (
            format!("+{}", status.additions),
            format!("\u{2212}{}", status.deletions),
        )
    });
    let behind = (status.commits_behind > 0).then(|| format!("↓{}", status.commits_behind));
    let mut texts: Vec<(&str, TextStyle)> = Vec::new();
    if let Some((added, deleted)) = &changes {
        texts.extend([(added.as_str(), count.mono()), (deleted, count.mono())]);
    }
    texts.extend(behind.as_deref().map(|behind| (behind, count)));
    let name_width = text_width(&name, CHIP_TEXT, window).min(MAX_BRANCH_WIDTH);
    let width = chip_width(14., &texts, window) + CHIP_GAP + name_width;
    let element = chip("branch-chip", "git-branch", cx)
        .child(
            div()
                .max_w(px(MAX_BRANCH_WIDTH))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(name),
        )
        .when_some(changes, |chip, (added, deleted)| {
            chip.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .text_style(count.mono())
                    .child(div().text_color(colors.emerald600).child(added))
                    .child(div().text_color(colors.rose600).child(deleted)),
            )
        })
        .when_some(behind, |chip, behind| {
            chip.child(
                div()
                    .flex_none()
                    .text_style(count)
                    .text_color(p.t300)
                    .child(behind),
            )
        })
        .when_some(source_control, |chip, open| chip.on_click(open))
        .on_aux_click(move |event, _, cx| {
            if event.is_secondary() {
                let view: AnyView = cx.new(|_| facts.clone().with_sheets(sheets.clone())).into();
                sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
            }
        })
        .into_any_element();
    Some(Chip { element, width })
}

/// `16 refs`
fn references_label(count: usize) -> String {
    format!("{count} {}", if count == 1 { "ref" } else { "refs" })
}

/// The session's references (`session_references_popover`). Not offered while
/// the desktop's flag is off.
fn references_chip(
    screen: &SessionScreen,
    shown: &SessionConversation,
    window: &Window,
    cx: &mut Context<SessionScreen>,
) -> Option<Chip> {
    if !screen.offers_references() {
        return None;
    }
    let p = cx.palette().clone();
    let loading = shown.references_state == ReferencesState::Loading && shown.references.is_empty();
    let label = references_label(shown.references.len());
    Some(Chip::new(
        chip("refs", "link", cx)
            .child(if loading {
                fluid_ui::spinner::spinner(p.t300, 12.).into_any_element()
            } else {
                label.clone().into_any_element()
            })
            .on_click(cx.listener(|this, _, _, cx| this.show_references(cx))),
        14.,
        &[(&label, CHIP_TEXT)],
        window,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_that_do_not_fit_whole_give_way_to_later_ones_that_do() {
        // Three delegation chips, the branch and the references on a 374pt row.
        assert_eq!(
            fitting(&[108., 98., 122., 137., 75.], 374.),
            [true, true, true, false, false]
        );
        assert_eq!(
            fitting(&[122., 160., 75.], 280.),
            [true, false, true],
            "the space left goes to one that fits"
        );
        assert_eq!(fitting(&[100., 100.], 206.), [true, true]);
        assert!(fitting(&[], 374.).is_empty());
    }

    #[test]
    fn references_are_counted_in_words() {
        assert_eq!(references_label(0), "0 refs");
        assert_eq!(references_label(1), "1 ref");
        assert_eq!(references_label(16), "16 refs");
    }

    #[test]
    fn controls_follow_the_turn_and_the_draft() {
        assert_eq!(
            SendControls::resolve(false, false, true, false),
            SendControls::Send { enabled: false }
        );
        assert_eq!(
            SendControls::resolve(false, false, false, false),
            SendControls::Send { enabled: true }
        );
        assert_eq!(
            SendControls::resolve(false, false, false, true),
            SendControls::Send { enabled: false },
            "photos still uploading hold the send"
        );
        assert_eq!(
            SendControls::resolve(true, false, true, false),
            SendControls::Running { can_queue: false }
        );
        assert_eq!(
            SendControls::resolve(true, false, false, false),
            SendControls::Running { can_queue: true }
        );
        assert_eq!(
            SendControls::resolve(true, false, false, true),
            SendControls::Running { can_queue: false }
        );
        assert_eq!(
            SendControls::resolve(true, true, false, false),
            SendControls::Stopping
        );
    }
}

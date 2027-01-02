use gpui::prelude::*;
use gpui::{
    canvas, div, px, AnyElement, App, ClickEvent, Context, HighlightStyle, MouseMoveEvent,
    SharedString, StyledText, Window,
};
use ui_core::i18n::Locale;

use super::titlebar;
use crate::document_selection::DocumentParent as _;
use crate::files_state::SearchSort;
use crate::icons::icon;
use crate::motion::SurfaceListener as _;
use crate::palette as p;
use crate::shell::file::format_file_size;
use crate::shell::ChroShell;

/// A horizontal scroller that only takes horizontal wheel motion, as in a
/// browser. GPUI otherwise turns a vertical wheel over an x-only scroller into
/// sideways scrolling, so scrolling a transcript or diff past a wide table or
/// code block would slide that block instead of the page.
pub(in crate::shell) trait HorizontalScrollExt:
    StatefulInteractiveElement + Styled
{
    fn horizontal_scroll(mut self) -> Self {
        self.style().restrict_scroll_to_axis = Some(true);
        self.overflow_x_scroll()
    }
}

impl<E: StatefulInteractiveElement + Styled> HorizontalScrollExt for E {}

/// Attaches the shell tooltip to an element.
///
/// The element re-asserts its hover on every pointer move rather than relying
/// on a leave event, so a tooltip cannot outlive the element that owns it -
/// an element that disappears under the pointer simply stops asserting.
///
/// While it is the hovered target the element also publishes its own rectangle,
/// which is what the tooltip hangs off: the panel is centered under the trigger
/// like the baseline's, not dropped wherever the pointer happens to be.
pub(in crate::shell) trait TooltipExt:
    InteractiveElement + ParentElement + Sized
{
    fn tooltip_text(
        self,
        cx: &Context<ChroShell>,
        text: impl Into<SharedString>,
        delay_ms: u64,
    ) -> Self {
        self.tooltip_text_for(cx.weak_entity(), text, delay_ms)
    }

    fn tooltip_text_for(
        self,
        shell: gpui::WeakEntity<ChroShell>,
        text: impl Into<SharedString>,
        delay_ms: u64,
    ) -> Self {
        let text = text.into();
        let anchor_shell = shell.clone();
        let anchor_text = text.clone();
        let press_shell = shell.clone();
        // Cached prepaint keeps this cell and the event listener alive. A new
        // hover can therefore publish its anchor without rebuilding its view.
        let trigger_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let measured_bounds = trigger_bounds.clone();
        self.child(
            canvas(
                move |bounds, _window, cx| {
                    measured_bounds.set(Some(bounds));
                    let Some(shell) = anchor_shell.upgrade() else {
                        return;
                    };
                    let state = shell.read(cx);
                    // Only the hovered element publishes, and only when the
                    // pointer is really inside it: two elements can share one
                    // label, and the last one painted must not win.
                    if state.tooltip.target() != Some(anchor_text.as_ref())
                        || !bounds.contains(&state.pointer_position)
                        || state.tooltip_anchor == bounds
                    {
                        return;
                    }
                    cx.defer(move |cx| {
                        shell.update(cx, |shell, cx| {
                            shell.tooltip_anchor = bounds;
                            if shell.tooltip.visible().is_some() {
                                shell.notify_region(crate::shell::regions::Region::Tooltip, cx);
                            }
                        });
                    });
                },
                |_bounds, _measurement, _window, _cx| {},
            )
            .absolute()
            .inset_0(),
        )
        .on_mouse_move(move |event: &MouseMoveEvent, _window, cx| {
            if event.pressed_button.is_some() || cx.has_active_drag() {
                return;
            }
            let text = text.clone();
            let _ = shell.update(cx, |shell, cx| {
                if let Some(bounds) = trigger_bounds
                    .get()
                    .filter(|bounds| bounds.contains(&event.position))
                {
                    let changed = shell.tooltip_anchor != bounds;
                    shell.tooltip_anchor = bounds;
                    if changed && shell.tooltip.visible().is_some() {
                        shell.notify_region(crate::shell::regions::Region::Tooltip, cx);
                    }
                }
                shell.tooltip_hovered(text, delay_ms, cx);
            });
        })
        .on_any_mouse_down(move |_event, _window, cx| {
            let _ = press_shell.update(cx, |shell, cx| {
                if shell.tooltip.pressed() {
                    shell.notify_region(crate::shell::regions::Region::Tooltip, cx);
                }
            });
        })
    }
}

impl<E: InteractiveElement + ParentElement> TooltipExt for E {}

pub(in crate::shell) fn icon_button(
    id: &'static str,
    name: &'static str,
    size: f32,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    tooltip: impl Into<SharedString>,
    cx: &Context<ChroShell>,
) -> AnyElement {
    let main = matches!(
        id,
        "toggle-left-dock"
            | "toggle-right-dock"
            | "open-settings"
            | "title-bar-more"
            | "switch-to-edge"
    );
    // Keep other surfaces' shared helper behavior unchanged, including the
    // edge window's optical icon offsets and press styles.
    if !main {
        return div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(26.0))
            .rounded(px(7.0))
            .cursor_pointer()
            .when(active, |button| button.bg(p::pressed()))
            .hover(|style| style.bg(p::hover()))
            .active(|style| style.bg(p::pressed()))
            .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
            .on_click(on_click)
            .child(icon(name, size, p::icon_fg()))
            .into_any_element();
    }
    // The reference cn() concatenates text classes: muted wins at rest,
    // including open toggles; the hover foreground still takes precedence.
    div()
        .id(id)
        .group(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .when(id != "toggle-left-dock", |button| {
            button.ml(px(titlebar::CONTROL_MARGIN))
        })
        .size(px(titlebar::BUTTON))
        .rounded(px(titlebar::RADIUS))
        .cursor_pointer()
        .text_color(titlebar::muted())
        .hover(|style| {
            style
                .bg(titlebar::hover())
                .text_color(titlebar::foreground())
        })
        .tooltip_text(cx, tooltip, titlebar::TOOLTIP_DELAY)
        .on_click(on_click)
        .child(
            icon(name, size, titlebar::muted())
                .group_hover(id, |style| style.text_color(titlebar::foreground())),
        )
        .into_any_element()
}

/// A top-bar control that only acts when there is somewhere to go. The idle
/// state stays drawn instead of disappearing, so the pair keeps its place in
/// the bar and the window chrome does not shift as history builds up.
pub(in crate::shell) fn history_button(
    id: &'static str,
    name: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    tooltip: impl Into<SharedString>,
    cx: &Context<ChroShell>,
) -> AnyElement {
    let button = div()
        .id(id)
        .group(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(titlebar::BUTTON))
        .rounded(px(titlebar::RADIUS))
        .flex_none()
        .text_color(titlebar::muted())
        .child(
            icon(name, titlebar::ICON, titlebar::muted()).when(enabled, |glyph| {
                glyph.group_hover(id, |style| style.text_color(titlebar::foreground()))
            }),
        );
    if !enabled {
        return button
            .opacity(titlebar::DISABLED_OPACITY)
            .into_any_element();
    }
    button
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(titlebar::hover())
                .text_color(titlebar::foreground())
        })
        .tooltip_text(cx, tooltip, titlebar::TOOLTIP_DELAY)
        .on_click(on_click)
        .into_any_element()
}

pub(in crate::shell) fn sidebar_project_menu_item(
    id: &'static str,
    icon_name: &'static str,
    label: &'static str,
    selected: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(28.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .when(selected, |row| row.bg(p::hover()))
        .hover(|style| style.bg(p::hover()))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(icon(icon_name, 14.0, p::icon_fg()))
        .child(div().text_size(px(12.0)).child(label))
        .into_any_element()
}

/// A row of the session menu or of one of its submenus.
pub(in crate::shell) fn session_menu_row(
    id: SharedString,
    leading: Option<AnyElement>,
    label: SharedString,
    selected: bool,
    trailing_chevron: bool,
    on_hover: impl Fn(&bool, &mut Window, &mut gpui::App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(28.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .when(selected, |row| row.bg(p::hover()))
        .hover(|style| style.bg(p::hover()))
        .on_hover(on_hover)
        .on_click(on_click)
        .children(leading)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(12.0))
                .child(label),
        )
        .when(trailing_chevron, |row| {
            row.child(icon("chevron-right", 13.0, p::muted()))
        })
        .into_any_element()
}

/// Single-line text that ends in an ellipsis when it runs out of room.
///
/// The plain truncate helper also pins the text to `nowrap`, and a nowrap
/// measurement short-circuits the layout cache: the first (intrinsic-width)
/// pass is reused for the final pass, so the string is never re-shaped
/// against the width it actually got and spills out of its box instead of
/// ellipsizing. Leaving wrapping enabled forces that second measurement, and
/// the single clamped line then carries the ellipsis.
pub(in crate::shell) trait EllipsizeExt: Styled + Sized {
    fn ellipsize(self) -> Self {
        self.overflow_hidden().text_ellipsis().line_clamp(1)
    }
}

impl<T: Styled> EllipsizeExt for T {}

/// The platform's primary modifier token.
fn modifier_label() -> &'static str {
    if crate::shell::host::platform() == ui_core::host::Platform::Mac {
        "⌘"
    } else {
        "Ctrl"
    }
}

/// A shortcut rendered as small key badges (`["mod", "N"]` → ⌘ N). The badges
/// inherit the surrounding text color so the same hint reads correctly on a
/// list row and inside a tooltip alike.
pub(in crate::shell) fn keyboard_hint(keys: &[&'static str]) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.0))
        .children(keys.iter().map(|key| {
            div()
                .h(px(16.0))
                .min_w(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_size(px(10.0))
                .line_height(px(10.0))
                .opacity(0.6)
                .child(if *key == "mod" {
                    modifier_label()
                } else {
                    *key
                })
        }))
}

/// Left-panel row geometry. Every row (navigation, band caption, project,
/// group, session, fold, file tree) is laid out on the same two columns: a
/// leading slot for its icon or status marker, then its label, so icons and
/// labels line up down the whole panel.
///
/// Space between the panel's edges and its rows' highlight.
pub(in crate::shell) const SIDEBAR_INSET_X: f32 = 6.0;
/// Space inside a row before its leading slot and after its trailing column.
pub(in crate::shell) const SIDEBAR_ROW_PAD_X: f32 = 8.0;
/// Width of a row's leading slot.
pub(in crate::shell) const SIDEBAR_LEAD: f32 = 18.0;
/// Space between the leading slot and the label.
pub(in crate::shell) const SIDEBAR_LEAD_GAP: f32 = 8.0;
/// Height of a one-line row.
pub(in crate::shell) const SIDEBAR_ROW_HEIGHT: f32 = 30.0;
/// Space between two rows.
pub(in crate::shell) const SIDEBAR_ROW_GAP: f32 = 2.0;
/// One nesting level: a nested row's leading slot sits under its parent's
/// label.
pub(in crate::shell) const SIDEBAR_NEST_STEP: f32 = SIDEBAR_LEAD + SIDEBAR_LEAD_GAP;
/// Where a row's label starts, from the row's own left edge.
pub(in crate::shell) const SIDEBAR_LABEL_X: f32 = SIDEBAR_ROW_PAD_X + SIDEBAR_NEST_STEP;
/// Where a band caption starts: at the left edge of the rows' 16px icons.
pub(in crate::shell) const SIDEBAR_CAPTION_X: f32 = SIDEBAR_ROW_PAD_X + (SIDEBAR_LEAD - 16.0) / 2.0;

/// Where the leading slot of a row nested `depth` levels starts, from the
/// row's own left edge.
pub(in crate::shell) fn sidebar_lead_x(depth: usize) -> f32 {
    SIDEBAR_ROW_PAD_X + depth as f32 * SIDEBAR_NEST_STEP
}

/// The skeleton of a left-panel row: `leading` centered in the fixed leading
/// slot, then whatever the caller adds (the label, then a trailing column).
/// The slot keeps its width whatever `leading` measures, so a mark reaching
/// past its icon (an [`icon_badge`]) overflows into the gap instead of moving
/// the label.
pub(in crate::shell) fn sidebar_row(depth: usize, leading: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(SIDEBAR_LEAD_GAP))
        .pl(px(sidebar_lead_x(depth)))
        .pr(px(SIDEBAR_ROW_PAD_X))
        .rounded(px(6.0))
        .child(
            div()
                .w(px(SIDEBAR_LEAD))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(leading),
        )
}

/// A 16px glyph with the left panel's unread badge on its lower right corner:
/// the mark a session row and the inbox row share. `cutout` is the surface
/// the row sits on, so the badge reads as cut out of the glyph.
pub(in crate::shell) fn icon_badge(
    glyph: impl IntoElement,
    badge: Option<gpui::Rgba>,
    cutout: gpui::Rgba,
) -> gpui::Div {
    div()
        .relative()
        .size(px(16.0))
        .flex_none()
        .child(glyph)
        .when_some(badge, |d, color| {
            d.child(
                div()
                    .absolute()
                    .right(px(-3.0))
                    .bottom(px(-3.0))
                    .size(px(9.0))
                    .rounded_full()
                    .border_1()
                    .border_color(cutout)
                    .bg(color),
            )
        })
}

/// One row of the fixed navigation block at the top of the left panel (New
/// chat, Inbox, Automations). The row is its own hover group under `id`. An
/// `unread` row sets its label the way an unread session's title is set.
pub(in crate::shell) fn sidebar_nav_row(
    id: &'static str,
    active: bool,
    unread: bool,
    leading: impl IntoElement,
    label: impl Into<SharedString>,
    trailing: Option<AnyElement>,
) -> gpui::Stateful<gpui::Div> {
    sidebar_row(0, leading)
        .id(id)
        .group(id)
        .w_full()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(if active { p::text() } else { p::icon_fg() })
        .when(active, |row| row.bg(p::hover()))
        .hover(|style| style.bg(p::hover()).text_color(p::text()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .ellipsize()
                .when(unread, |label| {
                    label
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p::text())
                })
                .document_child(label.into()),
        )
        .children(trailing)
}

/// The count shown in the trailing column of a [`sidebar_nav_row`].
pub(in crate::shell) fn sidebar_nav_count(count: usize) -> AnyElement {
    div()
        .flex_none()
        .text_size(px(11.0))
        .text_color(p::muted())
        .child(count.to_string())
        .into_any_element()
}

/// Small quiet action button revealed on a hovered list row (pin, archive,
/// new chat). It carries a 14px glyph and lights up on its own hover.
pub(in crate::shell) fn sidebar_row_action(
    id: (&'static str, usize),
    icon_name: &'static str,
    size: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let group = SharedString::from(format!("{}-{}", id.0, id.1));
    div()
        .id(id)
        .group(group.clone())
        .flex_none()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|style| style.bg(p::row_action_hover()))
        .on_click(on_click)
        .child(
            icon(icon_name, 14.0, p::icon_fg())
                .group_hover(group, |style| style.text_color(p::text())),
        )
        .into_any_element()
}

/// Height of a session row's first line: its title, and the trailing slot
/// beside it.
pub(in crate::shell) const SESSION_ROW_LINE_HEIGHT: f32 = 20.0;

/// The trailing slot of a session row. Its height is fixed: a hovered row
/// trades its status for actions here, and a slot sized by what it shows
/// would change the row's height and move every row below it.
pub(in crate::shell) fn session_row_trailing_slot(content: impl IntoElement) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(SESSION_ROW_LINE_HEIGHT))
        .child(content)
}

/// A session row: `target` takes the pointer, `pill` is what the reader sees.
/// The target spans the row's whole pitch, the gap under the pill included,
/// so the pointer goes straight from one row to the next instead of leaving
/// one and entering the other across a strip that belongs to neither.
pub(in crate::shell) fn session_row_target(
    target: gpui::Stateful<gpui::Div>,
    pill: gpui::Div,
) -> AnyElement {
    target
        .flex_none()
        .pb(px(SIDEBAR_ROW_GAP))
        .child(pill)
        .into_any_element()
}

/// First-load placeholder for the session list.
pub(in crate::shell) fn sidebar_loading_row() -> AnyElement {
    sidebar_row(0, crate::icons::loading_dot(12.0, p::quiet_text()))
        .flex_none()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .into_any_element()
}

/// A list's empty state, on the label column.
pub(in crate::shell) fn sidebar_empty_label(message: &'static str) -> AnyElement {
    div()
        .flex_none()
        .h(px(SIDEBAR_ROW_HEIGHT))
        .flex()
        .items_center()
        .pl(px(SIDEBAR_LABEL_X))
        .text_size(px(13.0))
        .text_color(p::quiet_text())
        .child(message)
        .into_any_element()
}

/// `text` is the localized `fileTruncatedPreview` copy.
pub(in crate::shell) fn file_truncated_banner(text: &'static str) -> AnyElement {
    div()
        .flex_none()
        .px(px(12.0))
        .py(px(6.0))
        .bg(p::alpha(0xf59e0b, 0.1))
        .text_size(px(10.5))
        .text_color(p::warning())
        .child(text)
        .into_any_element()
}

pub(in crate::shell) fn large_text_safe_mode_banner(
    locale: Locale,
    size: u64,
    prose: bool,
) -> AnyElement {
    let disabled = if locale == Locale::Ja {
        if prose {
            "リッチテキスト表示、構文の色分け、行の折り返し"
        } else {
            "構文の色分け、行の折り返し"
        }
    } else if prose {
        "Rich-text rendering, syntax highlighting, and line wrapping"
    } else {
        "Syntax highlighting and line wrapping"
    };
    div()
        .flex_none()
        .px(px(12.0))
        .py(px(6.0))
        .bg(p::alpha(0xf59e0b, 0.1))
        .text_size(px(10.5))
        .text_color(p::warning())
        .child(if locale == Locale::Ja {
            format!("ファイルが大きいため（{}）、{disabled}を無効にしました。プレーンテキストで編集できます。", format_file_size(size))
        } else {
            format!(
                "Large text file ({}). {disabled} are disabled; editing remains available in plain-text mode.",
                format_file_size(size)
            )
        })
        .into_any_element()
}

pub(in crate::shell) fn search_hint(message: &'static str, loading: bool) -> AnyElement {
    div()
        .px(px(12.0))
        .py(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_center()
        .text_size(px(11.5))
        .text_color(p::muted())
        .when(loading, |hint| {
            hint.child(crate::icons::spinner(12.0, p::muted()))
        })
        .child(message)
        .into_any_element()
}

/// The compact command button shared by agent status rows and inline notices.
pub(in crate::shell) fn native_button(
    id: &'static str,
    label: &'static str,
    compact: bool,
    busy: bool,
    variant: ui_core::ButtonVariant,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let layout = ui_core::ButtonLayout::for_size(ui_core::ControlSize::Small);
    div()
        .id(id)
        .h(px(if compact { 24.0 } else { layout.height }))
        .px(px(if compact { 8.0 } else { layout.padding_x }))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .text_size(px(if compact { 11.0 } else { layout.font_size }))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(variant == ui_core::ButtonVariant::Primary, |button| {
            button.bg(p::text()).text_color(p::card_bg())
        })
        .when(variant == ui_core::ButtonVariant::Outline, |button| {
            button.border_1().border_color(p::card_border())
        })
        .when(variant == ui_core::ButtonVariant::Ghost, |button| {
            button.text_color(p::muted())
        })
        .when(busy, |button| button.opacity(0.5))
        .when(!busy, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.opacity(0.8))
                .on_click(on_click)
        })
        .when(busy && variant != ui_core::ButtonVariant::Ghost, |button| {
            button.child(crate::icons::spinner(12.0, p::muted()))
        })
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn dialog_button(
    id: &'static str,
    label: &'static str,
    danger: bool,
    focused: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let layout = ui_core::ButtonLayout::for_size(ui_core::ControlSize::Small);
    div()
        .id(id)
        .h(px(layout.height))
        .px(px(layout.padding_x))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .when(!danger, |button| {
            button.border_1().border_color(p::card_border())
        })
        .when(danger, |button| {
            button.bg(p::deleted()).text_color(p::hex(0xffffff))
        })
        .when(focused, |button| {
            button
                .border_1()
                .border_color(if danger { p::hex(0xffffff) } else { p::blue() })
        })
        .cursor_pointer()
        .text_size(px(layout.font_size))
        .font_weight(gpui::FontWeight::MEDIUM)
        .hover(|style| {
            if danger {
                style.opacity(0.9)
            } else {
                style.bg(p::hover())
            }
        })
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn recovery_button(
    id: &'static str,
    label: &'static str,
    primary: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let layout = ui_core::ButtonLayout::for_size(ui_core::ControlSize::Small);
    div()
        .id(id)
        .h(px(layout.height))
        .px(px(layout.padding_x))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .border_1()
        .border_color(if primary {
            p::primary_alpha(0.55)
        } else {
            p::card_border()
        })
        .bg(if primary { p::blue() } else { p::card_bg() })
        .text_color(if primary {
            p::primary_foreground()
        } else {
            p::text()
        })
        .cursor_pointer()
        .text_size(px(layout.font_size))
        .font_weight(gpui::FontWeight::MEDIUM)
        .hover(|style| style.opacity(0.9))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

pub(in crate::shell) fn truncate_diagnostic_report(report: &str, max_bytes: usize) -> String {
    if report.len() <= max_bytes {
        return report.to_string();
    }
    let mut start = report.len() - max_bytes;
    while !report.is_char_boundary(start) {
        start += 1;
    }
    format!("…\n{}", &report[start..])
}

pub(in crate::shell) fn sort_menu_row(
    option: SearchSort,
    selected: bool,
    cx: &mut Context<ChroShell>,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "file-search-sort-{}",
            option.wire()
        )))
        .h(px(25.0))
        .px(px(7.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .text_size(px(10.5))
        .when(selected, |row| row.bg(p::primary_alpha(0.15)))
        .hover(|style| style.bg(p::hover()).text_color(p::text()))
        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
            shell.file_search_sort = option;
            shell.file_search_sort_menu_open = false;
            shell.rerun_file_search(cx);
        }))
        .child(
            div()
                .w(px(10.0))
                .flex_none()
                .text_color(p::blue())
                .child(if selected { "●" } else { "" }),
        )
        .child(div().min_w_0().flex_1().truncate().child(option.label()))
        .into_any_element()
}

pub(in crate::shell) fn changelog_note_styled_text(note: &str) -> StyledText {
    let segments = crate::changelog::split_inline_code(note);
    if segments.is_empty() {
        return StyledText::new(SharedString::from(note.to_string()));
    }
    let mut text = String::new();
    let mut highlights = Vec::new();
    for segment in segments {
        let start = text.len();
        text.push_str(&note[segment.range]);
        if segment.code {
            highlights.push((
                start..text.len(),
                HighlightStyle {
                    background_color: Some(p::pressed().into()),
                    ..Default::default()
                },
            ));
        }
    }
    if highlights.is_empty() {
        StyledText::new(SharedString::from(text))
    } else {
        StyledText::new(SharedString::from(text)).with_highlights(highlights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size, Bounds, Modifiers, Pixels};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    /// Lays out `content` in a session row's trailing slot and returns the
    /// slot's height.
    fn trailing_slot_height(cx: &mut gpui::TestAppContext, content_height: f32) -> f32 {
        let below = Rc::new(Cell::new(0.0));
        let record = below.clone();
        let marker = canvas(
            move |bounds: Bounds<Pixels>, _, _| record.set(f32::from(bounds.origin.y)),
            |_, _, _, _| {},
        )
        .size(px(1.0));
        let slot = session_row_trailing_slot(div().w(px(18.0)).h(px(content_height)));
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(200.0), px(200.0)),
            |_, _| div().flex().flex_col().child(slot).child(marker),
        );
        below.get()
    }

    #[gpui::test]
    fn a_session_rows_trailing_slot_keeps_its_height_whatever_it_shows(
        cx: &mut gpui::TestAppContext,
    ) {
        // Idle status text, hover actions, and a merged session's archive
        // button: swapping one for another must not move the rows below.
        for content in [0.0, 18.0, 20.0, 22.0] {
            assert_eq!(
                trailing_slot_height(cx, content),
                SESSION_ROW_LINE_HEIGHT,
                "content {content}px"
            );
        }
    }

    struct TwoRows {
        hovered: Rc<RefCell<std::collections::BTreeSet<usize>>>,
    }

    impl gpui::Render for TwoRows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().flex().flex_col().children((0..2).map(|row| {
                let hovered = self.hovered.clone();
                session_row_target(
                    div()
                        .id(("row", row))
                        .on_hover(cx.listener(move |_, entered: &bool, _, _| {
                            let mut hovered = hovered.borrow_mut();
                            if *entered {
                                hovered.insert(row);
                            } else {
                                hovered.remove(&row);
                            }
                        })),
                    div().h(px(30.0)),
                )
            }))
        }
    }

    #[gpui::test]
    fn moving_down_the_session_list_goes_straight_from_one_row_to_the_next(
        cx: &mut gpui::TestAppContext,
    ) {
        let hovered = Rc::new(RefCell::new(std::collections::BTreeSet::new()));
        let rows = hovered.clone();
        let (_, cx) = cx.add_window_view(move |_, _| TwoRows { hovered: rows });
        // Through the first row's pill, the gap under it, and into the second.
        let seen = (10..50)
            .map(|y| {
                cx.simulate_mouse_move(point(px(20.0), px(y as f32)), None, Modifiers::none());
                hovered.borrow().iter().copied().collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        assert_eq!(seen.first().unwrap(), &[0]);
        assert_eq!(seen.last().unwrap(), &[1]);
        assert!(
            seen.iter().all(|rows| rows.len() == 1),
            "every pointer position is over exactly one row: {seen:?}"
        );
    }

    /// Where one left-panel row put its leading element and its label.
    #[derive(Clone, Copy, Debug, Default)]
    struct RowColumns {
        lead_center: f32,
        label_left: f32,
    }

    fn probe(record: Rc<Cell<f32>>, at: fn(Bounds<Pixels>) -> f32) -> gpui::Canvas<()> {
        canvas(move |bounds, _, _| record.set(at(bounds)), |_, _, _, _| {})
    }

    /// Lays out one left-panel row per `(depth, leading width)` and reports
    /// where each put its leading element's center and its label.
    fn row_columns(cx: &mut gpui::TestAppContext, rows: &[(usize, f32)]) -> Vec<RowColumns> {
        let probes = rows
            .iter()
            .map(|_| (Rc::new(Cell::new(0.0)), Rc::new(Cell::new(0.0))))
            .collect::<Vec<_>>();
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        let layout = rows.iter().copied().zip(probes.clone()).collect::<Vec<_>>();
        cx.draw(
            point(px(0.0), px(0.0)),
            size(px(300.0), px(300.0)),
            |_, _| {
                div().flex().flex_col().children(layout.into_iter().map(
                    |((depth, width), (lead, label))| {
                        sidebar_row(
                            depth,
                            probe(lead, |b| f32::from(b.origin.x + b.size.width / 2.0))
                                .w(px(width))
                                .h(px(16.0)),
                        )
                        .child(probe(label, |b| f32::from(b.origin.x)).flex_1().h(px(16.0)))
                    },
                ))
            },
        );
        probes
            .iter()
            .map(|(lead, label)| RowColumns {
                lead_center: lead.get(),
                label_left: label.get(),
            })
            .collect()
    }

    #[gpui::test]
    fn every_left_panel_row_puts_its_icon_and_label_on_the_same_columns(
        cx: &mut gpui::TestAppContext,
    ) {
        // A 14px chevron, a 16px icon, and the inbox's 23px ring: whatever
        // the leading element measures, the columns do not move.
        let rows = row_columns(cx, &[(0, 14.0), (0, 16.0), (0, 23.0)]);
        for row in &rows[1..] {
            assert_eq!(row.lead_center, rows[0].lead_center, "{rows:?}");
            assert_eq!(row.label_left, rows[0].label_left, "{rows:?}");
        }
    }

    #[gpui::test]
    fn a_nested_row_starts_its_icon_under_its_parents_label(cx: &mut gpui::TestAppContext) {
        let rows = row_columns(cx, &[(0, 16.0), (1, 16.0), (2, 16.0)]);
        for pair in rows.windows(2) {
            assert_eq!(
                pair[1].lead_center - SIDEBAR_LEAD / 2.0,
                pair[0].label_left,
                "{rows:?}"
            );
        }
    }
}

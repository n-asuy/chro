//! The settings building blocks (settings-section.tsx, settings-row.tsx; the
//! SwiftUI app's SettingsComponents.swift) and the sheet chrome the settings
//! and system sheets share.
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, text};
use gpui::{
    div, percentage, prelude::*, px, svg, Animation, AnimationExt, AnyElement, App, ClickEvent,
    ElementId, Hsla, IntoElement, SharedString, Transformation, Window,
};
use std::time::Duration;

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

fn faded(color: Hsla, alpha: f32) -> Hsla {
    Hsla {
        a: color.a * alpha,
        ..color
    }
}

/// `SettingsStyle`: the card's border, the rows' separator, a select's border.
pub fn card_border(p: &Palette) -> Hsla {
    faded(p.border, 0.7)
}

pub fn row_separator(p: &Palette) -> Hsla {
    faded(p.border, 0.5)
}

pub fn select_border(p: &Palette) -> Hsla {
    faded(p.border, 0.6)
}

/// Inter's own line height (ascender plus descender), which SwiftUI's `Text`
/// uses where a style names none; GPUI's default is 1.618.
pub const NATURAL_LINE_HEIGHT: f32 = 1.21;

/// The root of a settings or system screen: lines at Inter's own height.
pub fn screen_root() -> gpui::Div {
    div().line_height(gpui::relative(NATURAL_LINE_HEIGHT))
}

/// The lucide loader turning once a second.
pub fn spinner(id: impl Into<ElementId>, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path("lucide/loader-circle.svg")
        .size(px(size))
        .flex_none()
        .text_color(color)
        .with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |glyph, delta| glyph.with_transformation(Transformation::rotate(percentage(delta))),
        )
}

/// `.pane`: the scrolling column of a pane screen.
pub fn pane_column(id: impl Into<ElementId>, children: Vec<AnyElement>) -> impl IntoElement {
    div().id(id).flex_1().min_h_0().overflow_y_scroll().child(
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .px(px(16.))
            .pt(px(4.))
            .pb(px(32.))
            .children(children),
    )
}

/// `.pane > header`.
pub fn pane_header(title: &str, description: Option<&str>, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_style(TextStyle::new(20.).weight(700.))
                .text_color(p.fg)
                .child(title.to_owned()),
        )
        .when_some(description, |header, description| {
            header.child(
                div()
                    .text_style(TextStyle::new(13.).line_height(1.5))
                    .text_color(p.t300)
                    .child(description.to_owned()),
            )
        })
        .into_any_element()
}

/// `.sec`: an optional heading with an action, an optional description, and the card.
#[derive(Default)]
pub struct Section {
    pub heading: Option<SharedString>,
    pub description: Option<SharedString>,
    pub action: Option<AnyElement>,
    /// `false` leaves the heading alone: a card with nothing in it reads as broken.
    pub hide_card: bool,
    pub rows: Vec<AnyElement>,
}

impl Section {
    pub fn new(rows: Vec<AnyElement>) -> Self {
        Self {
            rows,
            ..Self::default()
        }
    }

    pub fn heading(mut self, heading: impl Into<SharedString>) -> Self {
        self.heading = Some(heading.into());
        self
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }

    pub fn render(self, cx: &App) -> AnyElement {
        let p = cx.palette();
        let has_heading = self.heading.is_some();
        div()
            .flex()
            .flex_col()
            .when_some(self.heading, |section, heading| {
                section.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(2.))
                        .pb(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .text_style(TextStyle::new(14.).weight(600.))
                                .text_color(p.fg)
                                .child(heading),
                        )
                        .children(self.action),
                )
            })
            .when_some(self.description, |section, description| {
                section.child(
                    div()
                        .px(px(2.))
                        .when(has_heading, |d| d.mt(px(-4.)))
                        .pb(px(8.))
                        .text_style(TextStyle::new(12.).line_height(1.5))
                        .text_color(p.t300)
                        .child(description),
                )
            })
            .when(!self.hide_card, |section| {
                section.child(
                    div()
                        .flex()
                        .flex_col()
                        .rounded(px(16.))
                        .bg(p.bg)
                        .border_1()
                        .border_color(card_border(p))
                        .overflow_hidden()
                        .children(self.rows),
                )
            })
            .into_any_element()
    }
}

/// `.srow2`: title, description and control on one line, extra content below.
pub struct Row {
    title: SharedString,
    description: Option<SharedString>,
    first: bool,
    disabled: bool,
    /// The control goes under the label at the row's full width (a wide control).
    stacked: bool,
    control: Option<AnyElement>,
    extra: Vec<AnyElement>,
}

impl Row {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: None,
            first: false,
            disabled: false,
            stacked: false,
            control: None,
            extra: Vec::new(),
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn first(mut self, first: bool) -> Self {
        self.first = first;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn stacked(mut self) -> Self {
        self.stacked = true;
        self
    }

    pub fn control(mut self, control: impl IntoElement) -> Self {
        self.control = Some(control.into_any_element());
        self
    }

    pub fn extra(mut self, extra: impl IntoElement) -> Self {
        self.extra.push(extra.into_any_element());
        self
    }

    pub fn render(self, cx: &App) -> AnyElement {
        let p = cx.palette();
        let label = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_style(TextStyle::new(14.).weight(500.))
                    .text_color(p.fg)
                    .child(self.title),
            )
            .when_some(self.description, |label, description| {
                label.child(
                    div()
                        .text_style(TextStyle::new(12.5).line_height(1.5))
                        .text_color(p.t300)
                        .child(description),
                )
            });
        let line = if self.stacked {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(label)
                .children(self.control)
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(label)
                .when_some(self.control, |line, control| {
                    line.child(div().flex_none().child(control))
                })
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .px(px(16.))
            .py(px(14.))
            .when(!self.first, |row| {
                row.pt(px(13.)).border_t_1().border_color(row_separator(p))
            })
            .when(self.disabled, |row| row.opacity(0.6))
            .child(line)
            .children(self.extra)
            .into_any_element()
    }
}

/// A padded line inside a card that is not a settings row (a status line, a hint).
pub fn card_line(first: bool, children: Vec<AnyElement>, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(16.))
        .py(px(14.))
        .when(!first, |line| {
            line.pt(px(13.)).border_t_1().border_color(row_separator(p))
        })
        .children(children)
        .into_any_element()
}

/// A load or save failure under a pane's sections.
pub fn error_line(message: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_style(TextStyle::new(12.).line_height(1.5))
        .text_color(cx.palette().destructive)
        .child(message.into())
        .into_any_element()
}

/// A failure above a pane's sections (ui/alert.tsx `destructive`).
pub fn alert(title: Option<&str>, message: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .text_color(cx.palette().destructive)
        .when_some(title, |alert, title| {
            alert.child(
                div()
                    .text_style(TextStyle::new(13.).weight(600.))
                    .child(title.to_owned()),
            )
        })
        .child(div().text_style(TextStyle::new(12.5)).child(message.into()))
        .into_any_element()
}

/// `.sw`: the 51×31 switch, primary when on, with a 44pt hit area.
pub fn switch(
    id: impl Into<ElementId>,
    on: bool,
    enabled: bool,
    cx: &App,
    toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    div()
        .id(id)
        .min_w(px(51.))
        .min_h(px(44.))
        .flex()
        .items_center()
        .when(!enabled, |s| s.opacity(0.5))
        .child(
            div()
                .w(px(51.))
                .h(px(31.))
                .rounded(px(15.5))
                .bg(if on { p.primary } else { p.border })
                .p(px(2.))
                .flex()
                .flex_row()
                .when(on, |track| track.justify_end())
                .child(
                    div()
                        .size(px(27.))
                        .rounded(px(13.5))
                        .bg(gpui::white())
                        .shadow(vec![shadow(0.10, 1., 1.), shadow(0.07, 3., 4.)]),
                ),
        )
        .when(enabled, |s| {
            s.on_click(move |_, window, cx| toggle(!on, window, cx))
        })
        .into_any_element()
}

fn shadow(alpha: f32, y: f32, blur: f32) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: gpui::hsla(0., 0., 0., alpha),
        offset: gpui::point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

/// `.selbtn`: the current value and a chevron; opens an option list.
pub fn select_button(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
    open: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    div()
        .id(id)
        .min_h(px(44.))
        .flex()
        .items_center()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(12.))
                .min_h(px(40.))
                .rounded(px(8.))
                .bg(p.bg90)
                .border_1()
                .border_color(select_border(p))
                .child(
                    div()
                        .text_style(TextStyle::new(14.))
                        .text_color(p.fg)
                        .child(value.into()),
                )
                .child(icon("chevron-down", 16., p.t300)),
        )
        .when(!enabled, |b| b.opacity(0.5))
        .when(enabled, |b| b.on_click(open))
        .into_any_element()
}

/// `.ghostbtn`: a quiet text button with an optional leading glyph or spinner.
pub struct GhostButton {
    id: ElementId,
    title: SharedString,
    glyph: Option<&'static str>,
    busy: bool,
    bordered: bool,
    size: f32,
    enabled: bool,
    on_click: Option<OnClick>,
}

impl GhostButton {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            glyph: None,
            busy: false,
            bordered: false,
            size: 13.5,
            enabled: true,
            on_click: None,
        }
    }

    /// A 14pt glyph, or the spinner while `busy`.
    pub fn glyph(mut self, name: &'static str, busy: bool) -> Self {
        self.glyph = Some(name);
        self.busy = busy;
        self
    }

    pub fn bordered(mut self) -> Self {
        self.bordered = true;
        self
    }

    pub fn size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub fn render(self, cx: &App) -> AnyElement {
        let p = cx.palette();
        let spinner_id = SharedString::from(format!("{:?}-spin", self.id));
        div()
            .id(self.id)
            .min_h(px(44.))
            .flex()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .px(px(10.))
                    .h(px(36.))
                    .rounded(px(6.))
                    .text_color(p.t300)
                    .when(self.bordered, |b| b.border_1().border_color(p.border))
                    .when_some(self.glyph, |b, name| {
                        if self.busy {
                            b.child(spinner(spinner_id, 14., p.t300).into_any_element())
                        } else {
                            b.child(icon(name, 14., p.t300).into_any_element())
                        }
                    })
                    .child(
                        div()
                            .text_style(TextStyle::new(self.size))
                            .child(self.title),
                    ),
            )
            .when(!self.enabled, |b| b.opacity(0.5))
            .when_some(self.on_click.filter(|_| self.enabled), |b, handler| {
                b.active(|s| s.opacity(0.6))
                    .on_click(move |e, w, cx| handler(e, w, cx))
            })
            .into_any_element()
    }
}

/// `.pbtn`: the small primary button.
pub fn small_primary_button(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    let (fill, foreground) = if enabled {
        (p.primary, p.primary_foreground)
    } else {
        (p.disabled_fill, p.disabled_foreground)
    };
    div()
        .id(id)
        .min_h(px(44.))
        .flex()
        .items_center()
        .child(
            div()
                .flex()
                .items_center()
                .px(px(14.))
                .py(px(6.))
                .min_h(px(36.))
                .rounded(px(6.))
                .bg(fill)
                .text_color(foreground)
                .text_style(TextStyle::new(13.5).weight(500.))
                .child(title.into()),
        )
        .when(enabled, |b| {
            b.active(|s| s.opacity(0.85)).on_click(on_click)
        })
        .into_any_element()
}

/// `.loadrow`: a spinner and a status line.
pub fn loading_line(id: impl Into<ElementId>, message: &str, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .text_color(p.t300)
        .child(spinner(id, 15., p.t300))
        .child(
            div()
                .text_style(TextStyle::new(14.))
                .child(message.to_owned()),
        )
        .into_any_element()
}

/// `.uplab`: the small uppercase field label.
pub fn uppercase_label(label: &str, cx: &App) -> AnyElement {
    div()
        .text_style(TextStyle::new(11.).weight(500.))
        .text_color(cx.palette().t300)
        .child(label.to_uppercase())
        .into_any_element()
}

/// The small muted count badge.
pub fn badge(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(p.muted)
        .text_style(TextStyle::new(11.).weight(500.))
        .text_color(p.t300)
        .child(label.into())
        .into_any_element()
}

/// `.segf`: a segmented field of text options. On a narrow phone the
/// segments wrap rather than run off the row.
pub fn segmented_field<T: Clone + PartialEq + 'static>(
    id: &str,
    options: Vec<(T, SharedString)>,
    selected: &T,
    cx: &App,
    pick: impl Fn(T, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    let pick = std::rc::Rc::new(pick);
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.border)
        .children(options.into_iter().enumerate().map(|(i, (value, label))| {
            let chosen = &value == selected;
            let pick = pick.clone();
            div()
                .id(SharedString::from(format!("{id}-{i}")))
                .px(px(10.))
                .min_h(px(40.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .when(chosen, |s| s.bg(p.muted))
                .text_style(TextStyle::new(13.))
                .text_color(if chosen { p.fg } else { p.t300 })
                .child(label)
                .on_click(move |_, window, cx| pick(value.clone(), window, cx))
        }))
        .into_any_element()
}

/// `.cmdcode`: a shell command; copyable when `on_copy` is set.
pub fn command_snippet(
    id: impl Into<ElementId>,
    command: &str,
    copied: bool,
    on_copy: Option<OnClick>,
    cx: &App,
) -> AnyElement {
    let p = cx.palette();
    let copyable = on_copy.is_some();
    div()
        .pt(px(4.))
        .child(
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(5.))
                .when(copyable, |s| s.min_h(px(44.)))
                .rounded(px(4.))
                .bg(faded(p.border, 0.4))
                .border_1()
                .border_color(faded(p.border, 0.8))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_style(TextStyle::new(11.5).mono())
                        .text_color(p.fg)
                        .child(command.to_owned()),
                )
                .when(copyable, |s| {
                    s.child(icon(
                        if copied { "check" } else { "copy" },
                        12.,
                        if copied { p.emerald500 } else { p.t300 },
                    ))
                })
                .when_some(on_copy, |s, handler| {
                    s.on_click(move |e, w, cx| handler(e, w, cx))
                }),
        )
        .into_any_element()
}

/// The 44pt "Done" of a sheet.
pub fn done_button(
    on_done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    div()
        .id("sheet-done")
        .min_h(px(44.))
        .px(px(10.))
        .flex()
        .items_center()
        .text_style(text::DONE)
        .text_color(cx.palette().primary)
        .active(|s| s.opacity(0.6))
        .on_click(on_done)
        .child("Done")
        .into_any_element()
}

/// `.sheet-h`: an optional back chevron, the title, actions and Done.
pub fn sheet_header(
    title: impl Into<SharedString>,
    back: Option<OnClick>,
    actions: Vec<AnyElement>,
    on_done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let p = cx.palette();
    let has_back = back.is_some();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .pl(px(if has_back { 4. } else { 14. }))
        .pr(px(8.))
        .pt(px(2.))
        .pb(px(6.))
        .when_some(back, |header, back| {
            header.child(
                div()
                    .id("sheet-back")
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .active(|s| s.opacity(0.6))
                    .on_click(move |e, w, cx| back(e, w, cx))
                    .child(icon("chevron-left-sw2_2", 22., p.primary)),
            )
        })
        .child(
            div()
                .flex_1()
                .text_style(text::SHEET_TITLE)
                .text_color(p.fg)
                .child(title.into()),
        )
        .children(actions)
        .child(done_button(on_done, cx))
        .into_any_element()
}

/// `.mi` with a check on the chosen option.
pub fn option_row(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    checked: bool,
    cx: &App,
    pick: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_h(px(48.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .text_style(text::MENU_ITEM)
        .text_color(if checked { p.fg } else { p.t200 })
        .when(checked, |row| row.bg(p.muted))
        .active(|s| s.bg(p.muted))
        .child(div().flex_1().child(title.into()))
        .when(checked, |row| row.child(icon("check", 16., p.t300)))
        .on_click(pick)
        .into_any_element()
}

/// `.sheet-hint`: a centred line in place of a sheet's content.
pub fn sheet_hint(message: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .w_full()
        .px(px(16.))
        .py(px(14.))
        .text_center()
        .text_style(text::HINT)
        .text_color(cx.palette().t300)
        .child(message.into())
        .into_any_element()
}

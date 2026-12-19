//! The parts sheets are made of beyond the header: the 48pt row with any
//! content, the common icon/title/value row, the search field, labels,
//! separators, hints, and the second level's back header.
use super::{icon, text};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, Entity, IntoElement, SharedString,
    Window,
};

/// Inter's own line height (ascender plus descender); GPUI's default is
/// taller.
pub use crate::theme::NATURAL_LINE_HEIGHT;

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// `.mi`: a 48pt menu row whose content the caller lays out.
#[derive(IntoElement)]
pub struct MenuRow {
    id: ElementId,
    highlighted: bool,
    enabled: bool,
    on_click: Option<OnClick>,
    children: Vec<AnyElement>,
}

impl MenuRow {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            highlighted: false,
            enabled: true,
            on_click: None,
            children: Vec::new(),
        }
    }

    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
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
}

impl ParentElement for MenuRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for MenuRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette().clone();
        let row = div()
            .id(self.id)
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
            .text_color(if self.highlighted { p.fg } else { p.t200 })
            .when(self.highlighted, |row| row.bg(p.muted))
            .when(!self.enabled, |row| row.opacity(0.5))
            .children(self.children);
        match (self.enabled, self.on_click) {
            (true, Some(handler)) => row
                .active(|s| s.bg(p.muted).text_color(p.fg))
                .on_click(move |event, window, cx| handler(event, window, cx)),
            _ => row,
        }
    }
}

/// The common `.mi`: an optional icon, a title, an optional value, check and disclosure.
#[derive(IntoElement)]
pub struct MenuChoice {
    id: ElementId,
    icon: Option<&'static str>,
    title: SharedString,
    value: Option<SharedString>,
    checked: bool,
    disclosure: bool,
    highlighted: bool,
    enabled: bool,
    destructive: bool,
    on_click: Option<OnClick>,
}

impl MenuChoice {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            icon: None,
            title: title.into(),
            value: None,
            checked: false,
            disclosure: false,
            highlighted: false,
            enabled: true,
            destructive: false,
            on_click: None,
        }
    }

    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
        self
    }

    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn disclosure(mut self) -> Self {
        self.disclosure = true;
        self
    }

    pub fn highlighted(mut self, highlighted: bool) -> Self {
        self.highlighted = highlighted;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for MenuChoice {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette().clone();
        let glyph = if self.destructive {
            p.destructive
        } else {
            p.t300
        };
        let has_value = self.value.is_some();
        let mut row = MenuRow::new(self.id)
            .highlighted(self.highlighted || self.checked)
            .enabled(self.enabled)
            .when_some(self.icon, |row, name| row.child(icon(name, 18., glyph)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(self.destructive, |t| t.text_color(p.destructive))
                    .child(self.title),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(8.))
                    .text_color(p.t300)
                    .when_some(self.value, |trail, value| {
                        trail.child(
                            div()
                                .text_style(text::MENU_VALUE)
                                .whitespace_nowrap()
                                .child(value),
                        )
                    })
                    .when(self.checked, |trail| {
                        trail.child(icon("check", 16., p.t300))
                    })
                    .when(self.disclosure, |trail| {
                        trail.child(div().when(has_value, |d| d.opacity(0.5)).child(icon(
                            "chevron-right",
                            16.,
                            p.t300,
                        )))
                    }),
            );
        if let Some(handler) = self.on_click {
            row = row.on_click(handler);
        }
        row
    }
}

/// `.menu`: the padded column of rows.
pub fn menu(rows: impl IntoIterator<Item = AnyElement>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .px(px(8.))
        .pt(px(4.))
        .pb(px(8.))
        .children(rows)
}

/// `.msep`
pub fn separator(cx: &App) -> gpui::Div {
    div()
        .w_full()
        .py(px(4.))
        .child(div().h(px(1.)).w_full().bg(cx.palette().muted))
}

/// `.mlabel`: a small caption over a group of rows.
pub fn label(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(4.))
        .text_style(TextStyle::new(12.5))
        .text_color(cx.palette().t300)
        .child(text.into())
}

/// `.hint`: the centred empty-state line.
pub fn hint(text: impl Into<SharedString>, cx: &App) -> gpui::Div {
    div()
        .w_full()
        .px(px(16.))
        .py(px(14.))
        .flex()
        .justify_center()
        .text_center()
        .text_style(text::HINT)
        .text_color(cx.palette().t300)
        .child(text.into())
}

/// `.mi .two`: a primary line over a small secondary one.
pub fn two_line(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    cx: &App,
) -> gpui::Div {
    let p = cx.palette();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .text_style(text::MENU_ITEM)
                .text_color(p.fg)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(title.into()),
        )
        .child(
            div()
                .text_style(TextStyle::new(12.))
                .text_color(p.t300)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(detail.into()),
        )
}

/// `.msearch`: a sheet's search field around `input` (44pt, the whole field
/// a hit area).
pub fn search_field(input: &Entity<TextInput>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    let focus = input.read(cx).focus_handle();
    let press_input = input.clone();
    div()
        .id("sheet-search")
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(44.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(p.border)
        .child(super::long_press::long_press_target(move |window, cx| {
            press_input.update(cx, |input, cx| input.open_edit_menu(window, cx));
        }))
        .child(icon("search", 15., p.t300))
        .child(
            div()
                .flex_1()
                .text_style(TextStyle::new(14.))
                .text_color(p.fg)
                .child(input.clone()),
        )
        .on_click(move |_, window, cx| {
            window.focus(&focus, cx);
            window.request_virtual_keyboard();
        })
}

/// A bare text input for a sheet's search, already focused when `focus` is set.
pub fn search_input(
    placeholder: &str,
    window: &mut Window,
    cx: &mut App,
    focus: bool,
) -> Entity<TextInput> {
    let input = TextInput::build(cx, placeholder.to_owned());
    input.update(cx, |input, _| input.set_bare(true));
    if focus {
        let handle = input.read(cx).focus_handle();
        window.focus(&handle, cx);
        window.request_virtual_keyboard();
    }
    input
}

/// `.sheet-h` for a second level: the blue back chevron with its parent's
/// name, an optional title, and Done.
pub fn back_header(
    label: impl Into<SharedString>,
    title: impl Into<SharedString>,
    on_back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::Div {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .pl(px(6.))
        .pr(px(8.))
        .child(
            div()
                .id("sheet-back")
                .flex()
                .flex_row()
                .items_center()
                .min_h(px(44.))
                .text_style(TextStyle::new(15.))
                .text_color(p.primary)
                .active(|s| s.opacity(0.6))
                .on_click(on_back)
                .child(icon("chevron-left-sw2_2", 20., p.primary))
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .text_style(text::SHEET_TITLE)
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(
            div()
                .id("sheet-done")
                .min_h(px(44.))
                .px(px(8.))
                .flex()
                .items_center()
                .text_style(text::DONE)
                .text_color(p.primary)
                .active(|s| s.opacity(0.6))
                .on_click(on_done)
                .child("Done"),
        )
}

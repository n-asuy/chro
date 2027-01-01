//! The design system's building blocks: glyphs, the mock's text styles, and the
//! controls every screen shares.
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{
    div, prelude::*, px, svg, AnyElement, App, AssetSource, ClickEvent, ElementId, Hsla,
    IntoElement, Result, SharedString, Window,
};
use std::borrow::Cow;

pub mod agent_logo;
pub mod code_palette;
pub mod dictation;
pub mod elevation;
pub mod file_type_icons;
pub mod fits;
pub mod floating_bar;
pub mod glyphs;
pub mod long_press;
pub mod menu;
pub mod search_field;
pub mod segmented;
pub mod sheet_bar;
pub mod text_area;
pub mod text_input;

include!(concat!(env!("OUT_DIR"), "/lucide.rs"));
include!(concat!(env!("OUT_DIR"), "/glyphs.rs"));

/// The app's assets: `lucide/<name>.svg`.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = GLYPHS.iter().find(|(key, _)| *key == path) {
            return Ok(Some(Cow::Borrowed(*bytes)));
        }
        Ok(path
            .strip_prefix("lucide/")
            .and_then(|file| file.strip_suffix(".svg"))
            .and_then(|name| LUCIDE.iter().find(|(n, _)| *n == name))
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(LUCIDE
            .iter()
            .map(|(name, _)| SharedString::from(format!("lucide/{name}.svg")))
            .filter(|p| p.starts_with(path))
            .collect())
    }
}

/// A lucide glyph at the mock's size, in `color`.
pub fn icon(name: &'static str, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path(SharedString::from(format!("lucide/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// The mock's named text styles.
pub mod text {
    use crate::theme::TextStyle;

    pub const ROW_TITLE: TextStyle = TextStyle::new(16.);
    pub const ROW_SUBLINE: TextStyle = TextStyle::new(13.5);
    pub const ROW_TRAILING: TextStyle = TextStyle::new(15.);
    pub const NAV_TITLE: TextStyle = TextStyle::new(15.).weight(500.);
    pub const TAB_TITLE: TextStyle = TextStyle::new(22.).weight(700.);
    pub const STEP_TITLE: TextStyle = TextStyle::new(22.).weight(600.);
    pub const STEP_BODY: TextStyle = TextStyle::new(14.).line_height(1.625);
    pub const BIG_BUTTON: TextStyle = TextStyle::new(16.).weight(500.);
    pub const BODY: TextStyle = TextStyle::new(15.);
    pub const HINT: TextStyle = TextStyle::new(13.);
    pub const MONO: TextStyle = TextStyle::new(12.).mono();
    pub const SHEET_TITLE: TextStyle = TextStyle::new(15.).weight(600.);
    pub const DONE: TextStyle = TextStyle::new(16.).weight(600.);
    pub const MENU_ITEM: TextStyle = TextStyle::new(15.);
    pub const MENU_VALUE: TextStyle = TextStyle::new(14.);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Outline,
    /// An action that cannot be undone.
    Destructive,
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A callback a screen hands to a control or its parent.
pub type Action = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// `.bigbtn`: the 50pt full-width call to action. Disabled, it turns into a
/// quiet surface with tertiary text rather than fading.
#[derive(IntoElement)]
pub struct BigButton {
    id: ElementId,
    title: SharedString,
    icon: Option<&'static str>,
    kind: ButtonKind,
    enabled: bool,
    on_click: Option<OnClick>,
}

impl BigButton {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon: None,
            kind: ButtonKind::Primary,
            enabled: true,
            on_click: None,
        }
    }

    pub fn outline(mut self) -> Self {
        self.kind = ButtonKind::Outline;
        self
    }

    pub fn destructive(mut self) -> Self {
        self.kind = ButtonKind::Destructive;
        self
    }

    pub fn icon(mut self, name: &'static str) -> Self {
        self.icon = Some(name);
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

impl RenderOnce for BigButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette().clone();
        let (fill, foreground) = match (self.kind, self.enabled) {
            (ButtonKind::Primary | ButtonKind::Destructive, false) => {
                (p.disabled_fill, p.disabled_foreground)
            }
            (ButtonKind::Primary, true) => (p.primary, p.primary_foreground),
            (ButtonKind::Destructive, true) => (p.destructive, gpui::white()),
            (ButtonKind::Outline, true) => (p.bg, p.fg),
            (ButtonKind::Outline, false) => (p.bg, p.disabled_foreground),
        };
        let mut button = div()
            .id(self.id)
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .w_full()
            .min_h(px(50.))
            .px(px(16.))
            .py(px(12.))
            .rounded(px(8.))
            .bg(fill)
            .text_color(foreground)
            .when(self.kind == ButtonKind::Outline, |b| {
                b.border_1().border_color(p.border)
            })
            .when_some(self.icon, |b, name| b.child(icon(name, 17., foreground)))
            .child(div().text_style(text::BIG_BUTTON).child(self.title));
        if self.enabled {
            if let Some(handler) = self.on_click {
                button = button
                    .active(|s| s.opacity(0.85))
                    .on_click(move |event, window, cx| handler(event, window, cx));
            }
        }
        button
    }
}

/// `.ib`: a 44×44 icon button in tertiary text.
pub fn icon_button(
    id: impl Into<ElementId>,
    name: &'static str,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(icon(name, 20., p.t300))
        .on_click(on_click)
}

/// The navigation bar's back chevron: 26pt in the accent colour, 44pt to tap.
pub fn back_button(
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id("nav-back")
        .min_w(px(44.))
        .min_h(px(44.))
        .pl(px(2.))
        .pr(px(6.))
        .flex()
        .items_center()
        .active(|s| s.opacity(0.6))
        .child(icon("chevron-left-sw2_2", 26., p.primary))
        .on_click(on_click)
}

/// The 48pt bar: an optional back chevron, a centred title, trailing controls.
pub fn nav_bar(
    title: impl Into<SharedString>,
    back: Option<Action>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .relative()
        .w_full()
        .min_h(px(48.))
        .flex()
        .items_center()
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .px(px(96.))
                .text_style(text::NAV_TITLE)
                .text_color(p.fg)
                .child(title.into()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .px(px(4.))
                .when_some(back, |bar, back| {
                    bar.child(back_button(cx, move |_, window, cx| back(window, cx)))
                })
                .child(div().flex_1())
                .when_some(trailing, |bar, trailing| bar.child(trailing)),
        )
}

/// The height of a root tab's header.
pub const TAB_HEADER_HEIGHT: f32 = 48.;

/// A root tab's one-line header: its title at the leading edge and `trailing`
/// controls on the same line, 6pt from the trailing edge. Screens pushed over
/// a tab use [`nav_bar`] instead.
pub fn tab_header(
    title: impl Into<SharedString>,
    trailing: Option<AnyElement>,
    cx: &App,
) -> gpui::Div {
    div()
        .debug_selector(|| "tab-header".into())
        .w_full()
        .h(px(TAB_HEADER_HEIGHT))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .pl(px(20.))
        .pr(px(6.))
        .child(
            div()
                .debug_selector(|| "tab-title".into())
                .flex_1()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(text::TAB_TITLE)
                .text_color(cx.palette().fg)
                .child(title.into()),
        )
        .when_some(trailing, |bar, trailing| {
            bar.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(trailing),
            )
        })
}

/// A step screen's title and message.
pub fn step_header(
    title: impl Into<SharedString>,
    message: Option<SharedString>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .w_full()
        .px(px(20.))
        .pt(px(14.))
        .child(
            div()
                .text_style(text::STEP_TITLE)
                .text_color(p.fg)
                .child(title.into()),
        )
        .when_some(message, |header, message| {
            header.child(
                div()
                    .text_style(text::STEP_BODY)
                    .text_color(p.t300)
                    .child(message),
            )
        })
}

/// The buttons at the bottom of a step screen.
pub fn footer(children: impl IntoIterator<Item = AnyElement>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .w_full()
        .px(px(20.))
        .pt(px(10.))
        .pb(px(8.))
        .children(children)
}

/// A style that only sets the text style, for one-off labels.
pub fn label(style: TextStyle, color: Hsla, content: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_style(style)
        .text_color(color)
        .child(content.into())
}

/// `.sheet-h`: the header every sheet opens with: the title on the left and
/// the blue Done on the right (which runs `on_done`, usually closing the sheet).
pub fn sheet_header(
    title: impl Into<SharedString>,
    on_done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .min_h(px(48.))
        .pl(px(14.))
        .pr(px(8.))
        .pt(px(2.))
        .pb(px(6.))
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

/// `.menu`: the padded column of menu rows.
pub fn sheet_menu(rows: impl IntoIterator<Item = AnyElement>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .px(px(8.))
        .pt(px(4.))
        .pb(px(8.))
        .children(rows)
}

/// `.mi`: a 48pt menu row with an optional icon and value.
#[derive(IntoElement)]
pub struct MenuItem {
    id: ElementId,
    title: SharedString,
    icon: Option<&'static str>,
    value: Option<SharedString>,
    destructive: bool,
    on_click: Option<OnClick>,
}

impl MenuItem {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            icon: None,
            value: None,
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

    /// A row whose action cannot be undone, in the destructive colour.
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

impl RenderOnce for MenuItem {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = cx.palette().clone();
        let (label, glyph) = if self.destructive {
            (p.destructive, p.destructive)
        } else {
            (p.t200, p.t300)
        };
        div()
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
            .text_color(label)
            .active(|s| s.bg(p.muted))
            .when_some(self.icon, |row, name| row.child(icon(name, 18., glyph)))
            .child(div().flex_1().child(self.title))
            .when_some(self.value, |row, value| {
                row.child(
                    div()
                        .text_style(text::MENU_VALUE)
                        .text_color(p.t300)
                        .child(value),
                )
            })
            .when_some(self.on_click, |row, handler| {
                row.on_click(move |event, window, cx| handler(event, window, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_the_app_names_is_embedded() {
        for name in [
            "chevron-left-sw2_2",
            "plus",
            "monitor",
            "scan-qr-code",
            "clipboard-paste",
            "trash-2",
        ] {
            let bytes = Assets.load(&format!("lucide/{name}.svg")).unwrap();
            assert!(bytes.is_some_and(|b| b.starts_with(b"<svg")), "{name}");
        }
        assert!(Assets.load("lucide/not-a-glyph.svg").unwrap().is_none());
        assert_eq!(Assets.list("lucide/").unwrap().len(), LUCIDE.len());
    }

    /// The icons a session can carry are the titling call's list, each drawn
    /// from its committed path in `scripts/assets/session-icons.json`.
    #[test]
    fn every_session_icon_the_titling_call_picks_is_drawn() {
        use crate::screens::sessions::layout::SESSION_ICONS;
        let source = include_str!("../../../crates/executors/src/session_title.rs");
        let list = source
            .split_once("pub const TASK_ICONS:")
            .and_then(|(_, rest)| rest.split_once("];"))
            .map(|(list, _)| list)
            .expect("session_title.rs declares TASK_ICONS");
        let titling: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        assert_eq!(titling, SESSION_ICONS);
        let paths: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../scripts/assets/session-icons.json")).unwrap();
        assert_eq!(
            paths
                .keys()
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>(),
            SESSION_ICONS.into_iter().collect(),
        );
        for name in SESSION_ICONS {
            let svg = Assets
                .load(&format!("session-icon/{name}.svg"))
                .unwrap()
                .unwrap_or_else(|| panic!("{name} is embedded"));
            let drawing = format!("<path d=\"{}\"", paths[name]);
            assert!(
                std::str::from_utf8(&svg).unwrap().contains(&drawing),
                "{name} draws its committed path"
            );
        }
    }
}

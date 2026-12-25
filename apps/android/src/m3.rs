//! Material 3 Expressive for the phone: the colour roles, the type and the
//! components the screens are built from (small app bar, navigation bar,
//! extended FAB, chips, buttons, list rows, bottom sheet, loading indicator).
//! Relations keep the marks and colours the other apps use.
use gpui::{
    div, prelude::*, px, rgb, rgba, svg, Animation, AnimationExt, AnyElement, App, BoxShadow,
    ClickEvent, Div, ElementId, Hsla, IntoElement, SharedString, Stateful, Transformation, Window,
};
use std::time::Duration;

/// The type family. Android ships Roboto; CJK text falls back to Noto Sans CJK.
pub const FAMILY: &str = "Roboto";

/// The light colour scheme, seeded from the chro blue.
#[derive(Clone, Debug)]
pub struct Scheme {
    pub primary: Hsla,
    pub on_primary: Hsla,
    pub primary_container: Hsla,
    pub on_primary_container: Hsla,
    pub secondary_container: Hsla,
    pub on_secondary_container: Hsla,
    pub tertiary_container: Hsla,
    pub on_tertiary_container: Hsla,
    pub error: Hsla,
    pub surface: Hsla,
    pub surface_container_low: Hsla,
    pub surface_container: Hsla,
    pub surface_container_high: Hsla,
    pub surface_container_highest: Hsla,
    pub on_surface: Hsla,
    pub on_surface_variant: Hsla,
    pub outline: Hsla,
    pub outline_variant: Hsla,
    pub scrim: Hsla,
    /// Waiting on the user: the container, its text, the heading and the dot.
    pub amber_container: Hsla,
    pub on_amber_container: Hsla,
    pub amber_text: Hsla,
    pub amber: Hsla,
    pub done: Hsla,
}

impl Scheme {
    pub fn light() -> Self {
        let c = |hex: u32| -> Hsla { rgb(hex).into() };
        Self {
            primary: c(0x0C6CBE),
            on_primary: c(0xFFFFFF),
            primary_container: c(0xD4E3FF),
            on_primary_container: c(0x001C3A),
            secondary_container: c(0xD8E2F9),
            on_secondary_container: c(0x111C2C),
            tertiary_container: c(0xD3F5E0),
            on_tertiary_container: c(0x0B3B22),
            error: c(0xBA1A1A),
            surface: c(0xF9F9FF),
            surface_container_low: c(0xF3F3FA),
            surface_container: c(0xEDEDF4),
            surface_container_high: c(0xE7E8EE),
            surface_container_highest: c(0xE1E2E9),
            on_surface: c(0x191C20),
            on_surface_variant: c(0x44474E),
            outline: c(0x74777F),
            outline_variant: c(0xC4C6CF),
            scrim: rgba(0x00000052).into(),
            amber_container: c(0xFFE3B0),
            on_amber_container: c(0x5C3B00),
            amber_text: c(0x8A5A00),
            amber: c(0xE8A300),
            done: c(0x1E7B3C),
        }
    }
}

impl gpui::Global for Scheme {}

pub trait SchemeExt {
    fn scheme(&self) -> &Scheme;
}

impl SchemeExt for App {
    fn scheme(&self) -> &Scheme {
        self.global::<Scheme>()
    }
}

/// Text at `size` points and CSS `weight`, with an optional line height multiple.
pub fn text<E: Styled>(element: E, size: f32, weight: f32) -> E {
    element
        .text_size(px(size))
        .font_weight(gpui::FontWeight(weight))
}

/// A lucide glyph.
pub fn icon(name: &str, size: f32, color: Hsla) -> AnyElement {
    svg()
        .path(SharedString::from(format!("lucide/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// One line that ends in an ellipsis.
pub fn line(content: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(content.into())
}

/// Elevation level 1 (sheets) and 3 (the FAB).
pub fn elevation(level: u8) -> Vec<BoxShadow> {
    let shadow = |alpha: f32, y: f32, blur: f32, spread: f32| BoxShadow {
        color: gpui::hsla(0., 0., 0., alpha),
        offset: gpui::point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset: false,
    };
    match level {
        1 => vec![shadow(0.3, 1., 2., 0.), shadow(0.15, 1., 3., 1.)],
        _ => vec![shadow(0.3, 1., 3., 0.), shadow(0.15, 4., 8., 3.)],
    }
}

/// A 48 dp icon button.
pub fn icon_button(id: impl Into<ElementId>, glyph: AnyElement) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(48.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .active(|s| s.bg(gpui::hsla(0., 0., 0., 0.08)))
        .child(glyph)
}

/// The overflow menu's three vertical dots.
pub fn more_dots(color: Hsla) -> AnyElement {
    let dot = || div().size(px(4.)).rounded_full().bg(color);
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(3.))
        .child(dot())
        .child(dot())
        .child(dot())
        .into_any_element()
}

/// The small top app bar: an optional navigation icon, the title (with an
/// optional second line) and the action icons.
pub struct AppBar {
    pub navigation: Option<AnyElement>,
    pub title: SharedString,
    pub subtitle: Option<AnyElement>,
    pub actions: Vec<AnyElement>,
}

impl AppBar {
    pub fn render(self, s: &Scheme) -> AnyElement {
        let has_navigation = self.navigation.is_some();
        let title = div()
            .flex_1()
            .min_w_0()
            .px(px(4.))
            .when(!has_navigation, |t| t.pl(px(16.)))
            .flex()
            .flex_col()
            .line_height(gpui::relative(1.25))
            .child(match self.subtitle.is_some() {
                true => text(line(self.title), 18., 500.),
                false => text(line(self.title), 22., 400.),
            })
            .children(self.subtitle.map(|sub| {
                text(div(), 13., 400.)
                    .text_color(s.on_surface_variant)
                    .min_w_0()
                    .flex()
                    .child(sub)
            }));
        div()
            .h(px(64.))
            .flex_none()
            .px(px(4.))
            .flex()
            .items_center()
            .text_color(s.on_surface)
            .children(self.navigation)
            .child(title)
            .children(self.actions)
            .into_any_element()
    }
}

/// One destination of the navigation bar.
pub struct Destination {
    pub id: &'static str,
    pub label: &'static str,
    pub glyph: AnyElement,
    pub selected: bool,
    pub badge: usize,
}

/// The navigation bar: 64 dp of destinations above the gesture area.
pub fn navigation_bar(
    destinations: Vec<Destination>,
    bottom_inset: f32,
    on_select: impl Fn(&'static str, &mut Window, &mut App) + Clone + 'static,
    s: &Scheme,
) -> AnyElement {
    div()
        .flex_none()
        .bg(s.surface_container)
        .pb(px(bottom_inset))
        .child(
            div()
                .h(px(64.))
                .flex()
                .children(destinations.into_iter().map(|d| {
                    let select = on_select.clone();
                    let id = d.id;
                    let indicator = div()
                        .relative()
                        .w(px(56.))
                        .h(px(32.))
                        .rounded(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(d.selected, |i| i.bg(s.secondary_container))
                        .child(d.glyph)
                        .when(d.badge > 0, |i| i.child(badge(d.badge, s)));
                    div()
                        .id(d.id)
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(4.))
                        .child(indicator)
                        .child(
                            text(div(), 12., if d.selected { 700. } else { 500. })
                                .text_color(if d.selected {
                                    s.on_surface
                                } else {
                                    s.on_surface_variant
                                })
                                .child(d.label),
                        )
                        .on_click(move |_: &ClickEvent, window, cx| select(id, window, cx))
                })),
        )
        .into_any_element()
}

/// A count on a destination.
fn badge(count: usize, s: &Scheme) -> AnyElement {
    text(div(), 11., 500.)
        .absolute()
        .left(px(32.))
        .top(px(0.))
        .min_w(px(16.))
        .h(px(16.))
        .px(px(4.))
        .rounded(px(8.))
        .bg(s.error)
        .text_color(gpui::white())
        .flex()
        .items_center()
        .justify_center()
        .child(count.to_string())
        .into_any_element()
}

/// The extended floating action button.
pub fn extended_fab(
    id: &'static str,
    glyph: &str,
    label: &'static str,
    s: &Scheme,
) -> Stateful<Div> {
    text(div(), 16., 500.)
        .id(id)
        .h(px(56.))
        .pl(px(16.))
        .pr(px(20.))
        .rounded(px(16.))
        .bg(s.primary_container)
        .text_color(s.on_primary_container)
        .shadow(elevation(3))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(glyph, 22., s.on_primary_container))
        .child(label)
}

/// How a chip looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChipTone {
    Outlined,
    Selected,
    /// The current step: outlined in the text colour.
    Current,
    Amber,
}

/// A 32 dp chip with an optional leading element.
pub fn chip(
    id: impl Into<ElementId>,
    tone: ChipTone,
    leading: Option<AnyElement>,
    label: impl Into<SharedString>,
    s: &Scheme,
) -> Stateful<Div> {
    let (fill, fg, border) = match tone {
        ChipTone::Outlined => (s.surface, s.on_surface_variant, Some(s.outline_variant)),
        ChipTone::Selected => (s.secondary_container, s.on_secondary_container, None),
        ChipTone::Current => (s.surface, s.on_surface, Some(s.on_surface)),
        ChipTone::Amber => (s.amber_container, s.on_amber_container, None),
    };
    text(div(), 14., 500.)
        .id(id)
        .flex_none()
        .h(px(32.))
        .pl(px(if leading.is_some() { 8. } else { 12. }))
        .pr(px(12.))
        .rounded(px(8.))
        .bg(fill)
        .text_color(fg)
        .when_some(border, |c, border| c.border_1().border_color(border))
        .flex()
        .items_center()
        .gap(px(8.))
        .children(leading)
        .child(label.into())
}

/// The amber countdown of a question.
pub fn timer(left: String, s: &Scheme) -> AnyElement {
    text(div(), 12., 600.)
        .flex_none()
        .h(px(24.))
        .px(px(8.))
        .rounded(px(8.))
        .bg(s.amber_container)
        .text_color(s.on_amber_container)
        .flex()
        .items_center()
        .gap(px(4.))
        .child(icon("clock", 13., s.on_amber_container))
        .child(left)
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Filled,
    Text,
}

/// A 40 dp button.
pub fn button(id: impl Into<ElementId>, kind: ButtonKind, s: &Scheme) -> Stateful<Div> {
    let button = text(div(), 14., 500.)
        .id(id)
        .flex_none()
        .h(px(40.))
        .rounded(px(20.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(4.));
    match kind {
        ButtonKind::Filled => button
            .px(px(20.))
            .bg(s.primary)
            .text_color(s.on_primary)
            .active(|b| b.opacity(0.88)),
        ButtonKind::Text => button
            .px(px(12.))
            .text_color(s.primary)
            .active(|b| b.bg(gpui::hsla(0., 0., 0., 0.06))),
    }
}

/// A list heading in the primary colour (or amber for what waits on the user).
pub fn list_heading(label: impl Into<SharedString>, color: Hsla) -> AnyElement {
    text(div(), 14., 500.)
        .text_color(color)
        .pt(px(12.))
        .pb(px(8.))
        .px(px(24.))
        .child(label.into())
        .into_any_element()
}

/// A circular avatar holding an agent's mark.
pub fn avatar(mark: AnyElement, size: f32, s: &Scheme) -> AnyElement {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(s.surface_container_highest)
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
        .into_any_element()
}

/// The loading indicator: a soft, many-lobed shape that turns and breathes.
pub fn loading_indicator(id: impl Into<ElementId>, size: f32, color: Hsla) -> AnyElement {
    const PERIOD: Duration = Duration::from_millis(1600);
    svg()
        .path(LOADING_SHAPE)
        .size(px(size))
        .flex_none()
        .text_color(color)
        .with_animation(id, Animation::new(PERIOD).repeat(), |shape, t| {
            let breath = 0.9 + 0.1 * (t * std::f32::consts::TAU).sin();
            shape.with_transformation(
                Transformation::rotate(gpui::radians(t * std::f32::consts::TAU))
                    .with_scaling(gpui::size(breath, breath)),
            )
        })
        .into_any_element()
}

/// The asset path of the loading indicator's shape.
pub const LOADING_SHAPE: &str = "android/loading-shape.svg";

/// A radio button, on or off.
pub fn radio(on: bool, s: &Scheme) -> AnyElement {
    let ring = if on { s.primary } else { s.on_surface_variant };
    div()
        .mt(px(2.))
        .size(px(20.))
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(ring)
        .flex()
        .items_center()
        .justify_center()
        .when(on, |r| {
            r.child(div().size(px(10.)).rounded_full().bg(s.primary))
        })
        .into_any_element()
}

/// The bottom sheet's frame: a scrim over the screen and the sheet from
/// `top` to the bottom edge, with the drag handle.
pub fn bottom_sheet(
    top: f32,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
    content: AnyElement,
    s: &Scheme,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .child(
            div()
                .id("sheet-scrim")
                .absolute()
                .inset_0()
                .bg(s.scrim)
                .on_click(move |_: &ClickEvent, window, cx| on_dismiss(window, cx)),
        )
        .child(
            div()
                .id("sheet")
                .occlude()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .top(px(top))
                .bg(s.surface_container_low)
                .rounded_tl(px(28.))
                .rounded_tr(px(28.))
                .shadow(elevation(1))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .mt(px(22.))
                        .mb(px(14.))
                        .mx_auto()
                        .w(px(32.))
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(s.on_surface_variant)
                        .opacity(0.4),
                )
                .child(content),
        )
        .into_any_element()
}

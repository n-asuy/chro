//! Glyphs beyond lucide: session icons, the status and leading markers of a
//! session row, the activity glyph, agent logos, the chro symbol and the solid
//! folder.
use crate::screens::sessions::layout::{Badge, LeadingMarker, StatusMarker};
use crate::services::composer::AgentKind;
use crate::theme::Palette;
use gpui::{div, prelude::*, px, svg, AnyElement, Hsla, IntoElement, SharedString};

/// A tinted glyph of the app's catalogs (`session-icon/…`, `brand/…`, `file-type/…`).
pub fn glyph(path: impl Into<SharedString>, size: f32, color: Hsla) -> impl IntoElement {
    svg()
        .path(path.into())
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// One of the session icons, drawn from the desktop's task-icons.ts.
pub fn session_icon(name: &str, size: f32, color: Hsla) -> impl IntoElement {
    glyph(format!("session-icon/{name}.svg"), size, color)
}

/// Wraps a glyph with an optional corner dot badge and a cutout ring in `cutout`
/// (shared by session rows and the Inbox button).
pub fn icon_badge(
    glyph: AnyElement,
    badge: Option<Badge>,
    size: f32,
    p: &Palette,
    cutout: Hsla,
) -> AnyElement {
    let unit = size / 16.;
    let corner = |diameter: f32, color: Hsla| {
        let offset = size - unit / 2. - diameter / 2.;
        div()
            .absolute()
            .left(px(offset))
            .top(px(offset))
            .size(px(diameter))
            .rounded_full()
            .bg(color)
    };
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .child(glyph)
        .when_some(badge, |d, badge| {
            let dot = if badge == Badge::Completed {
                p.dot
            } else {
                p.amber
            };
            d.child(corner(10. * unit, cutout))
                .child(corner(7. * unit, dot))
        })
        .into_any_element()
}

/// The glyph left of a session title when session icons are off: a quiet filled
/// dot for ordinary read rows, matching the desktop sidebar.
pub fn status_marker(marker: Option<StatusMarker>, size: f32, p: &Palette) -> AnyElement {
    match marker {
        Some(StatusMarker::FailedUnread) => {
            super::icon("triangle-alert", size + 2., p.amber).into_any_element()
        }
        Some(StatusMarker::CompletedUnread) => div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(size * 20. / 24.)).rounded_full().bg(p.dot))
            .into_any_element(),
        Some(StatusMarker::Cleaned) => super::icon("circle-slash", size, p.t400).into_any_element(),
        None => div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(6.)).rounded_full().bg(p.t400))
            .into_any_element(),
    }
}

/// What leads a session row: the automation `calendar-check` or the session
/// icon (each with its unread badge), or the status mark. `cutout` is the
/// colour behind the row, which the badge's ring is drawn in.
pub fn leading_marker(marker: &LeadingMarker, size: f32, p: &Palette, cutout: Hsla) -> AnyElement {
    match marker {
        LeadingMarker::Clock(badge) => icon_badge(
            super::icon("calendar-check", size, p.t300).into_any_element(),
            *badge,
            size,
            p,
            cutout,
        ),
        LeadingMarker::Icon(name, badge) => icon_badge(
            session_icon(name, size, p.t300).into_any_element(),
            *badge,
            size,
            p,
            cutout,
        ),
        LeadingMarker::Status(status) => status_marker(*status, 11., p),
    }
}

/// A running session's trailing glyph: pause while it waits on the user, else the spinner.
pub fn activity(awaiting_input: bool, size: f32, p: &Palette) -> AnyElement {
    if awaiting_input {
        super::icon("pause", size, p.primary).into_any_element()
    } else {
        fluid_ui::spinner::spinner(p.primary, size).into_any_element()
    }
}

/// An agent's bundled brand mark beside its name.
pub fn agent_logo(agent: &AgentKind, size: f32, color: Hsla) -> AnyElement {
    super::agent_logo::agent_logo_or_fallback(agent.raw(), &agent.display_name(), size, color)
}

/// The Chro mark: a one-colour vector mark tinted with `color` so it reads on
/// light and dark surfaces alike.
pub fn chro_symbol(size: f32, color: Hsla) -> impl IntoElement {
    glyph("brand/chro-mark.svg", size, color)
}

/// components/folder-icon.tsx: the solid folder of the overview header.
pub fn folder_solid(size: f32, color: Hsla) -> impl IntoElement {
    glyph("brand/folder-solid.svg", size, color)
}

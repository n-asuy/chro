//! Glyphs beyond lucide: session icons, the status and leading markers of a
//! session row, the activity glyph, agent logos, the chro symbol and the solid
//! folder.
use crate::screens::sessions::layout::{Badge, LeadingMarker, RunState, StatusMarker};
use crate::services::composer::AgentKind;
use crate::services::conversation::Relation;
use crate::theme::Palette;
use gpui::{
    div, prelude::*, px, svg, Animation, AnimationExt, AnyElement, Hsla, IntoElement, SharedString,
    Transformation,
};
use std::time::Duration;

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
        working(size, p.primary).into_any_element()
    }
}

/// A session at work: three quarters of a ring, turning, so any moment of it
/// reads as a ring even in a line of small text.
pub fn working(size: f32, color: Hsla) -> impl IntoElement {
    const REVOLUTION: Duration = Duration::from_millis(1000);
    svg()
        .path("lucide/loader-circle.svg")
        .size(px(size))
        .flex_none()
        .text_color(color)
        .with_animation(
            "working",
            Animation::new(REVOLUTION).repeat(),
            |ring, turned| {
                ring.with_transformation(Transformation::rotate(gpui::radians(
                    turned * std::f32::consts::TAU,
                )))
            },
        )
}

/// How a related session stands, on its row.
pub fn session_state(state: RunState, size: f32, p: &Palette) -> AnyElement {
    let mark = match state {
        RunState::NeedsInput => waiting_dot(p).into_any_element(),
        RunState::Running => working(size, p.t300).into_any_element(),
        RunState::Pending => super::icon("circle", size, p.t400).into_any_element(),
        RunState::Completed => super::icon("check", size, p.done).into_any_element(),
        RunState::Failed => super::icon("circle-alert", size, p.destructive).into_any_element(),
        RunState::Cancelled => super::icon("circle-slash", size, p.t400).into_any_element(),
    };
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(mark)
        .into_any_element()
}

/// Something waits on the user.
pub fn waiting_dot(p: &Palette) -> impl IntoElement {
    div().size(px(8.)).flex_none().rounded_full().bg(p.amber)
}

/// The mark of a relation between sessions: a paper plane for a delegation, a
/// fork for a continuation, a link for a reference.
pub fn relation_mark(relation: Relation) -> &'static str {
    match relation {
        Relation::DelegatedTo | Relation::DelegatedFrom => "send",
        Relation::ContinuedFrom | Relation::ContinuedIn => "git-fork",
        Relation::Uses | Relation::ReferencedBy => "link",
    }
}

pub fn relation_color(relation: Relation, p: &Palette) -> Hsla {
    match relation {
        Relation::DelegatedTo | Relation::DelegatedFrom => p.primary,
        Relation::ContinuedFrom | Relation::ContinuedIn => p.fork,
        Relation::Uses | Relation::ReferencedBy => p.t300,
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

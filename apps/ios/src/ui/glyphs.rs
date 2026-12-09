//! Glyphs beyond lucide (SwiftUI app: DesignSystem/Icons.swift): session
//! icons, the status and leading markers of a session row, the activity
//! glyph, agent logos, the chro symbol and the solid folder.
use crate::screens::sessions::layout::{Badge, LeadingMarker, StatusMarker};
use crate::services::composer::AgentKind;
use crate::theme::{Palette, TextStyle, TextStyled};
use gpui::{
    div, img, prelude::*, px, svg, AnyElement, Hsla, Image, ImageFormat, IntoElement, SharedString,
};
use std::sync::{Arc, OnceLock};

/// A tinted glyph of the app's catalogs (`session-icon/…`, `brand/…`).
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

/// The glyph left of a session title; None draws the hollow circle.
pub fn status_marker(marker: Option<StatusMarker>, size: f32, p: &Palette) -> AnyElement {
    match marker {
        Some(StatusMarker::FailedUnread) => {
            super::icon("triangle-alert", size + 3., p.amber).into_any_element()
        }
        Some(StatusMarker::CompletedUnread) => div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .child(div().size(px(size * 22. / 24.)).rounded_full().bg(p.dot))
            .into_any_element(),
        Some(StatusMarker::Cleaned) => super::icon("circle-slash", size, p.t400).into_any_element(),
        None => super::icon("circle", size, p.t400).into_any_element(),
    }
}

/// What leads a session row: the clock or the session icon (each with its
/// unread badge), or the status mark. `cutout` is the colour behind the row,
/// which the badge's ring is drawn in.
pub fn leading_marker(marker: &LeadingMarker, size: f32, p: &Palette, cutout: Hsla) -> AnyElement {
    let badged = |glyph: AnyElement, badge: Option<Badge>| {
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
    };
    match marker {
        LeadingMarker::Clock(badge) => badged(
            super::icon("clock", size, p.t300).into_any_element(),
            *badge,
        ),
        LeadingMarker::Icon(name, badge) => {
            badged(session_icon(name, size, p.t300).into_any_element(), *badge)
        }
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

fn png(cell: &'static OnceLock<Arc<Image>>, bytes: &'static [u8]) -> Arc<Image> {
    cell.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())))
        .clone()
}

static CLAUDE: OnceLock<Arc<Image>> = OnceLock::new();
static CHRO_SYMBOL: OnceLock<Arc<Image>> = OnceLock::new();

/// An agent's mark beside its name: the Claude and Codex logos, a letter for the rest.
pub fn agent_logo(agent: &AgentKind, size: f32, color: Hsla) -> AnyElement {
    let letter = |text: String, scale: f32| {
        div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .text_style(TextStyle::new(size * scale).weight(700.))
            .text_color(color)
            .child(text)
            .into_any_element()
    };
    match agent.raw() {
        "CLAUDE_CODE" => img(png(
            &CLAUDE,
            include_bytes!("../../ChroMobile/Resources/Assets.xcassets/Brand/agent-claude.imageset/agent-claude.png"),
        ))
        .size(px(size))
        .flex_none()
        .into_any_element(),
        "CODEX" => glyph("brand/agent-codex.svg", size, color).into_any_element(),
        "PI" => letter("π".into(), 19. / 24.),
        "ANTIGRAVITY" => letter("A".into(), 19. / 24.),
        "HERMES" => letter("☤".into(), 20. / 24.),
        _ => letter(agent.display_name().chars().take(1).collect(), 19. / 24.),
    }
}

/// The chro symbol: a one-colour mark.
pub fn chro_symbol(size: f32) -> impl IntoElement {
    img(png(
        &CHRO_SYMBOL,
        include_bytes!(
            "../../ChroMobile/Resources/Assets.xcassets/Brand/chro-symbol.imageset/chro-symbol.png"
        ),
    ))
    .size(px(size))
    .flex_none()
}

/// components/folder-icon.tsx: the solid folder of the overview header.
pub fn folder_solid(size: f32, color: Hsla) -> impl IntoElement {
    glyph("brand/folder-solid.svg", size, color)
}

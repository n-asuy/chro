//! Every coding agent's bundled brand mark (matching `crates/shell/src/icons.rs`):
//! multi-colour PNG marks for Claude, Gemini and Antigravity, and one-colour
//! vector marks tinted with the surrounding text colour for Codex, Pi, Grok and
//! Hermes.
use crate::theme::{TextStyle, TextStyled};
use gpui::{div, img, prelude::*, px, svg, AnyElement, Hsla, Image, ImageFormat};
use server_contract::BaseCodingAgent;
use std::sync::{Arc, OnceLock};

const CLAUDE_PNG: &[u8] = include_bytes!("../../assets/brand/agent-claude.png");
const GEMINI_PNG: &[u8] = include_bytes!("../../assets/brand/agent-gemini.png");
const ANTIGRAVITY_PNG: &[u8] = include_bytes!("../../assets/brand/agent-antigravity.png");

fn cached_png(cell: &'static OnceLock<Arc<Image>>, bytes: &'static [u8]) -> Arc<Image> {
    cell.get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())))
        .clone()
}

fn claude() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    cached_png(&IMAGE, CLAUDE_PNG)
}

fn gemini() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    cached_png(&IMAGE, GEMINI_PNG)
}

fn antigravity() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    cached_png(&IMAGE, ANTIGRAVITY_PNG)
}

fn tinted_mark(path: &'static str, size: f32, color: Hsla) -> AnyElement {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

fn colored_mark(image: Arc<Image>, size: f32) -> AnyElement {
    img(image).size(px(size)).flex_none().into_any_element()
}

/// The agent's brand mark at `size` points, tinted in `color` when monochrome.
pub fn agent_logo(agent: BaseCodingAgent, size: f32, color: Hsla) -> AnyElement {
    match agent {
        BaseCodingAgent::ClaudeCode => colored_mark(claude(), size),
        BaseCodingAgent::Codex => tinted_mark("brand/agent-codex.svg", size, color),
        BaseCodingAgent::Pi => tinted_mark("brand/agent-pi.svg", size, color),
        BaseCodingAgent::Gemini => colored_mark(gemini(), size),
        BaseCodingAgent::Grok => tinted_mark("brand/agent-grok.svg", size, color),
        BaseCodingAgent::Antigravity => colored_mark(antigravity(), size),
        BaseCodingAgent::Hermes => tinted_mark("brand/agent-hermes.svg", size, color),
    }
}

/// Resolves a wire executor name (e.g. `"ANTIGRAVITY"`, `"CLAUDE_CODE"`).
/// Unknown or unset names return `None`, matching desktop session cards.
pub fn agent_logo_by_name(raw: Option<&str>, size: f32, color: Hsla) -> Option<AnyElement> {
    let parsed = raw?.parse::<BaseCodingAgent>().ok()?;
    Some(agent_logo(parsed, size, color))
}

/// Resolves a wire executor name, falling back to an initial monogram only for
/// future unknown agents a newer desktop might add.
pub fn agent_logo_or_fallback(raw: &str, display_name: &str, size: f32, color: Hsla) -> AnyElement {
    if let Some(mark) = agent_logo_by_name(Some(raw), size, color) {
        return mark;
    }
    let initial: String = display_name.chars().take(1).collect();
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_style(TextStyle::new(size * (19. / 24.)).weight(700.))
        .text_color(color)
        .child(initial)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Assets;
    use gpui::AssetSource;

    #[test]
    fn every_executor_uses_a_bundled_brand_mark() {
        for image in [claude(), gemini(), antigravity()] {
            assert_eq!(image.format, ImageFormat::Png);
            assert!(image.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        }
        for path in [
            "brand/agent-codex.svg",
            "brand/agent-pi.svg",
            "brand/agent-grok.svg",
            "brand/agent-hermes.svg",
        ] {
            let bytes = Assets.load(path).unwrap().expect(path);
            assert!(bytes.starts_with(b"<svg"), "{path}");
        }
        let tint: Hsla = gpui::rgb(0x112233).into();
        for agent in BaseCodingAgent::ALL {
            let _ = agent_logo(agent, 16.0, tint);
        }
        assert!(agent_logo_by_name(Some("ANTIGRAVITY"), 16.0, tint).is_some());
        assert!(agent_logo_by_name(Some("GEMINI"), 16.0, tint).is_some());
        assert!(agent_logo_by_name(Some("GROK"), 16.0, tint).is_some());
        assert!(agent_logo_by_name(Some("PI"), 16.0, tint).is_some());
        assert!(agent_logo_by_name(Some("HERMES"), 16.0, tint).is_some());
        assert!(agent_logo_by_name(Some("UNKNOWN_AGENT"), 16.0, tint).is_none());
    }
}

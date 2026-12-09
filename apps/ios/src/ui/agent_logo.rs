//! components/agent-logo.tsx: the bundled Claude mark, the Codex mark in the
//! text colour, and a glyph for the other agents (the SwiftUI app's `AgentLogo`).
use crate::theme::{TextStyle, TextStyled};
use gpui::{div, img, prelude::*, px, AnyElement, Hsla, Image, ImageFormat, Rgba};
use server_contract::BaseCodingAgent;
use std::sync::{Arc, OnceLock};

const CLAUDE_PNG: &[u8] = include_bytes!(
    "../../ChroMobile/Resources/Assets.xcassets/Brand/agent-claude.imageset/agent-claude.png"
);
const CODEX_SVG: &str = include_str!(
    "../../ChroMobile/Resources/Assets.xcassets/Brand/agent-codex.imageset/agent-codex.svg"
);

fn claude() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| Arc::new(Image::from_bytes(ImageFormat::Png, CLAUDE_PNG.to_vec())))
        .clone()
}

/// The Codex mark drawn in `color` (the asset is a template image).
fn codex(color: Hsla) -> Arc<Image> {
    let rgba: Rgba = color.into();
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let fill = format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    );
    let svg = CODEX_SVG.replace("#000000", &fill);
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}

/// The agent's logo at `size` points, in `color` where it is a glyph.
pub fn agent_logo(agent: BaseCodingAgent, size: f32, color: Hsla) -> AnyElement {
    let glyph = |text: &'static str, scale: f32| {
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
    match agent {
        BaseCodingAgent::ClaudeCode => img(claude()).size(px(size)).into_any_element(),
        BaseCodingAgent::Codex => img(codex(color)).size(px(size)).into_any_element(),
        BaseCodingAgent::Pi => glyph("π", 19. / 24.),
        BaseCodingAgent::Antigravity => glyph("A", 19. / 24.),
        BaseCodingAgent::Hermes => glyph("☤", 20. / 24.),
        BaseCodingAgent::Gemini => glyph("G", 19. / 24.),
        BaseCodingAgent::Grok => glyph("G", 19. / 24.),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_codex_mark_takes_the_text_colour() {
        let image = codex(gpui::rgb(0x112233).into());
        assert!(String::from_utf8_lossy(&image.bytes).contains("#112233"));
        assert!(!claude().bytes.is_empty());
    }
}

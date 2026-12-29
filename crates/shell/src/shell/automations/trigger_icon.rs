//! The marks that tell an automation's trigger apart on a row, in the
//! dialog's segmented control and on the conversation's origin line. They
//! keep their own colours (a tinted one-colour glyph would lose them), so
//! they render as images, rasterized once per colour.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui::{img, Image, ImageFormat, Rgba};

use super::super::*;
use crate::automations::intake::TriggerKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Glyph {
    Slack,
    Linear,
    Github,
    Webhook,
    Lock,
}

/// The mark of a trigger kind at `size` points.
pub(in crate::shell) fn trigger_icon(kind: TriggerKind, size: f32) -> AnyElement {
    let glyph = match kind {
        TriggerKind::Schedule => {
            return icon("calendar-check", size, p::quiet_text()).into_any_element()
        }
        TriggerKind::Slack => Glyph::Slack,
        TriggerKind::Linear => Glyph::Linear,
        TriggerKind::Github => Glyph::Github,
        TriggerKind::Webhook | TriggerKind::Plugin => Glyph::Webhook,
    };
    // The GitHub mark is one colour: the text's, in either theme.
    glyph_image(glyph, size, p::text())
}

/// A closed padlock in `color`, for a setting that cannot be turned off.
pub(in crate::shell) fn lock_icon(size: f32, color: Rgba) -> AnyElement {
    glyph_image(Glyph::Lock, size, color)
}

fn glyph_image(glyph: Glyph, size: f32, color: Rgba) -> AnyElement {
    img(rasterized(glyph, color))
        .size(px(size))
        .flex_none()
        .into_any_element()
}

thread_local! {
    static IMAGES: RefCell<HashMap<(Glyph, u32), Arc<Image>>> = RefCell::new(HashMap::new());
}

fn rasterized(glyph: Glyph, color: Rgba) -> Arc<Image> {
    let key = (glyph, rgb(color));
    IMAGES.with(|images| {
        images
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    rasterize(&source(glyph, &format!("#{:06x}", key.1))),
                ))
            })
            .clone()
    })
}

fn rgb(color: Rgba) -> u32 {
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
}

/// 24-unit artwork. `ink` colours the one-colour marks.
fn source(glyph: Glyph, ink: &str) -> String {
    const OPEN: &str =
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24">"#;
    let body = match glyph {
        Glyph::Slack => concat!(
            r##"<rect x="8.7" y="2" width="3.2" height="9.4" rx="1.6" fill="#36C5F0"/>"##,
            r##"<rect x="12.6" y="8.7" width="9.4" height="3.2" rx="1.6" fill="#2EB67D"/>"##,
            r##"<rect x="12.1" y="12.6" width="3.2" height="9.4" rx="1.6" fill="#ECB22E"/>"##,
            r##"<rect x="2" y="12.1" width="9.4" height="3.2" rx="1.6" fill="#E01E5A"/>"##,
        )
        .to_owned(),
        Glyph::Linear => concat!(
            r##"<defs><clipPath id="c"><circle cx="12" cy="12" r="9.5"/></clipPath></defs>"##,
            r##"<circle cx="12" cy="12" r="9.5" fill="#5E6AD2"/>"##,
            r##"<g clip-path="url(#c)" stroke="#FFFFFF" stroke-width="1.6" stroke-linecap="round">"##,
            r#"<path d="M1 15 L15 1"/><path d="M4 19 L19 4"/><path d="M8.5 22 L22 8.5"/></g>"#,
        )
        .to_owned(),
        Glyph::Github => format!(
            r#"<g transform="translate(2 2) scale(1.25)"><path fill="{ink}" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/></g>"#
        ),
        Glyph::Webhook => concat!(
            r##"<g fill="none" stroke="#C93D82" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##,
            r#"<path d="M18 16.98h-5.99c-1.1 0-1.95.94-2.48 1.9A4 4 0 0 1 2 17c.01-.7.2-1.4.57-2"/>"#,
            r#"<path d="m6 17 3.13-5.78c.53-.97.1-2.18-.5-3.1a4 4 0 1 1 6.89-4.06"/>"#,
            r#"<path d="m12 6 3.13 5.73C15.66 12.7 16.9 13 18 13a4 4 0 0 1 0 8"/></g>"#,
        )
        .to_owned(),
        Glyph::Lock => format!(
            r#"<g fill="none" stroke="{ink}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="16" height="10" x="4" y="11" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></g>"#
        ),
    };
    format!("{OPEN}{body}</svg>")
}

/// PNG at four times the 24-unit artwork, sharp at the sizes it is shown.
fn rasterize(source: &str) -> Vec<u8> {
    const RASTER: u32 = 96;
    let tree = usvg::Tree::from_str(source, &usvg::Options::default())
        .expect("trigger artwork is valid SVG");
    let mut pixmap = tiny_skia::Pixmap::new(RASTER, RASTER).expect("a nonzero raster");
    let scale = RASTER as f32 / tree.size().width();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap.encode_png().expect("a raster encodes as PNG")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mark_rasterizes_with_ink_where_it_should() {
        for glyph in [
            Glyph::Slack,
            Glyph::Linear,
            Glyph::Github,
            Glyph::Webhook,
            Glyph::Lock,
        ] {
            let png = rasterize(&source(glyph, "#336699"));
            let pixmap = tiny_skia::Pixmap::decode_png(&png).expect("a PNG");
            let inked = pixmap.pixels().iter().filter(|px| px.alpha() > 0).count();
            assert!(inked > 200, "{glyph:?} drew {inked} pixels");
        }
    }

    #[test]
    fn a_colour_reads_as_its_hex_triplet() {
        assert_eq!(
            rgb(Rgba {
                r: 1.0,
                g: 0.5,
                b: 0.0,
                a: 1.0
            }),
            0xff8000
        );
    }
}

//! The bundled fonts on this platform's own text system (CoreText on macOS,
//! the shared shaper elsewhere), as the desktop app registers them. The
//! macOS platform only starts on the main thread, so this target has no test
//! harness: `main` runs each check there.

use gpui::{FontWeight, PlatformTextSystem};

/// The coverage of `ch` drawn in `family` at `weight`: the sum of its glyph
/// mask, which grows with stroke thickness.
fn ink(text: &dyn PlatformTextSystem, family: &str, weight: FontWeight, ch: char) -> u64 {
    let font = text
        .font_id(&gpui::Font {
            weight,
            ..gpui::font(family)
        })
        .expect("the bundled face");
    let params = gpui::RenderGlyphParams {
        font_id: font,
        glyph_id: text.glyph_for_char(font, ch).expect("the glyph"),
        font_size: gpui::px(32.),
        subpixel_variant: gpui::point(0, 0),
        scale_factor: 1.,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
        font_smoothing: Default::default(),
    };
    let bounds = text.glyph_raster_bounds(&params).expect("raster bounds");
    let (_, mask) = text.rasterize_glyph(&params, bounds).expect("the mask");
    mask.iter().map(|&alpha| u64::from(alpha)).sum()
}

fn main() {
    let platform = gpui_platform::current_platform(true);
    let text = platform.text_system();
    bundled_japanese_is_drawn_at_the_requested_weight(text.as_ref());
    println!("test bundled_japanese_is_drawn_at_the_requested_weight ... ok");
}

/// Noto Sans JP ships as one variable face whose default instance is Thin:
/// Japanese must be drawn at the weight the text asks for, not at Thin.
fn bundled_japanese_is_drawn_at_the_requested_weight(text: &dyn PlatformTextSystem) {
    text.add_fonts(editor_view::native::bundled_text_fonts())
        .expect("the bundled fonts load");
    let [thin, regular, bold] = [FontWeight::THIN, FontWeight::NORMAL, FontWeight::BOLD]
        .map(|weight| ink(text, "Noto Sans JP", weight, '語'));
    assert!(
        regular * 2 > thin * 3,
        "regular draws heavier than thin: {regular} vs {thin}"
    );
    assert!(
        bold * 4 > regular * 5,
        "bold draws heavier than regular: {bold} vs {regular}"
    );
}

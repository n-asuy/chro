use std::rc::Rc;

use ui_core::host::{Blob, HostError, VoiceCommand, contract_tests};
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::test_support::within;

fn media() -> WebMedia {
    WebMedia::new(WebTransport::new(Rc::default()))
}

/// A short WebM clip of a 64 by 48 canvas, recorded by the browser.
async fn recorded_clip() -> Vec<u8> {
    let record = js_sys::Function::new_no_args(
        "return (async () => {
           const canvas = document.createElement('canvas');
           canvas.width = 64; canvas.height = 48;
           const context = canvas.getContext('2d');
           const stream = canvas.captureStream(30);
           const recorder = new MediaRecorder(stream, { mimeType: 'video/webm' });
           const chunks = [];
           recorder.ondataavailable = event => chunks.push(event.data);
           const stopped = new Promise(resolve => recorder.onstop = resolve);
           recorder.start();
           for (let frame = 0; frame < 15; frame++) {
             context.fillStyle = frame % 2 ? '#3060c0' : '#c03060';
             context.fillRect(0, 0, 64, 48);
             await new Promise(resolve => setTimeout(resolve, 33));
           }
           recorder.stop();
           await stopped;
           return new Uint8Array(await new Blob(chunks, { type: 'video/webm' }).arrayBuffer());
         })()",
    );
    let promise: js_sys::Promise = record
        .call0(&wasm_bindgen::JsValue::NULL)
        .unwrap()
        .unchecked_into();
    crate::js::bytes_from_js(&JsFuture::from(promise).await.unwrap())
}

#[wasm_bindgen_test]
async fn media_follows_the_host_contract() {
    contract_tests::media_respects_capabilities(&media(), &crate::CAPABILITIES).await;
    assert_eq!(
        media()
            .voice(VoiceCommand::Start {
                owner: "composer".into(),
                generation: 1,
                language: None,
                live: false,
            })
            .await,
        Err(HostError::Unsupported)
    );
}

#[wasm_bindgen_test]
async fn the_bundled_fonts_are_the_font_resources() {
    let fonts = media().font_resources().await.expect("fonts");
    let names = fonts
        .iter()
        .map(|font| font.name.as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"NotoSansJP-Variable.ttf"), "{names:?}");
    assert!(names.contains(&"Inter-Regular.ttf"), "{names:?}");
    assert!(names.contains(&"Lilex-Regular.ttf"), "{names:?}");
    assert!(names.contains(&"DejaVuSans.ttf"), "{names:?}");
    for font in &fonts {
        assert_eq!(
            &font.bytes[..4],
            &[0, 1, 0, 0],
            "{} is a TrueType font",
            font.name
        );
    }
}

#[wasm_bindgen_test]
async fn monospace_text_is_set_in_the_bundled_monospace_face() {
    let fonts = media().font_resources().await.expect("fonts");
    let (mut app, window, _) = crate::test_support::gpui_window().await;
    gpui::AppContext::update_window(&mut app, window.into(), |_, _, cx| {
        let text = cx.text_system();
        text.add_fonts(
            fonts
                .into_iter()
                .map(|font| std::borrow::Cow::Owned(font.bytes))
                .collect(),
        )
        .expect("the bundled fonts load");
        // The page has no family by the shell's monospace name; text set in
        // it lands on Lilex, a face the bundle ships, not on a panic.
        let monospace = text.resolve_font(&gpui::font(shell::palette::MONO_FONT));
        let lilex = text.resolve_font(&gpui::font("Lilex"));
        let size = gpui::px(14.);
        let advance = |font, glyph| text.advance(font, size, glyph).unwrap();
        assert_eq!(advance(monospace, 'm'), advance(lilex, 'm'));
        assert_eq!(
            advance(monospace, 'i'),
            advance(monospace, 'm'),
            "every glyph of a monospace face is as wide as the others"
        );
    })
    .unwrap();
}

/// The coverage of `ch` drawn in the bundled `family` at `weight`: the sum
/// of its glyph mask, which grows with stroke thickness.
fn ink(
    text: &dyn gpui::PlatformTextSystem,
    family: &str,
    weight: gpui::FontWeight,
    ch: char,
) -> u64 {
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

#[wasm_bindgen_test]
async fn japanese_text_is_drawn_at_the_requested_weight() {
    use gpui::Platform as _;
    let fonts = media().font_resources().await.expect("fonts");
    let platform = gpui_web::WebPlatform::new(false);
    let text = platform.text_system();
    text.add_fonts(
        fonts
            .into_iter()
            .map(|font| std::borrow::Cow::Owned(font.bytes))
            .collect(),
    )
    .expect("the bundled fonts load");
    // Noto Sans JP ships as one variable face whose default instance is
    // Thin; regular text must not be drawn at that instance.
    let [thin, regular, bold] = [
        gpui::FontWeight::THIN,
        gpui::FontWeight::NORMAL,
        gpui::FontWeight::BOLD,
    ]
    .map(|weight| ink(text.as_ref(), "Noto Sans JP", weight, '語'));
    assert!(
        regular * 2 > thin * 3,
        "regular draws heavier than thin: {regular} vs {thin}"
    );
    assert!(
        bold * 4 > regular * 5,
        "bold draws heavier than regular: {bold} vs {regular}"
    );
}

/// The UI symbols shared UI draws in its UI font, by where: the Enter
/// keycap of a command palette row and the arrow of a session's branch chip.
const UI_SYMBOLS: [(char, &str); 2] = [
    ('\u{21b5}', "Enter keycap"),
    ('\u{2192}', "branch chip arrow"),
];

#[wasm_bindgen_test]
async fn the_ui_symbols_draw_with_a_glyph_from_the_bundled_fonts() {
    use gpui::Platform as _;
    let fonts = media().font_resources().await.expect("fonts");
    // Registered as the client registers them: the bundled faces, and the
    // browser's own fonts for emoji only.
    let platform = gpui_web::WebPlatform::new_with_backend_and_font_fallback(
        false,
        gpui_web::WebBackendPreference::Auto,
        gpui_web::CanvasFontFallback::Emoji,
    );
    let text = platform.text_system();
    text.add_fonts(
        fonts
            .into_iter()
            .map(|font| std::borrow::Cow::Owned(font.bytes))
            .collect(),
    )
    .expect("the bundled fonts load");
    let ui_font = text
        .font_id(&shell::palette::ui_font())
        .expect("the UI font");
    for (symbol, place) in UI_SYMBOLS {
        let line = symbol.to_string();
        let layout = text.layout_line(
            &line,
            gpui::px(14.),
            &[gpui::FontRun {
                len: line.len(),
                font_id: ui_font,
                letter_spacing: gpui::px(0.),
            }],
        );
        let glyphs = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter())
            .collect::<Vec<_>>();
        assert!(!glyphs.is_empty(), "{place} {symbol:?} lays out");
        assert!(
            glyphs.iter().all(|glyph| glyph.id.0 != 0),
            "{place} {symbol:?} draws a glyph, not the missing-glyph box"
        );
    }
}

#[wasm_bindgen_test]
async fn a_video_thumbnail_is_its_frame_as_a_png() {
    let clip = recorded_clip().await;
    let thumbnail = within(
        20_000,
        media().video_thumbnail(Blob {
            name: "clip.webm".into(),
            mime: "video/webm".into(),
            bytes: clip,
        }),
    )
    .await
    .expect("thumbnail");
    assert_eq!(thumbnail.mime, "image/png");
    assert_eq!(thumbnail.name, "clip.webm.png");
    assert_eq!(&thumbnail.bytes[..8], b"\x89PNG\r\n\x1a\n");
    let dimension = |at: usize| u32::from_be_bytes(thumbnail.bytes[at..at + 4].try_into().unwrap());
    assert_eq!(
        (dimension(16), dimension(20)),
        (64, 48),
        "the video's own size"
    );

    let broken = media()
        .video_thumbnail(Blob {
            name: "broken.webm".into(),
            mime: "video/webm".into(),
            bytes: b"not a video".to_vec(),
        })
        .await;
    assert!(
        matches!(broken, Err(HostError::InvalidInput(_))),
        "{broken:?}"
    );
}

#[wasm_bindgen_test]
async fn the_page_s_screen_is_the_one_screen() {
    let screens = media().screens().await.unwrap();
    assert_eq!(screens.len(), 1);
    assert!(screens[0].primary);
    assert!(screens[0].bounds.width > 0.0 && screens[0].scale > 0.0);
}

//! Lucide icons (ISC-licensed geometry, generated from the same icon set the
//! Chro desktop app uses) bundled as a gpui `AssetSource`. gpui's `svg()`
//! element rasterizes the shape and tints it with the element's `text_color`,
//! so the embedded stroke color is irrelevant.

use gpui::prelude::*;
use gpui::{
    img, percentage, px, svg, AnyElement, App, AssetSource, Bounds, Element, ElementId,
    GlobalElementId, Image, ImageFormat, InspectorElementId, LayoutId, Pixels, Rgba, SharedString,
    Svg, Transformation, Window,
};
use std::sync::{Arc, OnceLock};

use backend_protocol::BaseCodingAgent;
use std::time::Duration;

use ui_core::host::Tick;

pub struct Icons;

macro_rules! bundled_icons {
    ($($name:literal),+ $(,)?) => {
        /// Every lucide icon bundled from `apps/desktop/assets/icons`.
        #[cfg(test)]
        const BUNDLED_ICON_NAMES: &[&str] = &[$($name),+];

        fn bundled_icon(path: &str) -> Option<&'static [u8]> {
            match path {
                $( concat!("icons/", $name, ".svg") => Some(&include_bytes!(concat!("../../../apps/desktop/assets/icons/", $name, ".svg"))[..]), )+
                _ => None,
            }
        }
    };
}

bundled_icons! {
    "circle-arrow-up", "circle-alert", "titlebar-inbox", "to-edge", "to-edge-left", "message-square", "inbox-tray", "panel-left", "panel-right", "settings", "search", "plus", "arrow-down-up",
    "chevron-right", "chevron-right-thin", "chevron-down", "chevron-up", "external-link", "folder", "folder-open", "folder-plus", "git-branch", "git-fork", "file-diff",
    "arrow-up", "arrow-down", "refresh-cw", "house", "messages-square", "terminal",
    "rotate-ccw", "waypoints", "git-merge", "git-pull-request", "git-pull-request-merged", "ellipsis",
    "image", "x", "laptop", "monitor", "server", "cloud", "cloud-download", "navigation-down", "eye-off", "sparkles", "pin", "pin-filled",
    "archive", "check", "chevrons-down-up", "circle", "circle-filled", "circle-slash", "circle-help", "pause",
    "pin-off", "triangle-alert", "circle-check", "circle-x", "circle-minus", "clock",
    "square", "square-pen",
    // session view (2026-06-28 design)
    "pencil", "scan", "fold", "folder-tree", "list", "list-filter", "layout-list", "list-tree", "link", "loader", "file-text", "copy", "minus",
    "asterisk", "shrink", "loading-dot", "book-open", "arrow-left", "arrow-right", "maximize-2", "minimize-2", "eye", "code", "openai", "claude", "grok", "hermes", "pi",
    "chevron-left", "trash-2", "type", "calendar-check", "play",
    "sliders-horizontal", "mic", "audio-lines", "hourglass", "grip-vertical", "list-plus", "send", "send-horizontal",
    // file-type fallbacks for formats without a published logo
    "file", "database", "lock",
}

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if let Some(bytes) = render_gpui::callouts::icon_asset(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = crate::file_type_icons::asset(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = crate::session_icons::asset(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = crate::edge::glyphs::asset(path) {
            return Ok(Some(std::borrow::Cow::Borrowed(bytes)));
        }
        if path == CHRO_MARK_PATH {
            return Ok(Some(std::borrow::Cow::Borrowed(include_bytes!(
                "../../../apps/desktop/assets/brand/chro-mark.svg"
            ))));
        }
        if let Some(path) = path.strip_prefix("icons/stroke/") {
            if let Some((width, name)) = path.split_once('/') {
                if let Ok(width) = width.parse::<f32>() {
                    if width.is_finite() && (1.0..=3.0).contains(&width) {
                        if let Some(bytes) = self.load(&format!("icons/{name}"))? {
                            let source = std::str::from_utf8(&bytes)?;
                            let root_end = source.find('>').unwrap_or(source.len());
                            let root = &source[..root_end];
                            let marker = "stroke-width=\"";
                            let styled = if let Some(start) = root.find(marker) {
                                let start = start + marker.len();
                                let end = start + root[start..].find('"').unwrap();
                                format!("{}{width:.2}{}", &source[..start], &source[end..])
                            } else {
                                source.to_owned()
                            };
                            return Ok(Some(std::borrow::Cow::Owned(styled.into_bytes())));
                        }
                    }
                }
            }
            return Ok(None);
        }
        Ok(bundled_icon(path).map(std::borrow::Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// A sized, tinted lucide icon ready to drop into an element tree.
pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    let metrics = ui_core::icon_spec_by_asset_name(name)
        .map(|spec| spec.metrics(ui_core::IconSize::Custom(size)))
        .unwrap_or(ui_core::IconMetrics {
            pixels: size,
            effective_stroke_width: 0.0,
            offset: ui_core::OpticalOffset::default(),
        });
    svg()
        .relative()
        .left(px(metrics.offset.x))
        .top(px(metrics.offset.y))
        .path(format!("icons/{name}.svg"))
        .size(px(metrics.pixels))
        .text_color(color)
        .flex_none()
}

pub fn icon_with_stroke(name: &str, size: f32, color: Rgba, width: f32) -> Svg {
    icon(name, size, color).path(format!("icons/stroke/{width:.2}/{name}.svg"))
}

/// One turn per second at a constant rate, the rate every spinning glyph in
/// the reference shares.
const SPIN: Duration = Duration::from_secs(1);

fn spinning(glyph: Svg, id: impl Into<ElementId>) -> AnyElement {
    crate::motion::ambient::svg(id, glyph, SPIN, |glyph, turn| {
        glyph.with_transformation(Transformation::rotate(percentage(turn)))
    })
}

/// Indeterminate progress: the open-ring glyph, spinning.
pub fn spinner(size: f32, color: Rgba) -> AnyElement {
    spinning(icon("loader", size, color), "spinner")
}

/// Indeterminate progress with a track behind the moving head, for the quiet
/// "the list is still filling" placeholders.
pub fn loading_dot(size: f32, color: Rgba) -> AnyElement {
    spinning(icon("loading-dot", size, color), "loading-dot")
}

/// A disclosure chevron that points right when collapsed and down when
/// expanded, turning between the two over 150ms when toggled, like the
/// reference's rotated chevron. It does not animate when it first appears.
/// Its state lives under the nearest ancestor id, so each row needs one.
pub fn disclosure_chevron(
    expanded: bool,
    size: f32,
    color: Rgba,
    motion: crate::motion::Motion,
) -> DisclosureChevron {
    DisclosureChevron {
        expanded,
        motion,
        glyph: Some(icon("chevron-right", size, color)),
    }
}

pub struct DisclosureChevron {
    expanded: bool,
    motion: crate::motion::Motion,
    glyph: Option<Svg>,
}

#[derive(Clone, Copy)]
struct DisclosureState {
    expanded: bool,
    from: f32,
    toggled_at: Option<Tick>,
}

/// The chevron's turn toward "expanded", from 0 (pointing right) to 1
/// (pointing down), `elapsed` after a toggle.
fn disclosure_turn(
    from: f32,
    expanded: bool,
    elapsed: Option<Duration>,
    motion: crate::motion::Motion,
) -> (f32, bool) {
    let progress = elapsed.map_or(1.0, |elapsed| {
        (elapsed.as_secs_f32() / motion.duration.as_secs_f32()).min(1.0)
    });
    let target = if expanded { 1.0 } else { 0.0 };
    (
        from + (target - from) * (motion.easing)(progress),
        progress < 1.0,
    )
}

impl Element for DisclosureChevron {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("disclosure-chevron".into())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let now = crate::shell::host::ShellHost::now(cx);
        let expanded = self.expanded;
        let state = window.with_element_state(
            id.expect("disclosure chevron has an id"),
            |state: Option<DisclosureState>, _| {
                let state = match state {
                    Some(state) if state.expanded != expanded => DisclosureState {
                        expanded,
                        from: disclosure_turn(
                            state.from,
                            state.expanded,
                            state.toggled_at.map(|at| crate::motion::elapsed(now, at)),
                            self.motion,
                        )
                        .0,
                        toggled_at: Some(now),
                    },
                    Some(state) => state,
                    None => DisclosureState {
                        expanded,
                        from: if expanded { 1.0 } else { 0.0 },
                        toggled_at: None,
                    },
                };
                (state, state)
            },
        );
        let (turn, animating) = disclosure_turn(
            state.from,
            expanded,
            state.toggled_at.map(|at| crate::motion::elapsed(now, at)),
            self.motion,
        );
        if animating {
            window.request_animation_frame();
        }
        let glyph = self
            .glyph
            .take()
            .expect("disclosure chevron lays out once")
            .with_transformation(Transformation::rotate(percentage(turn / 4.0)));
        let mut element = glyph.into_any_element();
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

/// The exact application artwork used by the pinned Chro desktop renderer for
/// the title-bar "Open in" control. These images keep their original colors;
/// unlike Lucide glyphs, they must not inherit the surrounding text color.
pub fn open_in_app_icon(id: crate::open_in::OpenInIconId, size: f32) -> AnyElement {
    img(open_in_app_image(id))
        .size(px(size))
        .flex_none()
        .into_any_element()
}

fn open_in_app_image(id: crate::open_in::OpenInIconId) -> Arc<Image> {
    use crate::open_in::OpenInIconId;

    macro_rules! svg_image {
        ($cache:ident, $path:literal) => {{
            static $cache: OnceLock<Arc<Image>> = OnceLock::new();
            $cache
                .get_or_init(|| {
                    Arc::new(Image::from_bytes(
                        ImageFormat::Png,
                        rasterize_color_svg(include_bytes!($path)),
                    ))
                })
                .clone()
        }};
    }

    macro_rules! png_image {
        ($cache:ident, $path:literal) => {{
            static $cache: OnceLock<Arc<Image>> = OnceLock::new();
            $cache
                .get_or_init(|| {
                    let encoded = include_str!($path).trim();
                    Arc::new(Image::from_bytes(
                        ImageFormat::Png,
                        decode_embedded_base64(encoded)
                            .expect("the bundled Open in artwork has valid base64 data"),
                    ))
                })
                .clone()
        }};
    }

    match id {
        OpenInIconId::Cmux => {
            png_image!(
                CMUX,
                "../../../apps/desktop/assets/open-in-app-icons/cmux.png.b64"
            )
        }
        OpenInIconId::Cursor => {
            svg_image!(
                CURSOR,
                "../../../apps/desktop/assets/open-in-app-icons/cursor.svg"
            )
        }
        OpenInIconId::FileExplorer => svg_image!(
            FILE_EXPLORER,
            "../../../apps/desktop/assets/open-in-app-icons/file-explorer.svg"
        ),
        OpenInIconId::Finder => {
            png_image!(
                FINDER,
                "../../../apps/desktop/assets/open-in-app-icons/finder.png.b64"
            )
        }
        OpenInIconId::Iterm2 => {
            svg_image!(
                ITERM2,
                "../../../apps/desktop/assets/open-in-app-icons/iterm2.svg"
            )
        }
        OpenInIconId::Obsidian => {
            svg_image!(
                OBSIDIAN,
                "../../../apps/desktop/assets/open-in-app-icons/obsidian.svg"
            )
        }
        OpenInIconId::Powershell => {
            svg_image!(
                POWERSHELL,
                "../../../apps/desktop/assets/open-in-app-icons/powershell.svg"
            )
        }
        OpenInIconId::Terminal => {
            svg_image!(
                TERMINAL,
                "../../../apps/desktop/assets/open-in-app-icons/terminal.svg"
            )
        }
        OpenInIconId::Zed => svg_image!(
            ZED,
            "../../../apps/desktop/assets/open-in-app-icons/zed.svg"
        ),
    }
}

/// GPUI 0.2's `Arc<Image>` SVG decoder passes resvg's RGBA pixels directly to
/// a `RenderImage` whose byte contract is BGRA. On the macOS Metal renderer
/// that exchanges red and blue (for example Zed blue becomes orange). Taking
/// the PNG decoder path performs GPUI's required RGBA-to-BGRA conversion.
fn rasterize_color_svg(source: &[u8]) -> Vec<u8> {
    const RASTER_SIZE: f32 = 128.0;

    let tree = usvg::Tree::from_data(source, &usvg::Options::default())
        .expect("bundled colour artwork is valid SVG");
    let source_size = tree.size();
    let scale = RASTER_SIZE / source_size.width().max(source_size.height());
    let width = (source_size.width() * scale).ceil() as u32;
    let height = (source_size.height() * scale).ceil() as u32;
    let mut pixmap =
        tiny_skia::Pixmap::new(width, height).expect("bundled colour artwork has a nonzero size");
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    pixmap
        .encode_png()
        .expect("rasterized colour artwork can be encoded as PNG")
}

/// Path of the one-colour Chro mark served by [`Icons`].
const CHRO_MARK_PATH: &str = "brand/chro-mark.svg";

/// The Chro mark, tinted with the theme text colour so it reads on light and
/// dark surfaces alike.
pub fn chro_symbol(size: f32) -> AnyElement {
    svg()
        .path(CHRO_MARK_PATH)
        .size(px(size))
        .text_color(crate::palette::text())
        .flex_none()
        .into_any_element()
}

/// How an executor's brand mark is drawn.
#[derive(Clone, Copy)]
enum AgentMark {
    /// A one-colour mark tinted like the surrounding text.
    Tinted(ui_core::IconName),
    /// A mark drawn in its own brand colours.
    Colored(fn() -> Arc<Image>),
}

/// The bundled brand mark of every executor.
fn agent_mark(agent: BaseCodingAgent) -> AgentMark {
    match agent {
        BaseCodingAgent::ClaudeCode => AgentMark::Colored(claude_image),
        BaseCodingAgent::Codex => AgentMark::Tinted(ui_core::IconName::OpenAi),
        BaseCodingAgent::Pi => AgentMark::Tinted(ui_core::IconName::Pi),
        BaseCodingAgent::Gemini => AgentMark::Colored(gemini_image),
        BaseCodingAgent::Grok => AgentMark::Tinted(ui_core::IconName::Grok),
        BaseCodingAgent::Antigravity => AgentMark::Colored(antigravity_image),
        BaseCodingAgent::Hermes => AgentMark::Tinted(ui_core::IconName::Hermes),
    }
}

/// The executor's brand mark. Unknown or not-yet-run sessions intentionally
/// render no mark.
pub fn agent_logo(agent: Option<&str>, size: f32, color: Rgba) -> Option<AnyElement> {
    let agent = agent?.parse::<BaseCodingAgent>().ok()?;
    Some(match agent_mark(agent) {
        AgentMark::Tinted(name) => icon(name.asset_name(), size, color).into_any_element(),
        AgentMark::Colored(image) => img(image()).size(px(size)).flex_none().into_any_element(),
    })
}

/// The edge renders one-colour marks from their SVG at the physical device
/// scale; coloured marks keep their raster path.
pub fn agent_logo_at_device_scale(
    agent: Option<&str>,
    size: f32,
    color: Rgba,
) -> Option<AnyElement> {
    let parsed = agent?.parse::<BaseCodingAgent>().ok()?;
    match agent_mark(parsed) {
        AgentMark::Tinted(name) => Some(
            icon(name.asset_name(), size, color)
                .pixel_snap()
                .raster_at_device_scale()
                .into_any_element(),
        ),
        AgentMark::Colored(_) => agent_logo(agent, size, color),
    }
}

fn claude_image() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            let source = include_str!("../../../apps/desktop/assets/icons/claude.svg");
            let encoded = source
                .split_once("base64,")
                .and_then(|(_, suffix)| suffix.split_once('"').map(|(encoded, _)| encoded))
                .expect("the bundled Claude mark contains its original PNG");
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                decode_embedded_base64(encoded)
                    .expect("the bundled Claude mark has valid base64 data"),
            ))
        })
        .clone()
}

fn gemini_image() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                rasterize_color_svg(include_bytes!(
                    "../../../apps/desktop/assets/icons/gemini.svg"
                )),
            ))
        })
        .clone()
}

fn antigravity_image() -> Arc<Image> {
    static IMAGE: OnceLock<Arc<Image>> = OnceLock::new();
    IMAGE
        .get_or_init(|| {
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                rasterize_color_svg(include_bytes!(
                    "../../../apps/desktop/assets/icons/antigravity.svg"
                )),
            ))
        })
        .clone()
}

/// Decodes standard base64 embedded in a bundled asset. Line breaks and other
/// ASCII whitespace are ignored, so wrapped asset files decode as written.
pub fn decode_embedded_base64(encoded: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let compact: String = encoded.split_ascii_whitespace().collect();
    base64::engine::general_purpose::STANDARD
        .decode(compact)
        .ok()
}

#[cfg(test)]
mod tests {
    use gpui::{AssetSource, ImageFormat};

    use backend_protocol::BaseCodingAgent;

    use super::{
        agent_mark, claude_image, open_in_app_image, rasterize_color_svg, AgentMark, Icons,
        CHRO_MARK_PATH,
    };

    #[test]
    fn every_executor_shows_its_bundled_brand_mark() {
        for agent in BaseCodingAgent::ALL {
            match agent_mark(agent) {
                AgentMark::Tinted(name) => {
                    let path = format!("icons/{}.svg", name.asset_name());
                    let bytes = Icons.load(&path).unwrap().unwrap_or_else(|| {
                        panic!("{agent}: missing {path}");
                    });
                    usvg::Tree::from_data(&bytes, &usvg::Options::default())
                        .unwrap_or_else(|error| panic!("{agent}: {path}: {error}"));
                    assert_eq!(
                        ui_core::icon_spec(name).style,
                        ui_core::IconStyle::Brand,
                        "{agent}"
                    );
                }
                AgentMark::Colored(image) => {
                    let image = image();
                    assert_eq!(image.format, ImageFormat::Png, "{agent}");
                    let pixels = image::load_from_memory(&image.bytes).unwrap().into_rgba8();
                    // Soft-edged marks (Antigravity is drawn through blur
                    // filters) never reach full opacity. A brand colour is
                    // what tinting would lose: a one-hue mark like Claude's
                    // still has to keep it.
                    let chromatic =
                        pixels
                            .pixels()
                            .filter(|pixel| pixel.0[3] >= 0x80)
                            .any(|pixel| {
                                let [r, g, b, _] = pixel.0;
                                r.max(g).max(b) - r.min(g).min(b) > 0x20
                            });
                    assert!(chromatic, "{agent}: a mark in its brand colours");
                }
            }
        }
    }

    #[test]
    fn agent_logo_reads_the_wire_name_and_skips_unknown_agents() {
        let color = gpui::rgb(0x000000);
        assert!(super::agent_logo(Some("GROK"), 14.0, color).is_some());
        assert!(super::agent_logo(Some("ANTIGRAVITY"), 14.0, color).is_some());
        assert!(super::agent_logo(Some("SOMETHING_ELSE"), 14.0, color).is_none());
        assert!(super::agent_logo(None, 14.0, color).is_none());
    }

    #[test]
    fn embedded_base64_may_be_wrapped_across_lines() {
        assert_eq!(
            super::decode_embedded_base64("aGVs\nbG8g\r\nd29y\nbGQ=\n").as_deref(),
            Some(&b"hello world"[..])
        );
        assert_eq!(super::decode_embedded_base64("aGVs*bG8="), None);
    }

    #[test]
    fn claude_mark_embeds_the_pinned_original_png() {
        let image = claude_image();
        assert_eq!(image.bytes.len(), 5_759);
        assert_eq!(&image.bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(
            image.bytes.as_slice(),
            include_bytes!("../../../apps/ios/assets/brand/agent-claude.png"),
            "desktop and iPhone draw the same Claude mark"
        );
    }

    #[test]
    fn claude_mark_has_a_transparent_background() {
        let mark =
            image::load_from_memory_with_format(&claude_image().bytes, image::ImageFormat::Png)
                .expect("the Claude mark decodes")
                .into_rgba8();
        let (w, h) = mark.dimensions();
        for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            assert_eq!(
                mark.get_pixel(x, y)[3],
                0,
                "corner ({x}, {y}) is see-through"
            );
        }
        assert_eq!(
            mark.get_pixel(w / 2, h / 2)[3],
            255,
            "the mark itself is opaque"
        );
    }

    #[test]
    fn chro_mark_is_a_bundled_single_path_svg() {
        let bytes = Icons
            .load(CHRO_MARK_PATH)
            .unwrap()
            .expect("bundled Chro mark");
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default())
            .expect("the Chro mark is valid SVG");
        assert_eq!(
            tree.root().children().len(),
            1,
            "the mark is one filled path"
        );
    }

    #[test]
    fn no_other_asset_table_shadows_a_bundled_icon() {
        for name in super::BUNDLED_ICON_NAMES {
            let path = format!("icons/{name}.svg");
            assert_eq!(
                Icons.load(&path).unwrap().as_deref(),
                super::bundled_icon(&path),
                "{path} is served by another asset table"
            );
        }
    }

    #[test]
    fn every_typed_icon_has_a_bundled_asset() {
        let assets = Icons;
        for name in ui_core::IconName::ALL {
            let path = format!("icons/{}.svg", name.asset_name());
            assert!(assets.load(&path).unwrap().is_some(), "missing {path}");
        }
    }

    #[test]
    fn every_open_in_app_uses_its_pinned_original_artwork() {
        for id in crate::open_in::OpenInIconId::ALL {
            let image = open_in_app_image(id);
            assert_eq!(image.format, ImageFormat::Png, "{}", id.asset_name());
            assert_eq!(&image.bytes[..8], b"\x89PNG\r\n\x1a\n");
        }
    }

    #[test]
    fn svg_rasterization_preserves_red_blue_channel_order() {
        let png = rasterize_color_svg(include_bytes!(
            "../../../apps/desktop/assets/open-in-app-icons/zed.svg"
        ));
        let pixels = image::load_from_memory(&png).unwrap().into_rgba8();
        assert!(
            pixels
                .pixels()
                .any(|pixel| pixel.0 == [0x08, 0x4c, 0xcf, 0xff]),
            "The pinned blue must remain RGBA before GPUI converts it to BGRA"
        );
    }
}

#[cfg(test)]
mod disclosure_tests {
    use super::*;
    use crate::motion::{framer_spring_no_bounce_progress, tailwind_ease_out, Motion};

    #[test]
    fn icon_stroke_variants_preserve_the_geometry() {
        let source = Icons.load("icons/list-tree.svg").unwrap().unwrap();
        let variant = Icons
            .load("icons/stroke/1.50/list-tree.svg")
            .unwrap()
            .unwrap();
        assert_eq!(
            String::from_utf8(variant.into_owned()).unwrap(),
            std::str::from_utf8(&source)
                .unwrap()
                .replace("stroke-width=\"2\"", "stroke-width=\"1.50\"")
        );
        assert!(Icons
            .load("icons/stroke/NaN/list-tree.svg")
            .unwrap()
            .is_none());
    }

    #[test]
    fn chevron_uses_the_requested_motion() {
        let tree = Motion::new(150, tailwind_ease_out);
        let thinking = Motion::new(80, framer_spring_no_bounce_progress);
        assert_eq!(disclosure_turn(0.0, true, None, tree), (1.0, false));
        assert_eq!(disclosure_turn(1.0, false, None, tree), (0.0, false));
        let (turn, animating) = disclosure_turn(0.0, true, Some(Duration::from_millis(75)), tree);
        assert!(animating && (turn - tailwind_ease_out(0.5)).abs() < 0.0001);
        assert_eq!(
            disclosure_turn(0.0, true, Some(Duration::from_millis(80)), thinking),
            (1.0, false)
        );
    }

    #[test]
    fn reversing_chevron_starts_at_the_sampled_angle() {
        let motion = Motion::new(150, tailwind_ease_out);
        let halfway = disclosure_turn(0.0, true, Some(Duration::from_millis(50)), motion).0;
        assert_eq!(
            disclosure_turn(halfway, false, Some(Duration::ZERO), motion).0,
            halfway
        );
    }
}

#[cfg(test)]
mod edge_css_stroke_tests {
    use super::*;
    #[test]
    fn edge_svg_root_strokes_keep_the_measured_css_widths() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../testdata/20261124-edge-pixel-parity/reference-settings-svg.json"
        ))
        .unwrap();
        for (index, name) in [(0, "gear"), (2, "chevronright"), (4, "check")] {
            let width: f32 = reference["cases"][index]["styles"]["stroke-width"]
                .as_str()
                .unwrap()
                .strip_suffix("px")
                .unwrap()
                .parse()
                .unwrap();
            let source = Icons
                .load(&format!("icons/stroke/{width:.2}/edge/{name}.svg"))
                .unwrap()
                .unwrap();
            let text = std::str::from_utf8(&source).unwrap();
            assert!(text.contains(&format!("stroke-width=\"{width:.2}\"")));
            let original = crate::edge::glyphs::asset(&format!("icons/edge/{name}.svg")).unwrap();
            assert_eq!(
                text.replace(
                    &format!("stroke-width=\"{width:.2}\""),
                    "stroke-width=\"1.6\""
                ),
                std::str::from_utf8(original).unwrap()
            );
        }
    }
}

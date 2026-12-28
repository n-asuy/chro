//! GPUI adapters for the framework-independent tokens in `ui-core`.

use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};

use gpui::{
    point, px, App, BoxShadow, Font, FontFallbacks, FontFeatures, FontWeight, Outline, Rgba,
    StyleRefinement, Styled as _,
};
use ui_core::{Color, SemanticColors, TYPOGRAPHY};

static DARK: AtomicBool = AtomicBool::new(false);
/// Last ring color installed as the clickable focus style; `u32::MAX` is
/// outside the packed RGB range, so the first sync always installs one.
static FOCUS_RING: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn set_dark(dark: bool) -> bool {
    DARK.swap(dark, Ordering::Relaxed) != dark
}

fn pack_color(color: Color) -> u32 {
    let channel = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u32;
    channel(color.red) << 16 | channel(color.green) << 8 | channel(color.blue)
}

/// Keep the third-party controls on the same appearance and bundled typeface
/// as the workspace shell. `set_appearance` rebuilds its global theme, so the
/// font override must be re-applied after every appearance transition.
pub fn apply_appearance(dark: bool, cx: &mut App) -> bool {
    let changed = set_dark(dark);
    if changed {
        fluid_ui::theme::set_appearance(
            if dark {
                fluid_ui::Appearance::Dark
            } else {
                fluid_ui::Appearance::Light
            },
            cx,
        );
        install_fluid_font(cx);
        // Theme flips snap: blending every control between palettes would
        // leave them mid-crossfade while static surfaces change at once.
        cx.settle_state_transitions();
    }
    changed
}

/// Keeps the keyboard focus ring of every clickable control on the current
/// primary. Cheap enough to call every frame: it only reinstalls the style when
/// the theme changed the ring color.
pub fn sync_focus_ring(cx: &mut App) {
    let ring = focus_ring();
    let packed = pack_color(Color {
        red: ring.r,
        green: ring.g,
        blue: ring.b,
        alpha: ring.a,
    });
    if FOCUS_RING.swap(packed, Ordering::Relaxed) == packed {
        return;
    }
    cx.set_clickable_focus_style(Some(focus_ring_style(StyleRefinement::default())));
    cx.set_global(terminal_view::InputFocusStyle(focus_ring_style));
}

/// A 2 pt focus stroke entirely inside the border box, without layout changes.
/// GPUI paints outlines after children and expands their bounds by offset +
/// width. Cancelling that expansion keeps all four sides inside ancestor clips
/// and out of neighboring controls, even with no gap between them.
pub fn focus_ring_style(style: StyleRefinement) -> StyleRefinement {
    style.outline(Outline {
        color: focus_ring().into(),
        width: px(ui_core::GEOMETRY.focus_ring_width),
        offset: px(ui_core::GEOMETRY.focus_ring_offset),
    })
}

/// The scrollbar thumb: the `--color-scrollbar` token at 40%, or 60% while
/// the pointer is over the track or dragging it.
pub fn scrollbar_thumb(active: bool) -> Rgba {
    let token = if is_dark() { 0x4a4d55 } else { 0xb3b8c0 };
    alpha(token, if active { 0.6 } else { 0.4 })
}

/// Translucent primary drawn around a control focused from the keyboard.
pub fn focus_ring() -> Rgba {
    primary_alpha(ui_core::FOCUS_RING_ALPHA)
}

pub fn install_fluid_font(cx: &mut App) {
    let mut theme = fluid_ui::Theme::of(cx).clone();
    theme.font_family = FONT.into();
    cx.set_global(theme);
}

thread_local! {
    static EDGE_SCOPE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Scoped to rendering one edge window. The edge floats over other apps, so it
/// is always dark whatever the app theme (see `is_dark`), and its font
/// fallback stack differs (see `ui_font`).
pub struct EdgeScope(bool);
impl EdgeScope {
    pub fn enter() -> Self {
        Self(EDGE_SCOPE.with(|active| active.replace(true)))
    }
}
impl Drop for EdgeScope {
    fn drop(&mut self) {
        EDGE_SCOPE.with(|active| active.set(self.0));
    }
}

/// Lazy RenderOnce components and hover refinements are evaluated after the
/// shell builds its element tree. Keep the edge scope active through all
/// three element phases.
pub fn edge_element(child: impl gpui::IntoElement) -> gpui::AnyElement {
    use gpui::IntoElement as _;
    EdgeScopeElement {
        child: child.into_any_element(),
    }
    .into_any_element()
}

struct EdgeScopeElement {
    child: gpui::AnyElement,
}
impl gpui::Element for EdgeScopeElement {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<gpui::ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let _scope = EdgeScope::enter();
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let _scope = EdgeScope::enter();
        self.child.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut App,
    ) {
        let _scope = EdgeScope::enter();
        self.child.paint(window, cx);
    }
}

pub fn is_dark() -> bool {
    EDGE_SCOPE.with(std::cell::Cell::get) || DARK.load(Ordering::Relaxed)
}

fn colors() -> &'static SemanticColors {
    if is_dark() {
        &SemanticColors::DARK
    } else {
        &SemanticColors::LIGHT
    }
}

const fn rgba(color: Color) -> Rgba {
    Rgba {
        r: color.red,
        g: color.green,
        b: color.blue,
        a: color.alpha,
    }
}

/// Opaque token from a hex literal.
pub const fn hex(v: u32) -> Rgba {
    Rgba {
        r: ((v >> 16) & 0xFF) as f32 / 255.0,
        g: ((v >> 8) & 0xFF) as f32 / 255.0,
        b: (v & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

/// Translucent token (hover/selection overlays).
pub fn alpha(v: u32, a: f32) -> Rgba {
    let mut c = hex(v);
    c.a = a;
    c
}

pub fn primary_alpha(alpha: f32) -> Rgba {
    let mut color = blue();
    color.a = alpha;
    color
}

pub fn backdrop() -> Rgba {
    alpha(0x000000, 0.20)
}

/// Match the shared dialog overlay used by the desktop origin.
pub fn command_palette_backdrop() -> Rgba {
    alpha(0x000000, 0.20)
}

// ── Surfaces ────────────────────────────────────────────────────────────────
/// Window canvas behind the docks.
pub fn canvas() -> Rgba {
    rgba(colors().background_tertiary)
}
/// Workspace shell and dock surface (`bg-muted` in the desktop origin).
pub fn workspace_bg() -> Rgba {
    rgba(colors().muted)
}
pub fn card_bg() -> Rgba {
    rgba(colors().card)
}
/// Center card + branch-pill + composer hairline border.
pub fn card_border() -> Rgba {
    rgba(colors().border)
}
pub fn card_border_alpha(alpha: f32) -> Rgba {
    let mut color = card_border();
    color.a *= alpha;
    color
}
/// User-message bubble / muted fill (same value as the canvas).
pub fn bubble_bg() -> Rgba {
    rgba(colors().background_tertiary)
}

/// Opaque hover fill for the small icon buttons that sit inside a list row,
/// where the translucent overlay would stack with the row's own hover fill.
pub fn row_action_hover() -> Rgba {
    rgba(colors().background)
}
/// Unfilled track of a form control (switch, slider): the `input` token, which
/// carries the same value as the hairline border.
pub fn input() -> Rgba {
    rgba(colors().border)
}
/// Knob that rides on a filled control track, drawn on the window background
/// so it stays readable against both the primary fill and the empty track.
pub fn control_knob() -> Rgba {
    rgba(colors().background)
}
/// Universal hover overlay (translucent dark).
pub fn hover() -> Rgba {
    rgba(colors().hover_overlay)
}
pub fn pressed() -> Rgba {
    rgba(colors().pressed_overlay)
}

// ── Text ────────────────────────────────────────────────────────────────────
/// Primary text.
pub fn text() -> Rgba {
    rgba(colors().foreground)
}
/// File-tree row text (a touch lighter than primary).
pub fn tree_text() -> Rgba {
    rgba(colors().foreground_secondary)
}
/// Secondary / timestamps / "main" labels.
pub fn muted() -> Rgba {
    rgba(colors().muted_foreground)
}
/// The not-yet-started-session controls use Tailwind's `bg-muted/60`.
pub fn composer_tray_bg() -> Rgba {
    rgba(colors().muted.with_alpha(0.6))
}
/// Header / control icons.
pub fn icon_fg() -> Rgba {
    rgba(colors().muted_foreground)
}
/// Tree + section chevrons.
pub fn chevron() -> Rgba {
    rgba(colors().placeholder)
}
/// Quiet list text: sub-lines, timestamps, empty states.
pub fn quiet_text() -> Rgba {
    rgba(colors().placeholder)
}
/// Section headings over list rows (sidebar bands).
pub fn caption_text() -> Rgba {
    rgba(colors().caption)
}
/// Branch-pill arrow / "main" / diff chevron gray.
pub fn diff_gray() -> Rgba {
    rgba(colors().muted_foreground)
}

// ── Accents ─────────────────────────────────────────────────────────────────
/// Active-tab underline + loading spinner.
pub fn blue() -> Rgba {
    rgba(colors().primary)
}
/// Unread-completion bullet on a session row. Pinned to one azure in both
/// themes and deliberately independent of the theme primary, so the "there
/// is something new here" rail reads identically everywhere.
pub fn unread_marker() -> Rgba {
    hex(0x307BD0)
}
/// Unread-failure glyph on a session row (amber, both themes).
pub fn failed_marker() -> Rgba {
    hex(0xF59E0B)
}
/// Mark of a session whose pull request is open.
pub fn pr_open() -> Rgba {
    rgba(colors().success)
}
/// Mark of a session whose work merged (the conventional merged purple).
pub fn pr_merged() -> Rgba {
    if is_dark() {
        hex(0xA880F0)
    } else {
        hex(0x8250DF)
    }
}
/// Mark and text of a session continued from another one.
pub fn continuation() -> Rgba {
    if is_dark() {
        hex(0xA78BFA)
    } else {
        hex(0x7C3AED)
    }
}
/// Line from a delegating session to the sessions nested under it.
pub fn delegation_line() -> Rgba {
    rgba(colors().border_strong)
}
/// The same line while its delegating session is the selected one.
pub fn delegation_line_selected() -> Rgba {
    rgba(colors().caption)
}
/// Readable text/icon color for controls filled with the active primary.
pub fn primary_foreground() -> Rgba {
    rgba(colors().primary_foreground)
}
/// Send button circle fill.
pub fn send_bg() -> Rgba {
    if is_dark() {
        rgba(colors().secondary)
    } else {
        hex(0xE9F0F8)
    }
}
/// Send button square mark.
pub fn send_mark() -> Rgba {
    rgba(colors().primary)
}
/// Diff additions (+N).
pub fn added() -> Rgba {
    rgba(colors().success)
}
pub fn success_alpha(alpha: f32) -> Rgba {
    rgba(colors().success.with_alpha(alpha))
}
/// Diff deletions (-N).
pub fn deleted() -> Rgba {
    rgba(colors().destructive)
}
pub fn error_bg() -> Rgba {
    rgba(colors().destructive.with_alpha(0.1))
}
pub fn error_alpha(alpha: f32) -> Rgba {
    rgba(colors().destructive.with_alpha(alpha))
}
pub fn error_text() -> Rgba {
    rgba(colors().destructive)
}
pub fn emerald() -> Rgba {
    gpui::rgb(0x10b981)
}
pub fn amber() -> Rgba {
    gpui::rgb(0xf59e0b)
}

pub fn warning() -> Rgba {
    rgba(colors().warning)
}

/// Outline of a radio button or checkbox: one step stronger than the hairline.
pub fn border_strong() -> Rgba {
    rgba(colors().border_strong)
}
/// One step below the card: notices and segmented-control tracks.
pub fn surface_secondary() -> Rgba {
    rgba(colors().background_secondary)
}

/// Shadow of a small raised control on a card (an outlined button, a
/// selected segment): crisp drop shadows in light, a 1px top-edge highlight
/// over a short drop in dark.
pub fn raised_shadows() -> Vec<BoxShadow> {
    raised_shadows_of(colors(), is_dark())
}
/// Shadow of a popover or dialog above the window.
pub fn popover_shadows() -> Vec<BoxShadow> {
    popover_shadows_of(colors(), is_dark())
}
fn drop_shadow(colors: &SemanticColors, alpha: f32, y: f32, blur: f32) -> BoxShadow {
    BoxShadow {
        color: rgba(colors.shadow.with_alpha(alpha)).into(),
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    }
}
fn top_edge_highlight() -> BoxShadow {
    BoxShadow {
        color: rgba(Color::rgba(255, 255, 255, 0.06)).into(),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(0.0),
        spread_radius: px(0.0),
        inset: true,
    }
}
fn raised_shadows_of(colors: &SemanticColors, dark: bool) -> Vec<BoxShadow> {
    if dark {
        vec![drop_shadow(colors, 0.40, 1.0, 2.0), top_edge_highlight()]
    } else {
        vec![
            drop_shadow(colors, 0.05, 1.0, 4.0),
            drop_shadow(colors, 0.10, 1.0, 2.0),
        ]
    }
}
fn popover_shadows_of(colors: &SemanticColors, dark: bool) -> Vec<BoxShadow> {
    // GPUI paints shadows in vector order, so the widest one goes first.
    if dark {
        vec![
            drop_shadow(colors, 0.45, 12.0, 32.0),
            drop_shadow(colors, 0.40, 1.0, 2.0),
            top_edge_highlight(),
        ]
    } else {
        vec![
            drop_shadow(colors, 0.10, 12.0, 32.0),
            drop_shadow(colors, 0.07, 3.0, 8.0),
            drop_shadow(colors, 0.10, 1.0, 2.0),
        ]
    }
}

// ── Floating surfaces ───────────────────────────────────────────────────────
// Panels that float above other windows (the edge). In light the panel sinks
// one step below white and the controls on it are white, so what can be
// pressed comes forward. In dark the panel is the card surface and its
// controls sit one step up. The outline is a 1px border with a short, crisp
// shadow in the theme's shadow color; dark adds a 1px top-edge highlight.
fn floating_surface_of(colors: &SemanticColors, dark: bool) -> Color {
    if dark {
        colors.card
    } else {
        colors.background_secondary
    }
}
fn floating_control_of(colors: &SemanticColors, dark: bool) -> Color {
    if dark {
        colors.muted
    } else {
        colors.card
    }
}
/// A hovered button on a floating surface. The universal hover overlay is
/// too faint to read on the panel, so hover takes the pressed overlay.
fn floating_hover_of(colors: &SemanticColors) -> Color {
    colors.pressed_overlay
}
/// A selected row inside a control group (menu rows, segments, key caps).
fn floating_selected_of(colors: &SemanticColors, dark: bool) -> Color {
    if dark {
        colors.border_strong
    } else {
        colors.accent
    }
}
fn floating_shadows_of(colors: &SemanticColors, dark: bool, panel: bool) -> Vec<BoxShadow> {
    let drop = |alpha: f32, y: f32, blur: f32| BoxShadow {
        color: rgba(colors.shadow.with_alpha(alpha)).into(),
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    };
    // GPUI paints shadows in vector order, so the widest one goes first.
    let mut layers = Vec::new();
    if panel {
        layers.push(drop(if dark { 0.35 } else { 0.12 }, 12.0, 28.0));
    }
    let (near, far) = if dark { (0.40, 0.30) } else { (0.10, 0.07) };
    layers.push(drop(far, 3.0, 8.0));
    layers.push(drop(near, 1.0, 2.0));
    layers.push(BoxShadow {
        color: rgba(colors.border_strong).into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(1.0),
        inset: false,
    });
    if dark {
        layers.push(BoxShadow {
            color: rgba(Color::rgba(255, 255, 255, 0.06)).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        });
    }
    layers
}
pub fn floating_surface() -> Rgba {
    rgba(floating_surface_of(colors(), is_dark()))
}
pub fn floating_control() -> Rgba {
    rgba(floating_control_of(colors(), is_dark()))
}
pub fn floating_hover() -> Rgba {
    rgba(floating_hover_of(colors()))
}
pub fn floating_selected() -> Rgba {
    rgba(floating_selected_of(colors(), is_dark()))
}
/// Outline and drop shadow of a floating surface; `panel` adds the deep
/// shadow of a large panel under the outline.
pub fn floating_shadows(panel: bool) -> Vec<BoxShadow> {
    floating_shadows_of(colors(), is_dark(), panel)
}

// ── Shell command syntax ────────────────────────────────────────────────────
// The transcript paints an executed command the way a terminal would: the
// program name, its numeric literals and the remaining words each get their
// own hue so a long invocation stays scannable. These three have no semantic
// equivalent elsewhere in the shell, so they are their own group.
/// Program name (the first word of a command, and of each pipeline stage).
pub fn shell_program() -> Rgba {
    if is_dark() {
        hex(0xE8845C)
    } else {
        hex(0xBE4F20)
    }
}
/// Numeric literal inside a command.
pub fn shell_number() -> Rgba {
    if is_dark() {
        hex(0xE0748D)
    } else {
        hex(0x951D37)
    }
}
/// Every other word: subcommands, flags, paths.
pub fn shell_argument() -> Rgba {
    if is_dark() {
        hex(0x7FA6DE)
    } else {
        hex(0x21518F)
    }
}

pub const FONT: &str = TYPOGRAPHY.primary_family;

/// Monospace family for terminal output and code: Lilex, which every client
/// bundles (`editor_view::native::bundled_text_fonts` on the desktop, the web
/// bundle's `fonts/`), so code is drawn the same way on every platform and
/// never depends on a system font. An unknown name would fall back to the
/// proportional UI font without any error.
pub const MONO_FONT: &str = TYPOGRAPHY.mono_family;

/// The bundled font after Inter in every fallback chain: it draws the UI's
/// symbols that Inter lacks (arrows such as the branch chip's →, the return
/// keycap ↵, key symbols, ballot boxes), so no platform picks its own.
pub const SYMBOL_FONT: &str = TYPOGRAPHY.symbol_family;

/// The complete UI font contract from chro-orig.
///
/// A family-only style loses the reference OpenType features and the explicit
/// CJK fallback chain. Keep them on the inherited shell font so all native
/// surfaces shape text with the same metrics as the web application.
pub fn ui_font() -> Font {
    let mut font = gpui::font(FONT);
    font.features = FontFeatures(Arc::new(
        TYPOGRAPHY
            .feature_settings
            .iter()
            .map(|feature| ((*feature).to_owned(), 1))
            .collect(),
    ));
    let fallbacks = if EDGE_SCOPE.with(|active| active.get()) {
        // The edge host inherits Tailwind's font-sans stack. InterVariable is
        // the CSS alias of the bundled Inter; the remaining CSS families are
        // resolved by the platform text system, including system-ui.
        // The bundled symbol and Japanese fonts follow Inter, as in the
        // shell's chain.
        &[
            "Inter",
            SYMBOL_FONT,
            TYPOGRAPHY.japanese_family,
            "system-ui",
            "sans-serif",
        ][..]
    } else {
        TYPOGRAPHY.fallback_families
    };
    font.fallbacks = Some(FontFallbacks::from_fonts(
        fallbacks
            .iter()
            .map(|family| (*family).to_owned())
            .collect(),
    ));
    font
}

/// The monospace font for text laid out outside an element's text style,
/// with the UI's fallback chain, so its symbols come from the bundled
/// symbol font as everywhere else.
pub fn mono_font() -> Font {
    Font {
        fallbacks: ui_font().fallbacks,
        ..gpui::font(MONO_FONT)
    }
}

/// Inter face, features and 500-weight portion of `.font-workspace`.
/// Inherited character tracking belongs to the element's text style.
pub fn workspace_font() -> Font {
    let mut font = ui_font();
    font.weight = FontWeight::MEDIUM;
    font
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_font_carries_reference_features_fallbacks_and_workspace_weight() {
        let font = ui_font();
        assert_eq!(font.family.as_ref(), "Inter");
        assert_eq!(font.features.is_calt_enabled(), Some(true));
        assert!(font.fallbacks.as_ref().is_some_and(|fallbacks| fallbacks
            .fallback_list()
            .iter()
            .any(|f| f == "Hiragino Sans")));
        assert_eq!(workspace_font().weight, FontWeight::MEDIUM);
    }
}

#[cfg(test)]
mod edge_font_stack_tests {
    #[test]
    fn edge_inherits_the_original_font_sans_stack_and_restores_its_caller() {
        let original = super::ui_font().fallbacks.unwrap();
        {
            let _scope = super::EdgeScope::enter();
            assert_eq!(
                super::ui_font().fallbacks.unwrap().fallback_list(),
                [
                    "Inter",
                    "DejaVu Sans",
                    "Noto Sans JP",
                    "system-ui",
                    "sans-serif"
                ]
            );
        }
        assert_eq!(super::ui_font().fallbacks.unwrap(), original);
    }

    #[test]
    fn edge_is_dark_whatever_the_app_theme_and_restores_its_caller() {
        let app_dark = super::DARK.load(std::sync::atomic::Ordering::Relaxed);
        let app_surface = super::floating_surface();
        {
            let _scope = super::EdgeScope::enter();
            assert!(super::is_dark());
            assert_eq!(
                super::text(),
                super::rgba(super::SemanticColors::DARK.foreground)
            );
            assert_eq!(
                super::floating_surface(),
                super::rgba(super::SemanticColors::DARK.card)
            );
        }
        assert_eq!(super::is_dark(), app_dark);
        assert_eq!(super::floating_surface(), app_surface);
    }
}

#[cfg(test)]
mod focus_ring_tests {
    use std::path::{Path, PathBuf};

    /// Surfaces that edit text keep the ring on any focus, as a browser shows
    /// `:focus-visible` on a clicked text field. Everything else is a control.
    const TEXT_ENTRY_SURFACES: [&str; 2] = ["input_chrome.rs", "shell/file/cbase_render.rs"];

    fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    /// A pointer press focuses a tracked control so the keyboard can carry on
    /// from it, but the ring must only follow keyboard focus. A `focus` style
    /// paints on every focus and leaves a ring behind each click.
    #[test]
    fn controls_paint_the_focus_ring_only_for_keyboard_focus() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_sources(&src, &mut files);
        let mut offenders = Vec::new();
        for file in files {
            let relative = file
                .strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if TEXT_ENTRY_SURFACES.contains(&relative.as_str()) {
                continue;
            }
            let text = std::fs::read_to_string(&file).unwrap();
            for (index, _) in text.match_indices(".focus(") {
                let argument = text[index + ".focus(".len()..].trim_start();
                if argument.starts_with('|') || argument.starts_with("p::focus_ring_style") {
                    let line = text[..index].lines().count();
                    offenders.push(format!("{relative}:{line}"));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "use focus_visible for control focus styles: {offenders:?}"
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod typography_guard_tests {
    use std::path::{Path, PathBuf};
    use ui_core::TYPOGRAPHY;

    /// The families text may name: the shared typography. A family a
    /// platform does not publish ("SF Mono", "Menlo", "Georgia") draws
    /// differently on every platform, or falls back to the proportional UI
    /// font without an error.
    fn shared_families() -> Vec<&'static str> {
        let mut families = vec![
            TYPOGRAPHY.primary_family,
            TYPOGRAPHY.symbol_family,
            TYPOGRAPHY.mono_family,
            TYPOGRAPHY.japanese_family,
        ];
        families.extend(TYPOGRAPHY.fallback_families);
        families
    }

    /// Where Rust code names a font family: the string literals right
    /// after one of these, up to the end of the call or list.
    const FONT_POSITIONS: [&str; 6] = [
        "font_family(",
        "font_family:",
        "gpui::font(",
        "font_fallbacks:",
        "FontFallbacks::from_fonts(",
        "Font::new(",
    ];

    /// The string literals `source` names in font positions: one literal for
    /// a family, every literal of a list or call.
    fn named_families(source: &str) -> Vec<String> {
        let mut named = Vec::new();
        for position in FONT_POSITIONS {
            let mut rest = source;
            while let Some(index) = rest.find(position) {
                rest = &rest[index + position.len()..];
                let value = rest.trim_start();
                let end = match value.chars().next() {
                    Some('"') => value[1..].find('"').map(|end| end + 2),
                    Some('[') | Some('v') => value.find(']').map(|end| end + 1),
                    _ if position.ends_with('(') => value.find(')'),
                    _ => None,
                };
                let Some(end) = end else { continue };
                let mut quoted = value[..end].split('"').skip(1).step_by(2);
                named.extend(quoted.by_ref().map(str::to_owned));
            }
        }
        named
    }

    fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                rust_files(&path, files);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path);
            }
        }
    }

    #[test]
    fn text_names_only_the_shared_typography() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(root.join("crates")).unwrap() {
            let source = entry.unwrap().path().join("src");
            if source.is_dir() {
                rust_files(&source, &mut files);
            }
        }
        rust_files(&root.join("apps/desktop/src"), &mut files);
        rust_files(&root.join("apps/web/src"), &mut files);
        assert!(files.len() > 100, "the scan reached the sources");
        let shared = shared_families();
        let offenders: Vec<_> = files
            .iter()
            .flat_map(|path| {
                let source = std::fs::read_to_string(path).unwrap();
                // This guard's own fixtures name other families on purpose.
                let source = match source.find("mod typography_guard_tests") {
                    Some(guard) if path.ends_with("shell/src/palette.rs") => &source[..guard],
                    _ => &source,
                };
                named_families(source)
                    .into_iter()
                    .filter(|family| !shared.contains(&family.as_str()))
                    .map(|family| format!("{} names {family:?}", path.display()))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(offenders.is_empty(), "{offenders:#?}");
    }

    #[test]
    fn the_scan_finds_a_family_in_every_font_position() {
        let source = r#"
            div().font_family("Menlo");
            Theme { font_family: "Georgia".into(), mono_font_family: "SF Mono".into(),
                font_fallbacks: vec!["Helvetica".into(), "Arial".into()] };
            let font = gpui::font("Courier");
            FontFallbacks::from_fonts(vec!["Times".into()]);
            div().font_family(MONO_FONT);
        "#;
        let mut named = named_families(source);
        named.sort();
        assert_eq!(
            named,
            [
                "Arial",
                "Courier",
                "Georgia",
                "Helvetica",
                "Menlo",
                "SF Mono",
                "Times"
            ]
        );
    }

    /// The Markdown editor cannot read `TYPOGRAPHY` (its crate does not
    /// depend on ui-core), so its theme is held to it here.
    #[test]
    fn the_markdown_editor_uses_the_shared_typography() {
        for dark in [false, true] {
            let theme = editor_view::native::editor_theme(dark);
            assert_eq!(theme.font_family, TYPOGRAPHY.primary_family);
            assert_eq!(theme.mono_font_family, TYPOGRAPHY.mono_family);
            assert_eq!(theme.font_fallbacks, TYPOGRAPHY.fallback_families[1..]);
        }
    }

    #[test]
    fn code_and_terminal_text_use_the_bundled_monospace_family() {
        assert_eq!(super::MONO_FONT, "Lilex");
        assert_eq!(terminal_view::terminal_element::TERMINAL_FONT, "Lilex");
    }
}

#[cfg(test)]
mod floating_surface_tests {
    use super::*;

    fn luminance(color: Color) -> f32 {
        0.2126 * color.red + 0.7152 * color.green + 0.0722 * color.blue
    }

    #[test]
    fn light_panel_sinks_below_its_white_controls() {
        let light = &SemanticColors::LIGHT;
        assert_eq!(
            floating_surface_of(light, false),
            light.background_secondary
        );
        assert_eq!(floating_control_of(light, false), light.card);
        assert!(
            luminance(floating_control_of(light, false))
                > luminance(floating_surface_of(light, false))
        );
        assert!(
            luminance(floating_selected_of(light, false))
                < luminance(floating_control_of(light, false))
        );
    }

    #[test]
    fn dark_controls_sit_one_step_above_the_panel() {
        let dark = &SemanticColors::DARK;
        assert_eq!(floating_surface_of(dark, true), dark.card);
        assert!(
            luminance(floating_control_of(dark, true)) > luminance(floating_surface_of(dark, true))
        );
        assert!(
            luminance(floating_selected_of(dark, true))
                > luminance(floating_control_of(dark, true))
        );
    }

    fn over(top: Color, base: Color) -> Color {
        let mix = |t: f32, b: f32| t * top.alpha + b * (1.0 - top.alpha);
        Color {
            red: mix(top.red, base.red),
            green: mix(top.green, base.green),
            blue: mix(top.blue, base.blue),
            alpha: 1.0,
        }
    }

    /// A hovered toolbar button must read as a change of state on the panel.
    #[test]
    fn hover_stands_out_from_the_panel_in_both_themes() {
        for (colors, dark) in [
            (&SemanticColors::LIGHT, false),
            (&SemanticColors::DARK, true),
        ] {
            let surface = floating_surface_of(colors, dark);
            let hovered = over(floating_hover_of(colors), surface);
            assert!(
                (luminance(hovered) - luminance(surface)).abs() >= 0.06,
                "dark={dark}"
            );
        }
    }

    #[test]
    fn outline_is_a_one_pixel_border_over_short_shadows_in_the_shadow_color() {
        for (colors, dark) in [
            (&SemanticColors::LIGHT, false),
            (&SemanticColors::DARK, true),
        ] {
            let layers = floating_shadows_of(colors, dark, false);
            let border: Vec<_> = layers
                .iter()
                .filter(|l| l.spread_radius > px(0.0))
                .collect();
            assert_eq!(border.len(), 1);
            assert_eq!(border[0].spread_radius, px(1.0));
            assert_eq!(border[0].color, rgba(colors.border_strong).into());
            for layer in layers
                .iter()
                .filter(|l| !l.inset && l.spread_radius == px(0.0))
            {
                assert!(layer.blur_radius <= px(8.0));
                let shadow: gpui::Hsla = rgba(colors.shadow).into();
                assert_eq!(
                    (layer.color.h, layer.color.s, layer.color.l),
                    (shadow.h, shadow.s, shadow.l)
                );
            }
            assert_eq!(layers.iter().any(|l| l.inset), dark);
        }
    }

    #[test]
    fn a_panel_adds_one_deep_shadow_painted_first() {
        let card = floating_shadows_of(&SemanticColors::LIGHT, false, false);
        let panel = floating_shadows_of(&SemanticColors::LIGHT, false, true);
        assert_eq!(panel.len(), card.len() + 1);
        assert_eq!(panel[0].blur_radius, px(28.0));
        let shape = |layers: &[BoxShadow]| -> Vec<_> {
            layers
                .iter()
                .map(|l| (l.offset, l.blur_radius, l.spread_radius, l.inset))
                .collect()
        };
        assert_eq!(shape(&panel[1..]), shape(&card));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod symbol_coverage_tests {
    use std::path::Path;

    /// Every character the UI draws (its Japanese strings included) is in a
    /// font the app bundles, so no platform takes it from a system font of
    /// its own (the branch chip's → and the return keycap ↵ differed between
    /// platforms, and macOS drew Japanese in Hiragino). Only emoji come from
    /// the platform's color font.
    #[test]
    fn every_symbol_the_ui_draws_is_in_a_bundled_font() {
        let fonts = editor_view::native::bundled_text_fonts();
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut drawn = std::collections::BTreeMap::<char, String>::new();
        for source in [
            manifest.join("src"),
            manifest.join("../ui-core/src"),
            manifest.join("../../apps/desktop/src"),
        ] {
            visit(&source, &mut |path, text| {
                // Test modules hold sample data, not text the UI draws.
                let shipped = text
                    .find("#[cfg(test)]\nmod ")
                    .map_or(text, |tests| &text[..tests]);
                for line in shipped.lines() {
                    if line.trim_start().starts_with("//") {
                        continue;
                    }
                    for symbol in line.chars().filter(|c| needs_bundled_font(*c)) {
                        drawn
                            .entry(symbol)
                            .or_insert_with(|| path.display().to_string());
                    }
                }
            });
        }
        // The scan sees what the UI draws, and Inter alone does not cover it.
        for symbol in ['→', '↵', '⌘', '☐', 'é', 'あ', '語', '、'] {
            assert!(drawn.contains_key(&symbol), "{symbol} not found in the UI");
        }
        assert!(!cmap_covers(&fonts[0], '→'), "Inter has no →");
        let missing: Vec<_> = drawn
            .iter()
            .filter(|(symbol, _)| !fonts.iter().any(|font| cmap_covers(font, **symbol)))
            .collect();
        assert!(
            missing.is_empty(),
            "symbols no bundled font covers: {missing:?}"
        );
    }

    /// Every visible non-ASCII character; emoji and invisible format
    /// characters (joiners, variation selectors, the byte order mark) are
    /// not drawn from text fonts.
    fn needs_bundled_font(c: char) -> bool {
        !(c.is_ascii()
            || matches!(c as u32, 0x200B..=0x200F | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF)
            || c as u32 >= 0x1F000)
    }

    fn visit(dir: &Path, read: &mut dyn FnMut(&Path, &str)) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, read);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "rs" || ext == "json")
            {
                read(&path, &std::fs::read_to_string(&path).unwrap());
            }
        }
    }

    /// Whether the font's `cmap` maps `c` (formats 4 and 12, which every
    /// bundled font carries).
    fn cmap_covers(font: &[u8], c: char) -> bool {
        let u16_at = |at: usize| u16::from_be_bytes([font[at], font[at + 1]]) as u32;
        let u32_at = |at: usize| u32::from_be_bytes(font[at..at + 4].try_into().unwrap());
        let tables = u16_at(4) as usize;
        let Some(cmap) = (0..tables)
            .map(|index| 12 + 16 * index)
            .find(|record| &font[*record..*record + 4] == b"cmap")
            .map(|record| u32_at(record + 8) as usize)
        else {
            return false;
        };
        let code = c as u32;
        (0..u16_at(cmap + 2) as usize).any(|index| {
            let subtable = cmap + u32_at(cmap + 4 + 8 * index + 4) as usize;
            match u16_at(subtable) {
                4 => {
                    let segments = u16_at(subtable + 6) as usize / 2;
                    let ends = subtable + 14;
                    let starts = ends + 2 * segments + 2;
                    let deltas = starts + 2 * segments;
                    let offsets = deltas + 2 * segments;
                    (0..segments).any(|segment| {
                        let (start, end) =
                            (u16_at(starts + 2 * segment), u16_at(ends + 2 * segment));
                        if !(start..=end).contains(&code) || code == 0xFFFF {
                            return false;
                        }
                        let offset = offsets + 2 * segment;
                        let glyph = match u16_at(offset) as usize {
                            0 => code + u16_at(deltas + 2 * segment),
                            range => {
                                let at = offset + range + 2 * (code - start) as usize;
                                match u16_at(at) {
                                    0 => 0,
                                    glyph => glyph + u16_at(deltas + 2 * segment),
                                }
                            }
                        };
                        glyph & 0xFFFF != 0
                    })
                }
                12 => (0..u32_at(subtable + 12) as usize).any(|group| {
                    let at = subtable + 16 + 12 * group;
                    (u32_at(at)..=u32_at(at + 4)).contains(&code)
                        && u32_at(at + 8) + code - u32_at(at) != 0
                }),
                _ => false,
            }
        })
    }
}

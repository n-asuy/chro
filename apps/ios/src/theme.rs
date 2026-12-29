//! The phone's colours and type: the desktop's web tokens, light and dark.
use gpui::{px, rgb, rgba, App, FontWeight, Global, Hsla, Pixels, SharedString, Styled};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

/// A token's value in each theme.
#[derive(Clone, Copy, Debug)]
struct Themed(u32, u32);

impl Themed {
    fn pick(self, appearance: Appearance) -> Hsla {
        rgb(match appearance {
            Appearance::Light => self.0,
            Appearance::Dark => self.1,
        })
        .into()
    }

    fn with_alpha(self, appearance: Appearance, alpha: f32) -> Hsla {
        let mut color = self.pick(appearance);
        color.a = alpha;
        color
    }
}

const TEXT_100: Themed = Themed(0x17181B, 0xDFE1E5);
const TEXT_200: Themed = Themed(0x3D4046, 0xA9ADB5);
const TEXT_300: Themed = Themed(0x62666E, 0x7C818A);
const TEXT_400: Themed = Themed(0x9BA1AA, 0x595E67);
const BACKGROUND: Themed = Themed(0xFFFFFF, 0x1C1D21);
const BACKGROUND_90: Themed = Themed(0xF6F7F9, 0x202126);
const BACKGROUND_80: Themed = Themed(0xEEF0F3, 0x26272C);
const MUTED: Themed = Themed(0xF1F2F5, 0x26272C);
const BORDER: Themed = Themed(0xE6E8EC, 0x2B2C32);
const STRONG_BORDER: Themed = Themed(0xD1D4DA, 0x3F414A);
const PRIMARY: Themed = Themed(0x0C6CBE, 0x4AA3EC);
/// `hsl(0 0% 100%)` / `hsl(201.4 38.9% 7.1%)`.
const PRIMARY_FOREGROUND: Themed = Themed(0xFFFFFF, 0x0B1418);
/// Continuations: the mark, text on its tint, and the tint.
const FORK: Themed = Themed(0x7C3AED, 0xA78BFA);
const FORK_TEXT: Themed = Themed(0x6D28D9, 0xC4B5FD);
const FORK_FILL: Themed = Themed(0xF5F3FF, 0x2A2440);
/// Behind a delegation named in the conversation.
const DELEGATION_FILL: Themed = Themed(0xEAF2FB, 0x16283A);
/// Behind what waits on the user.
const WAITING_FILL: Themed = Themed(0xFEF3C7, 0x3D3115);
const DONE: Themed = Themed(0x16A34A, 0x4ADE80);
const TOAST: Themed = Themed(0x17181B, 0x2E2E2E);
const DESTRUCTIVE: Themed = Themed(0xD34049, 0xE0555D);

/// The palette of one appearance. Names follow the mock: `fg` is text-100,
/// `t200`..`t400` the text steps, `bg80`/`bg90` the tonal background steps.
#[derive(Clone, Debug)]
pub struct Palette {
    pub fg: Hsla,
    pub t200: Hsla,
    pub t300: Hsla,
    pub t400: Hsla,
    pub bg: Hsla,
    pub bg80: Hsla,
    pub bg90: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    pub primary: Hsla,
    /// Labels and glyphs on a `primary` fill.
    pub primary_foreground: Hsla,
    /// A disabled control's fill and label: it changes colour instead of fading.
    pub disabled_fill: Hsla,
    pub disabled_foreground: Hsla,
    pub destructive: Hsla,
    /// The pressed and selected row tint.
    pub pressed: Hsla,
    pub grabber: Hsla,
    pub toast: Hsla,
    /// Behind a sheet.
    pub scrim: Hsla,
    /// The unread "completed" dot.
    pub dot: Hsla,
    pub amber: Hsla,
    pub waiting_fill: Hsla,
    /// A session's continuation of another.
    pub fork: Hsla,
    pub fork_text: Hsla,
    pub fork_fill: Hsla,
    pub delegation_fill: Hsla,
    /// The check of a session that is done.
    pub done: Hsla,
    pub emerald500: Hsla,
    pub rose500: Hsla,
}

impl Palette {
    pub fn new(appearance: Appearance) -> Self {
        let a = appearance;
        Self {
            fg: TEXT_100.pick(a),
            t200: TEXT_200.pick(a),
            t300: TEXT_300.pick(a),
            t400: TEXT_400.pick(a),
            bg: BACKGROUND.pick(a),
            bg80: BACKGROUND_80.pick(a),
            bg90: BACKGROUND_90.pick(a),
            muted: MUTED.pick(a),
            border: BORDER.pick(a),
            primary: PRIMARY.pick(a),
            primary_foreground: PRIMARY_FOREGROUND.pick(a),
            disabled_fill: BACKGROUND_80.pick(a),
            disabled_foreground: TEXT_300.pick(a),
            destructive: DESTRUCTIVE.pick(a),
            pressed: TEXT_100.with_alpha(a, 0.05),
            grabber: STRONG_BORDER.pick(a),
            toast: TOAST.pick(a),
            scrim: rgba(match a {
                Appearance::Light => 0x0000002E,
                Appearance::Dark => 0x00000047,
            })
            .into(),
            dot: rgb(0x307BD0).into(),
            amber: rgb(0xF59E0B).into(),
            waiting_fill: WAITING_FILL.pick(a),
            fork: FORK.pick(a),
            fork_text: FORK_TEXT.pick(a),
            fork_fill: FORK_FILL.pick(a),
            delegation_fill: DELEGATION_FILL.pick(a),
            done: DONE.pick(a),
            emerald500: rgb(0x10B981).into(),
            rose500: rgb(0xF43F5E).into(),
        }
    }
}

/// One text style of the mock: size in points, CSS weight, line height as a
/// multiple of the size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: f32,
    pub line_height: Option<f32>,
    pub mono: bool,
}

impl TextStyle {
    pub const fn new(size: f32) -> Self {
        Self {
            size,
            weight: 400.,
            line_height: None,
            mono: false,
        }
    }

    pub const fn weight(self, weight: f32) -> Self {
        Self { weight, ..self }
    }

    pub const fn line_height(self, multiple: f32) -> Self {
        Self {
            line_height: Some(multiple),
            ..self
        }
    }

    pub const fn mono(self) -> Self {
        Self { mono: true, ..self }
    }

    pub fn size(&self) -> Pixels {
        px(self.size)
    }
}

/// Applies a text style to any styled element.
pub trait TextStyled: Styled + Sized {
    fn text_style(self, style: TextStyle) -> Self {
        let family: SharedString = if style.mono {
            MONO_FAMILY.into()
        } else {
            FAMILY.into()
        };
        let this = self
            .font_family(family)
            .text_size(px(style.size))
            .font_weight(FontWeight(style.weight));
        match style.line_height {
            Some(multiple) => this.line_height(px(style.size * multiple)),
            None => this,
        }
    }
}

impl<T: Styled> TextStyled for T {}

/// Inter's own line height; GPUI's default (1.618) sets text looser.
pub const NATURAL_LINE_HEIGHT: f32 = 1.21;

pub const FAMILY: &str = "Inter";
/// The bundled JetBrains Mono: GPUI cannot read the traits of the system's
/// monospace faces on iOS, and an unresolvable family aborts text layout.
pub const MONO_FAMILY: &str = "JetBrains Mono";

/// The theme in effect, a GPUI global.
#[derive(Clone, Debug)]
pub struct Theme {
    pub appearance: Appearance,
    pub palette: Palette,
}

impl Global for Theme {}

impl Theme {
    pub fn new(appearance: Appearance) -> Self {
        Self {
            appearance,
            palette: Palette::new(appearance),
        }
    }

    /// Keep the system clock and indicators legible above the page.
    pub fn apply(appearance: Appearance, cx: &mut App) {
        #[cfg(target_os = "ios")]
        gpui_ios::ios::set_status_bar_style(match appearance {
            Appearance::Dark => gpui_ios::StatusBarContentStyle::Light,
            Appearance::Light => gpui_ios::StatusBarContentStyle::Dark,
        });
        cx.set_global(Self::new(appearance));
        cx.refresh_windows();
    }

    /// The theme without the bundled fonts, for tests on GPUI's test platform.
    #[cfg(test)]
    pub fn install_for_tests(cx: &mut App) {
        cx.set_global(Self::new(Appearance::Light));
    }

    /// Registers the bundled Inter and JetBrains Mono and sets the theme.
    pub fn install(appearance: Appearance, cx: &mut App) {
        let inter: &'static [u8] = include_bytes!("../assets/fonts/InterVariable.ttf");
        let mono: &'static [u8] = include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf");
        if let Err(error) = cx.text_system().add_fonts(vec![inter.into(), mono.into()]) {
            tracing::error!(%error, "could not register the bundled fonts");
        }
        cx.set_global(Self::new(appearance));
    }
}

/// `cx.palette()` from any context that reaches the app.
pub trait ThemeExt {
    fn palette(&self) -> &Palette;
}

impl ThemeExt for App {
    fn palette(&self) -> &Palette {
        &self.global::<Theme>().palette
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_follow_the_desktop_tokens() {
        let light = Palette::new(Appearance::Light);
        let dark = Palette::new(Appearance::Dark);
        assert_eq!(light.bg, rgb(0xFFFFFF).into());
        assert_eq!(dark.bg, rgb(0x1C1D21).into());
        assert_eq!(light.primary, rgb(0x0C6CBE).into());
        assert_eq!(dark.primary, rgb(0x4AA3EC).into());
        assert!((light.pressed.a - 0.05).abs() < 1e-6);
    }
}

//! Colours of code and diffs. Light keeps the approved mock's colours; dark is
//! the desktop diff viewer's dark theme.
use crate::services::diff::TokenKind;
use crate::theme::{Appearance, Theme};
use gpui::{rgb, App, Hsla};

#[derive(Clone, Debug)]
pub struct CodePalette {
    pub added_line: Hsla,
    pub removed_line: Hsla,
    /// The words that changed within a replaced line.
    pub added_word: Hsla,
    pub removed_word: Hsla,
    /// Line numbers beside changed lines.
    pub added_number: Hsla,
    pub removed_number: Hsla,
    /// The `+N` / `-N` counts.
    pub addition_text: Hsla,
    pub deletion_text: Hsla,
    pub amber700: Hsla,
    pub red500: Hsla,
    keyword: Hsla,
    function: Hsla,
    kind: Hsla,
    string: Hsla,
    comment: Hsla,
    plain: Hsla,
}

fn with_alpha(color: u32, alpha: f32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    c.a = alpha;
    c
}

impl CodePalette {
    pub fn new(appearance: Appearance) -> Self {
        let pick = |light: u32, dark: u32| -> Hsla {
            rgb(match appearance {
                Appearance::Light => light,
                Appearance::Dark => dark,
            })
            .into()
        };
        let tint = |light: f32, dark: f32| match appearance {
            Appearance::Light => light,
            Appearance::Dark => dark,
        };
        Self {
            // green-600 and rose-600 tints behind changed lines and words.
            added_line: with_alpha(0x16A34A, tint(0.09, 0.15)),
            removed_line: with_alpha(0xE11D48, tint(0.085, 0.15)),
            added_word: with_alpha(0x16A34A, tint(0.24, 0.35)),
            removed_word: with_alpha(0xE11D48, tint(0.25, 0.35)),
            added_number: pick(0x4F9D69, 0x34D399),
            removed_number: pick(0xC4505E, 0xFB7185),
            addition_text: pick(0x059669, 0x34D399),
            deletion_text: pick(0xE11D48, 0xFB7185),
            amber700: rgb(0xB45309).into(),
            red500: rgb(0xEF4444).into(),
            keyword: pick(0x8A3AB9, 0xFF7B72),
            function: pick(0x1D4ED8, 0xD2A8FF),
            kind: pick(0x15803D, 0xFFA657),
            string: pick(0xC2410C, 0xA5D6FF),
            comment: pick(0x62666E, 0x8B949E),
            plain: pick(0x17181B, 0xDFE1E5),
        }
    }

    pub fn current(cx: &App) -> Self {
        Self::new(cx.global::<Theme>().appearance)
    }

    pub fn syntax(&self, kind: TokenKind) -> Hsla {
        match kind {
            TokenKind::Plain => self.plain,
            TokenKind::Keyword => self.keyword,
            TokenKind::Function => self.function,
            TokenKind::Type => self.kind,
            TokenKind::String => self.string,
            TokenKind::Comment => self.comment,
        }
    }
}

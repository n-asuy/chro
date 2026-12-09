//! The colours the conversation takes from Tailwind's light and dark pairs
//! (SwiftUI app: Session/ConversationText.swift `Palette` extension).
use crate::theme::{Appearance, Theme};
use gpui::{rgb, App, Hsla};

pub struct ConversationColors {
    /// Paths, code addresses and sessions a reply links.
    pub text_link: Hsla,
    pub pill_fill: Hsla,
    pub skill_pill_text: Hsla,
    pub skill_pill_fill: Hsla,
    pub note_badge: Hsla,
    pub diff_added_text: Hsla,
    pub diff_removed_text: Hsla,
    pub file_written: Hsla,
    pub file_deleted: Hsla,
    /// The live label's resting grey.
    pub shimmer_base: Hsla,
    pub emerald600: Hsla,
    pub red500: Hsla,
    pub blue600: Hsla,
    /// A plan's border, fill and text by tone: proposed, denied, timed out.
    pub plan: [(Hsla, Hsla, Hsla); 3],
}

fn pick(appearance: Appearance, light: u32, dark: u32) -> Hsla {
    rgb(match appearance {
        Appearance::Light => light,
        Appearance::Dark => dark,
    })
    .into()
}

impl ConversationColors {
    pub fn of(cx: &App) -> Self {
        let a = cx.global::<Theme>().appearance;
        Self {
            text_link: pick(a, 0x2563EB, 0x60A5FA),
            pill_fill: pick(a, 0xEFF6FF, 0x172554),
            skill_pill_text: pick(a, 0x047857, 0x6EE7B7),
            skill_pill_fill: pick(a, 0xECFDF5, 0x022C22),
            note_badge: pick(a, 0x2563EB, 0x3B82F6),
            diff_added_text: pick(a, 0x15803D, 0x86EFAC),
            diff_removed_text: pick(a, 0xB91C1C, 0xFCA5A5),
            file_written: pick(a, 0x059669, 0x34D399),
            file_deleted: pick(a, 0xDC2626, 0xF87171),
            shimmer_base: pick(a, 0xA1A1AA, 0x71717A),
            emerald600: rgb(0x059669).into(),
            red500: rgb(0xEF4444).into(),
            blue600: rgb(0x2563EB).into(),
            plan: [
                (
                    rgb(0x60A5FA).into(),
                    pick(a, 0xEFF6FF, 0x121B34),
                    pick(a, 0x1D4ED8, 0x93C5FD),
                ),
                (
                    rgb(0xF87171).into(),
                    pick(a, 0xFEF2F2, 0x2E1313),
                    pick(a, 0xB91C1C, 0xFCA5A5),
                ),
                (
                    rgb(0xFBBF24).into(),
                    pick(a, 0xFFFBEB, 0x2C1A0D),
                    pick(a, 0xB45309, 0xFCD34D),
                ),
            ],
        }
    }
}

/// `color` at `alpha` of its own opacity.
pub fn alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a *= alpha;
    color
}

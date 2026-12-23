//! A deterministic, offline conversation for testing this platform.
use gpui::{div, img, point, prelude::*, px, Context, Image, ImageFormat, ScrollHandle, Window};
use ios::{
    screens::session::markdown::{markdown, MarkdownStyle},
    theme::{ThemeExt, FAMILY},
};
use std::sync::Arc;

pub struct Preview {
    logo: Arc<Image>,
    pub draft: String,
    pub composing: bool,
    pub japanese: bool,
    pub history: ScrollHandle,
}

impl Preview {
    pub fn new(japanese: bool, offset: f32) -> Self {
        let history = ScrollHandle::new();
        history.set_offset(point(px(0.), px(offset)));
        Self {
            history,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../desktop/assets/logo/logo_chro_symbol.png").to_vec(),
            )),
            draft: String::new(),
            composing: false,
            japanese,
        }
    }
}

const JAPANESE: [&str; 4] = [
    "変更したファイルを確認できますか？",
    "はい。まず **差分** を開いて、変更の意図とテスト結果を順に確認します。",
    "モバイル版の進み具合も教えてください。",
    "会話をスクロールできます。下の入力欄に日本語を入れると、変換中の文字もここで確認できます。",
];
const ENGLISH: [&str; 4] = [
    "Can you review my changes?",
    "I’ll read the **diff** and check the test results.",
    "How is the mobile app coming along?",
    "Scroll through this conversation or try typing in the field below.",
];

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let samples = if self.japanese { JAPANESE } else { ENGLISH };
        let header = div()
            .flex_none()
            .h(px(62.))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(20.))
            .border_b_1()
            .border_color(p.border)
            .child(img(self.logo.clone()).size(px(30.)))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Chro"),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.))
                    .text_color(p.t300)
                    .child("Android preview"),
            )
            .child(
                div()
                    .id("language")
                    .p(px(12.))
                    .text_color(p.primary)
                    .child(if self.japanese { "EN" } else { "日本語" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.japanese = !this.japanese;
                        cx.notify();
                    })),
            );
        let history = div()
            .id("history")
            .track_scroll(&self.history)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.))
            .children((1..=24).map(|i| {
                let human = i % 2 == 1;
                let author = if human { "You" } else { "Chro" };
                let text = samples[(i - 1) % samples.len()];
                let content = if human {
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(16.))
                        .line_height(px(25.))
                        .child(text)
                        .into_any_element()
                } else {
                    markdown(
                        format!("reply-{i}"),
                        text,
                        MarkdownStyle::new(16., p.fg),
                        cx,
                    )
                };
                div()
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if human { p.t300 } else { p.primary })
                            .child(format!("{author}   {i:02}")),
                    )
                    .child(content)
            }));
        let draft = if self.draft.is_empty() {
            if self.japanese {
                "入力内容は送信されません"
            } else {
                "Your draft stays on this device"
            }
        } else {
            &self.draft
        };
        let footer = div()
            .flex_none()
            .px(px(20.))
            .py(px(12.))
            .bg(p.bg90)
            .child(
                div()
                    .text_color(p.t300)
                    .text_size(px(12.))
                    .child(if self.composing {
                        "Composing"
                    } else {
                        "Local draft"
                    }),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(17.))
                    .line_clamp(2)
                    .child(draft.to_owned()),
            );
        div()
            .size_full()
            .bg(p.bg)
            .text_color(p.fg)
            .font_family(FAMILY)
            .flex()
            .flex_col()
            .child(header)
            .child(history)
            .child(footer)
    }
}

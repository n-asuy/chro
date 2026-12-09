//! The browser pane: a native GPUI toolbar over the (lazily mounted) web view.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{div, px, rgb, App, Window};

use fluid_ui::{Button, ButtonSize, ButtonVariant};

use crate::surface::BrowserState;

#[derive(Clone, Copy, Debug)]
pub enum BrowserNav {
    Back,
    Forward,
    Reload,
}

type NavHandler = Rc<dyn Fn(BrowserNav, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct BrowserView {
    state: BrowserState,
    on_nav: NavHandler,
}

impl BrowserView {
    pub fn new(
        state: BrowserState,
        on_nav: impl Fn(BrowserNav, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            state,
            on_nav: Rc::new(on_nav),
        }
    }

    fn nav_button(&self, id: &'static str, glyph: &'static str, nav: BrowserNav) -> Button {
        let handler = self.on_nav.clone();
        Button::new(id, glyph)
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .on_click(move |_event, window, cx| handler(nav, window, cx))
    }
}

impl RenderOnce for BrowserView {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(rgb(0x252933))
            .child(self.nav_button("br-back", "‹", BrowserNav::Back))
            .child(self.nav_button("br-fwd", "›", BrowserNav::Forward))
            .child(self.nav_button("br-reload", "⟳", BrowserNav::Reload))
            .child(
                div()
                    .flex_1()
                    .ml(px(6.0))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(rgb(0x0E1015))
                    .text_size(px(12.0))
                    .text_color(rgb(0x9AA0AD))
                    .child(self.state.url.clone()),
            );

        let content = div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(rgb(0x646A78))
            .child("native web view mounts here");

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(toolbar)
            .child(content)
    }
}

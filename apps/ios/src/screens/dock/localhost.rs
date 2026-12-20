//! One fresh, bridge-free web view per explicit Open or Reload.
use super::sheet_hint;
use crate::bridge::web::{WebContent, WebView, WebViewOptions};
use crate::services::{localhost, Client};
use crate::theme::{TextStyled, ThemeExt};
use crate::ui;
use futures::FutureExt;
use gpui::{div, prelude::*, px, Context, IntoElement, Window};
use std::rc::Rc;
use tokio::sync::Semaphore;

enum State {
    Checking,
    Unavailable,
    Disabled,
    Selected(u16),
}

pub(super) struct Preview {
    client: Client,
    state: State,
    web: Option<WebView>,
}

impl Preview {
    pub(super) fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let mut preview = Self {
            client,
            state: State::Checking,
            web: None,
        };
        preview.check(cx);
        preview
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        self.state = State::Checking;
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = localhost::selection(&client).await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(selection) => selection.port.map_or(State::Disabled, State::Selected),
                    Err(_) => State::Unavailable,
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, port: u16, window: &Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        // Leave room in the eight-request link budget for other screens.
        let slots = Rc::new(Semaphore::new(4));
        let options = WebViewOptions::default()
            .scheme(localhost::SCHEME, move |request| {
                let client = client.clone();
                let slots = slots.clone();
                async move {
                    let _permit = slots
                        .acquire()
                        .await
                        .expect("preview slots are never closed");
                    localhost::resource(&client, port, request).await
                }
                .boxed_local()
            })
            .allow_navigation(localhost::allow_navigation)
            .accessibility_id("localhost-preview");
        let web = WebView::new(options, window, cx);
        web.load(WebContent::Url(localhost::ROOT.into()));
        self.web = Some(web);
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut panel = div().size_full().flex().flex_col();
        let (hint, action) = match self.state {
            State::Checking => return panel.child(sheet_hint("Checking desktop preview…", cx)),
            State::Unavailable => (
                "Preview unavailable. Check the link and desktop version.",
                "Retry",
            ),
            State::Disabled => (
                concat!(
                    "To share a development server, start Chro on your desktop with ",
                    "CHRO_MOBILE_PREVIEW_PORT set to its port, for example 5173."
                ),
                "Check again",
            ),
            State::Selected(port) => {
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(16.))
                        .min_h(px(44.))
                        .text_style(ui::text::DONE)
                        .text_color(p.fg)
                        .child(format!("127.0.0.1:{port}"))
                        .child(div().flex_1())
                        .when(self.web.is_some(), |bar| {
                            bar.child(
                                div()
                                    .id("close-preview")
                                    .py(px(12.))
                                    .text_color(p.primary)
                                    .child("Close")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.web = None;
                                        this.check(cx);
                                        cx.notify();
                                    })),
                            )
                        }),
                );
                (
                    concat!(
                        "Only open a desktop server you trust. The page can run scripts ",
                        "and read resources from this port."
                    ),
                    if self.web.is_some() {
                        "Reload"
                    } else {
                        "Open preview"
                    },
                )
            }
        };
        if self.web.is_none() {
            panel = panel.child(sheet_hint(hint, cx));
        }
        panel
            .child(
                div()
                    .id("open-preview")
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_style(ui::text::DONE)
                    .text_color(p.primary)
                    .child(action)
                    .on_click(cx.listener(|this, _, window, cx| {
                        match this.state {
                            State::Selected(port) => this.open(port, window, cx),
                            State::Disabled | State::Unavailable => this.check(cx),
                            State::Checking => return,
                        }
                        cx.notify();
                    })),
            )
            .when_some(self.web.as_ref(), |panel, web| {
                panel.child(div().flex_1().min_h_0().w_full().child(web.element()))
            })
    }
}

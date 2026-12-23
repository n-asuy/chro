//! A read-only screen. Opening or restoring the dock never requests a frame.
//! Only the pushed viewer pulls images, one at a time, while in the foreground.
use super::Panels;
use crate::services::conversation::images::image_size;
use crate::shell::PanelRoute;
use crate::theme::{TextStyled, ThemeExt};
use crate::ui::{self, icon_button};
use gpui::{
    div, img, prelude::*, px, App, Context, Image, ImageFormat, ObjectFit, RenderImage,
    Subscription, Task, Window,
};
use mobile_link::client::{LinkState, RawRequest, RawResponse};
use std::{rc::Rc, sync::Arc, time::Duration};

const OFF: &str =
    "On your Mac, open Settings → Mobile. Allow this iPhone to view your screen for 15 minutes.";
const UPDATE: &str = "Update Chro on your Mac to view its screen.";
const LOST: &str = "Screen unavailable. Check the connection to your Mac.";
const ENDED: &str = "Screen sharing ended. Allow sharing again on your Mac to resume.";

fn sheet_hint(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .w_full()
        .px(px(24.))
        .py(px(14.))
        .text_center()
        .text_style(ui::text::HINT)
        .text_color(cx.palette().t300)
        .whitespace_normal()
        .child(text)
}

pub(super) struct Entry(pub Rc<Panels>);

impl Render for Entry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panels = self.0.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(sheet_hint(OFF, cx))
            .child(
                div()
                    .id("view-mac-screen")
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_style(ui::text::DONE)
                    .text_color(cx.palette().primary)
                    .child("View Mac screen")
                    .on_click(move |_, window, cx| panels.open(PanelRoute::MacScreen, window, cx)),
            )
            .child(sheet_hint(
                "View only. You cannot control your Mac from here.",
                cx,
            ))
    }
}

fn jpeg(reply: RawResponse, was_live: bool) -> Result<Vec<u8>, &'static str> {
    match reply {
        RawResponse::Binary {
            status: 200,
            content_type,
            data,
        } if content_type == "image/jpeg"
            && data.starts_with(&[0xff, 0xd8])
            && data.len() <= 2 * 1024 * 1024
            && image_size(&data).is_some_and(|(w, h)| w.max(h) <= 1600.) =>
        {
            Ok(data)
        }
        reply if reply.status() == 204 => Err(if was_live { ENDED } else { OFF }),
        reply if matches!(reply.status(), 403 | 404) => Err(UPDATE),
        _ => Err(LOST),
    }
}

#[derive(Clone)]
enum Source {
    Mac(Rc<Panels>),
    #[cfg(all(target_os = "ios", target_abi = "sim"))]
    Fixture(gpui::Entity<crate::shell::Sheets>),
}

impl Source {
    fn visible(&self, id: gpui::EntityId, cx: &App) -> bool {
        match self {
            Self::Mac(panels) => panels
                .navigator
                .borrow()
                .as_ref()
                .and_then(gpui::WeakEntity::upgrade)
                .is_some_and(|nav| {
                    nav.read(cx)
                        .top_view()
                        .is_some_and(|view| view.entity_id() == id)
                        && !panels.shell.sheets.read(cx).is_presented()
                }),
            #[cfg(all(target_os = "ios", target_abi = "sim"))]
            Self::Fixture(_) => true,
        }
    }

    async fn next(&self, was_live: bool) -> Result<Option<Vec<u8>>, &'static str> {
        match self {
            Self::Mac(panels) => {
                let client = panels.calls.client();
                if !matches!(client.link().state(), LinkState::Connected) {
                    return Err(LOST);
                }
                let reply = client
                    .send_within(
                        RawRequest::route(&mobile_link::routes::SCREEN_FRAME, &[]),
                        Some(Duration::from_secs(4)),
                    )
                    .await
                    .map_err(|err| {
                        if err.code.as_str() == "forbidden" {
                            UPDATE
                        } else {
                            LOST
                        }
                    })?;
                if matches!(reply.status(), 202 | 429) {
                    return Ok(None);
                }
                jpeg(reply, was_live).map(Some)
            }
            // Simulator bridge check only. The fixture lives inside the simulator sandbox.
            #[cfg(all(target_os = "ios", target_abi = "sim"))]
            Self::Fixture(_) => {
                let home = std::env::var_os("HOME").ok_or(LOST)?;
                let path = std::path::PathBuf::from(home).join("Documents/screen-check.jpg");
                let data = std::fs::read(path).map_err(|_| if was_live { ENDED } else { OFF })?;
                jpeg(
                    RawResponse::Binary {
                        status: 200,
                        content_type: "image/jpeg".into(),
                        data,
                    },
                    was_live,
                )
                .map(Some)
            }
        }
    }
}

pub(crate) struct Viewer {
    source: Source,
    frame: Option<Arc<RenderImage>>,
    zoom: f32,
    notice: Option<&'static str>,
    stream: Option<Task<()>>,
    activation: Option<Subscription>,
}

impl Viewer {
    pub(super) fn new(panels: Rc<Panels>, cx: &mut Context<Self>) -> Self {
        // Drop the pending request and the last frame as soon as another
        // page or sheet covers us, even while waiting for the desktop.
        cx.observe(&panels.shell.sheets, |this, _, cx| this.pause_if_hidden(cx))
            .detach();
        if let Some(nav) = panels
            .navigator
            .borrow()
            .as_ref()
            .and_then(gpui::WeakEntity::upgrade)
        {
            cx.observe(&nav, |this, _, cx| this.pause_if_hidden(cx))
                .detach();
        }
        Self::with_source(Source::Mac(panels), cx)
    }

    #[cfg(all(target_os = "ios", target_abi = "sim"))]
    pub(crate) fn check(
        sheets: gpui::Entity<crate::shell::Sheets>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_source(Source::Fixture(sheets), cx)
    }

    fn with_source(source: Source, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this: &mut Self, cx| this.clear(cx)).detach();
        Self {
            source,
            frame: None,
            zoom: 1.,
            notice: None,
            stream: None,
            activation: None,
        }
    }

    fn clear(&mut self, cx: &mut App) {
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
    }

    fn pause(&mut self, message: &'static str, cx: &mut Context<Self>) {
        self.stream = None;
        self.clear(cx);
        self.notice = Some(message);
        cx.notify();
    }

    fn pause_if_hidden(&mut self, cx: &mut Context<Self>) {
        if self.stream.is_some() && !self.source.visible(cx.entity_id(), cx) {
            self.pause("Viewing paused.", cx);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        let source = self.source.clone();
        let id = cx.entity_id();
        let renderer = cx.svg_renderer();
        self.stream = Some(cx.spawn(async move |this, cx| {
            let mut was_live = false;
            let mut retries = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                if !cx.update(|cx| source.visible(id, cx)) {
                    let _ = this.update(cx, |view, cx| {
                        view.clear(cx);
                        view.notice = Some("Viewing paused.");
                        cx.notify();
                    });
                    break;
                }
                let result = match source.next(was_live).await {
                    Ok(None) if retries < 2 => {
                        retries += 1;
                        let _ = this.update(cx, |view, cx| {
                            view.clear(cx);
                            cx.notify();
                        });
                        cx.background_executor()
                            .timer(Duration::from_millis(350))
                            .await;
                        continue;
                    }
                    Ok(None) => Err(LOST),
                    Ok(Some(bytes)) => {
                        retries = 0;
                        let renderer = renderer.clone();
                        cx.background_spawn(async move {
                            Image::from_bytes(ImageFormat::Jpeg, bytes)
                                .to_image_data(renderer)
                                .map_err(|_| LOST)
                        })
                        .await
                    }
                    Err(message) => Err(message),
                };
                let keep = this
                    .update(cx, |view, cx| {
                        view.clear(cx);
                        if !view.source.visible(id, cx) {
                            view.notice = Some("Viewing paused.");
                        } else {
                            match result {
                                Ok(image) => view.frame = Some(image),
                                Err(reason) => view.notice = Some(reason),
                            }
                        }
                        cx.notify();
                        view.frame.is_some()
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                was_live = true;
            }
        }));
        cx.notify();
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.activation.is_none() {
            window.blur(cx);
            self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.pause("Viewing paused.", cx);
                }
            }));
            if window.is_window_active() {
                self.start(cx);
            } else {
                self.notice = Some("Viewing paused.");
            }
        }
        let p = cx.palette().clone();
        let mut view = div().size_full().flex().flex_col().bg(p.bg).child(
            div()
                .flex_none()
                .h(px(48.))
                .flex()
                .items_center()
                .pr(px(12.))
                .gap(px(6.))
                .child(ui::back_button(
                    cx,
                    cx.listener(|this, _, _, cx| {
                        this.pause("Viewing paused.", cx);
                        match &this.source {
                            Source::Mac(panels) => panels.back(cx),
                            #[cfg(all(target_os = "ios", target_abi = "sim"))]
                            Source::Fixture(sheets) => sheets.update(cx, |s, cx| s.dismiss(cx)),
                        }
                    }),
                ))
                .child(
                    div()
                        .flex_1()
                        .text_style(ui::text::DONE)
                        .text_color(p.fg)
                        .child("Mac screen"),
                )
                .child(div().text_style(ui::text::HINT).text_color(p.t300).child(
                    if self.frame.is_some() {
                        "Live · View only"
                    } else {
                        "View only"
                    },
                )),
        );
        if let Some(image) = self.frame.as_ref() {
            let zoom = self.zoom;
            let size = image.size(0);
            let insets = window.insets().effective();
            let viewport = window.viewport_size();
            let width = f32::from(viewport.width - insets.left - insets.right).max(1.);
            let height = f32::from(viewport.height - insets.top - insets.bottom - px(100.)).max(1.);
            let w = size.width.0.max(1) as f32;
            let h = size.height.0.max(1) as f32;
            let scale = (width / w).min(height / h) * zoom;
            view = view
                .child(
                    div()
                        .id("mac-screen-viewport")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_scroll()
                        .bg(p.bg90)
                        .child(
                            div()
                                .min_w_full()
                                .min_h_full()
                                .w(px(w * scale))
                                .h(px(h * scale))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    img(image.clone())
                                        .flex_none()
                                        .w(px(w * scale))
                                        .h(px(h * scale))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .h(px(52.))
                        .child(icon_button(
                            "screen-minus",
                            "zoom-out",
                            cx,
                            cx.listener(|this, _, _, cx| {
                                this.zoom = (this.zoom - 0.5).max(1.);
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .id("screen-fit")
                                .min_w(px(62.))
                                .h(px(44.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_style(ui::text::DONE)
                                .text_color(p.primary)
                                .child(format!("{:.0}%", zoom * 100.))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.zoom = 1.;
                                    cx.notify();
                                })),
                        )
                        .child(icon_button(
                            "screen-plus",
                            "zoom-in",
                            cx,
                            cx.listener(|this, _, _, cx| {
                                this.zoom = (this.zoom + 0.5).min(5.);
                                cx.notify();
                            }),
                        )),
                );
        } else {
            view = view
                .child(sheet_hint(self.notice.unwrap_or("Checking your Mac…"), cx))
                .when(self.notice.is_some(), |v| {
                    v.child(
                        div()
                            .id("screen-retry")
                            .min_h(px(44.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(p.primary)
                            .text_style(ui::text::DONE)
                            .child("Check again")
                            .on_click(cx.listener(|this, _, window, cx| {
                                if window.is_window_active() {
                                    this.start(cx);
                                }
                            })),
                    )
                });
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn screen_frame_pauses_immediately_when_covered(cx: &mut gpui::TestAppContext) {
        use crate::shell::{Navigator, Route, ScreenFactory, Sheets, Shell, Toasts};
        use mobile_link::client::{Link, LinkHost, LinkLimits, LinkTiming, WebSocketConnector};

        // Leave the link stopped. The viewer must cancel before its first timer fires.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let link = Link::new(
            LinkHost::direct(
                mobile_link::Endpoint::parse("ws://127.0.0.1").unwrap(),
                [0; 32],
            ),
            String::new(),
            Arc::new(WebSocketConnector),
            LinkTiming::default(),
            LinkLimits::default(),
            runtime.handle().clone(),
        );
        let panels = cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            let shell = Shell {
                sheets: cx.new(|_| Sheets::default()),
                toasts: cx.new(|_| Toasts::default()),
            };
            Panels::new(
                crate::services::Client::new(link, runtime.handle().clone()),
                shell,
                Arc::new(crate::store::MemoryDefaults::default()),
                cx,
            )
        });
        let (nav, cx) = cx.add_window_view(|_, cx| {
            panels.set_navigator(cx.weak_entity());
            let panels = panels.clone();
            Navigator::new(
                cx.new(|_| Sheets::default()).into(),
                ScreenFactory {
                    has: Rc::new(|_, _| true),
                    build: Rc::new(move |_, _, cx| {
                        Some(cx.new(|cx| Viewer::new(panels.clone(), cx)).into())
                    }),
                },
            )
        });
        let first = nav.update_in(cx, |nav, window, cx| {
            nav.push(Route::Panel(PanelRoute::MacScreen), window, cx);
            nav.top_view()
                .unwrap()
                .clone()
                .downcast::<Viewer>()
                .unwrap_or_else(|_| panic!("expected a viewer"))
        });
        let start = |viewer: &mut Viewer, cx: &mut Context<Viewer>| {
            assert!(viewer.source.visible(cx.entity_id(), cx));
            viewer.start(cx);
            assert!(viewer.stream.is_some());
        };
        first.update(cx, start);
        panels.shell.sheets.update(cx, |sheets, cx| {
            sheets.present(cx.new(|_| Toasts::default()).into(), false, cx);
        });
        first.read_with(cx, |viewer, _| assert!(viewer.stream.is_none()));
        panels
            .shell
            .sheets
            .update(cx, |sheets, cx| sheets.dismiss(cx));
        first.read_with(cx, |viewer, _| assert!(viewer.stream.is_none()));
        first.update(cx, start);
        nav.update_in(cx, |nav, window, cx| {
            nav.push(Route::Panel(PanelRoute::MacScreen), window, cx);
        });
        first.read_with(cx, |viewer, _| assert!(viewer.stream.is_none()));
    }

    #[test]
    fn screen_frame_distinguishes_no_consent_expiry_and_older_hosts() {
        let empty = |status| RawResponse::Json {
            status,
            body: serde_json::Value::Null,
        };
        assert_eq!(jpeg(empty(204), false), Err(OFF));
        assert_eq!(jpeg(empty(204), true), Err(ENDED));
        assert_eq!(jpeg(empty(403), false), Err(UPDATE));
        assert_eq!(jpeg(empty(200), true), Err(LOST));
    }

    #[test]
    fn screen_frame_bounds_dimensions_before_decode() {
        let frame = |hi, lo| RawResponse::Binary {
            status: 200,
            content_type: "image/jpeg".into(),
            data: vec![
                255, 216, 255, 192, 0, 11, 8, 0, 12, hi, lo, 1, 1, 17, 0, 255, 217,
            ],
        };
        assert!(jpeg(frame(6, 64), false).is_ok());
        assert!(jpeg(frame(6, 65), false).is_err());
    }
}

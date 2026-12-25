//! Simulator checks of the bridges: `-ChroBridgeCheck <name>` opens a sheet
//! over the screen the app opened on that drives one bridge through its
//! public API, so it can be seen working and screenshotted. No screen offers
//! these sheets.
//!
//!     web           an app-served page in a web view; its title and message are shown above it
//!     diagram       a Mermaid diagram drawn off screen, shown as an image
//!     artifact      a static HTML preview with embedded SVG, tap to mark up
//!     photos        the photo picker; what was picked is listed
//!     dictation     dictates (`-ChroAudioInput`) into a draft with the composer's controls
//!     notification  asks to notify, then posts a notification
use super::diagram::{DiagramAppearance, DiagramRenderer, DiagramRequest};
use super::dictation::Dictation;
use super::notifications::{self, LocalNotification, Posted};
use super::photos::{self, PickedPhoto};
use super::web::{WebContent, WebResponse, WebView, WebViewOptions};
use crate::shell::Shell;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{dictation as controls, label, sheet_header, text};
use gpui::{
    div, img, prelude::*, px, AnyView, App, Context, Entity, Image, IntoElement, ObjectFit,
    SharedString, Task, Window,
};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeCheck {
    #[cfg(all(target_os = "ios", target_abi = "sim"))]
    Screen,
    Web,
    Diagram,
    Artifact,
    Photos,
    Dictation,
    Notification,
}

impl BridgeCheck {
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            #[cfg(all(target_os = "ios", target_abi = "sim"))]
            "screen" => Self::Screen,
            "web" => Self::Web,
            "diagram" => Self::Diagram,
            "artifact" => Self::Artifact,
            "photos" => Self::Photos,
            "dictation" => Self::Dictation,
            "notification" => Self::Notification,
            _ => return None,
        })
    }
}

/// Opens the check's sheet.
pub fn run(check: BridgeCheck, shell: &Shell, window: &mut Window, cx: &mut App) {
    let sheets = shell.sheets.clone();
    let view: AnyView = match check {
        #[cfg(all(target_os = "ios", target_abi = "sim"))]
        BridgeCheck::Screen => cx
            .new(|cx| crate::screens::dock::screen::Viewer::check(sheets.clone(), cx))
            .into(),
        BridgeCheck::Web => cx
            .new(|cx| WebCheck::new(sheets.clone(), window, cx))
            .into(),
        BridgeCheck::Diagram => cx.new(|cx| DiagramCheck::new(sheets.clone(), cx)).into(),
        BridgeCheck::Artifact => cx
            .new(|cx| DiagramCheck::artifact(sheets.clone(), cx))
            .into(),
        BridgeCheck::Photos => cx
            .new(|cx| PhotosCheck::new(sheets.clone(), window, cx))
            .into(),
        BridgeCheck::Dictation => cx.new(|cx| DictationCheck::new(sheets.clone(), cx)).into(),
        BridgeCheck::Notification => cx
            .new(|cx| NotificationCheck::new(sheets.clone(), cx))
            .into(),
    };
    sheets.update(cx, |sheets, cx| sheets.present(view, true, cx));
}

fn header(
    title: &'static str,
    sheets: &Entity<crate::shell::Sheets>,
    cx: &App,
) -> impl IntoElement {
    let sheets = sheets.clone();
    sheet_header(
        title,
        move |_, _, cx| sheets.update(cx, |s, cx| s.dismiss(cx)),
        cx,
    )
}

fn line(content: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .px(px(16.))
        .pb(px(8.))
        .child(label(text::BODY, cx.palette().fg, content))
}

// Web view

const CHECK_PAGE: &str = "chro-check://app/";

struct WebCheck {
    sheets: Entity<crate::shell::Sheets>,
    web: WebView,
    title: Option<String>,
    /// What the page posted.
    said: Option<String>,
    _loading: Task<()>,
}

impl WebCheck {
    fn new(
        sheets: Entity<crate::shell::Sheets>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = cx.entity().downgrade();
        let options = WebViewOptions::default()
            .scheme("chro-check", |request| {
                Box::pin(async move {
                    match request.url.strip_prefix(CHECK_PAGE) {
                        Some("") => WebResponse::ok("text/html; charset=utf-8", PAGE),
                        _ => WebResponse::text(404, "Not found"),
                    }
                })
            })
            .message("check")
            .on_message(move |message, cx| {
                let said = message.body["said"].as_str().unwrap_or_default().to_owned();
                let main_frame = message.main_frame;
                let _ = view.update(cx, |this: &mut WebCheck, cx| {
                    this.said = Some(format!("{said} (main frame: {main_frame})"));
                    cx.notify();
                });
            })
            .allow_navigation(|action| action.url.starts_with(CHECK_PAGE))
            .accessibility_id("bridge-web-view");
        let web = WebView::new(options, window, cx);
        let loaded = web.loaded();
        web.load(WebContent::Url(CHECK_PAGE.into()));
        let loading = cx.spawn(async move |this, cx| {
            if loaded.await.is_err() {
                return;
            }
            let Ok(title) = this.update(cx, |this, _| this.web.evaluate("document.title")) else {
                return;
            };
            let title = title.await.ok().and_then(|t| t.as_str().map(str::to_owned));
            let _ = this.update(cx, |this, cx| {
                this.title = title;
                cx.notify();
            });
        });
        Self {
            sheets,
            web,
            title: None,
            said: None,
            _loading: loading,
        }
    }
}

const PAGE: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Served by the app</title>
<style>body{font:16px -apple-system,sans-serif;margin:24px;color:#1c1d21}h1{font-size:22px}
.box{border:1px solid #d0d0d6;border-radius:8px;padding:12px 14px;margin-top:16px}</style>
</head><body>
<h1>Web view over GPUI</h1>
<p>This page is answered by the app's <code>chro-check:</code> scheme handler.</p>
<div class="box" id="time"></div>
<script>
document.getElementById("time").textContent = "Script ran at " + new Date().toLocaleTimeString();
window.webkit.messageHandlers.check.postMessage({ said: "hello from the page" });
</script>
</body></html>"#;

impl Render for WebCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header("Web view", &self.sheets, cx))
            .child(line(
                format!(
                    "document.title: {}",
                    self.title.as_deref().unwrap_or("(loading)")
                ),
                cx,
            ))
            .child(line(
                format!(
                    "The page posted: {}",
                    self.said.as_deref().unwrap_or("(nothing yet)")
                ),
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .mx(px(12.))
                    .mb(px(12.))
                    .child(self.web.element()),
            )
    }
}

// Diagram

const SAMPLE_DIAGRAM: &str = "flowchart LR\n  Phone -->|E2EE link| Desktop\n  Desktop --> Agent[Agent run]\n  Agent -->|diff| Desktop";

struct DiagramCheck {
    sheets: Entity<crate::shell::Sheets>,
    state: Result<Option<(Arc<Image>, f64, f64)>, String>,
    _drawing: Task<()>,
}

impl DiagramCheck {
    fn artifact(sheets: Entity<crate::shell::Sheets>, cx: &mut Context<Self>) -> Self {
        use crate::screens::session::artifact::{draw, Kind};
        let sample = r##"<style>body{margin:0;padding:24px;background:#142e34;color:white;font:18px -apple-system}</style>
            <strong>Chro · HTML + SVG</strong>
            <svg viewBox="0 0 340 112"><path d="M0 96 L70 54 L145 73 L230 21 L332 44" fill="none" stroke="#85f0c8" stroke-width="5"/></svg>
            <script>document.body.remove()</script>"##;
        let drawn = draw(Kind::Html, sample.into(), cx);
        let drawing = cx.spawn(async move |this, cx| {
            let state = drawn
                .await
                .ok_or_else(|| "Preview failed".to_owned())
                .and_then(|diagram| {
                    diagram
                        .image(3.)
                        .map(|image| Some((image, diagram.width, diagram.height)))
                });
            let _ = this.update(cx, |this, cx| {
                this.state = state;
                cx.notify();
            });
        });
        Self {
            sheets,
            state: Ok(None),
            _drawing: drawing,
        }
    }

    fn new(sheets: Entity<crate::shell::Sheets>, cx: &mut Context<Self>) -> Self {
        let renderer = DiagramRenderer::shared(cx);
        let request = DiagramRequest {
            source: SAMPLE_DIAGRAM.into(),
            appearance: DiagramAppearance::Light,
        };
        let drawn = renderer.update(cx, |r, cx| r.diagram(request, Rc::new(|_| 0.), cx));
        let drawing = cx.spawn(async move |this, cx| {
            let state = match drawn.await {
                Ok(diagram) => diagram
                    .image(3.)
                    .map(|image| Some((image, diagram.width, diagram.height))),
                Err(failure) => Err(failure.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                this.state = state;
                cx.notify();
            });
        });
        Self {
            sheets,
            state: Ok(None),
            _drawing: drawing,
        }
    }
}

impl Render for DiagramCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.state {
            Ok(None) => line("Drawing…", cx).into_any_element(),
            Err(reason) => line(reason.clone(), cx).into_any_element(),
            Ok(Some((image, width, height))) => div()
                .flex()
                .flex_col()
                .child(line(format!("{width:.0} × {height:.0} pt"), cx))
                .child(
                    div()
                        .id("review-preview")
                        .on_click({
                            let image = image.clone();
                            move |_, window, cx| {
                                if let Some(task) = super::image_viewer::present(
                                    vec![super::image_viewer::ViewerImage {
                                        bytes: image.bytes.clone(),
                                        name: None,
                                    }],
                                    0,
                                    false,
                                    window,
                                    cx,
                                ) {
                                    task.detach();
                                }
                            }
                        })
                        .px(px(16.))
                        .child(
                            img(image.clone())
                                .w_full()
                                .h(px(220.))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header("Diagram", &self.sheets, cx))
            .child(body)
    }
}

// Photos

struct PhotosCheck {
    sheets: Entity<crate::shell::Sheets>,
    picked: Option<Vec<PickedPhoto>>,
    _picking: Task<()>,
}

impl PhotosCheck {
    fn new(
        sheets: Entity<crate::shell::Sheets>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picking = photos::pick_photos(photos::PHOTO_LIMIT, window, cx);
        let picking = cx.spawn(async move |this, cx| {
            let picked = picking.await;
            let _ = this.update(cx, |this, cx| {
                this.picked = Some(picked);
                cx.notify();
            });
        });
        Self {
            sheets,
            picked: None,
            _picking: picking,
        }
    }
}

impl Render for PhotosCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = match &self.picked {
            None => vec![line("Picking…", cx).into_any_element()],
            Some(picked) if picked.is_empty() => {
                vec![line("Nothing picked", cx).into_any_element()]
            }
            Some(picked) => picked
                .iter()
                .map(|photo| {
                    let image = Arc::new(Image::from_bytes(
                        match photo.image_type {
                            photos::ImageType::Png => gpui::ImageFormat::Png,
                            photos::ImageType::Jpeg => gpui::ImageFormat::Jpeg,
                        },
                        photo.data.clone(),
                    ));
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .px(px(16.))
                        .py(px(6.))
                        .child(
                            img(image)
                                .size(px(56.))
                                .object_fit(ObjectFit::Cover)
                                .rounded(px(6.)),
                        )
                        .child(label(
                            text::BODY,
                            cx.palette().fg,
                            format!(
                                "{} · {} · {} KB",
                                photo.name,
                                photo.image_type.mime(),
                                photo.data.len() / 1024
                            ),
                        ))
                        .into_any_element()
                })
                .collect(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header("Photos", &self.sheets, cx))
            .children(rows)
    }
}

// Dictation

/// How long the check listens before it inserts what was heard.
const LISTEN: Duration = Duration::from_secs(7);

struct DictationCheck {
    sheets: Entity<crate::shell::Sheets>,
    dictation: Entity<Dictation>,
    draft: Rc<std::cell::RefCell<String>>,
    _listening: Task<()>,
}

impl DictationCheck {
    fn new(sheets: Entity<crate::shell::Sheets>, cx: &mut Context<Self>) -> Self {
        let dictation = Dictation::shared(cx);
        cx.observe(&dictation, |_, _, cx| cx.notify()).detach();
        let draft = Rc::new(std::cell::RefCell::new(String::new()));
        let target = controls::composer_target(cx.entity_id());
        dictation.update(cx, |d, _| d.composer_appeared(&target));
        let deliver = Self::deliver(draft.clone(), cx.entity().downgrade());
        let listening = cx.spawn({
            let dictation = dictation.clone();
            async move |_, cx| {
                let load = dictation.update(cx, |d, cx| d.load(cx));
                load.await;
                let started = dictation.update(cx, |d, cx| d.toggle(&target, deliver, cx));
                started.await;
                cx.background_executor().timer(LISTEN).await;
                let finished = dictation.update(cx, |d, cx| d.finish(cx));
                finished.await;
            }
        });
        Self {
            sheets,
            dictation,
            draft,
            _listening: listening,
        }
    }

    fn deliver(
        draft: Rc<std::cell::RefCell<String>>,
        view: gpui::WeakEntity<Self>,
    ) -> super::dictation::Deliver {
        Box::new(move |words, cx| {
            let inserted = super::dictation::transcript::insert(&words, &draft.borrow(), None);
            *draft.borrow_mut() = inserted.text;
            let _ = view.update(cx, |_, cx| cx.notify());
        })
    }
}

impl Render for DictationCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let target = controls::composer_target(cx.entity_id());
        let state = self.dictation.read(cx);
        let recording = state.phase().target().is_some();
        let language = state.language().unwrap_or_else(|| "(none)".into());
        let draft = self.draft.borrow().clone();
        let deliver: controls::DeliverWords = {
            let draft = self.draft.clone();
            let view = cx.entity().downgrade();
            Rc::new(move |words, cx| (Self::deliver(draft.clone(), view.clone()))(words, cx))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header("Dictation", &self.sheets, cx))
            .child(line(format!("Spoken language: {language}"), cx))
            .child(
                div()
                    .mx(px(12.))
                    .p(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_h(px(48.))
                            .text_style(TextStyle::new(15.).line_height(1.625))
                            .text_color(if draft.is_empty() { p.t400 } else { p.fg })
                            .child(if draft.is_empty() {
                                "Ask for follow-up changes".to_owned()
                            } else {
                                draft
                            }),
                    )
                    .children(controls::dictation_live_words(&self.dictation, &target, cx))
                    .children(controls::dictation_notice(&self.dictation, &target, cx))
                    .child(if recording {
                        controls::dictation_recorder(&self.dictation, cx)
                    } else {
                        div()
                            .flex()
                            .flex_row()
                            .child(div().flex_1())
                            .children(controls::dictation_button(
                                &self.dictation,
                                target.clone(),
                                deliver,
                                cx,
                            ))
                            .into_any_element()
                    }),
            )
    }
}

// Notification

struct NotificationCheck {
    sheets: Entity<crate::shell::Sheets>,
    outcome: Option<String>,
    _posting: Task<()>,
}

impl NotificationCheck {
    fn new(sheets: Entity<crate::shell::Sheets>, cx: &mut Context<Self>) -> Self {
        notifications::on_open(cx, |id, response, _| {
            tracing::info!(id, ?response, "notification opened")
        });
        let posting = cx.spawn(async move |this, cx| {
            let allowed = cx.update(notifications::request_permission).await;
            let posted = cx.update(|cx| {
                notifications::post(
                    LocalNotification {
                        id: "bridge-check".into(),
                        title: "Chro".into(),
                        body: "Agent finished: Fix the build".into(),
                        thread: Some("bridge-check".into()),
                        ..Default::default()
                    },
                    cx,
                )
            });
            let outcome = match posted.await {
                Posted::Shown => format!("Posted (allowed: {allowed})"),
                Posted::Disabled => "Notifications are off on this phone".into(),
                Posted::Refused(reason) => format!("Refused: {reason}"),
            };
            let _ = this.update(cx, |this, cx| {
                this.outcome = Some(outcome);
                cx.notify();
            });
        });
        Self {
            sheets,
            outcome: None,
            _posting: posting,
        }
    }
}

impl Render for NotificationCheck {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header("Notification", &self.sheets, cx))
            .child(line(
                self.outcome.clone().unwrap_or_else(|| "Asking…".into()),
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_check_names() {
        assert_eq!(BridgeCheck::parse("web"), Some(BridgeCheck::Web));
        assert_eq!(
            BridgeCheck::parse("notification"),
            Some(BridgeCheck::Notification)
        );
        assert_eq!(BridgeCheck::parse("camera"), None);
    }
}

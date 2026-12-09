//! The gallery as a pushed screen (SwiftUI app: Gallery/;
//! gallery/gallery-panel.tsx): the renderable images and videos of a run's
//! worktree (with a session) or the project's main checkout. A tile opens the
//! file in the editor's viewer; a video's tile shows its first frame.
use crate::bridge::media::first_frame;
use crate::screens::diff::image_of;
use crate::screens::dock::Panels;
use crate::services::checkout::CheckoutScope;
use crate::services::files::file_name;
use crate::services::gallery::{self, MediaItem, MediaKind, MediaListing};
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, nav_bar};
use gpui::{
    canvas, div, img, prelude::*, px, Bounds, Context, Image, ImageFormat, IntoElement, Pixels,
    SharedString, Task, Window,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Loading,
    Ready,
    Error,
}

#[derive(Clone)]
enum Thumbnail {
    Loading,
    Image(Arc<Image>),
    Unavailable,
}

pub struct GalleryScreen {
    panels: Rc<Panels>,
    project_id: String,
    session_id: Option<String>,
    status: Status,
    listing: MediaListing,
    thumbnails: HashMap<String, Thumbnail>,
    width: Pixels,
    load: Option<Task<()>>,
}

impl GalleryScreen {
    pub fn new(
        panels: Rc<Panels>,
        project_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut screen = Self {
            panels,
            project_id,
            session_id,
            status: Status::Loading,
            listing: MediaListing::default(),
            thumbnails: HashMap::new(),
            width: px(0.),
            load: None,
        };
        screen.reload(cx);
        screen
    }

    fn scope(&self) -> CheckoutScope {
        match &self.session_id {
            Some(session) => CheckoutScope::Run(session.clone()),
            None => CheckoutScope::Project(self.project_id.clone()),
        }
    }

    /// Loads the listing; a newer load replaces a slower older one.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.status = Status::Loading;
        // The grid never shows another load's media while loading.
        self.listing = MediaListing::default();
        let (panels, scope) = (self.panels.clone(), self.scope());
        self.load = Some(cx.spawn(async move |this, cx| {
            let result = panels.gallery.media(&scope, gallery::LIMIT).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(listing) => {
                        this.listing = listing;
                        this.status = Status::Ready;
                    }
                    Err(_) => this.status = Status::Error,
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn thumbnail(&mut self, item: &MediaItem, cx: &mut Context<Self>) -> Thumbnail {
        if let Some(thumbnail) = self.thumbnails.get(&item.relative_path) {
            return thumbnail.clone();
        }
        let (panels, scope, path) = (
            self.panels.clone(),
            self.scope(),
            item.relative_path.clone(),
        );
        let video = item.kind == MediaKind::Video;
        cx.spawn(async move |this, cx| {
            let data = panels.gallery.media_data(&scope, &path).await.ok();
            let image = match data {
                // A video shows its first frame under the play badge.
                Some((bytes, _)) if video => {
                    let frame = cx
                        .update(|cx| first_frame(bytes, file_name(&path), cx))
                        .await;
                    frame.map(|jpeg| Arc::new(Image::from_bytes(ImageFormat::Jpeg, jpeg)))
                }
                Some((bytes, _)) => image_of(&path, bytes),
                None => None,
            };
            this.update(cx, |this, cx| {
                let thumbnail = image.map_or(Thumbnail::Unavailable, Thumbnail::Image);
                this.thumbnails.insert(path, thumbnail);
                cx.notify();
            })
            .ok();
        })
        .detach();
        let thumbnail = Thumbnail::Loading;
        self.thumbnails
            .insert(item.relative_path.clone(), thumbnail.clone());
        thumbnail
    }

    fn header(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let count = (self.status == Status::Ready && !self.listing.items.is_empty())
            .then(|| gallery::count_label(&self.listing));
        div()
            .flex()
            .flex_row()
            .items_center()
            .pl(px(16.))
            .pr(px(8.))
            .h(px(44.))
            .when_some(count, |row, count| {
                row.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .opacity(0.6)
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(icon("images", 16., p.t300))
                        .child(count),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("refresh-gallery")
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if self.status == Status::Loading {
                            "loader-circle"
                        } else {
                            "refresh-cw"
                        },
                        17.,
                        p.t300,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
    }

    fn center_message(
        &self,
        glyph: &'static str,
        text: &'static str,
        retry: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .text_color(p.t300)
            .child(div().opacity(0.5).child(icon(glyph, 24., p.t300)))
            .child(div().text_style(TextStyle::new(15.)).child(text))
            .when(retry, |c| {
                c.child(
                    div()
                        .id("retry-gallery")
                        .px(px(14.))
                        .min_h(px(44.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.border)
                        .text_style(TextStyle::new(13.))
                        .text_color(p.fg)
                        .child("Retry")
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
            })
    }

    fn grid(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let columns = gallery::columns(f32::from(self.width) - 32.);
        let tile = ((f32::from(self.width) - 32. - gallery::GAP * (columns as f32 - 1.))
            / columns as f32)
            .max(1.);
        let items = self.listing.items.clone();
        let mut rows = div()
            .flex()
            .flex_col()
            .gap(px(gallery::GAP))
            .px(px(16.))
            .pb(px(24.));
        for chunk in items.chunks(columns) {
            let mut row = div().flex().flex_row().gap(px(gallery::GAP));
            for item in chunk {
                let artwork = match self.thumbnail(item, cx) {
                    Thumbnail::Image(image) => img(image)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element(),
                    Thumbnail::Loading | Thumbnail::Unavailable => {
                        div().size_full().bg(p.bg80).into_any_element()
                    }
                };
                let mut fill = p.bg;
                fill.a = 0.4;
                let location = FileLocation {
                    project_id: self.project_id.clone(),
                    session_id: self.session_id.clone(),
                    path: item.relative_path.clone(),
                    line: None,
                };
                row = row.child(
                    div()
                        .id(SharedString::from(format!("tile:{}", item.relative_path)))
                        .relative()
                        .size(px(tile))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .bg(fill)
                        .border_1()
                        .border_color(p.border)
                        .child(artwork)
                        .when(item.kind == MediaKind::Video, |t| {
                            t.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(px(36.))
                                            .rounded_full()
                                            .bg(gpui::hsla(0., 0., 0., 0.45))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(div().pl(px(1.)).child(icon(
                                                "play",
                                                16.,
                                                gpui::white(),
                                            ))),
                                    ),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.panels
                                .open(PanelRoute::File(location.clone()), window, cx)
                        })),
                );
            }
            rows = rows.child(row);
        }
        div()
            .id("gallery-grid")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(rows)
    }
}

impl Render for GalleryScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panels = self.panels.clone();
        let header = self.header(cx);
        let content = match self.status {
            Status::Error => self
                .center_message("image-off", "Could not load media.", true, cx)
                .into_any_element(),
            Status::Ready if self.listing.items.is_empty() => self
                .center_message("images", "No images or videos yet.", false, cx)
                .into_any_element(),
            Status::Ready | Status::Loading => self.grid(cx).into_any_element(),
        };
        let this = cx.entity().downgrade();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(nav_bar(
                "Gallery",
                Some(Box::new(move |_, cx| panels.back(cx))),
                None,
                cx,
            ))
            .child(header)
            .when(
                self.status == Status::Ready && self.listing.truncated,
                |c| {
                    c.child(
                        div()
                            .px(px(16.))
                            .pb(px(8.))
                            .opacity(0.6)
                            .text_style(TextStyle::new(12.5))
                            .text_color(p.t300)
                            .child(gallery::truncation_notice()),
                    )
                },
            )
            .child(content)
            // Measures the screen's width for the grid's columns.
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, cx| {
                        this.update(cx, |this, cx| {
                            if this.width != bounds.size.width {
                                this.width = bounds.size.width;
                                cx.notify();
                            }
                        })
                        .ok();
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
    }
}

//! The gallery as a pushed screen: the renderable images and videos of a
//! run's worktree (with a session) or the project's main checkout, three
//! square tiles across under All / Images / Videos. A tile opens the file in
//! the editor's viewer; a video's tile shows its first frame and length.
use crate::bridge::media::{duration_label, video_poster};
use crate::screens::diff::image_of;
use crate::screens::dock::Panels;
use crate::services::checkout::CheckoutScope;
use crate::services::files::file_name;
use crate::services::gallery::{self, MediaFilter, MediaItem, MediaKind, MediaListing};
use crate::shell::{FileLocation, PanelRoute, Sheets};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::floating_bar::{self, glass_circle, title_block};
use crate::ui::menu::{self, MenuChoice};
use crate::ui::segmented::{segmented, Segment};
use crate::ui::{icon, sheet_header};
use gpui::{
    canvas, div, img, prelude::*, px, AnyView, Bounds, Context, Entity, Image, ImageFormat,
    IntoElement, Pixels, SharedString, Task, WeakEntity, Window,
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
    /// The picture, and a video's length.
    Image(Arc<Image>, Option<f64>),
    Unavailable,
}

pub struct GalleryScreen {
    panels: Rc<Panels>,
    project_id: String,
    session_id: Option<String>,
    status: Status,
    listing: MediaListing,
    thumbnails: HashMap<String, Thumbnail>,
    filter: MediaFilter,
    /// `project · branch` under the title, once both are known.
    place: Option<String>,
    width: Pixels,
    load: Option<Task<()>>,
    _place: Task<()>,
}

impl GalleryScreen {
    pub fn new(
        panels: Rc<Panels>,
        project_id: String,
        session_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = match &session_id {
            Some(session) => CheckoutScope::Run(session.clone()),
            None => CheckoutScope::Project(project_id.clone()),
        };
        let place = {
            let (panels, project_id) = (panels.clone(), project_id.clone());
            cx.spawn(async move |this, cx| {
                let name = panels.files.project_name(&project_id).await.ok();
                let branch = panels
                    .source_control
                    .status(&scope)
                    .await
                    .ok()
                    .and_then(|status| status.current_branch);
                let place = match (name.filter(|n| !n.is_empty()), branch) {
                    (Some(name), Some(branch)) => Some(format!("{name} · {branch}")),
                    (name, branch) => name.or(branch),
                };
                this.update(cx, |this, cx| {
                    this.place = place;
                    cx.notify();
                })
                .ok();
            })
        };
        let mut screen = Self {
            panels,
            project_id,
            session_id,
            status: Status::Loading,
            listing: MediaListing::default(),
            thumbnails: HashMap::new(),
            filter: MediaFilter::All,
            place: None,
            width: px(0.),
            load: None,
            _place: place,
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
            let thumbnail = match data {
                // A video shows its first frame and its length.
                Some((bytes, _)) if video => cx
                    .update(|cx| video_poster(bytes, file_name(&path), cx))
                    .await
                    .map(|poster| {
                        let frame = Arc::new(Image::from_bytes(ImageFormat::Jpeg, poster.jpeg));
                        Thumbnail::Image(frame, poster.seconds)
                    }),
                Some((bytes, _)) => {
                    image_of(&path, bytes).map(|image| Thumbnail::Image(image, None))
                }
                None => None,
            };
            this.update(cx, |this, cx| {
                let thumbnail = thumbnail.unwrap_or(Thumbnail::Unavailable);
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

    /// The "…" sheet: load the media again.
    fn show_menu(&mut self, cx: &mut Context<Self>) {
        let sheets = self.panels.shell.sheets.clone();
        let screen = cx.entity().downgrade();
        let view: AnyView = cx
            .new(|_| GalleryMenu {
                screen,
                sheets: sheets.clone(),
            })
            .into();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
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
            .pt(px(80.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .text_color(p.t300)
            .child(icon(glyph, 24., p.t400))
            .child(div().text_style(TextStyle::new(15.)).child(text))
            .when(retry, |c| {
                c.child(
                    div()
                        .id("retry-gallery")
                        .px(px(18.))
                        .h(px(44.))
                        .flex()
                        .items_center()
                        .rounded(px(22.))
                        .bg(crate::ui::elevation::control_fill(cx))
                        .text_style(TextStyle::new(15.).weight(600.))
                        .text_color(p.fg)
                        .child("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                )
            })
    }

    /// `.grid3`: three square tiles across, 2pt apart, edge to edge.
    fn grid(&mut self, items: &[MediaItem], cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let columns = gallery::COLUMNS;
        let tile = ((f32::from(self.width) - gallery::GAP * (columns as f32 - 1.))
            / columns as f32)
            .max(1.);
        let mut rows = div().flex().flex_col().gap(px(gallery::GAP));
        for chunk in items.chunks(columns) {
            let mut row = div().flex().flex_row().gap(px(gallery::GAP));
            for item in chunk {
                let (artwork, length) = match self.thumbnail(item, cx) {
                    Thumbnail::Image(image, length) => (
                        img(image)
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover)
                            .into_any_element(),
                        length,
                    ),
                    Thumbnail::Loading | Thumbnail::Unavailable => {
                        (div().size_full().into_any_element(), None)
                    }
                };
                let location = FileLocation {
                    project_id: self.project_id.clone(),
                    session_id: self.session_id.clone(),
                    path: item.relative_path.clone(),
                    line: None,
                };
                let video = item.kind == MediaKind::Video;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("tile:{}", item.relative_path)))
                        .relative()
                        .size(px(tile))
                        .overflow_hidden()
                        .bg(p.muted)
                        .child(artwork)
                        .when(video, |t| {
                            t.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .h(gpui::relative(0.4))
                                    .bg(gpui::linear_gradient(
                                        180.,
                                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.),
                                        gpui::linear_color_stop(gpui::hsla(0., 0., 0., 0.45), 1.),
                                    )),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .right(px(5.))
                                    .bottom(px(4.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(2.))
                                    .text_style(TextStyle::new(11.).weight(650.))
                                    .text_color(gpui::white())
                                    .child(icon("play", 10., gpui::white()))
                                    .children(length.map(duration_label)),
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
        rows
    }
}

impl Render for GalleryScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panels = self.panels.clone();
        let filter = self.filter;
        let shown: Vec<MediaItem> = self
            .listing
            .items
            .iter()
            .filter(|item| filter.matches(item.kind))
            .cloned()
            .collect();
        let screen = cx.entity().downgrade();
        let switch = segmented(
            "gallery-filter",
            filter,
            vec![
                Segment::new(MediaFilter::All, "All"),
                Segment::new(MediaFilter::Images, "Images"),
                Segment::new(MediaFilter::Videos, "Videos"),
            ],
            move |filter, _, cx| {
                screen
                    .update(cx, |this, cx| {
                        this.filter = filter;
                        cx.notify();
                    })
                    .ok();
            },
            cx,
        )
        .mx(px(16.));
        let ready = self.status == Status::Ready;
        let content = match self.status {
            Status::Error => self
                .center_message("image-off", "Could not load media.", true, cx)
                .into_any_element(),
            Status::Ready if shown.is_empty() => self
                .center_message("images", "No images or videos yet.", false, cx)
                .into_any_element(),
            Status::Ready | Status::Loading => self.grid(&shown, cx).into_any_element(),
        };
        let summary = (ready && !shown.is_empty()).then(|| {
            let refs: Vec<&MediaItem> = shown.iter().collect();
            gallery::summary(&refs, self.listing.truncated && filter == MediaFilter::All)
        });
        let this = cx.entity().downgrade();
        div()
            .relative()
            .size_full()
            .bg(p.bg)
            .child(
                div()
                    .id("gallery-grid")
                    .size_full()
                    .overflow_y_scroll()
                    .pt(px(floating_bar::HEIGHT + 8.))
                    .pb(px(24.))
                    .flex()
                    .flex_col()
                    .child(switch)
                    .children(summary.map(|summary| {
                        div()
                            .px(px(16.))
                            .pt(px(10.))
                            .text_style(TextStyle::new(12.5))
                            .text_color(p.t300)
                            .child(summary)
                    }))
                    .when(ready && self.listing.truncated, |c| {
                        c.child(
                            div()
                                .px(px(16.))
                                .pt(px(2.))
                                .text_style(TextStyle::new(12.5))
                                .text_color(p.t400)
                                .child(gallery::truncation_notice()),
                        )
                    })
                    .child(div().pt(px(12.)).child(content)),
            )
            .child(floating_bar::top_fade(px(floating_bar::HEIGHT), cx))
            .child(floating_bar::floating_bar(
                "gallery-bar",
                Box::new(move |_, cx| panels.back(cx)),
                title_block("Gallery", self.place.clone().unwrap_or_default(), cx),
                Some(
                    glass_circle("gallery-more", "ellipsis", 19., cx)
                        .on_click(cx.listener(|this, _, _, cx| this.show_menu(cx)))
                        .into_any_element(),
                ),
                cx,
            ))
            // Measures the screen's width for the tiles.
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

/// The gallery's "…" sheet.
struct GalleryMenu {
    screen: WeakEntity<GalleryScreen>,
    sheets: Entity<Sheets>,
}

impl Render for GalleryMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _, _, cx| this.sheets.update(cx, |s, cx| s.dismiss(cx)));
        let (screen, sheets) = (self.screen.clone(), self.sheets.clone());
        let refresh = MenuChoice::new("gallery-refresh", "Refresh")
            .icon("refresh-cw")
            .on_click(move |_, _, cx| {
                sheets.update(cx, |s, cx| s.dismiss(cx));
                screen.update(cx, |screen, cx| screen.reload(cx)).ok();
            });
        div()
            .line_height(gpui::relative(menu::NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Gallery", close, cx))
            .child(menu::menu([refresh.into_any_element()]))
    }
}

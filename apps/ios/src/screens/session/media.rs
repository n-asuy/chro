//! What a reply's text names, on the session screen: path links that open the
//! file or the dock, the images a reply shows (side by side when several
//! follow one another), its videos as their first frame and length, its
//! Mermaid diagrams, and the full-screen viewers of an image and a diagram.
use super::artifact::{self, Kind};
use super::colors::alpha;
use super::markdown::InlineImage;
use super::markdown::ReplyHost;
use super::SessionScreen;
use crate::bridge::diagram::{DiagramAppearance, DiagramRenderer, DiagramRequest};
use crate::bridge::image_viewer::ViewerImage;
use crate::bridge::media::{duration_label, play_full_screen, video_poster};
use crate::screens::dock::{self, DockContext, DockPanel, Panels};
use crate::services::conversation::images::{fitted_size, image_size, ReplyImage, ReplyImages};
use crate::services::conversation::links::{Answer, ImageSource, PathLinks, PathTarget};
use crate::services::editor::ViewerKind;
use crate::services::files::file_name;
use crate::services::skills::{self, SkillCatalog, SkillsService};
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{Appearance, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::icon;
use gpui::{
    div, img, prelude::*, px, AnyElement, App, Context, Image, ImageFormat, ObjectFit,
    SharedString, WeakEntity, Window,
};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

/// markdown.tsx waits for streamed text to settle before asking about what it names.
const SETTLE: Duration = Duration::from_millis(150);

/// One session's media: path resolution, images and diagrams, kept while the
/// screen shows the session.
pub struct SessionMedia {
    me: Weak<SessionMedia>,
    pub links: PathLinks,
    /// The skills the prompts name, listed only once a prompt names one.
    pub skills: SkillCatalog,
    pub images: ReplyImages,
    panels: Option<Rc<Panels>>,
    screen: WeakEntity<SessionScreen>,
    state: RefCell<MediaState>,
    artifact_slot: futures::lock::Mutex<()>,
    /// The text column's width, for images drawn at their own size.
    pub column: Cell<f32>,
    /// The screen's pixels per point, for diagrams drawn as images.
    pub scale: Cell<f32>,
}

#[derive(Default)]
struct MediaState {
    wanted_paths: Vec<String>,
    /// Attachments' paths, asked about whatever their shape.
    wanted_attached: Vec<String>,
    /// A prompt names a skill: the skills are listed.
    wants_skills: bool,
    wanted_images: Vec<ImageSource>,
    wanted_diagrams: Vec<PreviewRequest>,
    /// Asked for and waiting out the settle delay.
    scheduled: HashSet<String>,
    diagrams: HashMap<PreviewRequest, DiagramShown>,
    /// Diagram blocks switched to their source.
    raw: HashSet<String>,
    /// Images decoded for drawing, by source, with the bytes they came from.
    decoded: HashMap<String, (Arc<Vec<u8>>, Arc<Image>)>,
    /// Videos whose first frame is wanted, with their bytes.
    wanted_posters: Vec<(String, Arc<Vec<u8>>)>,
    /// Each video's first frame and length, by source; None while reading.
    posters: HashMap<String, Option<Poster>>,
}

/// A video's first frame, decoded, and its length; no frame when it cannot be read.
#[derive(Clone)]
struct Poster {
    frame: Option<Arc<Image>>,
    seconds: Option<f64>,
}

/// `.media2`: tiles of 4:5, side by side up to three, 6pt apart.
const TILE_COLUMNS: usize = 3;
const TILE_GAP: f32 = 6.;

#[derive(Clone, Eq, Hash, PartialEq)]
enum PreviewRequest {
    Mermaid(DiagramRequest),
    Artifact(Kind, String),
}

#[derive(Clone)]
enum DiagramShown {
    Drawing,
    Drawn {
        width: f32,
        height: f32,
        image: Arc<Image>,
    },
    Failed,
}

/// A full-screen view above the conversation.
pub enum Viewer {
    /// An image attached to a prompt.
    PromptImage {
        name: String,
        image: Option<Arc<Image>>,
        failed: bool,
    },
    /// An expanded diagram, at a zoom.
    Diagram {
        image: Arc<Image>,
        width: f32,
        height: f32,
        zoom: f32,
    },
}

/// What a prompt's mention or pill opens.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptLink {
    /// A file on its screen, a folder in the dock's Files.
    Path(PathTarget),
    /// A registered skill's instructions, read only.
    Skill(server_contract::SkillSummary),
}

/// The diagram viewer's zoom steps (ViewerZoom.diagram).
const DIAGRAM_ZOOM: (f32, f32, f32) = (0.25, 5., 0.25);

impl SessionMedia {
    pub fn new(
        links: PathLinks,
        panels: Option<Rc<Panels>>,
        screen: WeakEntity<SessionScreen>,
    ) -> Rc<Self> {
        let skills = SkillCatalog::new(
            SkillsService::new(links.calls().clone()),
            links.scope().project_id.clone(),
        );
        Rc::new_cyclic(|me| Self {
            me: me.clone(),
            images: ReplyImages::new(links.clone()),
            skills,
            links,
            panels,
            screen,
            state: RefCell::default(),
            artifact_slot: futures::lock::Mutex::new(()),
            column: Cell::new(320.),
            scale: Cell::new(2.),
        })
    }

    fn rc(&self) -> Rc<Self> {
        self.me
            .upgrade()
            .expect("the media is alive while it draws")
    }

    /// What a path opens, once known; None where files cannot be opened.
    pub fn path_target_of(&self, text: &str) -> Option<PathTarget> {
        self.panels.as_ref()?;
        self.links.target(text)
    }

    /// Asks for what the text of a row names: its path candidates.
    pub fn want_paths(&self, paths: Vec<String>) {
        self.state.borrow_mut().wanted_paths.extend(paths);
    }

    /// Asks for what a prompt names: the spellings of its text's mentions,
    /// its attached files and folders, and the skills when it names one.
    /// Nothing is read beyond whether each exists.
    pub fn want_prompt(&self, spellings: Vec<String>, attached: Vec<String>, names_skills: bool) {
        let mut state = self.state.borrow_mut();
        state.wanted_paths.extend(spellings);
        state.wanted_attached.extend(attached);
        state.wants_skills |= names_skills;
    }

    /// What a mention spelled `spelling` opens, once known: a file or folder
    /// of the checkouts, else a registered skill's `SKILL.md`.
    pub fn mention_link(&self, spelling: &str) -> Option<PromptLink> {
        if let Some(target) = self.path_target_of(spelling) {
            return Some(PromptLink::Path(target));
        }
        self.panels.as_ref()?;
        let skills = self.skills.skills()?;
        skills::skill_for_path(spelling, &skills).map(|s| PromptLink::Skill(s.clone()))
    }

    /// What an attached file or folder opens, once known.
    pub fn attached_link(&self, path: &str) -> Option<PromptLink> {
        self.panels.as_ref()?;
        self.links
            .attached(path)
            .found()
            .cloned()
            .map(PromptLink::Path)
    }

    /// What a skill pill opens, once the skills are listed.
    pub fn skill_link(&self, id: &str, name: &str) -> Option<PromptLink> {
        self.panels.as_ref()?;
        let skills = self.skills.skills()?;
        skills::skill_for_pill(id, name, &skills).map(|s| PromptLink::Skill(s.clone()))
    }

    /// Opens a prompt's link; Back returns to the conversation where it was.
    pub fn open_link(&self, link: PromptLink, window: &mut Window, cx: &mut App) {
        match link {
            PromptLink::Path(target) => self.open(target, window, cx),
            PromptLink::Skill(skill) => {
                if let Some(panels) = &self.panels {
                    panels.open(
                        PanelRoute::Skill {
                            project_id: self.skills.project_id().to_owned(),
                            id: skill.id,
                        },
                        window,
                        cx,
                    );
                }
            }
        }
    }

    /// Opens what a path link names: a file on its screen, a folder in the dock's Files.
    pub fn open(&self, target: PathTarget, window: &mut Window, cx: &mut App) {
        let Some(panels) = &self.panels else {
            return;
        };
        if target.is_directory {
            let mut context = DockContext::new(
                target.project_id.clone(),
                target.session_id.clone(),
                Some(DockPanel::Files),
            );
            context.reveal_path = Some(target.path);
            dock::present(panels, context, cx);
        } else {
            panels.open_file(
                FileLocation {
                    project_id: target.project_id,
                    session_id: target.session_id,
                    path: target.path,
                    line: target.line,
                },
                window,
                cx,
            );
        }
    }

    /// Starts what the rows drawn since the last call asked for: path probes
    /// and image loads after the settle delay, diagrams at once.
    pub fn flush(&self, cx: &mut Context<SessionScreen>) {
        let (paths, attached, wants_skills, images, diagrams, posters) = {
            let mut state = self.state.borrow_mut();
            let mut paths: Vec<String> = std::mem::take(&mut state.wanted_paths)
                .into_iter()
                .filter(|p| matches!(self.links.resolution(p), Answer::Unknown))
                .collect();
            paths.retain(|p| state.scheduled.insert(format!("p:{p}")));
            let mut attached: Vec<String> = std::mem::take(&mut state.wanted_attached)
                .into_iter()
                .filter(|p| matches!(self.links.attached(p), Answer::Unknown))
                .collect();
            attached.retain(|p| state.scheduled.insert(format!("a:{p}")));
            let wants_skills = std::mem::take(&mut state.wants_skills)
                && self.skills.skills().is_none()
                && state.scheduled.insert("s".to_owned());
            let mut images: Vec<ImageSource> = std::mem::take(&mut state.wanted_images)
                .into_iter()
                .filter(|s| matches!(self.images.image(s), Answer::Unknown))
                .collect();
            images.retain(|s| state.scheduled.insert(format!("i:{s:?}")));
            let mut diagrams: Vec<PreviewRequest> = Vec::new();
            for request in std::mem::take(&mut state.wanted_diagrams) {
                if !state.diagrams.contains_key(&request) {
                    state
                        .diagrams
                        .insert(request.clone(), DiagramShown::Drawing);
                    diagrams.push(request);
                }
            }
            let mut posters = Vec::new();
            for (source, bytes) in std::mem::take(&mut state.wanted_posters) {
                if !state.posters.contains_key(&source) {
                    state.posters.insert(source.clone(), None);
                    posters.push((source, bytes));
                }
            }
            (paths, attached, wants_skills, images, diagrams, posters)
        };
        if !paths.is_empty() || !attached.is_empty() || wants_skills || !images.is_empty() {
            let media = self.rc();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SETTLE).await;
                {
                    let mut state = media.state.borrow_mut();
                    for path in &paths {
                        state.scheduled.remove(&format!("p:{path}"));
                    }
                    for path in &attached {
                        state.scheduled.remove(&format!("a:{path}"));
                    }
                    if wants_skills {
                        state.scheduled.remove("s");
                    }
                    for image in &images {
                        state.scheduled.remove(&format!("i:{image:?}"));
                    }
                }
                let located = media.links.resolve(paths);
                let found = media.links.resolve_attached(attached);
                let listed = wants_skills.then(|| media.skills.load()).flatten();
                let loaded = media.images.resolve(images);
                // A pending request or a retry delay can leave no work. Do
                // not remeasure and schedule the same empty pass forever.
                if located.is_none() && found.is_none() && listed.is_none() && loaded.is_none() {
                    return;
                }
                if let Some(located) = located {
                    located.await;
                }
                if let Some(found) = found {
                    found.await;
                }
                if let Some(listed) = listed {
                    listed.await;
                }
                if let Some(loaded) = loaded {
                    loaded.await;
                }
                this.update(cx, |this, cx| this.media_arrived(cx)).ok();
            })
            .detach();
        }
        for (source, bytes) in posters {
            let media = self.rc();
            cx.spawn(async move |this, cx| {
                let Ok(reading) = this.update(cx, |_, cx| {
                    video_poster(bytes.to_vec(), file_name(&source), cx)
                }) else {
                    return;
                };
                let poster = reading.await;
                let poster = Poster {
                    seconds: poster.as_ref().and_then(|p| p.seconds),
                    frame: poster.map(|p| Arc::new(Image::from_bytes(ImageFormat::Jpeg, p.jpeg))),
                };
                media
                    .state
                    .borrow_mut()
                    .posters
                    .insert(source, Some(poster));
                this.update(cx, |this, cx| this.media_arrived(cx)).ok();
            })
            .detach();
        }
        let scale = self.scale.get();
        for request in diagrams {
            let media = self.rc();
            cx.spawn(async move |this, cx| {
                let result = match &request {
                    PreviewRequest::Mermaid(request) => {
                        let Ok(drawing) = this.update(cx, |_, cx| {
                            DiagramRenderer::shared(cx).update(cx, |renderer, cx| {
                                renderer.diagram(request.clone(), Rc::new(|_| 0.), cx)
                            })
                        }) else {
                            return;
                        };
                        drawing.await.ok()
                    }
                    PreviewRequest::Artifact(kind, source) => {
                        // Never launch a web process per fence simultaneously.
                        let _slot = media.artifact_slot.lock().await;
                        let Ok(drawing) =
                            this.update(cx, |_, cx| artifact::draw(*kind, source.clone(), cx))
                        else {
                            return;
                        };
                        let timer = cx.background_executor().timer(Duration::from_secs(10));
                        match futures::future::select(Box::pin(drawing), Box::pin(timer)).await {
                            futures::future::Either::Left((diagram, _)) => diagram,
                            futures::future::Either::Right(_) => None,
                        }
                    }
                };
                let shown = result
                    .and_then(|diagram| {
                        let scale = if matches!(request, PreviewRequest::Artifact(..)) {
                            // Bound the temporary bitmap even for very tall pages.
                            scale.min((4_000_000. / (diagram.width * diagram.height)).sqrt() as f32)
                        } else {
                            scale
                        };
                        diagram.image(scale).ok().map(|image| DiagramShown::Drawn {
                            width: diagram.width as f32,
                            height: diagram.height as f32,
                            image,
                        })
                    })
                    .unwrap_or(DiagramShown::Failed);
                media.state.borrow_mut().diagrams.insert(request, shown);
                this.update(cx, |this, cx| this.media_arrived(cx)).ok();
            })
            .detach();
        }
    }

    /// Leaving the conversation lets its image bytes go.
    pub fn forget(&self) {
        self.images.forget();
        let mut state = self.state.borrow_mut();
        state.decoded.clear();
        state.posters.clear();
        state
            .diagrams
            .retain(|key, _| matches!(key, PreviewRequest::Mermaid(_)));
    }

    fn appearance(cx: &App) -> DiagramAppearance {
        match cx.global::<Theme>().appearance {
            Appearance::Light => DiagramAppearance::Light,
            Appearance::Dark => DiagramAppearance::Dark,
        }
    }

    /// An image an agent wrote into its reply (markdown.tsx `MarkdownImage`):
    /// shown at reading size, since it is the content rather than a reference to it.
    fn image(&self, id: &str, alt: &str, source: &str, cx: &App) -> AnyElement {
        let parsed = ImageSource::of(source);
        let label = ImageSource::chip_label(alt, source);
        let answer = self.images.image(&parsed);
        if let ImageSource::Relative(path) = &parsed {
            self.state.borrow_mut().wanted_paths.push(path.clone());
        }
        match answer {
            Answer::Unknown => {
                self.state.borrow_mut().wanted_images.push(parsed);
                chip(ChipThumb::Loading, &label, None, cx)
            }
            Answer::Missing => chip(ChipThumb::Missing, &label, None, cx),
            Answer::Found(image) => {
                let Some(decoded) = self.decoded(source, &image) else {
                    return chip(ChipThumb::Missing, &label, None, cx);
                };
                if matches!(parsed, ImageSource::Attached(_)) {
                    let name = image
                        .file_name
                        .as_deref()
                        .map(|n| ImageSource::chip_label("", n))
                        .unwrap_or(label);
                    let format = image.format.as_deref().map(str::to_uppercase);
                    let screen = self.screen.clone();
                    return div()
                        .id(SharedString::from(format!("reply-attachment-{id}")))
                        .child(chip(ChipThumb::Image(decoded.clone()), &name, format, cx))
                        .on_click(move |_, window, cx| {
                            review_images(
                                &screen,
                                vec![viewed(&decoded, Some(name.clone()))],
                                0,
                                window,
                                cx,
                            );
                        })
                        .into_any_element();
                }
                let Some(size) = image_size(&image.data) else {
                    return chip(ChipThumb::Missing, &label, None, cx);
                };
                let (width, height) = fitted_size(size, self.column.get());
                let p = cx.palette();
                let picture = div()
                    .id(SharedString::from(format!("reply-image-{id}")))
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(alpha(p.border, 0.5))
                    .child(
                        img(decoded.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    );
                let media = self.rc();
                let target = image.target.filter(|_| self.panels.is_some());
                let name = file_name(source).to_owned();
                picture
                    .on_click(move |_, window, cx| {
                        let shown = vec![viewed(&decoded, Some(name.clone()))];
                        if !review_images(&media.screen, shown, 0, window, cx) {
                            if let Some(target) = &target {
                                media.open(target.clone(), window, cx);
                            }
                        }
                    })
                    .into_any_element()
            }
        }
    }

    /// `.media2`: several images as 4:5 tiles, three across at most. A tap
    /// opens them all in the viewer, from the one tapped.
    fn tiles(&self, id: &str, images: &[&InlineImage], cx: &App) -> AnyElement {
        let p = cx.palette().clone();
        let columns = images.len().min(TILE_COLUMNS);
        let width =
            ((self.column.get() - TILE_GAP * (columns as f32 - 1.)) / columns as f32).max(1.);
        let loaded: Vec<Option<(Arc<Image>, String)>> = images
            .iter()
            .map(|image| {
                let parsed = ImageSource::of(&image.source);
                if let ImageSource::Relative(path) = &parsed {
                    self.state.borrow_mut().wanted_paths.push(path.clone());
                }
                match self.images.image(&parsed) {
                    Answer::Found(found) => self
                        .decoded(&image.source, &found)
                        .map(|decoded| (decoded, file_name(&image.source).to_owned())),
                    Answer::Unknown => {
                        self.state.borrow_mut().wanted_images.push(parsed);
                        None
                    }
                    Answer::Missing => None,
                }
            })
            .collect();
        let shown: Vec<(Arc<Image>, String)> = loaded.iter().flatten().cloned().collect();
        let mut rows = div().flex().flex_col().gap(px(TILE_GAP));
        for (row, chunk) in loaded.chunks(columns).enumerate() {
            let mut line = div().flex().flex_row().gap(px(TILE_GAP));
            for (column, tile) in chunk.iter().enumerate() {
                let n = row * columns + column;
                let mut cell = div()
                    .id(SharedString::from(format!("reply-tile-{id}.{n}")))
                    .w(px(width))
                    .h(px(width * 1.25))
                    .flex_none()
                    .rounded(px(14.))
                    .overflow_hidden()
                    .bg(p.muted)
                    .border(px(0.5))
                    .border_color(alpha(p.fg, 0.08));
                if let Some((image, _)) = tile {
                    // The viewer starts at this image among those that arrived.
                    let start = loaded[..n].iter().flatten().count();
                    let screen = self.screen.clone();
                    let all = shown.clone();
                    cell = cell
                        .child(img(image.clone()).size_full().object_fit(ObjectFit::Cover))
                        .on_click(move |_, window, cx| {
                            let images = all
                                .iter()
                                .map(|(image, name)| viewed(image, Some(name.clone())))
                                .collect();
                            review_images(&screen, images, start, window, cx);
                        });
                }
                line = line.child(cell);
            }
            rows = rows.child(line);
        }
        rows.into_any_element()
    }

    /// `.vtile`: a video as its first frame with a play button and its
    /// length, its file name under it. A tap plays it in the system player.
    fn video(&self, id: &str, video: &InlineImage, cx: &App) -> AnyElement {
        let p = cx.palette().clone();
        let parsed = ImageSource::of(&video.source);
        if let ImageSource::Relative(path) = &parsed {
            self.state.borrow_mut().wanted_paths.push(path.clone());
        }
        let name = file_name(&video.source).to_owned();
        let bytes = match self.images.image(&parsed) {
            Answer::Found(found) => Some(found.data),
            Answer::Unknown => {
                self.state.borrow_mut().wanted_images.push(parsed);
                None
            }
            Answer::Missing => {
                return chip(ChipThumb::Missing, &name, None, cx);
            }
        };
        let poster = bytes.as_ref().and_then(|bytes| {
            let mut state = self.state.borrow_mut();
            match state.posters.get(&video.source) {
                Some(poster) => poster.clone(),
                None => {
                    state
                        .wanted_posters
                        .push((video.source.clone(), bytes.clone()));
                    None
                }
            }
        });
        let width = self.column.get() * 0.46;
        let (frame, seconds) = poster.map_or((None, None), |p| (p.frame, p.seconds));
        let tile = div()
            .id(SharedString::from(format!("reply-video-{id}")))
            .relative()
            .w(px(width))
            .h(px(width * 16. / 9.))
            .rounded(px(14.))
            .overflow_hidden()
            .bg(p.muted)
            .border(px(0.5))
            .border_color(alpha(p.fg, 0.08))
            .children(frame.map(|frame| img(frame).size_full().object_fit(ObjectFit::Cover)))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        crate::ui::elevation::glass(div(), cx)
                            .size(px(52.))
                            .rounded(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("play", 22., p.fg)),
                    ),
            )
            .children(seconds.map(|seconds| {
                div()
                    .absolute()
                    .right(px(8.))
                    .bottom(px(8.))
                    .px(px(7.))
                    .py(px(1.))
                    .rounded(px(8.))
                    .bg(gpui::hsla(0., 0., 0., 0.45))
                    .text_style(TextStyle::new(12.).weight(600.))
                    .text_color(gpui::white())
                    .child(duration_label(seconds))
            }))
            .when_some(bytes, |tile, bytes| {
                let name = name.clone();
                tile.on_click(move |_, window, _| {
                    play_full_screen(&bytes, &name, window).ok();
                })
            });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(tile)
            .child(
                div()
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(name),
            )
            .into_any_element()
    }

    fn decoded(&self, source: &str, image: &ReplyImage) -> Option<Arc<Image>> {
        let mut state = self.state.borrow_mut();
        if let Some((data, decoded)) = state.decoded.get(source) {
            if Arc::ptr_eq(data, &image.data) {
                return Some(decoded.clone());
            }
        }
        let decoded = Arc::new(Image::from_bytes(
            image_format(&image.data)?,
            image.data.to_vec(),
        ));
        state
            .decoded
            .insert(source.to_owned(), (image.data.clone(), decoded.clone()));
        Some(decoded)
    }

    fn notify(&self, cx: &mut App) {
        self.screen
            .update(cx, |screen, cx| screen.media_arrived(cx))
            .ok();
    }

    /// An image attached to a prompt, small; a tap opens it. None until it has
    /// arrived, and where it cannot be drawn.
    pub fn prompt_thumbnail(&self, id: &str, path: &str, cx: &App) -> Option<AnyElement> {
        const WIDTH: f32 = 96.;
        const MAX_HEIGHT: f32 = 240.;
        let source = ImageSource::of(path);
        let image = match self.images.image(&source) {
            Answer::Found(image) => image,
            Answer::Unknown => {
                self.state.borrow_mut().wanted_images.push(source);
                return None;
            }
            Answer::Missing => return None,
        };
        let decoded = self.decoded(path, &image)?;
        let (width, height) = image_size(&image.data)?;
        let screen = self.screen.clone();
        Some(
            div()
                .id(SharedString::from(format!("prompt-image-{id}")))
                .w(px(WIDTH))
                .h(px((WIDTH * height / width.max(1.)).min(MAX_HEIGHT)))
                .rounded(px(12.))
                .overflow_hidden()
                .border(px(0.5))
                .border_color(cx.palette().border)
                .child(
                    img(decoded.clone())
                        .size_full()
                        .rounded(px(12.))
                        .object_fit(ObjectFit::Cover),
                )
                .on_click(move |_, window, cx| {
                    review_images(&screen, vec![viewed(&decoded, None)], 0, window, cx);
                })
                .into_any_element(),
        )
    }

    /// Opens an attached prompt image on the whole screen.
    pub fn view_prompt_image(&self, name: String, path: String, cx: &mut App) {
        let links = self.links.clone();
        self.screen
            .update(cx, |screen, cx| {
                screen.viewer = Some(Viewer::PromptImage {
                    name,
                    image: None,
                    failed: false,
                });
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let task = links.client().runtime().spawn({
                        let links = links.clone();
                        async move {
                            crate::services::conversation::images::prompt_image(&links, &path).await
                        }
                    });
                    let loaded = task.await.ok().and_then(Result::ok).flatten();
                    this.update(cx, |screen, cx| {
                        if let Some(Viewer::PromptImage { image, failed, .. }) = &mut screen.viewer
                        {
                            match loaded.as_ref().and_then(|i| {
                                Some(Arc::new(Image::from_bytes(
                                    image_format(&i.data)?,
                                    i.data.to_vec(),
                                )))
                            }) {
                                Some(decoded) => *image = Some(decoded),
                                None => *failed = true,
                            }
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            })
            .ok();
    }
}

/// An image as the viewer takes it.
fn viewed(image: &Image, name: Option<String>) -> ViewerImage {
    ViewerImage {
        bytes: image.bytes.clone(),
        name,
    }
}

/// Opens `images` on the whole screen from the one at `start`. Keep the
/// originating conversation as the destination even if the user changes
/// screens while UIKit owns the viewer. Only Attach returns a photo.
fn review_images(
    screen: &WeakEntity<SessionScreen>,
    images: Vec<ViewerImage>,
    start: usize,
    window: &Window,
    cx: &mut App,
) -> bool {
    let Some(task) = crate::bridge::image_viewer::present(images, start, true, window, cx) else {
        return false;
    };
    let screen = screen.clone();
    cx.spawn(async move |cx| {
        if let Some(photo) = task.await {
            let _ = screen.update(cx, |screen, cx| {
                screen.viewer = None;
                screen
                    .composer
                    .update(cx, |composer, cx| composer.attach_photos(vec![photo], cx));
                cx.notify();
            });
        }
    })
    .detach();
    true
}

/// An image's format, from its first bytes.
pub fn image_format(data: &[u8]) -> Option<ImageFormat> {
    Some(if data.starts_with(b"\x89PNG") {
        ImageFormat::Png
    } else if data.starts_with(&[0xFF, 0xD8]) {
        ImageFormat::Jpeg
    } else if data.starts_with(b"GIF8") {
        ImageFormat::Gif
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        ImageFormat::Webp
    } else if data.starts_with(b"BM") {
        ImageFormat::Bmp
    } else if std::str::from_utf8(data).is_ok_and(|text| text.contains("<svg")) {
        ImageFormat::Svg
    } else {
        return None;
    })
}

impl ReplyHost for SessionMedia {
    fn path_target(&self, text: &str) -> Option<PathTarget> {
        self.path_target_of(text)
    }

    fn open_path(&self, target: PathTarget, window: &mut Window, cx: &mut App) {
        self.open(target, window, cx);
    }

    /// Images an agent wrote into its reply: one at reading size, several
    /// side by side, each video as its first frame with its length.
    fn media(&self, id: &str, images: &[&InlineImage], cx: &App) -> AnyElement {
        let (videos, stills): (Vec<&InlineImage>, Vec<&InlineImage>) = images
            .iter()
            .partition(|image| ViewerKind::of(&image.source) == ViewerKind::Video);
        let shown = match stills.as_slice() {
            [] => None,
            [image] => Some(self.image(id, &image.alt, &image.source, cx)),
            stills => Some(self.tiles(id, stills, cx)),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .w_full()
            .children(shown)
            .children(
                videos
                    .iter()
                    .enumerate()
                    .map(|(n, video)| self.video(&format!("{id}.v{n}"), video, cx)),
            )
            .into_any_element()
    }

    /// A diagram in a reply (markdown.tsx `MermaidCodeBlock`): drawn or as its
    /// source, as wide as the text. A tap opens it on the whole screen.
    fn preview(
        &self,
        artifact: Option<Kind>,
        id: &str,
        source: &str,
        shows_source: bool,
        raw: AnyElement,
        cx: &App,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let request = match artifact {
            Some(kind) => PreviewRequest::Artifact(kind, source.to_owned()),
            None => PreviewRequest::Mermaid(DiagramRequest {
                source: source.trim().to_owned(),
                appearance: Self::appearance(cx),
            }),
        };
        let shown = {
            let mut state = self.state.borrow_mut();
            match state.diagrams.get(&request).cloned() {
                _ if artifact.is_some() && source.len() > artifact::MAX_BYTES => {
                    DiagramShown::Failed
                }
                Some(shown) => shown,
                None => {
                    state.wanted_diagrams.push(request.clone());
                    DiagramShown::Drawing
                }
            }
        };
        let picked_raw = self.state.borrow().raw.contains(id);
        let failed = matches!(shown, DiagramShown::Failed);
        let rendered = !(shows_source || picked_raw || (failed && artifact.is_some()));
        let segment = |label: &'static str, on: bool, raw: bool| {
            let media = self.rc();
            let key = id.to_owned();
            div()
                .id(SharedString::from(format!("diagram-{label}-{id}")))
                .px(px(8.))
                .py(px(if artifact.is_some() { 8. } else { 3. }))
                .rounded(px(4.))
                .when(on, |s| s.bg(p.muted))
                .text_style(TextStyle::new(11.))
                .text_color(if on { p.fg } else { p.t300 })
                .child(label)
                .on_click(move |_, _, cx| {
                    {
                        let mut state = media.state.borrow_mut();
                        if raw {
                            state.raw.insert(key.clone());
                        } else {
                            state.raw.remove(&key);
                        }
                    }
                    media.notify(cx);
                })
        };
        let expand = match (&shown, rendered) {
            (
                DiagramShown::Drawn {
                    width,
                    height,
                    image,
                },
                true,
            ) => {
                let (image, width, height) = (image.clone(), *width, *height);
                let screen = self.screen.clone();
                Some(
                    div()
                        .id(SharedString::from(format!("diagram-expand-{id}")))
                        .mr(px(8.))
                        .size(px(if artifact.is_some() { 32. } else { 24. }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .bg(alpha(p.bg, 0.8))
                        .border_1()
                        .border_color(alpha(p.border, 0.6))
                        .child(icon("maximize-2", 14., p.t300))
                        .on_click(move |_, _, cx| {
                            open_diagram(&screen, image.clone(), width, height, cx)
                        }),
                )
            }
            _ => None,
        };
        let copy = artifact.map(|_| {
            let source = source.to_owned();
            div()
                .id(SharedString::from(format!("artifact-copy-{id}")))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .child(icon("copy", 15., p.t300))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(source.clone()));
                })
        });
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .py(px(6.))
            .bg(alpha(p.muted, 0.3))
            .child(
                div()
                    .flex_1()
                    .text_style(TextStyle::new(11.).weight(500.))
                    .text_color(p.t300)
                    .child(artifact.map_or("MERMAID", Kind::label)),
            )
            .children(copy)
            .children(expand)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(4.))
                    .bg(alpha(p.bg, 0.8))
                    .border_1()
                    .border_color(alpha(p.border, 0.6))
                    .child(segment(
                        if artifact.is_some() {
                            "Preview"
                        } else {
                            "Rendered"
                        },
                        rendered,
                        false,
                    ))
                    .child(segment(
                        if artifact.is_some() { "Source" } else { "Raw" },
                        !rendered,
                        true,
                    )),
            );
        let body = if !rendered || failed {
            div().p(px(12.)).child(raw).into_any_element()
        } else {
            match &shown {
                DiagramShown::Drawn {
                    width,
                    height,
                    image,
                } => {
                    let screen = self.screen.clone();
                    let (image, width, height) = (image.clone(), *width, *height);
                    // `min-w-full h-auto`: as wide as the block, however wide it is itself.
                    let column = (self.column.get() - 24.).max(1.);
                    div()
                        .p(px(12.))
                        .child(
                            div()
                                .id(SharedString::from(format!("diagram-{id}")))
                                .w(px(column))
                                .h(px(height * column / width))
                                .child(
                                    img(image.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Contain),
                                )
                                .on_click(move |_, _, cx| {
                                    open_diagram(&screen, image.clone(), width, height, cx)
                                }),
                        )
                        .into_any_element()
                }
                _ => div()
                    .p(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(fluid_ui::spinner::spinner(p.t300, 14.))
                    .child(
                        div()
                            .text_style(TextStyle::new(12.))
                            .text_color(p.t300)
                            .child(if artifact.is_some() {
                                "Rendering preview…"
                            } else {
                                "Rendering diagram..."
                            }),
                    )
                    .into_any_element(),
            }
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .rounded(px(4.))
            .overflow_hidden()
            .bg(alpha(p.muted, 0.2))
            .border_1()
            .border_color(alpha(p.border, 0.5))
            .child(header)
            .child(div().h(px(1.)).bg(alpha(p.border, 0.5)))
            .child(body)
            .when(failed && !picked_raw && !shows_source, |block| {
                block.child(div().h(px(1.)).bg(alpha(p.border, 0.5))).child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .text_style(TextStyle::new(12.))
                        .text_color(p.destructive)
                        .child(if artifact.is_some() {
                            "Preview unavailable. Showing source."
                        } else {
                            "Unable to render Mermaid diagram. Switch to Raw to inspect the source."
                        }),
                )
            })
            .into_any_element()
    }
}

fn open_diagram(
    screen: &WeakEntity<SessionScreen>,
    image: Arc<Image>,
    width: f32,
    height: f32,
    cx: &mut App,
) {
    screen
        .update(cx, |screen, cx| {
            screen.viewer = Some(Viewer::Diagram {
                image,
                width,
                height,
                zoom: 1.,
            });
            cx.notify();
        })
        .ok();
}

enum ChipThumb {
    Loading,
    Missing,
    Image(Arc<Image>),
}

/// Stands in for an image that cannot be shown (yet), or an attached image:
/// a thumbnail with its name (and format).
fn chip(thumb: ChipThumb, label: &str, detail: Option<String>, cx: &App) -> AnyElement {
    let p = cx.palette();
    let thumbnail = match thumb {
        ChipThumb::Loading => fluid_ui::spinner::spinner(p.t300, 20.).into_any_element(),
        ChipThumb::Missing => icon("circle-help", 20., p.t300).into_any_element(),
        ChipThumb::Image(image) => img(image)
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(4.))
        .bg(p.muted)
        .border_1()
        .border_color(p.border)
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .rounded(px(4.))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(thumbnail),
        )
        .child(
            div()
                .max_w(px(120.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_style(TextStyle::new(12.))
                        .text_color(p.t300)
                        .child(label.to_owned()),
                )
                .children(detail.map(|detail| {
                    div()
                        .text_style(TextStyle::new(10.))
                        .text_color(alpha(p.t300, 0.7))
                        .child(detail)
                })),
        )
        .into_any_element()
}

/// The viewer over the whole screen: an attached image on black with Done, or
/// an expanded diagram with its zoom controls.
pub fn viewer(screen: &SessionScreen, cx: &mut Context<SessionScreen>) -> Option<AnyElement> {
    let viewer = screen.viewer.as_ref()?;
    let close = cx.listener(|this, _, _, cx| {
        this.viewer = None;
        cx.notify();
    });
    Some(match viewer {
        Viewer::PromptImage {
            name,
            image,
            failed,
        } => div()
            .id("image-viewer")
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .bg(gpui::black())
            .occlude()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .text_color(gpui::white())
                    .child(
                        div()
                            .flex_1()
                            .pl(px(10.))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(15.))
                            .child(name.clone()),
                    )
                    .children(
                        image
                            .as_ref()
                            .filter(|i| {
                                cfg!(target_os = "ios")
                                    && !matches!(image_format(&i.bytes), Some(ImageFormat::Svg))
                            })
                            .map(|image| {
                                let image = image.clone();
                                let screen = cx.weak_entity();
                                div()
                                    .id("image-viewer-markup")
                                    .min_h(px(44.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .child("Markup")
                                    .on_click(move |_, window, cx| {
                                        review_images(
                                            &screen,
                                            vec![viewed(&image, None)],
                                            0,
                                            window,
                                            cx,
                                        );
                                    })
                            }),
                    )
                    .child(
                        div()
                            .id("image-viewer-done")
                            .min_h(px(44.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .text_style(TextStyle::new(17.).weight(600.))
                            .child("Done")
                            .on_click(close),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match image {
                        Some(image) => img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .into_any_element(),
                        None if !failed => {
                            fluid_ui::spinner::spinner(gpui::white(), 20.).into_any_element()
                        }
                        None => div().into_any_element(),
                    }),
            )
            .into_any_element(),
        Viewer::Diagram {
            image,
            width,
            height,
            zoom,
        } => {
            let appearance = cx.global::<Theme>().appearance;
            let (ground, glyph, glyph_ground) = match appearance {
                Appearance::Light => (gpui::white(), gpui::white(), gpui::hsla(0., 0., 0., 0.6)),
                Appearance::Dark => (
                    gpui::rgb(0x1E1E1E).into(),
                    gpui::rgb(0xE5E5E5).into(),
                    gpui::hsla(0., 0., 1., 0.15),
                ),
            };
            let viewport = screen.list.viewport_bounds().size;
            let fit = (f32::from(viewport.width) / width)
                .min((f32::from(viewport.height) + 160.) / height)
                .min(1.);
            let (shown_w, shown_h) = (width * fit * zoom, height * fit * zoom);
            let (min, max, step) = DIAGRAM_ZOOM;
            let zoom = *zoom;
            let control = |id: &'static str, glyph_name: &'static str, enabled: bool| {
                div()
                    .id(id)
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!enabled, |c| c.opacity(0.4))
                    .child(
                        div()
                            .size(px(36.))
                            .rounded(px(4.))
                            .bg(glyph_ground)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(glyph_name, 16., glyph)),
                    )
            };
            let set_zoom = move |next: f32| {
                move |this: &mut SessionScreen,
                      _: &gpui::ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<SessionScreen>| {
                    if let Some(Viewer::Diagram { zoom, .. }) = &mut this.viewer {
                        *zoom = next.clamp(min, max);
                        cx.notify();
                    }
                }
            };
            div()
                .id("diagram-viewer")
                .absolute()
                .inset_0()
                .bg(ground)
                .occlude()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .id("diagram-viewport")
                        .size_full()
                        .overflow_scroll()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(image.clone())
                                .flex_none()
                                .w(px(shown_w))
                                .h(px(shown_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .right(px(8.))
                        .flex()
                        .flex_row()
                        .gap(px(2.))
                        .when(cfg!(target_os = "ios"), |bar| {
                            let image = image.clone();
                            let screen = cx.weak_entity();
                            bar.child(control("diagram-markup", "pencil", true).on_click(
                                move |_, window, cx| {
                                    review_images(
                                        &screen,
                                        vec![viewed(&image, None)],
                                        0,
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        })
                        .child(
                            control("diagram-zoom-in", "zoom-in", zoom < max - 1e-6)
                                .on_click(cx.listener(set_zoom(zoom + step))),
                        )
                        .child(
                            control("diagram-zoom-out", "zoom-out", zoom > min + 1e-6)
                                .on_click(cx.listener(set_zoom(zoom - step))),
                        )
                        .child(
                            control("diagram-zoom-reset", "rotate-ccw", true)
                                .on_click(cx.listener(set_zoom(1.))),
                        )
                        .child(control("diagram-close", "minimize-2", true).on_click(close)),
                )
                .into_any_element()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_sniffed_from_the_bytes() {
        assert_eq!(image_format(b"\x89PNG\r\n"), Some(ImageFormat::Png));
        assert_eq!(image_format(&[0xFF, 0xD8, 0xFF]), Some(ImageFormat::Jpeg));
        assert_eq!(
            image_format(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(ImageFormat::Webp)
        );
        assert_eq!(
            image_format(br#"<?xml version="1.0"?><svg/>"#),
            Some(ImageFormat::Svg)
        );
        assert_eq!(image_format(b"plain text"), None);
    }
}

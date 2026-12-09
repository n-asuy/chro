//! Mermaid diagrams, drawn in an off-screen web page (ChroKit's
//! ChroDiagrams: DiagramRenderer.swift and DiagramPage.swift).
//!
//! # API
//!
//! - [`DiagramRenderer::shared`] is the app's one renderer (an `Entity`).
//!   [`DiagramRenderer::diagram`] draws a [`DiagramRequest`] (source and
//!   light or dark theme) or answers with the one drawn before;
//!   [`DiagramRenderer::known`] answers at once with what is already drawn.
//!   Diagrams are drawn one at a time, the one nearest the reader first:
//!   `distance` says how far from the screen its place stands (0 on screen),
//!   asked whenever the next one is chosen. Dropping the future abandons it.
//! - A [`Diagram`] is one vector page (PDF) with a transparent ground, its
//!   own size in points and the title its author gave it.
//!   [`Diagram::image`] rasterizes it at a scale for GPUI's `img` (draw it
//!   again at a larger scale to zoom).
//! - [`DiagramFailure::Invalid`] carries the library's words for a source
//!   that is no diagram; [`DiagramFailure::Unresponsive`] means the page did
//!   not answer twice (it is not remembered, so asking again tries again).
//!
//! The page loads only the app's own files (`chro-diagram://app/`: the page,
//! its script, the Mermaid library and Inter) under a content policy that
//! lets it load nothing else, in a data store that keeps nothing. It exists
//! while there is something to draw and goes 20 seconds after the last.
//! Elsewhere than iOS there is no page and every diagram is unresponsive.
use futures::channel::oneshot;
use futures::future::LocalBoxFuture;
use gpui::{App, AppContext, AsyncApp, Context, Entity, Global, Task, WeakEntity};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// The longest side of a diagram's page; a larger diagram is scaled down to it.
pub const MAXIMUM_SIDE: f64 = 8_000.;
/// What the kept diagrams may weigh together.
const KEPT_BYTES: usize = 16 << 20;

/// The library's theme, as the desktop picks it by the app's (markdown.tsx `getSessionMermaid`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiagramAppearance {
    Light,
    Dark,
}

impl DiagramAppearance {
    pub fn theme(self) -> &'static str {
        match self {
            Self::Light => "default",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiagramRequest {
    pub source: String,
    pub appearance: DiagramAppearance,
}

/// A diagram as a single vector page with a transparent ground.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagram {
    pub pdf: Arc<Vec<u8>>,
    /// Its own size, in points.
    pub width: f64,
    pub height: f64,
    /// The title its author gave it, for screen readers.
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiagramFailure {
    /// The source is no diagram; the library's words, where it has any.
    #[error("{}", .0.as_deref().unwrap_or("The diagram could not be read"))]
    Invalid(Option<String>),
    /// The library did not answer in time.
    #[error("The diagram did not draw in time")]
    Unresponsive,
}

pub type Outcome = Result<Diagram, DiagramFailure>;

/// Why a page could not draw: the diagram's fault, or the page's.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawError {
    Diagram(DiagramFailure),
    /// The page did not answer or answered nonsense; a new page may.
    Page(String),
}

/// The web page diagrams are drawn in.
pub trait DiagramPage {
    /// Resolves once the library is there to call.
    fn load(&self) -> LocalBoxFuture<'static, Result<(), String>>;
    fn draw(
        &self,
        request: &DiagramRequest,
        maximum_side: f64,
    ) -> LocalBoxFuture<'static, Result<Diagram, DrawError>>;
}

/// Makes a page when there is something to draw.
pub type PageFactory = Rc<dyn Fn(&mut App) -> Rc<dyn DiagramPage>>;
/// How far from the screen a diagram's place stands; 0 is on screen.
pub type Distance = Rc<dyn Fn(&App) -> f32>;

struct Waiter {
    answer: oneshot::Sender<Outcome>,
    distance: Distance,
}

/// Draws diagrams, all in one web page, one at a time, the nearest to the
/// reader first, and keeps what it drew.
pub struct DiagramRenderer {
    factory: PageFactory,
    page: Option<Rc<dyn DiagramPage>>,
    /// How long a diagram (or the page's load) may take.
    pub timeout: Duration,
    /// How long the page outlives its last diagram.
    pub idle_lifetime: Duration,
    kept: HashMap<DiagramRequest, Outcome>,
    kept_order: VecDeque<DiagramRequest>,
    kept_bytes: usize,
    waiters: HashMap<DiagramRequest, Vec<Waiter>>,
    /// What is yet to draw, in the order it was asked for.
    pending: Vec<DiagramRequest>,
    running: Option<DiagramRequest>,
    worker: Option<Task<()>>,
    release: Option<Task<()>>,
    drawn: usize,
}

struct SharedRenderer(Entity<DiagramRenderer>);

impl Global for SharedRenderer {}

impl DiagramRenderer {
    pub fn new(factory: PageFactory) -> Self {
        Self {
            factory,
            page: None,
            timeout: Duration::from_secs(10),
            idle_lifetime: Duration::from_secs(20),
            kept: HashMap::new(),
            kept_order: VecDeque::new(),
            kept_bytes: 0,
            waiters: HashMap::new(),
            pending: Vec::new(),
            running: None,
            worker: None,
            release: None,
            drawn: 0,
        }
    }

    /// The app's renderer, made on first use.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<SharedRenderer>() {
            return shared.0.clone();
        }
        let entity = cx.new(|_| Self::new(Rc::new(platform_page)));
        cx.set_global(SharedRenderer(entity.clone()));
        entity
    }

    /// What is already known of a diagram.
    pub fn known(&self, request: &DiagramRequest) -> Option<Outcome> {
        self.kept.get(request).cloned()
    }

    /// How many times a diagram was drawn.
    pub fn drawn(&self) -> usize {
        self.drawn
    }

    /// Draws a diagram, or answers with the one drawn before. Dropping the
    /// future abandons the diagram (it is not drawn if it was not begun).
    pub fn diagram(
        &mut self,
        request: DiagramRequest,
        distance: Distance,
        cx: &mut Context<Self>,
    ) -> LocalBoxFuture<'static, Outcome> {
        if let Some(known) = self.known(&request) {
            return Box::pin(async move { known });
        }
        let (answer, answered) = oneshot::channel();
        self.waiters
            .entry(request.clone())
            .or_default()
            .push(Waiter { answer, distance });
        if self.running.as_ref() != Some(&request) && !self.pending.contains(&request) {
            self.pending.push(request);
        }
        if self.worker.is_none() {
            self.release = None;
            self.worker = Some(cx.spawn(async move |this, cx| work(this, cx).await));
        }
        Box::pin(async move { answered.await.unwrap_or(Err(DiagramFailure::Unresponsive)) })
    }

    /// The pending request nearest the reader; requests nobody waits for any
    /// more are dropped.
    fn nearest(&mut self, cx: &App) -> Option<DiagramRequest> {
        for waiters in self.waiters.values_mut() {
            waiters.retain(|w| !w.answer.is_canceled());
        }
        self.waiters.retain(|_, waiters| !waiters.is_empty());
        let waiters = &self.waiters;
        self.pending.retain(|request| waiters.contains_key(request));
        let nearest = self
            .pending
            .iter()
            .map(|request| {
                let distance = self.waiters[request]
                    .iter()
                    .map(|w| (w.distance)(cx))
                    .fold(f32::INFINITY, f32::min);
                (request, distance)
            })
            .fold(
                None::<(&DiagramRequest, f32)>,
                |best, (request, distance)| match best {
                    Some((_, d)) if d <= distance => best,
                    _ => Some((request, distance)),
                },
            )
            .map(|(request, _)| request.clone())?;
        self.pending.retain(|r| r != &nearest);
        Some(nearest)
    }

    fn keep(&mut self, request: DiagramRequest, outcome: Outcome) {
        let cost = outcome.as_ref().map(|d| d.pdf.len()).unwrap_or(0);
        if let Some(old) = self.kept.insert(request.clone(), outcome) {
            self.kept_bytes -= old.as_ref().map(|d| d.pdf.len()).unwrap_or(0);
            self.kept_order.retain(|r| r != &request);
        }
        self.kept_order.push_back(request);
        self.kept_bytes += cost;
        while self.kept_bytes > KEPT_BYTES && self.kept_order.len() > 1 {
            let Some(oldest) = self.kept_order.pop_front() else {
                break;
            };
            if let Some(old) = self.kept.remove(&oldest) {
                self.kept_bytes -= old.as_ref().map(|d| d.pdf.len()).unwrap_or(0);
            }
        }
    }

    fn release_when_idle(&mut self, cx: &mut Context<Self>) {
        let idle = self.idle_lifetime;
        self.release = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(idle).await;
            let _ = this.update(cx, |this, _| this.page = None);
        }));
    }
}

async fn work(this: WeakEntity<DiagramRenderer>, cx: &mut AsyncApp) {
    loop {
        if this
            .read_with(cx, |this, _| this.pending.is_empty())
            .unwrap_or(true)
        {
            break;
        }
        // The page opens before anything is chosen: the screen settles meanwhile.
        let _ = opened_page(&this, cx).await;
        let Ok(Some(request)) = this.update(cx, |this, cx| {
            let next = this.nearest(cx);
            this.running = next.clone();
            next
        }) else {
            break;
        };
        let outcome = draw(&this, &request, cx).await;
        let finished = this.update(cx, |this, _| {
            // A page that did not answer says nothing about the diagram.
            if outcome != Err(DiagramFailure::Unresponsive) {
                this.keep(request.clone(), outcome.clone());
            }
            this.running = None;
            for waiter in this.waiters.remove(&request).unwrap_or_default() {
                let _ = waiter.answer.send(outcome.clone());
            }
        });
        if finished.is_err() {
            return;
        }
    }
    let _ = this.update(cx, |this, cx| {
        this.worker = None;
        this.release_when_idle(cx);
    });
}

async fn opened_page(
    this: &WeakEntity<DiagramRenderer>,
    cx: &mut AsyncApp,
) -> Option<Rc<dyn DiagramPage>> {
    let (existing, factory, timeout) = this
        .read_with(cx, |this, _| {
            (this.page.clone(), this.factory.clone(), this.timeout)
        })
        .ok()?;
    if existing.is_some() {
        return existing;
    }
    let page = cx.update(|cx| factory(cx));
    let loaded = within(timeout, page.load(), cx).await;
    if !matches!(loaded, Some(Ok(()))) {
        return None;
    }
    this.update(cx, |this, _| this.page = Some(page.clone()))
        .ok()?;
    Some(page)
}

/// Tried again in a new page when this one does not answer: the system may
/// have ended its process, or suspended it with the app.
async fn draw(
    this: &WeakEntity<DiagramRenderer>,
    request: &DiagramRequest,
    cx: &mut AsyncApp,
) -> Outcome {
    for _ in 0..2 {
        let Some(page) = opened_page(this, cx).await else {
            let _ = this.update(cx, |this, _| this.page = None);
            continue;
        };
        let timeout = this
            .read_with(cx, |this, _| this.timeout)
            .unwrap_or(Duration::from_secs(10));
        let _ = this.update(cx, |this, _| this.drawn += 1);
        match within(timeout, page.draw(request, MAXIMUM_SIDE), cx).await {
            Some(Ok(diagram)) => return Ok(diagram),
            Some(Err(DrawError::Diagram(failure))) => return Err(failure),
            Some(Err(DrawError::Page(reason))) => {
                tracing::info!(target: "diagram", "the page failed: {reason}");
                let _ = this.update(cx, |this, _| this.page = None);
            }
            None => {
                let _ = this.update(cx, |this, _| this.page = None);
            }
        }
    }
    Err(DiagramFailure::Unresponsive)
}

/// What `future` resolves to, or `None` at the deadline.
async fn within<T>(
    timeout: Duration,
    future: LocalBoxFuture<'static, T>,
    cx: &mut AsyncApp,
) -> Option<T> {
    let timer = cx.background_executor().timer(timeout);
    match futures::future::select(future, Box::pin(timer)).await {
        futures::future::Either::Left((value, _)) => Some(value),
        futures::future::Either::Right(_) => None,
    }
}

/// What the page says of a drawn diagram: its size, or the library's words.
pub fn read_drawn(
    answer: &serde_json::Value,
    maximum_side: f64,
) -> Result<(f64, f64, Option<String>), DrawError> {
    let unreadable = || DrawError::Page("The page's answer could not be read".into());
    let fields = answer.as_object().ok_or_else(unreadable)?;
    if let Some(message) = fields.get("invalid").and_then(|m| m.as_str()) {
        let message: String = message.chars().take(500).collect();
        return Err(DrawError::Diagram(DiagramFailure::Invalid(
            (!message.is_empty()).then_some(message),
        )));
    }
    let width = fields
        .get("width")
        .and_then(|w| w.as_f64())
        .ok_or_else(unreadable)?;
    let height = fields
        .get("height")
        .and_then(|h| h.as_f64())
        .ok_or_else(unreadable)?;
    if !(1. ..=maximum_side + 1.).contains(&width) || !(1. ..=maximum_side + 1.).contains(&height) {
        return Err(unreadable());
    }
    let title = fields
        .get("title")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.chars().take(200).collect());
    Ok((width, height, title))
}

impl Diagram {
    /// The diagram drawn `scale` pixels per point, for GPUI's `img`.
    pub fn image(&self, scale: f32) -> Result<Arc<gpui::Image>, String> {
        #[cfg(target_os = "ios")]
        {
            uikit::rasterize(self, scale)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = scale;
            Err("Diagrams are not drawn here".into())
        }
    }
}

#[cfg(target_os = "ios")]
fn platform_page(cx: &mut App) -> Rc<dyn DiagramPage> {
    Rc::new(uikit::WebDiagramPage::new(cx))
}

#[cfg(not(target_os = "ios"))]
fn platform_page(_: &mut App) -> Rc<dyn DiagramPage> {
    struct NoPage;
    impl DiagramPage for NoPage {
        fn load(&self) -> LocalBoxFuture<'static, Result<(), String>> {
            Box::pin(async { Err("There is no web view here".into()) })
        }
        fn draw(
            &self,
            _: &DiagramRequest,
            _: f64,
        ) -> LocalBoxFuture<'static, Result<Diagram, DrawError>> {
            Box::pin(async { Err(DrawError::Page("There is no web view here".into())) })
        }
    }
    Rc::new(NoPage)
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{read_drawn, Diagram, DiagramPage, DiagramRequest, DrawError};
    use crate::bridge::web::{WebContent, WebRequest, WebResponse, WebView, WebViewOptions};
    use futures::future::LocalBoxFuture;
    use gpui::App;
    use objc2_core_foundation::CFData;
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider,
        CGImageAlphaInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
    };
    use objc2_ui_kit::UIImage;
    use std::rc::Rc;
    use std::sync::Arc;

    const SCHEME: &str = "chro-diagram";
    const PAGE: &str = "chro-diagram://app/";

    static PAGE_HTML: &[u8] =
        include_bytes!("../../ChroKit/Sources/ChroDiagrams/Resources/diagram-page.html");
    static PAGE_JS: &[u8] =
        include_bytes!("../../ChroKit/Sources/ChroDiagrams/Resources/diagram-page.js");
    static LIBRARY: &[u8] =
        include_bytes!("../../ChroKit/Sources/ChroDiagrams/Resources/mermaid.min.js");
    static FONT: &[u8] = include_bytes!("../../ChroMobile/Resources/Fonts/InterVariable.ttf");

    /// The file behind an address of the page; nothing for any other address.
    fn file(url: &str) -> Option<WebResponse> {
        let (file, content_type) = match url.strip_prefix(PAGE)? {
            "" => (PAGE_HTML, "text/html; charset=utf-8"),
            "page.js" => (PAGE_JS, "text/javascript; charset=utf-8"),
            "library.js" => (LIBRARY, "text/javascript; charset=utf-8"),
            "font" => (FONT, "font/ttf"),
            _ => return None,
        };
        Some(WebResponse::ok(content_type, file))
    }

    pub(super) struct WebDiagramPage {
        web: Rc<WebView>,
    }

    impl WebDiagramPage {
        pub(super) fn new(cx: &mut App) -> Self {
            let options = WebViewOptions::default()
                .transparent()
                .scheme(SCHEME, |request: WebRequest| {
                    Box::pin(async move {
                        file(&request.url).unwrap_or_else(|| WebResponse::text(404, "Not found"))
                    })
                })
                // The page itself is the only document, in any frame.
                .allow_navigation(|action| action.url == PAGE && action.main_frame == Some(true));
            // The viewport charts that fill their container are laid out in, as wide as a phone.
            let web = WebView::offscreen(options, 600., 800., cx);
            Self { web: Rc::new(web) }
        }
    }

    impl DiagramPage for WebDiagramPage {
        fn load(&self) -> LocalBoxFuture<'static, Result<(), String>> {
            let loaded = self.web.loaded();
            self.web.load(WebContent::Url(PAGE.into()));
            Box::pin(async move { loaded.await.map_err(|e| e.to_string()) })
        }

        fn draw(
            &self,
            request: &DiagramRequest,
            maximum_side: f64,
        ) -> LocalBoxFuture<'static, Result<Diagram, DrawError>> {
            let web = self.web.clone();
            let mut arguments = serde_json::Map::new();
            arguments.insert("source".into(), request.source.clone().into());
            arguments.insert("theme".into(), request.appearance.theme().into());
            arguments.insert("maximumSide".into(), maximum_side.into());
            let drawn = web.call_async(
                "return await renderDiagram(source, theme, maximumSide)",
                arguments,
            );
            Box::pin(async move {
                let answer = drawn.await.map_err(|e| DrawError::Page(e.to_string()))?;
                let read = read_drawn(&answer, maximum_side);
                let pdf = match &read {
                    Ok((width, height, _)) => Some(web.pdf(*width, *height)),
                    Err(_) => None,
                };
                let pdf = match pdf {
                    Some(pdf) => Some(pdf.await.map_err(|e| DrawError::Page(e.to_string()))),
                    None => None,
                };
                web.evaluate("clearDiagram()").detach();
                let (width, height, title) = read?;
                let pdf = pdf.expect("a readable answer is drawn")?;
                Ok(Diagram {
                    pdf: Arc::new(pdf),
                    width,
                    height,
                    title,
                })
            })
        }
    }

    pub(super) fn rasterize(diagram: &Diagram, scale: f32) -> Result<Arc<gpui::Image>, String> {
        let data = CFData::from_bytes(&diagram.pdf);
        let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("unreadable PDF")?;
        let document = CGPDFDocument::with_provider(Some(&provider)).ok_or("unreadable PDF")?;
        let page = CGPDFDocument::page(Some(&document), 1).ok_or("the PDF has no page")?;
        let media = CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox);
        if media.size.width <= 0. || media.size.height <= 0. {
            return Err("the PDF page is empty".into());
        }
        let width = (diagram.width * f64::from(scale)).ceil().max(1.) as usize;
        let height = (diagram.height * f64::from(scale)).ceil().max(1.) as usize;
        let space = CGColorSpace::new_device_rgb();
        let context = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                width,
                height,
                8,
                0,
                space.as_deref(),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .ok_or("no bitmap context")?;
        // PDF and bitmap share a bottom-left origin: scale the page box onto the bitmap.
        CGContext::scale_ctm(
            Some(&context),
            width as f64 / media.size.width,
            height as f64 / media.size.height,
        );
        CGContext::translate_ctm(Some(&context), -media.origin.x, -media.origin.y);
        CGContext::draw_pdf_page(Some(&context), Some(&page));
        let image = CGBitmapContextCreateImage(Some(&context)).ok_or("nothing was drawn")?;
        let png = UIImage::imageWithCGImage(&image)
            .png_representation()
            .ok_or("the image could not be encoded")?;
        Ok(Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            png.to_vec(),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Log {
        pages: usize,
        drawn: Vec<String>,
        /// Sources whose draws the page does not answer.
        silent: Vec<String>,
    }

    struct FakePage(Rc<RefCell<Log>>);

    impl DiagramPage for FakePage {
        fn load(&self) -> LocalBoxFuture<'static, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }

        fn draw(
            &self,
            request: &DiagramRequest,
            _: f64,
        ) -> LocalBoxFuture<'static, Result<Diagram, DrawError>> {
            let log = self.0.clone();
            let source = request.source.clone();
            Box::pin(async move {
                log.borrow_mut().drawn.push(source.clone());
                if log.borrow().silent.contains(&source) {
                    return Err(DrawError::Page("silent".into()));
                }
                if source.starts_with("bad") {
                    return Err(DrawError::Diagram(DiagramFailure::Invalid(Some(
                        "Parse error".into(),
                    ))));
                }
                Ok(Diagram {
                    pdf: Arc::new(source.into_bytes()),
                    width: 100.,
                    height: 50.,
                    title: None,
                })
            })
        }
    }

    fn renderer(cx: &mut TestAppContext) -> (Entity<DiagramRenderer>, Rc<RefCell<Log>>) {
        let log = Rc::new(RefCell::new(Log::default()));
        let pages = log.clone();
        let factory: PageFactory = Rc::new(move |_| {
            pages.borrow_mut().pages += 1;
            Rc::new(FakePage(pages.clone()))
        });
        (cx.new(|_| DiagramRenderer::new(factory)), log)
    }

    fn request(source: &str) -> DiagramRequest {
        DiagramRequest {
            source: source.into(),
            appearance: DiagramAppearance::Light,
        }
    }

    fn at(distance: f32) -> Distance {
        Rc::new(move |_| distance)
    }

    #[gpui::test]
    async fn draws_a_diagram_once_and_keeps_it(cx: &mut TestAppContext) {
        let (renderer, log) = renderer(cx);
        let first = renderer.update(cx, |r, cx| {
            r.diagram(request("graph TD; A-->B"), at(0.), cx)
        });
        let second = renderer.update(cx, |r, cx| {
            r.diagram(request("graph TD; A-->B"), at(0.), cx)
        });
        cx.run_until_parked();
        let (first, second) = (first.await.unwrap(), second.await.unwrap());
        assert_eq!(first, second);
        assert_eq!((first.width, first.height), (100., 50.));
        assert_eq!(log.borrow().drawn.len(), 1);
        assert!(renderer.read_with(cx, |r, _| r.known(&request("graph TD; A-->B")).is_some()));
        let again = renderer.update(cx, |r, cx| {
            r.diagram(request("graph TD; A-->B"), at(0.), cx)
        });
        assert!(again.await.is_ok());
        assert_eq!(log.borrow().drawn.len(), 1);
    }

    #[gpui::test]
    async fn draws_the_nearest_first(cx: &mut TestAppContext) {
        let (renderer, log) = renderer(cx);
        let tasks: Vec<_> = [("far", 300.), ("near", 0.), ("middle", 120.)]
            .into_iter()
            .map(|(source, distance)| {
                renderer.update(cx, |r, cx| r.diagram(request(source), at(distance), cx))
            })
            .collect();
        cx.run_until_parked();
        for task in tasks {
            task.await.unwrap();
        }
        assert_eq!(log.borrow().drawn, ["near", "middle", "far"]);
        assert_eq!(log.borrow().pages, 1);
    }

    #[gpui::test]
    async fn keeps_what_is_no_diagram(cx: &mut TestAppContext) {
        let (renderer, log) = renderer(cx);
        let failed = renderer.update(cx, |r, cx| r.diagram(request("bad"), at(0.), cx));
        cx.run_until_parked();
        assert_eq!(
            failed.await,
            Err(DiagramFailure::Invalid(Some("Parse error".into())))
        );
        let again = renderer.update(cx, |r, cx| r.diagram(request("bad"), at(0.), cx));
        assert!(again.await.is_err());
        assert_eq!(log.borrow().drawn.len(), 1);
    }

    #[gpui::test]
    async fn tries_a_new_page_when_one_does_not_answer_and_forgets_the_silence(
        cx: &mut TestAppContext,
    ) {
        let (renderer, log) = renderer(cx);
        log.borrow_mut().silent.push("graph".into());
        let task = renderer.update(cx, |r, cx| r.diagram(request("graph"), at(0.), cx));
        cx.run_until_parked();
        assert_eq!(task.await, Err(DiagramFailure::Unresponsive));
        assert_eq!(log.borrow().drawn.len(), 2);
        assert_eq!(log.borrow().pages, 2);
        assert!(renderer.read_with(cx, |r, _| r.known(&request("graph")).is_none()));
    }

    #[gpui::test]
    async fn an_abandoned_diagram_is_not_drawn(cx: &mut TestAppContext) {
        let (renderer, log) = renderer(cx);
        let kept = renderer.update(cx, |r, cx| r.diagram(request("kept"), at(10.), cx));
        drop(renderer.update(cx, |r, cx| r.diagram(request("gone"), at(0.), cx)));
        cx.run_until_parked();
        kept.await.unwrap();
        assert_eq!(log.borrow().drawn, ["kept"]);
    }

    #[gpui::test]
    async fn the_page_goes_when_idle(cx: &mut TestAppContext) {
        let (renderer, _) = renderer(cx);
        let task = renderer.update(cx, |r, cx| r.diagram(request("graph"), at(0.), cx));
        cx.run_until_parked();
        task.await.unwrap();
        assert!(renderer.read_with(cx, |r, _| r.page.is_some()));
        cx.executor().advance_clock(Duration::from_secs(21));
        cx.run_until_parked();
        assert!(renderer.read_with(cx, |r, _| r.page.is_none()));
    }

    #[test]
    fn reads_the_pages_answer() {
        let answer = serde_json::json!({"width": 320, "height": 180, "title": "  Flow  "});
        let (width, height, title) = read_drawn(&answer, MAXIMUM_SIDE).unwrap();
        assert_eq!(
            (width, height, title.as_deref()),
            (320., 180., Some("Flow"))
        );
        assert_eq!(
            read_drawn(&serde_json::json!({"invalid": ""}), MAXIMUM_SIDE),
            Err(DrawError::Diagram(DiagramFailure::Invalid(None)))
        );
        assert!(matches!(
            read_drawn(
                &serde_json::json!({"width": 9000, "height": 10}),
                MAXIMUM_SIDE
            ),
            Err(DrawError::Page(_))
        ));
    }
}

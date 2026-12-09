//! A `WKWebView` over the GPUI window (the SwiftUI app's
//! HtmlPreviewView.swift and the page of ChroDiagrams' DiagramPage.swift).
//!
//! # API
//!
//! - [`WebView::new`] makes a web view with [`WebViewOptions`]: a data store
//!   that keeps nothing, no windows opened by script, and optionally
//!   - schemes the app answers itself ([`WebViewOptions::scheme`]): each
//!     request of the page under that scheme (the document, stylesheets,
//!     scripts, images, fonts) goes to an async Rust handler returning a
//!     [`WebResponse`]; a request the page stops is dropped,
//!   - message names the page posts to (`window.webkit.messageHandlers.<name>
//!     .postMessage(...)`), delivered as [`WebMessage`] (JSON body, and
//!     whether the main frame sent it) to [`WebViewOptions::on_message`],
//!   - a navigation policy ([`WebViewOptions::allow_navigation`]).
//! - [`WebView::load`] loads [`WebContent::Html`] (with a base URL) or
//!   [`WebContent::Url`]; [`WebView::loaded`] resolves when that load ends.
//! - Presenting: render [`WebView::element`] where the page goes. While that
//!   element is painted the web view is shown over the GPUI window at its
//!   bounds (see [`super::native`]); [`WebView::dismiss`] (or dropping the
//!   view, or no longer painting the element) takes it away. A web view made
//!   with [`WebView::offscreen`] is never shown and draws for
//!   [`WebView::pdf`] (diagrams).
//! - [`WebView::evaluate`] runs a script; [`WebView::call_async`] runs an
//!   async function body with JSON arguments; both resolve to the JSON
//!   result. [`WebView::pdf`] renders a rectangle of the page as PDF bytes.
//!
//! Elsewhere than iOS nothing is shown: loads do nothing and scripts fail
//! with [`WebError::Unavailable`].
use super::native::NativeSlot;
use futures::future::LocalBoxFuture;
use gpui::{App, IntoElement, Task, Window};
use std::rc::Rc;

/// What a web view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebContent {
    /// HTML, its relative addresses resolved against `base_url`.
    Html {
        html: String,
        base_url: Option<String>,
    },
    Url(String),
}

/// A request of the page under a scheme the app answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebRequest {
    pub url: String,
    pub method: String,
}

/// The app's answer to a [`WebRequest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl WebResponse {
    pub fn ok(content_type: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            content_type: content_type.into(),
            body: body.into(),
        }
    }

    /// A plain-text answer with `status`.
    pub fn text(status: u16, text: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8".into(),
            body: text.into().into_bytes(),
        }
    }
}

/// Answers a scheme's requests; dropping the future abandons the request.
pub type SchemeHandler = Rc<dyn Fn(WebRequest) -> LocalBoxFuture<'static, WebResponse>>;

/// What the page posted to a message name.
#[derive(Clone, Debug, PartialEq)]
pub struct WebMessage {
    pub name: String,
    pub body: serde_json::Value,
    /// Whether the main frame (the app's page, not a framed document) sent it.
    pub main_frame: bool,
    /// The address of the frame that sent it.
    pub frame_url: Option<String>,
}

/// A navigation the page is about to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationAction {
    pub url: String,
    /// Whether it replaces the main frame's document; `None` for a new window.
    pub main_frame: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WebError {
    #[error("web views are not available here")]
    Unavailable,
    #[error("{0}")]
    Failed(String),
}

type OnMessage = Rc<dyn Fn(WebMessage, &mut App)>;
type AllowNavigation = Rc<dyn Fn(&NavigationAction) -> bool>;

#[derive(Default, Clone)]
pub struct WebViewOptions {
    schemes: Vec<(String, SchemeHandler)>,
    message_names: Vec<String>,
    on_message: Option<OnMessage>,
    allow_navigation: Option<AllowNavigation>,
    transparent: bool,
    accessibility_id: Option<String>,
}

impl WebViewOptions {
    /// Answers every request under `scheme` (`chro-preview`) with `handler`.
    pub fn scheme(
        mut self,
        scheme: impl Into<String>,
        handler: impl Fn(WebRequest) -> LocalBoxFuture<'static, WebResponse> + 'static,
    ) -> Self {
        self.schemes.push((scheme.into(), Rc::new(handler)));
        self
    }

    /// Delivers what the page posts to `name` to the message callback.
    pub fn message(mut self, name: impl Into<String>) -> Self {
        self.message_names.push(name.into());
        self
    }

    pub fn on_message(mut self, on_message: impl Fn(WebMessage, &mut App) + 'static) -> Self {
        self.on_message = Some(Rc::new(on_message));
        self
    }

    /// Navigations the policy refuses are cancelled; without one, all go.
    pub fn allow_navigation(mut self, allow: impl Fn(&NavigationAction) -> bool + 'static) -> Self {
        self.allow_navigation = Some(Rc::new(allow));
        self
    }

    /// A clear ground (diagrams) instead of white.
    pub fn transparent(mut self) -> Self {
        self.transparent = true;
        self
    }

    /// The identifier UI tests find the view by (`html-preview`).
    pub fn accessibility_id(mut self, id: impl Into<String>) -> Self {
        self.accessibility_id = Some(id.into());
        self
    }
}

pub struct WebView {
    slot: NativeSlot,
    #[cfg(target_os = "ios")]
    page: uikit::Page,
    _messages: Option<Task<()>>,
}

impl WebView {
    /// A web view to show over `window` (render [`WebView::element`]).
    pub fn new(options: WebViewOptions, window: &Window, cx: &mut App) -> Self {
        Self::make(options, Some(window), (390., 844.), cx)
    }

    /// A web view of `width`×`height` points that is never shown, for
    /// drawing pages to PDF.
    pub fn offscreen(options: WebViewOptions, width: f64, height: f64, cx: &mut App) -> Self {
        Self::make(options, None, (width, height), cx)
    }

    fn make(
        options: WebViewOptions,
        window: Option<&Window>,
        size: (f64, f64),
        cx: &mut App,
    ) -> Self {
        let (messages, received) = futures::channel::mpsc::unbounded();
        let pump = options.on_message.clone().map(|on_message| {
            cx.spawn(async move |cx| {
                use futures::StreamExt;
                let mut received = received;
                while let Some(message) = received.next().await {
                    cx.update(|cx| on_message(message, cx));
                }
            })
        });
        #[cfg(target_os = "ios")]
        {
            let (page, slot) = uikit::Page::open(options, messages, window, size, cx);
            Self {
                slot,
                page,
                _messages: pump,
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (options, messages, window, size);
            Self {
                slot: NativeSlot::new(Box::new(super::native::NoView)),
                _messages: pump,
            }
        }
    }

    pub fn load(&self, content: WebContent) {
        #[cfg(target_os = "ios")]
        self.page.load(content);
        #[cfg(not(target_os = "ios"))]
        let _ = content;
    }

    /// Resolves when the load in progress (the last `load`) finishes or fails.
    pub fn loaded(&self) -> Task<Result<(), WebError>> {
        #[cfg(target_os = "ios")]
        {
            self.page.loaded()
        }
        #[cfg(not(target_os = "ios"))]
        {
            Task::ready(Err(WebError::Unavailable))
        }
    }

    /// Where the web view is shown, filling the bounds it is given.
    pub fn element(&self) -> impl IntoElement {
        self.slot.element()
    }

    /// Takes the web view off the window until its element is painted again.
    pub fn dismiss(&self) {
        self.slot.dismiss();
    }

    /// Runs `script`; resolves to its value as JSON.
    pub fn evaluate(&self, script: &str) -> Task<Result<serde_json::Value, WebError>> {
        #[cfg(target_os = "ios")]
        {
            self.page.evaluate(script)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = script;
            Task::ready(Err(WebError::Unavailable))
        }
    }

    /// Runs `body` as an async function with `arguments` as its named
    /// parameters; resolves to what it returns, as JSON.
    pub fn call_async(
        &self,
        body: &str,
        arguments: serde_json::Map<String, serde_json::Value>,
    ) -> Task<Result<serde_json::Value, WebError>> {
        #[cfg(target_os = "ios")]
        {
            self.page.call_async(body, arguments)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (body, arguments);
            Task::ready(Err(WebError::Unavailable))
        }
    }

    /// The page's `width`×`height` points from its top left as a one-page
    /// PDF, with a transparent ground.
    pub fn pdf(&self, width: f64, height: f64) -> Task<Result<Vec<u8>, WebError>> {
        #[cfg(target_os = "ios")]
        {
            self.page.pdf(width, height)
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (width, height);
            Task::ready(Err(WebError::Unavailable))
        }
    }
}

/// Text made safe to put inside an HTML attribute or element.
pub fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{
        AllowNavigation, NavigationAction, SchemeHandler, WebContent, WebError, WebMessage,
        WebRequest, WebResponse, WebViewOptions,
    };
    use crate::bridge::native::{host_view, main_thread, ClippedView, NativeSlot, NoView};
    use block2::RcBlock;
    use futures::channel::{mpsc::UnboundedSender, oneshot};
    use gpui::{App, ForegroundExecutor, Task, Window};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{
        define_class, extern_class, msg_send, AnyThread, DefinedClass, MainThreadMarker,
        MainThreadOnly, Message,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse, NSJSONReadingOptions,
        NSJSONSerialization, NSJSONWritingOptions, NSObject, NSObjectProtocol, NSString,
        NSURLRequest, NSURL,
    };
    use objc2_ui_kit::{UIColor, UIResponder, UIScrollView, UIView};
    use objc2_web_kit::{
        WKContentWorld, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
        WKPDFConfiguration, WKScriptMessage, WKScriptMessageHandler, WKUIDelegate,
        WKURLSchemeHandler, WKURLSchemeTask, WKUserContentController, WKWebViewConfiguration,
        WKWebsiteDataStore,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;

    extern_class!(
        /// WebKit's view. The bindings crate declares it for AppKit only; on
        /// iOS it is a `UIView`.
        #[unsafe(super(UIView, UIResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        pub(super) struct WKWebView;
    );

    type SchemeTask = ProtocolObject<dyn WKURLSchemeTask>;

    pub(super) struct PageState {
        schemes: HashMap<String, SchemeHandler>,
        allow_navigation: Option<AllowNavigation>,
        messages: UnboundedSender<WebMessage>,
        loaded: RefCell<Option<oneshot::Sender<Result<(), WebError>>>>,
        /// Scheme requests being answered, by their task.
        running: RefCell<HashMap<usize, Task<()>>>,
        executor: ForegroundExecutor,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; WebKit calls its
        // delegates and handlers on the main thread.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroWebViewHost"]
        #[ivars = PageState]
        pub(super) struct PageHost;

        unsafe impl NSObjectProtocol for PageHost {}

        unsafe impl WKUIDelegate for PageHost {}

        unsafe impl WKNavigationDelegate for PageHost {
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide_policy(
                &self,
                _web_view: &AnyObject,
                action: &WKNavigationAction,
                decision: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                let allowed = match &self.ivars().allow_navigation {
                    None => true,
                    Some(allow) => {
                        let url = unsafe { action.request() }
                            .URL()
                            .and_then(|url| url.absoluteString())
                            .map(|url| url.to_string())
                            .unwrap_or_default();
                        let main_frame = unsafe { action.targetFrame() }
                            .map(|frame| unsafe { frame.isMainFrame() });
                        allow(&NavigationAction { url, main_frame })
                    }
                };
                decision.call((if allowed {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn did_finish(&self, _web_view: &AnyObject, _navigation: Option<&AnyObject>) {
                self.report(Ok(()));
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(
                &self,
                _web_view: &AnyObject,
                _navigation: Option<&AnyObject>,
                error: &NSError,
            ) {
                self.report(Err(WebError::Failed(
                    error.localizedDescription().to_string(),
                )));
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _web_view: &AnyObject,
                _navigation: Option<&AnyObject>,
                error: &NSError,
            ) {
                self.report(Err(WebError::Failed(
                    error.localizedDescription().to_string(),
                )));
            }
        }

        unsafe impl WKURLSchemeHandler for PageHost {
            #[unsafe(method(webView:startURLSchemeTask:))]
            fn start_task(&self, _web_view: &AnyObject, task: &SchemeTask) {
                self.start(task);
            }

            #[unsafe(method(webView:stopURLSchemeTask:))]
            fn stop_task(&self, _web_view: &AnyObject, task: &SchemeTask) {
                // Dropping the answer's task abandons it; a stopped task is never answered.
                self.ivars().running.borrow_mut().remove(&key(task));
            }
        }

        unsafe impl WKScriptMessageHandler for PageHost {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(
                &self,
                _controller: &WKUserContentController,
                message: &WKScriptMessage,
            ) {
                let frame = unsafe { message.frameInfo() };
                let body = unsafe { message.body() };
                let message = WebMessage {
                    name: unsafe { message.name() }.to_string(),
                    body: to_json(&body).unwrap_or(serde_json::Value::Null),
                    main_frame: unsafe { frame.isMainFrame() },
                    frame_url: unsafe { frame.request() }
                        .URL()
                        .and_then(|url| url.absoluteString())
                        .map(|url| url.to_string()),
                };
                let _ = self.ivars().messages.unbounded_send(message);
            }
        }
    );

    fn key(task: &SchemeTask) -> usize {
        task as *const SchemeTask as *const () as usize
    }

    impl PageHost {
        fn new(state: PageState, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(state);
            unsafe { msg_send![super(this), init] }
        }

        fn report(&self, result: Result<(), WebError>) {
            if let Some(loaded) = self.ivars().loaded.borrow_mut().take() {
                let _ = loaded.send(result);
            }
        }

        fn start(&self, task: &SchemeTask) {
            let request = unsafe { task.request() };
            let Some(url) = request.URL() else {
                return;
            };
            let address = url
                .absoluteString()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let scheme = url
                .scheme()
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default();
            let Some(handler) = self.ivars().schemes.get(&scheme).cloned() else {
                let error = NSError::new(-1002, &NSString::from_str("NSURLErrorDomain"));
                unsafe { task.didFailWithError(&error) };
                return;
            };
            let answer = handler(WebRequest {
                url: address,
                method: request
                    .HTTPMethod()
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "GET".into()),
            });
            let id = key(task);
            let task: Retained<SchemeTask> = task.retain();
            let this: Retained<Self> = self.retain();
            let running = self.ivars().executor.spawn(async move {
                let response = answer.await;
                // A stopped task must not be answered (WebKit raises).
                if this.ivars().running.borrow_mut().remove(&id).is_some() {
                    respond(&task, &url, &response);
                }
            });
            self.ivars().running.borrow_mut().insert(id, running);
        }
    }

    fn respond(task: &SchemeTask, url: &NSURL, response: &WebResponse) {
        let keys = [
            NSString::from_str("Content-Type"),
            NSString::from_str("Content-Length"),
            NSString::from_str("Cache-Control"),
        ];
        let values = [
            NSString::from_str(&response.content_type),
            NSString::from_str(&response.body.len().to_string()),
            NSString::from_str("no-cache"),
        ];
        let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let values: Vec<&NSString> = values.iter().map(|v| &**v).collect();
        let headers = NSDictionary::from_slices(&keys, &values);
        let http = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            url,
            response.status as isize,
            Some(&NSString::from_str("HTTP/1.1")),
            Some(&headers),
        );
        unsafe {
            match http {
                Some(http) => {
                    task.didReceiveResponse(&http);
                    task.didReceiveData(&NSData::with_bytes(&response.body));
                    task.didFinish();
                }
                None => {
                    let error = NSError::new(-1017, &NSString::from_str("NSURLErrorDomain"));
                    task.didFailWithError(&error);
                }
            }
        }
    }

    /// Any value WebKit hands over, as JSON (nil and what JSON cannot hold are null).
    fn to_json(value: &AnyObject) -> Option<serde_json::Value> {
        let wrapped = NSArray::from_slice(&[value]);
        let data = unsafe {
            NSJSONSerialization::dataWithJSONObject_options_error(
                &wrapped,
                NSJSONWritingOptions::FragmentsAllowed,
            )
        }
        .ok()?;
        let mut parsed: Vec<serde_json::Value> = serde_json::from_slice(&data.to_vec()).ok()?;
        parsed.pop()
    }

    fn from_json(value: &serde_json::Value) -> Option<Retained<AnyObject>> {
        let text = serde_json::to_vec(value).ok()?;
        NSJSONSerialization::JSONObjectWithData_options_error(
            &NSData::with_bytes(&text),
            NSJSONReadingOptions::FragmentsAllowed,
        )
        .ok()
    }

    fn describe(error: &NSError) -> WebError {
        WebError::Failed(error.localizedDescription().to_string())
    }

    pub(super) struct Page {
        view: Retained<WKWebView>,
        host: Retained<PageHost>,
        message_names: Vec<String>,
    }

    impl Page {
        pub(super) fn open(
            options: WebViewOptions,
            messages: UnboundedSender<WebMessage>,
            window: Option<&Window>,
            (width, height): (f64, f64),
            cx: &mut App,
        ) -> (Self, NativeSlot) {
            let mtm = main_thread();
            let host = PageHost::new(
                PageState {
                    schemes: options.schemes.iter().cloned().collect(),
                    allow_navigation: options.allow_navigation.clone(),
                    messages,
                    loaded: RefCell::new(None),
                    running: RefCell::new(HashMap::new()),
                    executor: cx.foreground_executor().clone(),
                },
                mtm,
            );
            let configuration = unsafe { WKWebViewConfiguration::new(mtm) };
            unsafe {
                configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
                configuration
                    .preferences()
                    .setJavaScriptCanOpenWindowsAutomatically(false);
                for (scheme, _) in &options.schemes {
                    configuration.setURLSchemeHandler_forURLScheme(
                        Some(ProtocolObject::from_ref(&*host)),
                        &NSString::from_str(scheme),
                    );
                }
                let content = configuration.userContentController();
                for name in &options.message_names {
                    content.addScriptMessageHandler_name(
                        ProtocolObject::from_ref(&*host),
                        &NSString::from_str(name),
                    );
                }
            }
            let frame = CGRect::new(CGPoint::ZERO, CGSize::new(width, height));
            let view: Retained<WKWebView> = unsafe {
                msg_send![WKWebView::alloc(mtm), initWithFrame: frame, configuration: &*configuration]
            };
            unsafe {
                let navigation: &ProtocolObject<dyn WKNavigationDelegate> =
                    ProtocolObject::from_ref(&*host);
                let ui: &ProtocolObject<dyn WKUIDelegate> = ProtocolObject::from_ref(&*host);
                let _: () = msg_send![&view, setNavigationDelegate: navigation];
                let _: () = msg_send![&view, setUIDelegate: ui];
                let scroll: Retained<UIScrollView> = msg_send![&view, scrollView];
                if options.transparent {
                    view.setOpaque(false);
                    view.setBackgroundColor(Some(&UIColor::clearColor()));
                    scroll.setBackgroundColor(Some(&UIColor::clearColor()));
                } else {
                    view.setOpaque(false);
                    view.setBackgroundColor(Some(&UIColor::whiteColor()));
                }
                if let Some(id) = &options.accessibility_id {
                    let _: () =
                        msg_send![&view, setAccessibilityIdentifier: &*NSString::from_str(id)];
                }
            }
            let slot = match window.and_then(host_view) {
                Some(host_view) => {
                    let shown: Retained<UIView> = Retained::into_super(view.clone());
                    NativeSlot::new(Box::new(ClippedView::new(host_view, shown, None)))
                }
                None => NativeSlot::new(Box::new(NoView)),
            };
            let page = Self {
                view,
                host,
                message_names: options.message_names,
            };
            (page, slot)
        }

        pub(super) fn load(&self, content: WebContent) {
            unsafe {
                match content {
                    WebContent::Html { html, base_url } => {
                        let base =
                            base_url.and_then(|u| NSURL::URLWithString(&NSString::from_str(&u)));
                        let _: Option<Retained<AnyObject>> = msg_send![
                            &self.view,
                            loadHTMLString: &*NSString::from_str(&html),
                            baseURL: base.as_deref()
                        ];
                    }
                    WebContent::Url(url) => {
                        if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
                            let request = NSURLRequest::requestWithURL(&url);
                            let _: Option<Retained<AnyObject>> =
                                msg_send![&self.view, loadRequest: &*request];
                        }
                    }
                }
            }
        }

        pub(super) fn loaded(&self) -> Task<Result<(), WebError>> {
            let (loaded, outcome) = oneshot::channel();
            *self.host.ivars().loaded.borrow_mut() = Some(loaded);
            self.host.ivars().executor.spawn(async move {
                outcome
                    .await
                    .unwrap_or(Err(WebError::Failed("The page was closed".into())))
            })
        }

        pub(super) fn evaluate(&self, script: &str) -> Task<Result<serde_json::Value, WebError>> {
            let (answered, answer) = oneshot::channel();
            let answered = RefCell::new(Some(answered));
            let completion = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
                let result = match unsafe { error.as_ref() } {
                    Some(error) => Err(describe(error)),
                    None => Ok(unsafe { value.as_ref() }
                        .and_then(to_json)
                        .unwrap_or(serde_json::Value::Null)),
                };
                if let Some(answered) = answered.borrow_mut().take() {
                    let _ = answered.send(result);
                }
            });
            unsafe {
                let _: () = msg_send![
                    &self.view,
                    evaluateJavaScript: &*NSString::from_str(script),
                    completionHandler: &*completion
                ];
            }
            self.answer(answer)
        }

        pub(super) fn call_async(
            &self,
            body: &str,
            arguments: serde_json::Map<String, serde_json::Value>,
        ) -> Task<Result<serde_json::Value, WebError>> {
            let Some(arguments) = from_json(&serde_json::Value::Object(arguments)) else {
                return Task::ready(Err(WebError::Failed("The arguments are not JSON".into())));
            };
            let (answered, answer) = oneshot::channel();
            let answered = RefCell::new(Some(answered));
            let completion = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
                let result = match unsafe { error.as_ref() } {
                    Some(error) => Err(describe(error)),
                    None => Ok(unsafe { value.as_ref() }
                        .and_then(to_json)
                        .unwrap_or(serde_json::Value::Null)),
                };
                if let Some(answered) = answered.borrow_mut().take() {
                    let _ = answered.send(result);
                }
            });
            let world = unsafe { WKContentWorld::pageWorld(main_thread()) };
            unsafe {
                let _: () = msg_send![
                    &self.view,
                    callAsyncJavaScript: &*NSString::from_str(body),
                    arguments: &*arguments,
                    inFrame: None::<&AnyObject>,
                    inContentWorld: &*world,
                    completionHandler: &*completion
                ];
            }
            self.answer(answer)
        }

        pub(super) fn pdf(&self, width: f64, height: f64) -> Task<Result<Vec<u8>, WebError>> {
            let configuration = unsafe { WKPDFConfiguration::new(main_thread()) };
            unsafe {
                configuration.setRect(CGRect::new(CGPoint::ZERO, CGSize::new(width, height)));
                configuration.setAllowTransparentBackground(true);
            }
            let (answered, answer) = oneshot::channel();
            let answered = RefCell::new(Some(answered));
            let completion = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
                let result = match (unsafe { data.as_ref() }, unsafe { error.as_ref() }) {
                    (Some(data), _) => Ok(data.to_vec()),
                    (None, Some(error)) => Err(describe(error)),
                    (None, None) => Err(WebError::Failed("The page drew nothing".into())),
                };
                if let Some(answered) = answered.borrow_mut().take() {
                    let _ = answered.send(result);
                }
            });
            unsafe {
                let _: () = msg_send![
                    &self.view,
                    createPDFWithConfiguration: &*configuration,
                    completionHandler: &*completion
                ];
            }
            self.answer(answer)
        }

        fn answer<T: 'static>(
            &self,
            answer: oneshot::Receiver<Result<T, WebError>>,
        ) -> Task<Result<T, WebError>> {
            self.host.ivars().executor.spawn(async move {
                answer
                    .await
                    .unwrap_or(Err(WebError::Failed("The page did not answer".into())))
            })
        }
    }

    impl Drop for Page {
        fn drop(&mut self) {
            unsafe {
                let _: () = msg_send![&self.view, stopLoading];
                let _: () = msg_send![&self.view, setNavigationDelegate: None::<&AnyObject>];
                let configuration: Retained<WKWebViewConfiguration> =
                    msg_send![&self.view, configuration];
                let content = configuration.userContentController();
                for name in &self.message_names {
                    content.removeScriptMessageHandlerForName(&NSString::from_str(name));
                }
            }
            self.host.ivars().running.borrow_mut().clear();
            self.host
                .report(Err(WebError::Failed("The page was closed".into())));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_text_for_html() {
        assert_eq!(
            escape_html(r#"a "b" <c> & d"#),
            "a &quot;b&quot; &lt;c&gt; &amp; d"
        );
    }

    #[test]
    fn answers_in_the_servers_words() {
        let refused = WebResponse::text(400, "path is outside the workspace root");
        assert_eq!(refused.status, 400);
        assert_eq!(refused.content_type, "text/plain; charset=utf-8");
        assert_eq!(WebResponse::ok("text/html", "<p>").body, b"<p>");
    }
}

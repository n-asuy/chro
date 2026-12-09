//! The rendered HTML of a file (SwiftUI app: Editor/HtmlFileView.swift and
//! HtmlPreviewView.swift; files-editor.tsx's preview iframe). The desktop
//! frames `…/asset/<path>?preview_bridge=1` from its local server; the phone
//! answers every request of the page (the document, its stylesheets,
//! scripts, images and fonts) from the same endpoint over the link through
//! the web view's `chro-preview` scheme. The document is framed inside an
//! app page that relays the server's link bridge to the app, with the
//! desktop's sandbox flags and a data store that keeps nothing.
use crate::bridge::web::{
    NavigationAction, WebContent, WebMessage, WebResponse, WebView, WebViewOptions,
};
use crate::screens::dock::Panels;
use crate::services::files::file_name;
use crate::services::preview::{
    HtmlViewMode, HtmlViewState, PreviewAddress, PreviewLinkMessage, PreviewLinkTarget,
    PreviewRequest,
};
use crate::shell::FileLocation;
use futures::FutureExt;
use gpui::{App, IntoElement, Window};
use std::cell::Cell;
use std::rc::Rc;

/// The name the page posts link reports under.
const MESSAGE_NAME: &str = "previewLink";

/// The preview's toolbar state and its web view, made at the first render
/// that shows it.
pub struct HtmlPreview {
    pub state: HtmlViewState,
    web: Option<WebView>,
    /// The reload count the page in the web view was loaded for.
    loaded: Option<u32>,
    /// The reload count the shell asks the document for.
    reload: Rc<Cell<u32>>,
}

impl HtmlPreview {
    pub fn new() -> Self {
        Self {
            state: HtmlViewState::default(),
            web: None,
            loaded: None,
            reload: Rc::new(Cell::new(0)),
        }
    }

    pub fn mode(&self) -> HtmlViewMode {
        self.state.mode()
    }

    /// The page, loading the document again when the reload count moved.
    pub fn element(
        &mut self,
        panels: &Rc<Panels>,
        location: &FileLocation,
        window: &Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let web = self
            .web
            .get_or_insert_with(|| page(panels, location, self.reload.clone(), window, cx));
        let reload = self.state.reload();
        if self.loaded != Some(reload) {
            self.loaded = Some(reload);
            self.reload.set(reload);
            web.load(WebContent::Url(PreviewAddress::shell_url()));
        }
        web.element()
    }
}

/// The web view: the scheme answering the shell and the checkout's assets,
/// the link relay, and a navigation policy keeping the shell the only
/// top-level document.
fn page(
    panels: &Rc<Panels>,
    location: &FileLocation,
    reload: Rc<Cell<u32>>,
    window: &Window,
    cx: &mut App,
) -> WebView {
    let answer = {
        let (panels, location) = (panels.clone(), location.clone());
        move |request: crate::bridge::web::WebRequest| {
            let (panels, location, reload) = (panels.clone(), location.clone(), reload.clone());
            async move {
                match PreviewAddress::request(&request.url) {
                    PreviewRequest::Shell => {
                        let document = PreviewAddress::document_url(&location.path, reload.get());
                        let html = PreviewAddress::shell_html(
                            &document,
                            file_name(&location.path),
                            MESSAGE_NAME,
                        );
                        WebResponse::ok("text/html; charset=utf-8", html)
                    }
                    // The server's own words for a path that leaves the workspace root.
                    PreviewRequest::Refused => {
                        WebResponse::text(400, "path is outside the workspace root")
                    }
                    PreviewRequest::Asset { path, query } => {
                        let scope = panels
                            .calls
                            .scope(&location.project_id, location.session_id.as_deref())
                            .await;
                        let asset = panels.editor.read_asset(&path, &query, &scope).await;
                        WebResponse {
                            status: asset.status,
                            content_type: asset.content_type,
                            body: asset.body,
                        }
                    }
                }
            }
            .boxed_local()
        }
    };
    let on_message = {
        let (panels, location) = (panels.clone(), location.clone());
        let handle = window.window_handle();
        move |message: WebMessage, cx: &mut App| {
            // Only the app page relays the bridge: a previewed document could
            // post to the handler directly, so the sender is checked as well
            // as the message's shape.
            let from_shell = message.main_frame
                && message
                    .frame_url
                    .as_deref()
                    .is_some_and(|url| PreviewAddress::request(url) == PreviewRequest::Shell);
            let target = PreviewLinkMessage::parse(&message.body)
                .filter(|_| from_shell)
                .and_then(|link| PreviewLinkTarget::resolve(&link, Some(&location.path)));
            match target {
                Some(PreviewLinkTarget::File(path)) => {
                    let opened = FileLocation {
                        path,
                        line: None,
                        ..location.clone()
                    };
                    let panels = panels.clone();
                    handle
                        .update(cx, |_, window, cx| panels.open_file(opened, window, cx))
                        .ok();
                }
                Some(PreviewLinkTarget::External(url)) => cx.open_url(&url),
                None => {}
            }
        }
    };
    let options = WebViewOptions::default()
        .scheme(PreviewAddress::SCHEME, answer)
        .message(MESSAGE_NAME)
        .on_message(on_message)
        .allow_navigation(shell_stays_on_top)
        .accessibility_id("html-preview");
    WebView::new(options, window, cx)
}

/// The app page is the only top-level document. The framed document may
/// navigate itself (as the desktop's frame may); it cannot replace the page.
fn shell_stays_on_top(action: &NavigationAction) -> bool {
    action.main_frame == Some(false)
        || PreviewAddress::request(&action.url) == PreviewRequest::Shell
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shell_is_a_top_level_document() {
        let action = |url: &str, main_frame| NavigationAction {
            url: url.into(),
            main_frame,
        };
        assert!(shell_stays_on_top(&action(
            "chro-preview://shell/",
            Some(true)
        )));
        assert!(shell_stays_on_top(&action(
            "https://example.com",
            Some(false)
        )));
        assert!(!shell_stays_on_top(&action(
            "https://example.com",
            Some(true)
        )));
        assert!(!shell_stays_on_top(&action(
            "chro-preview://workspace/a.html",
            None
        )));
    }
}

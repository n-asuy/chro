//! Static chat artifacts. Only the trusted shell is loaded. Source crosses as
//! a string argument to a fixed function, never as script or a navigation.
use crate::bridge::diagram::Diagram;
use crate::bridge::web::{NavigationAction, WebContent, WebResponse, WebView, WebViewOptions};
use gpui::App;
use std::future::Future;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    Html,
    Svg,
}

impl Kind {
    pub fn language(language: &str) -> Option<Self> {
        if language.eq_ignore_ascii_case("html") || language.eq_ignore_ascii_case("htm") {
            Some(Self::Html)
        } else if language.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else {
            None
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Svg => "SVG",
        }
    }
}

const PAGE: &str = "chro-artifact://preview/";
const SHELL: &str = include_str!("artifact.html");
const DRAW: &str = include_str!("artifact.js");
const WIDTH: f64 = 390.;
const MAX_HEIGHT: f64 = 4096.;
pub const MAX_BYTES: usize = 256 * 1024;

fn allowed(action: &NavigationAction) -> bool {
    action.main_frame == Some(true) && action.url == PAGE
}

/// A fresh nonpersistent page with no workspace schemes or message handlers.
/// The caller can rasterize the result like a Mermaid diagram.
pub fn draw(kind: Kind, source: String, cx: &mut App) -> impl Future<Output = Option<Diagram>> {
    let web = (source.len() <= MAX_BYTES).then(|| {
        WebView::offscreen(
            WebViewOptions::default()
                .scheme("chro-artifact", |request| {
                    Box::pin(async move {
                        if request.url == PAGE && request.method == "GET" {
                            WebResponse::ok("text/html; charset=utf-8", SHELL)
                        } else {
                            WebResponse::text(404, "Not found")
                        }
                    })
                })
                .allow_navigation(allowed),
            WIDTH,
            320.,
            cx,
        )
    });
    async move {
        let web = web?;
        let loaded = web.loaded();
        web.load(WebContent::Url(PAGE.into()));
        loaded.await.ok()?;
        let mut arguments = serde_json::Map::new();
        arguments.insert("source".into(), source.into());
        arguments.insert("svgOnly".into(), (kind == Kind::Svg).into());
        let size = web.call_async(DRAW, arguments).await.ok()?;
        let width = size.get("width")?.as_f64()?;
        let height = size.get("height")?.as_f64()?;
        if !(1. ..=2048.).contains(&width) || !(1. ..=MAX_HEIGHT).contains(&height) {
            return None;
        }
        let pdf = web.pdf(width, height).await.ok()?;
        Some(Diagram {
            pdf: Arc::new(pdf),
            width,
            height,
            title: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_static_shell_can_navigate() {
        let permits = |url: &str, main_frame| {
            allowed(&NavigationAction {
                url: url.into(),
                main_frame,
            })
        };
        assert!(permits(PAGE, Some(true)));
        assert!(!permits(PAGE, Some(false)));
        assert!(!permits(PAGE, None));
        for url in [
            "https://example.org",
            "http://localhost",
            "file:///tmp/x",
            "chro-preview://app/a",
            "data:text/html,x",
            "javascript:alert(1)",
        ] {
            assert!(!permits(url, Some(true)));
        }
        for rule in [
            "default-src 'none'",
            "base-uri 'none'",
            "form-action 'none'",
            "script-src 'none'",
        ] {
            assert!(SHELL.contains(rule));
        }
    }
}

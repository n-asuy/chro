//! The HTML preview of the files editor (SwiftUI app: ChroDomain
//! HtmlPreview.swift; files-editor.tsx, files/lib/preview-link.ts,
//! files/lib/embed-path.ts). The desktop frames the document from the
//! server's asset endpoint over http; the phone cannot reach that server, so
//! its web view loads the same endpoint through an app-answered scheme
//! ([`PreviewAddress`]) and the editor service's `read_asset`.
use serde_json::Value;

/// files-editor.tsx `HtmlViewMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlViewMode {
    Preview,
    Raw,
}

/// The HTML toolbar's state: Preview / Raw, the reload count the desktop
/// keys the frame by, and fullscreen, which only exists over the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlViewState {
    mode: HtmlViewMode,
    reload: u32,
    fullscreen_requested: bool,
}

impl Default for HtmlViewState {
    fn default() -> Self {
        Self {
            mode: HtmlViewMode::Preview,
            reload: 0,
            fullscreen_requested: false,
        }
    }
}

impl HtmlViewState {
    pub fn mode(&self) -> HtmlViewMode {
        self.mode
    }

    /// The desktop's `_r`: a new value loads the document again.
    pub fn reload(&self) -> u32 {
        self.reload
    }

    pub fn is_fullscreen(&self) -> bool {
        self.mode == HtmlViewMode::Preview && self.fullscreen_requested
    }

    /// Preview reloads the document (the desktop saves first, then bumps the
    /// key); Raw leaves fullscreen.
    pub fn show(&mut self, mode: HtmlViewMode) {
        self.mode = mode;
        match mode {
            HtmlViewMode::Preview => self.reload += 1,
            HtmlViewMode::Raw => self.fullscreen_requested = false,
        }
    }

    /// "Refresh preview".
    pub fn refresh(&mut self) {
        self.reload += 1;
    }

    /// "Fullscreen preview" / "Exit fullscreen".
    pub fn toggle_fullscreen(&mut self) {
        if self.mode == HtmlViewMode::Preview {
            self.fullscreen_requested = !self.fullscreen_requested;
        }
    }
}

/// The directory part of a path, empty at the root.
fn directory(path: &str) -> &str {
    path.rfind('/').map_or("", |slash| &path[..slash])
}

/// embed-path.ts `resolveEmbedPath`: a reference written inside the document
/// at `document_path`, resolved in that document's space (root-relative, or
/// host-absolute when the document itself is).
pub fn resolve_embed_path(document_path: Option<&str>, reference: &str) -> String {
    let absolute_space = document_path.is_some_and(|p| p.starts_with('/'));
    let joined = if reference.starts_with('/') {
        reference.to_owned()
    } else {
        match document_path.map(directory).unwrap_or("") {
            "" => reference.to_owned(),
            dir => format!("{dir}/{reference}"),
        }
    };
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/').filter(|s| !s.is_empty()) {
        match segment {
            ".." => {
                segments.pop();
            }
            "." => {}
            other => segments.push(other),
        }
    }
    let normalized = segments.join("/");
    if absolute_space {
        format!("/{normalized}")
    } else {
        normalized
    }
}

/// A link click the preview bridge reported (`chro:preview-link`, the
/// server's `preview_link_bridge.js`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLinkMessage {
    /// The `href` attribute exactly as written.
    pub href: String,
    /// `href` resolved against the document's URL.
    pub url: String,
    /// Served by the same asset endpoint as the document: a file of the checkout.
    pub local: bool,
}

impl PreviewLinkMessage {
    pub const TYPE: &'static str = "chro:preview-link";

    /// The exact shape or nothing: the preview runs arbitrary project HTML,
    /// which may post its own messages.
    pub fn parse(body: &Value) -> Option<Self> {
        let object = body.as_object()?;
        if object.get("type")?.as_str()? != Self::TYPE {
            return None;
        }
        Some(Self {
            href: object.get("href")?.as_str()?.to_owned(),
            url: object.get("url")?.as_str()?.to_owned(),
            local: object.get("local")?.as_bool()?,
        })
    }
}

/// What a forwarded click opens (preview-link.ts `resolvePreviewLinkTarget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewLinkTarget {
    /// A file of the checkout, root-relative.
    File(String),
    /// A web page or mail address, for the system.
    External(String),
}

const EXTERNAL_SCHEMES: [&str; 3] = ["http", "https", "mailto"];

/// The scheme of an absolute address (`https:`), lowercased.
fn scheme_of(address: &str) -> Option<String> {
    let colon = address.find(':')?;
    let scheme = &address[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then(|| scheme.to_ascii_lowercase())
}

impl PreviewLinkTarget {
    /// `None` when the click has no action (the bridge already kept the frame
    /// where it was).
    pub fn resolve(message: &PreviewLinkMessage, document_path: Option<&str>) -> Option<Self> {
        let href = message.href.trim();
        if href.is_empty() || href.starts_with('#') {
            return None;
        }
        if !message.local {
            let scheme = scheme_of(&message.url)?;
            return EXTERNAL_SCHEMES
                .contains(&scheme.as_str())
                .then(|| Self::External(message.url.clone()));
        }
        // Same endpoint, yet written as a full address: it names a route of
        // the endpoint, from which no file path can be recovered.
        if scheme_of(href).is_some() || href.starts_with("//") {
            return None;
        }
        let without_fragment = href.split('#').next().unwrap_or("");
        let path_part = without_fragment.split('?').next().unwrap_or("");
        if path_part.is_empty() {
            return None;
        }
        let decoded = path_part
            .split('/')
            .map(|segment| percent_decode(segment).unwrap_or_else(|| segment.to_owned()))
            .collect::<Vec<_>>()
            .join("/");
        let path = resolve_embed_path(document_path, &decoded);
        (!path.is_empty() && path != "/").then_some(Self::File(path))
    }
}

/// What a `chro-preview:` address asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreviewRequest {
    /// The app's page that frames the document.
    Shell,
    /// A file of the checkout and the query the document asked with.
    Asset {
        path: String,
        query: Vec<(String, String)>,
    },
    /// Not an address of this preview, or one that would leave the checkout.
    Refused,
}

/// The URLs the phone's preview loads. `chro-preview://shell/` is the app's
/// page that frames the document the way the desktop's editor does (the
/// bridge talks to its parent window); `chro-preview://workspace/<path>` is
/// the checkout's asset endpoint, so relative references in the document
/// resolve to sibling files exactly as they do on the desktop.
pub struct PreviewAddress;

impl PreviewAddress {
    pub const SCHEME: &'static str = "chro-preview";
    const SHELL_HOST: &'static str = "shell";
    const WORKSPACE_HOST: &'static str = "workspace";
    /// files/lib/preview-link.ts `PREVIEW_BRIDGE_PARAM`.
    pub const BRIDGE_PARAMETER: &'static str = "preview_bridge";

    pub fn shell_url() -> String {
        format!("{}://{}/", Self::SCHEME, Self::SHELL_HOST)
    }

    /// The framed document: opted into the bridge, keyed by the reload count
    /// (the desktop's `_r`).
    pub fn document_url(path: &str, reload: u32) -> String {
        let encoded: String = path
            .split('/')
            .map(|segment| format!("/{}", percent_encode(segment)))
            .collect();
        format!(
            "{}://{}{encoded}?_r={reload}&{}=1",
            Self::SCHEME,
            Self::WORKSPACE_HOST,
            Self::BRIDGE_PARAMETER
        )
    }

    pub fn request(url: &str) -> PreviewRequest {
        let Some((scheme, rest)) = url.split_once("://") else {
            return PreviewRequest::Refused;
        };
        if !scheme.eq_ignore_ascii_case(Self::SCHEME) {
            return PreviewRequest::Refused;
        }
        let rest = rest.split('#').next().unwrap_or("");
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (host, path) = match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash..]),
            None => (rest, ""),
        };
        let host = host.to_ascii_lowercase();
        if host == Self::SHELL_HOST {
            return if path.is_empty() || path == "/" {
                PreviewRequest::Shell
            } else {
                PreviewRequest::Refused
            };
        }
        if host != Self::WORKSPACE_HOST || !path.starts_with('/') {
            return PreviewRequest::Refused;
        }
        let mut segments = Vec::new();
        for raw in path[1..].split('/') {
            match percent_decode(raw) {
                Some(segment)
                    if !segment.is_empty()
                        && segment != "."
                        && segment != ".."
                        && !segment.contains('/')
                        && !segment.contains('\0') =>
                {
                    segments.push(segment)
                }
                _ => return PreviewRequest::Refused,
            }
        }
        let query = query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                let decode = |s: &str| percent_decode(s).unwrap_or_else(|| s.to_owned());
                (decode(name), decode(value))
            })
            .collect();
        PreviewRequest::Asset {
            path: segments.join("/"),
            query,
        }
    }

    /// The app page that frames the document: the desktop's iframe and
    /// sandbox flags, and a relay of the bridge's `postMessage` from that
    /// frame (and only that frame) to the app.
    pub fn shell_html(document_url: &str, title: &str, message_name: &str) -> String {
        format!(
            r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<style>html,body{{margin:0;height:100%;background:#fff}}iframe{{display:block;border:0;width:100%;height:100%}}</style>
</head><body>
<iframe title="{title}" src="{src}" sandbox="allow-scripts allow-same-origin allow-forms allow-popups"></iframe>
<script>
(function () {{
  var frame = document.querySelector("iframe");
  window.addEventListener("message", function (event) {{
    if (event.source !== frame.contentWindow) return;
    window.webkit.messageHandlers.{message_name}.postMessage(event.data);
  }});
}})();
</script>
</body></html>
"#,
            title = escape(title),
            src = escape(document_url),
        )
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A path segment percent-encoded as `CharacterSet.urlPathAllowed` minus
/// `/?#;` does: unreserved, sub-delimiters but `;`, `:` and `@` stay.
fn percent_encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        let keep = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b'='
                    | b':'
                    | b'@'
            );
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `%XX` escapes decoded; `None` when they are malformed or not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preview_reloads_and_raw_leaves_fullscreen() {
        let mut state = HtmlViewState::default();
        assert_eq!(state.mode(), HtmlViewMode::Preview);
        state.toggle_fullscreen();
        assert!(state.is_fullscreen());
        state.show(HtmlViewMode::Raw);
        assert!(!state.is_fullscreen());
        state.toggle_fullscreen();
        assert!(!state.is_fullscreen(), "no fullscreen over the source");
        state.show(HtmlViewMode::Preview);
        assert_eq!(state.reload(), 1);
        state.refresh();
        assert_eq!(state.reload(), 2);
        assert!(!state.is_fullscreen());
    }

    #[test]
    fn embed_paths_resolve_in_the_documents_space() {
        assert_eq!(
            resolve_embed_path(Some("docs/a/index.html"), "../img/x.png"),
            "docs/img/x.png"
        );
        assert_eq!(resolve_embed_path(Some("index.html"), "./b.html"), "b.html");
        assert_eq!(
            resolve_embed_path(Some("docs/a.html"), "/top.html"),
            "top.html"
        );
        assert_eq!(
            resolve_embed_path(Some("/abs/doc/a.html"), "b.html"),
            "/abs/doc/b.html"
        );
        assert_eq!(resolve_embed_path(None, "a/../../b"), "b");
    }

    #[test]
    fn link_messages_have_one_exact_shape() {
        let good = json!({"type": "chro:preview-link", "href": "b.html", "url": "chro-preview://workspace/b.html", "local": true});
        assert_eq!(
            PreviewLinkMessage::parse(&good),
            Some(PreviewLinkMessage {
                href: "b.html".into(),
                url: "chro-preview://workspace/b.html".into(),
                local: true
            })
        );
        let mut wrong_type = good.clone();
        wrong_type["type"] = json!("other");
        assert_eq!(PreviewLinkMessage::parse(&wrong_type), None);
        let mut not_bool = good.clone();
        not_bool["local"] = json!(1);
        assert_eq!(PreviewLinkMessage::parse(&not_bool), None);
        assert_eq!(PreviewLinkMessage::parse(&json!("text")), None);
    }

    fn message(href: &str, url: &str, local: bool) -> PreviewLinkMessage {
        PreviewLinkMessage {
            href: href.into(),
            url: url.into(),
            local,
        }
    }

    #[test]
    fn clicks_open_checkout_files_or_web_pages() {
        let doc = Some("site/index.html");
        assert_eq!(
            PreviewLinkTarget::resolve(&message("pages/a%20b.html?x=1#top", "", true), doc),
            Some(PreviewLinkTarget::File("site/pages/a b.html".into()))
        );
        assert_eq!(
            PreviewLinkTarget::resolve(&message("#top", "", true), doc),
            None
        );
        assert_eq!(
            PreviewLinkTarget::resolve(&message("chro-preview://workspace/x", "", true), doc),
            None,
            "a full address of the endpoint names no file"
        );
        assert_eq!(
            PreviewLinkTarget::resolve(
                &message("https://example.com", "https://example.com/", false),
                doc
            ),
            Some(PreviewLinkTarget::External("https://example.com/".into()))
        );
        assert_eq!(
            PreviewLinkTarget::resolve(&message("x", "javascript:alert(1)", false), doc),
            None
        );
        assert_eq!(
            PreviewLinkTarget::resolve(&message("..", "", true), Some("index.html")),
            None
        );
    }

    #[test]
    fn addresses_round_trip_and_never_leave_the_checkout() {
        let url = PreviewAddress::document_url("docs/My Page;1.html", 3);
        assert_eq!(
            url,
            "chro-preview://workspace/docs/My%20Page%3B1.html?_r=3&preview_bridge=1"
        );
        assert_eq!(
            PreviewAddress::request(&url),
            PreviewRequest::Asset {
                path: "docs/My Page;1.html".into(),
                query: vec![
                    ("_r".into(), "3".into()),
                    ("preview_bridge".into(), "1".into())
                ],
            }
        );
        assert_eq!(
            PreviewAddress::request(&PreviewAddress::shell_url()),
            PreviewRequest::Shell
        );
        for refused in [
            "chro-preview://workspace/a/../b",
            "chro-preview://workspace/a/%2E%2E/b",
            "chro-preview://workspace/a%2Fb",
            "chro-preview://workspace//a",
            "chro-preview://workspace/",
            "chro-preview://shell/x",
            "chro-preview://elsewhere/a",
            "https://workspace/a",
            "chro-preview://workspace/%ZZ",
        ] {
            assert_eq!(
                PreviewAddress::request(refused),
                PreviewRequest::Refused,
                "{refused}"
            );
        }
    }

    #[test]
    fn the_shell_frames_the_document_and_relays_its_messages() {
        let html = PreviewAddress::shell_html(
            "chro-preview://workspace/a.html?_r=1&x=\"",
            "a<b>.html",
            "previewLink",
        );
        assert!(html.contains(r#"src="chro-preview://workspace/a.html?_r=1&amp;x=&quot;""#));
        assert!(html.contains(r#"title="a&lt;b&gt;.html""#));
        assert!(
            html.contains(r#"sandbox="allow-scripts allow-same-origin allow-forms allow-popups""#)
        );
        assert!(html.contains("window.webkit.messageHandlers.previewLink.postMessage(event.data)"));
    }
}

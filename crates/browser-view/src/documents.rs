//! The documents and scripts a surface loads: viewer documents built around
//! the bundled editors, media players, the HTML preview bridge and the host IPC
//! script.
//!
//! Every builder is portable. Where a document needs a viewer bundle it takes
//! an [`AssetSource`]: the desktop inlines the bundles compiled into the
//! binary, the web client points at the same files served under
//! [`SURFACE_ASSET_PREFIX`]. The bundles themselves are identical for both.

#[cfg(feature = "native-surface")]
mod embedded;

/// Where a served document finds the viewer bundles, relative to the app
/// origin.
pub const SURFACE_ASSET_PREFIX: &str = "/surfaces/";

/// A viewer bundle a surface document loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceAsset {
    CodeEditor,
    CodeEditorStyles,
    Drawing,
    DrawingStyles,
    PdfViewer,
    PdfWorker,
}

impl SurfaceAsset {
    pub const ALL: [Self; 6] = [
        Self::CodeEditor,
        Self::CodeEditorStyles,
        Self::Drawing,
        Self::DrawingStyles,
        Self::PdfViewer,
        Self::PdfWorker,
    ];

    /// The bundle's file name, in `assets/` and under [`SURFACE_ASSET_PREFIX`].
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::CodeEditor => "codemirror.js",
            Self::CodeEditorStyles => "codemirror.css",
            Self::Drawing => "excalidraw.js",
            Self::DrawingStyles => "excalidraw.css",
            Self::PdfViewer => "pdf.js",
            Self::PdfWorker => "pdf-worker.js",
        }
    }

    fn served_path(self) -> String {
        format!("{SURFACE_ASSET_PREFIX}{}", self.file_name())
    }
}

/// How a document gets its viewer bundles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetSource {
    /// The bundles compiled into the binary, inlined into each document. A
    /// document built this way loads nothing but the content it shows.
    #[cfg(feature = "native-surface")]
    Inline,
    /// The bundles the page loads from its own origin under
    /// [`SURFACE_ASSET_PREFIX`]; the document carries no bundle source.
    Served,
}

impl AssetSource {
    /// The element that runs a script bundle.
    fn script(self, asset: SurfaceAsset) -> String {
        match self {
            #[cfg(feature = "native-surface")]
            Self::Inline => format!("<script>{}</script>", embedded::text(asset)),
            Self::Served => format!("<script src=\"{}\"></script>", asset.served_path()),
        }
    }

    /// A style bundle as the rules that end the document's `<style>` element
    /// and the element that follows it. Either way the bundle's rules come
    /// after the document's own, so the cascade is the same.
    fn styles(self, asset: SurfaceAsset) -> (String, String) {
        match self {
            #[cfg(feature = "native-surface")]
            Self::Inline => (embedded::text(asset), String::new()),
            Self::Served => (
                String::new(),
                format!("<link rel=\"stylesheet\" href=\"{}\">", asset.served_path()),
            ),
        }
    }

    /// The module the PDF viewer starts its worker from. The viewer always
    /// creates the worker from this text through a blob URL. A blob URL has
    /// no path to resolve a relative import against, but its origin is the
    /// document's, so the served worker is imported by absolute URL.
    fn pdf_worker_module(self) -> String {
        match self {
            #[cfg(feature = "native-surface")]
            Self::Inline => embedded::text(SurfaceAsset::PdfWorker),
            Self::Served => format!(
                "import(self.location.origin + {});",
                serde_json::to_string(&SurfaceAsset::PdfWorker.served_path())
                    .expect("a path is serializable")
            ),
        }
    }
}

/// Number of compiled-in viewer bundles this process has decoded.
#[cfg(feature = "native-surface")]
pub fn decoded_bundle_count() -> usize {
    embedded::decode_count()
}

/// Reports pointer presses and Escape inside a surface to its host.
pub const WORKSPACE_FOCUS_SCRIPT: &str = r#"document.addEventListener('pointerdown', () => {
  window.ipc.postMessage(JSON.stringify({type: 'workspace_surface_focus'}));
}, true);
document.addEventListener('keydown', event => {
  if(event.key === 'Escape') window.ipc.postMessage(JSON.stringify({type:'workspace_surface_escape'}));
}, true);"#;

const HTML_PREVIEW_LINK_BRIDGE: &str = r#"
function chroPreviewPost(message) {
  message = JSON.stringify(message);
  if (window.ipc && window.ipc.postMessage) window.ipc.postMessage(message);
  else if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.ipc) window.webkit.messageHandlers.ipc.postMessage(message);
}
window.chroPreviewFullscreen = false;
document.addEventListener('click', function(event) {
  if (event.defaultPrevented || event.button !== 0) return;
  const target = event.target;
  const anchor = target && target.closest ? target.closest('a[href]') : null;
  if (!anchor) return;
  const href = (anchor.getAttribute('href') || '').trim();
  if (!href || href.charAt(0) === '#') return;
  let resolved;
  try { resolved = new URL(href, anchor.baseURI || document.baseURI); } catch (_error) { return; }
  if (!['http:', 'https:', 'mailto:'].includes(resolved.protocol)) return;
  event.preventDefault();
  chroPreviewPost({
    type: 'chro:preview-link',
    href: href,
    url: resolved.href,
    local: resolved.origin === window.location.origin
  });
}, false);
document.addEventListener('keydown', function(event) {
  if (event.key !== 'Escape' || !window.chroPreviewFullscreen) return;
  event.preventDefault();
  event.stopPropagation();
  chroPreviewPost({ type: 'chro:preview-exit-fullscreen' });
}, true);
"#;

/// The annotation overlay is shared with the server, which appends it to
/// documents shown in an embedded frame. Here the document is the top-level
/// page of a webview, so the same messages travel through native IPC.
pub fn html_preview_script() -> String {
    const OVERLAY: &str = include_str!("../../server/src/routes/rpc/preview_annotation_overlay.js");
    let overlay = OVERLAY
        .replace("if (window.parent === window) return;", "")
        .replace("event.source !== window.parent", "event.source !== window")
        .replace("window.parent.postMessage(", "chroPreviewPostMessage(");
    format!(
        "{HTML_PREVIEW_LINK_BRIDGE}\nfunction chroPreviewPostMessage(message) {{ chroPreviewPost(message); }}\n{overlay}"
    )
}

/// A file shown by one of the media player documents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Pdf,
    Video,
    Audio,
}

/// Where a workspace media file is navigated to before its player replaces
/// the document. PDF and video load an empty shell on the file's origin; an
/// audio file opens as itself.
pub fn media_navigation_url(kind: MediaKind, url: &str) -> String {
    if matches!(kind, MediaKind::Pdf | MediaKind::Video) {
        format!(
            "{url}{}editor_shell=true",
            if url.contains('?') { '&' } else { '?' }
        )
    } else {
        url.to_string()
    }
}

fn media_locale(url: &str) -> ui_core::i18n::Locale {
    if url.contains("_locale=ja") {
        ui_core::i18n::Locale::Ja
    } else {
        ui_core::i18n::Locale::En
    }
}

fn pdf_html(assets: AssetSource, url: &str) -> String {
    use ui_core::i18n::TranslationKey as T;
    let locale = media_locale(url);
    let config = json_script_data_escape(&serde_json::json!({ "url": url, "labels": {
        "error": locale.original_text(T::FilePdfError), "pages": locale.original_text(T::FilePdfPages),
    }}).to_string());
    let worker = json_script_data_escape(
        &serde_json::to_string(&assets.pdf_worker_module()).expect("worker is serializable"),
    );
    let script = assets.script(SurfaceAsset::PdfViewer);
    let loading = locale.original_text(T::FilePdfLoading);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;height:100%;background:#27272a;color:#aaa;font:12px system-ui}}
#viewport{{height:100%;box-sizing:border-box;overflow:auto;text-align:center;padding:20px}}
canvas{{display:block;margin:16px auto;background:white;box-shadow:0 1px 5px #0008;max-width:none}}
#status{{position:sticky;top:0;background:#27272a;padding:8px}}
</style></head><body><main id="viewport"><div id="status">{loading}</div></main>
<script id="chro-media-config" type="application/json">{config}</script><script id="chro-media-worker" type="application/json">{worker}</script>{script}</body></html>"#
    )
}

/// The player document for a media file at `url`.
pub fn media_html(assets: AssetSource, kind: MediaKind, url: &str) -> String {
    match kind {
        MediaKind::Pdf => pdf_html(assets, url),
        MediaKind::Video => video_html(url),
        MediaKind::Audio => audio_html(url),
    }
}

fn video_html(url: &str) -> String {
    use ui_core::i18n::TranslationKey as T;
    let locale = media_locale(url);
    let loading = locale.original_text(T::FileVideoLoading);
    let failure = serde_json::to_string(locale.original_text(T::FileVideoError))
        .expect("label is serializable");
    let url = html_attribute_escape(url);
    let media = format!(
        "<video id=\"media\" src=\"{url}\" controls playsinline preload=\"metadata\"></video>"
    );
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="dark light"><style>
html,body{{margin:0;width:100%;height:100%;overflow:hidden;background:#121317;color:#9ca3af;font-family:-apple-system,sans-serif}}
#viewport{{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;overflow:auto;padding:24px;box-sizing:border-box}}
#status{{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;pointer-events:none;z-index:1}}
#status[hidden]{{display:none}}
#media{{display:block;min-width:0;min-height:0;width:auto;height:auto;max-width:100%;max-height:100%;border:0;object-fit:contain;transform-origin:center center;transition:transform 200ms cubic-bezier(.4,0,.2,1)}}
</style></head><body><div id="status">{loading}</div><div id="viewport">{media}</div><script>
window.chroSetTransform=function(scale,rotation){{const media=document.getElementById('media');if(!media)return;media.style.maxWidth=(scale*100)+'%';media.style.maxHeight=(scale*100)+'%';media.style.transform='rotate('+rotation+'deg)';}};
const media=document.getElementById('media'),status=document.getElementById('status');
media.style.visibility='hidden';
media.addEventListener('loadedmetadata',function(){{media.style.width=media.videoWidth+'px';media.style.height=media.videoHeight+'px';media.style.visibility='visible';status.hidden=true;window.ipc?.postMessage(JSON.stringify({{type:'chro:media-metadata',width:media.videoWidth,height:media.videoHeight}}));}});
media.addEventListener('error',function(){{media.style.display='none';status.hidden=false;status.textContent={failure};}});

</script></body></html>"#
    )
}

/// Replaces the document a media file opened as with its player. The page stays
/// on the file's origin, so the player's own requests, ranges included, carry
/// the cookie the authorized navigation set.
pub fn media_document_script(assets: AssetSource, kind: MediaKind, url: &str) -> String {
    let page =
        serde_json::to_string(&media_html(assets, kind, url)).expect("a page is serializable");
    format!(
        r#"if (window.top === window) {{
  const page = {page};
  document.addEventListener('DOMContentLoaded', () => {{
    for (const media of document.querySelectorAll('video, audio')) {{
      media.pause();
      media.remove();
    }}
    const next = new DOMParser().parseFromString(page, 'text/html').documentElement;
    document.documentElement.replaceWith(document.adoptNode(next));
    for (const script of document.querySelectorAll('script')) {{
      if (script.type === 'application/json') continue;
      const running = document.createElement('script');
      running.textContent = script.textContent;
      script.replaceWith(running);
    }}
  }}, {{ once: true }});
}}"#
    )
}

/// A player for one audio file. Streams of unknown length report an infinite
/// duration, which shows as no duration at all.
fn audio_html(url: &str) -> String {
    let url = html_attribute_escape(url);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="dark light"><style>
html,body{{margin:0;width:100%;height:100%;overflow:hidden;background:#121317;color:#9ca3af;font:12px -apple-system,sans-serif}}
#player{{box-sizing:border-box;height:100%;padding:32px;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:24px}}
#icon{{width:48px;height:48px}}
#media{{width:100%;max-width:576px}}
#status[data-error="true"]{{color:#ef4444}}
</style></head><body><div id="player"><svg id="icon" viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 10v3M6 6v11M10 3v18M14 8v7M18 5v13M22 10v3"/></svg><div id="status"></div><audio id="media" src="{url}" controls preload="metadata"></audio></div><script>
const media=document.getElementById('media');
const status=document.getElementById('status');
const pad=(value)=>String(value).padStart(2,'0');
const format=(seconds)=>{{const total=Math.round(seconds);const h=Math.floor(total/3600);const m=Math.floor((total%3600)/60);const s=pad(total%60);return h>0?`${{h}}:${{pad(m)}}:${{s}}`:`${{m}}:${{s}}`;}};
media.addEventListener('loadedmetadata',()=>{{if(Number.isFinite(media.duration))status.textContent=format(media.duration);}});
media.addEventListener('error',()=>{{status.dataset.error='true';status.textContent='Failed to load audio';}});
</script></body></html>"#
    )
}

pub fn editor_document_url(config: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(config)
        .ok()?
        .get("documentUrl")?
        .as_str()
        .map(str::to_string)
}

pub fn editor_document_script(assets: AssetSource, config: &str) -> String {
    let html = serde_json::to_string(&code_editor_html(assets, config))
        .expect("editor HTML is serializable");
    format!(
        r#"if (window.top === window) {{
        document.addEventListener('DOMContentLoaded', () => {{
            const next = new DOMParser().parseFromString({html}, 'text/html').documentElement;
            document.documentElement.replaceWith(document.adoptNode(next));
            for (const script of document.querySelectorAll('script')) {{
                if (script.type === 'application/json') continue;
                const running = document.createElement('script');
                running.textContent = script.textContent;
                script.replaceWith(running);
            }}
        }}, {{ once: true }});
    }}"#
    )
}

pub fn code_editor_html(assets: AssetSource, config: &str) -> String {
    let script = assets.script(SurfaceAsset::CodeEditor);
    let (styles, stylesheet) = assets.styles(SurfaceAsset::CodeEditorStyles);
    // CSV uses a separate JS initializer, so install the theme before either
    // editor starts. Both form fields and in-cell editors share GPUI's tokens.
    let dark = serde_json::from_str::<serde_json::Value>(config)
        .ok()
        .and_then(|value| value.get("dark").and_then(serde_json::Value::as_bool))
        .unwrap_or(false);
    let theme = if dark { "dark" } else { "light" };
    let focus_width = ui_core::GEOMETRY.focus_ring_width;
    let focus_offset = ui_core::GEOMETRY.focus_ring_offset;
    let focus_alpha = ui_core::FOCUS_RING_ALPHA;
    let css_rgb = |color: ui_core::Color| {
        format!(
            "{} {} {}",
            (color.red * 255.0).round() as u8,
            (color.green * 255.0).round() as u8,
            (color.blue * 255.0).round() as u8,
        )
    };
    let focus_light = css_rgb(ui_core::SemanticColors::LIGHT.primary);
    let focus_dark = css_rgb(ui_core::SemanticColors::DARK.primary);
    let config = json_script_data_escape(config);
    format!(
        r#"<!doctype html><html data-theme="{theme}"><head><meta charset="utf-8"><meta name="color-scheme" content="light dark"><style>
:root{{--chro-focus-color:{focus_light};--primary:200 82% 49%;--destructive:0 72% 51%;--color-text-100:31 35 42;--color-text-300:75 85 99;--color-text-400:107 114 128;--color-border-200:229 231 235;--color-background-100:255 255 255;--color-background-90:243 244 246;--color-background-80:229 231 235;--color-primary-100:14 134 212;--font-inter:Inter}}
[data-theme="dark"]{{--chro-focus-color:{focus_dark};--primary:199 89% 58%;--destructive:0 84% 60%;--color-text-100:229 231 235;--color-text-300:176 183 195;--color-text-400:156 163 175;--color-border-200:58 58 58;--color-background-100:30 30 30;--color-background-90:38 38 38;--color-background-80:50 50 50;--color-primary-100:77 184 241}}
html,body,#editor{{margin:0;width:100%;height:100%;overflow:hidden;background:rgb(var(--color-background-100));color:rgb(var(--color-text-100))}}
body{{font-family:Inter,system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}}
#editor.cm-editor-container{{box-sizing:border-box;padding:22px 28px 48px;height:100%;overflow:hidden}}
#editor.cm-code-mode{{padding:0}}
#editor .cm-editor{{height:100%}}
#editor .cm-scroller{{height:100%;overflow:auto}}
#editor.cm-code-mode .cm-content{{padding:14px 18px 120px}}
#editor.merge-diff-editor{{overflow-y:auto}}
#editor.merge-diff-editor .cm-editor{{height:auto}}
#editor.merge-diff-editor .cm-scroller{{height:auto;overflow:visible}}
#editor.merge-diff-editor .cm-content{{max-width:none;margin:0}}
#editor.chro-csv{{display:flex;flex-direction:column;font-size:12px;outline:0}}
.chro-csv nav{{display:flex;gap:4px;min-height:32px;padding:4px 8px;box-sizing:border-box;border-bottom:1px solid rgb(var(--color-border-200))}}
.chro-csv button{{font:inherit;color:inherit;background:transparent;border:0;border-radius:4px;padding:4px 8px;cursor:pointer}}
.chro-csv button:hover{{background:rgb(var(--color-background-90))}}
.chro-csv-scroll{{flex:1;min-height:0;overflow:auto}}
.chro-csv table{{border-collapse:separate;border-spacing:0;table-layout:fixed;user-select:none}}
.chro-csv td,.chro-csv th{{position:relative;box-sizing:border-box;height:32px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;padding:6px 9px;text-align:left;border-right:1px solid rgb(var(--color-border-200));border-bottom:1px solid rgb(var(--color-border-200));font-weight:400}}
.chro-csv thead{{position:sticky;top:0;z-index:2;background:rgb(var(--color-background-90))}}
.chro-csv th{{font-weight:600}}
.chro-csv .chro-csv-number{{color:rgb(var(--color-text-400));text-align:center;background:rgb(var(--color-background-90))}}
.chro-csv [data-selected=true]{{background:rgb(var(--color-primary-100)/.12)}}
.chro-csv [data-active=true]{{box-shadow:inset 0 0 0 1px rgb(var(--color-primary-100))}}
.chro-csv input{{position:absolute;inset:0;width:100%;height:100%;box-sizing:border-box;border:0;outline:0;padding:6px 9px;font:inherit;color:inherit;background:transparent}}
.chro-csv td:focus-within,.chro-csv th:focus-within{{background:rgb(var(--color-background-100));box-shadow:none;outline:{focus_width}px solid rgb(var(--chro-focus-color)/{focus_alpha});outline-offset:{focus_offset}px}}
.chro-csv-resize{{position:absolute;right:0;top:0;width:6px;height:100%;cursor:col-resize;touch-action:none}}
.chro-csv footer{{padding:8px 12px;color:rgb(var(--color-text-400));border-top:1px solid rgb(var(--color-border-200))}}
{styles}
</style>{stylesheet}</head><body><script id="chro-editor-config" type="application/json">{config}</script><div id="editor" class="cm-editor-container"></div>{script}</body></html>"#
    )
}

pub fn drawing_html(assets: AssetSource, document: &str) -> String {
    let script = assets.script(SurfaceAsset::Drawing);
    let (styles, stylesheet) = assets.styles(SurfaceAsset::DrawingStyles);
    let document = json_script_data_escape(document);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="color-scheme" content="light"><style>
html,body,#root{{margin:0;width:100%;height:100%;overflow:hidden;background:#fff}}
.sidebar-trigger__label-element,.default-sidebar-trigger,.sidebar-trigger{{display:none!important}}
{styles}
</style>{stylesheet}</head><body><script id="chro-excalidraw-initial" type="application/json">{document}</script><div id="root"></div>{script}</body></html>"#
    )
}

fn json_script_data_escape(value: &str) -> String {
    value
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn html_attribute_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// CSP precedes all document markup, so subresources cannot escape the preview.
pub fn isolated_html_document(html: &str) -> String {
    format!(
        r#"<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'">{html}"#
    )
}

#[cfg(test)]
pub(crate) fn execute_script(script: &str, scenario: &str) -> Vec<serde_json::Value> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut child = process::std_command("node")
        .args([
            "-e",
            include_str!("test_support/native_bridge.cjs"),
            scenario,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node.js is required for native bridge behavior tests");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{scenario}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[cfg(all(test, feature = "native-surface"))]
mod desktop_goldens;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SurfaceInbox;

    #[test]
    #[cfg(feature = "native-surface")]
    fn media_document_escapes_urls_and_installs_transform_bridge() {
        let html = media_html(
            AssetSource::Inline,
            MediaKind::Video,
            "http://x/a?b=1&c=2\"",
        );
        assert!(html.contains("b=1&amp;c=2&quot;"));
        assert!(html.contains("chroSetTransform"));
        assert!(html.contains("<video"));
    }

    #[test]
    #[cfg(feature = "native-surface")]
    fn media_opens_as_itself_and_becomes_its_player() {
        let script = media_document_script(AssetSource::Inline, MediaKind::Audio, "http://x/a.mp3");
        assert!(script.starts_with("if (window.top === window)"));
        assert!(script.contains("DOMContentLoaded"));
        let pdf = media_document_script(AssetSource::Inline, MediaKind::Pdf, "http://x/a.pdf?_r=1");
        assert!(pdf.contains("chro-media-config"));
        assert!(pdf.contains("chro-media-worker"));
        assert!(pdf.contains("chro:media-metadata"));
        assert_eq!(
            media_navigation_url(MediaKind::Pdf, "http://x/a.pdf?_r=1"),
            "http://x/a.pdf?_r=1&editor_shell=true"
        );
        assert_eq!(
            media_navigation_url(MediaKind::Video, "http://x/a.mp4"),
            "http://x/a.mp4?editor_shell=true"
        );
        assert!(script.contains("<audio id=\\\"media\\\""));
    }

    #[test]
    fn audio_document_escapes_its_url_and_plays_inline() {
        let html = audio_html("http://x/a.mp3?b=1&c=2\"");
        assert!(html.contains("b=1&amp;c=2&quot;"));
        assert!(html.contains("<audio id=\"media\""));
        execute_script(&html, "audio");
    }

    #[test]
    #[cfg(feature = "native-surface")]
    fn drawing_document_is_embedded_as_safe_json_with_the_local_editor_bundle() {
        let html = drawing_html(
            AssetSource::Inline,
            r#"{"type":"excalidraw","elements":[],"label":"</script>"}"#,
        );
        assert!(html.contains("chro-excalidraw-initial"));
        assert!(html.contains(r#"\u003c/script\u003e"#));
        assert!(html.contains("excalidraw-change"));
        assert!(html.contains("<div id=\"root\"></div>"));
    }

    #[test]
    #[cfg(feature = "native-surface")]
    fn code_document_uses_safe_configuration_without_a_markdown_surface() {
        let html = code_editor_html(
            AssetSource::Inline,
            r#"{"content":"</script>","filePath":"src/main.rs"}"#,
        );
        assert!(html.contains("chro-editor-config"));
        assert!(html.contains(r#"\u003c/script\u003e"#));
        assert!(html.contains("chroEditorCommand"));
        assert!(html.contains("cm-code-mode"));
        assert!(!html.contains("chro-properties"));
        assert!(!html.contains("cm-task-checkbox-wrapper"));
        let csv = code_editor_html(
            AssetSource::Inline,
            r#"{"content":"name\nAlpha","csv":true,"dark":true}"#,
        );
        assert!(csv.contains(r#"<html data-theme="dark">"#));
        assert!(html.contains(r#"<html data-theme="light">"#));
    }

    #[test]
    fn html_preview_bridge_intercepts_only_navigating_links() {
        execute_script(HTML_PREVIEW_LINK_BRIDGE, "links");
    }

    #[test]
    fn annotation_overlay_talks_to_the_host_instead_of_a_parent_frame() {
        execute_script(&html_preview_script(), "overlay");
    }

    #[test]
    fn surface_escape_is_forwarded_once_without_queuing_an_editor_message() {
        let inbox = SurfaceInbox::default();
        for message in execute_script(WORKSPACE_FOCUS_SCRIPT, "escape") {
            inbox.receive(&message.to_string());
        }
        assert!(inbox.take_escape_request());
        assert!(!inbox.take_escape_request());
        assert!(!inbox.take_focus_request());
        assert!(inbox.take_messages().is_empty());
    }

    #[test]
    fn surface_focus_events_are_explicit_and_do_not_consume_editor_events() {
        let inbox = SurfaceInbox::default();
        for message in execute_script(WORKSPACE_FOCUS_SCRIPT, "focus") {
            inbox.receive(&message.to_string());
        }
        let selection = r#"{"type":"selection","anchor":0,"head":2}"#;
        inbox.receive(selection);
        assert_eq!(inbox.take_messages(), vec![selection.to_owned()]);
        assert!(inbox.take_focus_request());
        assert!(!inbox.take_focus_request());
    }

    #[test]
    fn policy_is_before_untrusted_markup_and_blocks_network() {
        let html = isolated_html_document("<script src='https://example.com/a.js'></script>");
        assert!(html.find("default-src 'none'").unwrap() < html.find("<script").unwrap());
        assert!(html.contains("connect-src 'none'"));
        assert!(!html.contains("'self'"));
    }
}

/// Documents for the web client, which serves the viewer bundles as files of
/// its own origin.
#[cfg(test)]
mod served_tests {
    use super::*;

    /// A fragment of every bundle that occurs nowhere in the documents built
    /// around it: finding one means the bundle was inlined.
    const BUNDLE_FINGERPRINTS: [&str; 4] = [
        "chroEditorCommand",
        "excalidraw-change",
        "chro:media-metadata",
        "WorkerMessageHandler",
    ];

    fn assert_no_inline_bundle(document: &str) {
        for fingerprint in BUNDLE_FINGERPRINTS {
            assert!(
                !document.contains(fingerprint),
                "inlined bundle: {fingerprint}"
            );
        }
    }

    fn json_element<'a>(document: &'a str, id: &str) -> &'a str {
        let open = format!(r#"<script id="{id}" type="application/json">"#);
        let start = document.find(&open).expect("element is present") + open.len();
        let end = start + document[start..].find("</script>").unwrap();
        &document[start..end]
    }

    #[test]
    fn served_assets_are_the_bundle_files_under_the_surfaces_prefix() {
        assert_eq!(
            SurfaceAsset::ALL.map(SurfaceAsset::served_path),
            [
                "/surfaces/codemirror.js",
                "/surfaces/codemirror.css",
                "/surfaces/excalidraw.js",
                "/surfaces/excalidraw.css",
                "/surfaces/pdf.js",
                "/surfaces/pdf-worker.js",
            ]
        );
    }

    #[test]
    fn code_editor_loads_its_bundles_after_its_configuration() {
        let html = code_editor_html(
            AssetSource::Served,
            r#"{"content":"</script>","filePath":"src/main.rs","dark":true}"#,
        );
        assert_no_inline_bundle(&html);
        assert!(html.starts_with(r#"<!doctype html><html data-theme="dark">"#));
        assert!(html
            .contains(r#"</style><link rel="stylesheet" href="/surfaces/codemirror.css"></head>"#));
        assert!(html.ends_with(
            r#"<div id="editor" class="cm-editor-container"></div><script src="/surfaces/codemirror.js"></script></body></html>"#
        ));
        assert!(
            html.find(r#"id="chro-editor-config""#).unwrap()
                < html.find("/surfaces/codemirror.js").unwrap()
        );
        assert!(json_element(&html, "chro-editor-config").contains(r#"\u003c/script\u003e"#));
    }

    #[test]
    fn drawing_loads_its_bundles_after_its_scene() {
        let html = drawing_html(
            AssetSource::Served,
            r#"{"type":"excalidraw","elements":[],"label":"</script>"}"#,
        );
        assert_no_inline_bundle(&html);
        assert!(html
            .contains(r#"</style><link rel="stylesheet" href="/surfaces/excalidraw.css"></head>"#));
        assert!(html.ends_with(
            r#"<div id="root"></div><script src="/surfaces/excalidraw.js"></script></body></html>"#
        ));
        assert!(json_element(&html, "chro-excalidraw-initial").contains(r#"\u003c/script\u003e"#));
    }

    #[test]
    fn pdf_viewer_starts_the_served_worker() {
        let html = media_html(
            AssetSource::Served,
            MediaKind::Pdf,
            "/rpc/projects/p/binary-file?relative_path=a.pdf&_locale=ja",
        );
        assert_no_inline_bundle(&html);
        assert!(html.ends_with(r#"<script src="/surfaces/pdf.js"></script></body></html>"#));
        let config: serde_json::Value =
            serde_json::from_str(json_element(&html, "chro-media-config")).unwrap();
        assert_eq!(
            config["url"],
            "/rpc/projects/p/binary-file?relative_path=a.pdf&_locale=ja"
        );
        // The viewer parses this element as a JSON string and runs it as the
        // worker module.
        let worker: String =
            serde_json::from_str(json_element(&html, "chro-media-worker")).unwrap();
        assert_eq!(
            execute_script(&worker, "worker-module"),
            vec![serde_json::json!(
                "https://local.test/surfaces/pdf-worker.js"
            )]
        );
    }

    #[test]
    fn media_players_need_no_bundle() {
        let video = media_html(
            AssetSource::Served,
            MediaKind::Video,
            "/rpc/projects/p/binary-file?relative_path=a.mp4",
        );
        assert!(video.contains(
            r#"<video id="media" src="/rpc/projects/p/binary-file?relative_path=a.mp4""#
        ));
        assert!(!video.contains("/surfaces/"));
        let audio = media_document_script(
            AssetSource::Served,
            MediaKind::Audio,
            "/rpc/projects/p/binary-file?relative_path=a.mp3",
        );
        assert!(!audio.contains("/surfaces/"));
    }

    /// An external file is shown from an inline document and a workspace file
    /// from a navigation to it; both must give the file its own player.
    #[test]
    fn media_plays_whichever_way_its_document_is_loaded() {
        let url = "chro-file://localhost/?relative_path=%2Ftmp%2Fa";
        let inline = media_html(AssetSource::Served, MediaKind::Audio, url);
        assert!(inline.contains(r#"<audio id="media" src="chro-file://localhost/"#));
        assert!(!inline.contains("<video"));
        execute_script(&inline, "audio");
        let video = media_html(AssetSource::Served, MediaKind::Video, url);
        assert!(video.contains(r#"<video id="media" src="chro-file://localhost/"#));
        for kind in [MediaKind::Pdf, MediaKind::Video, MediaKind::Audio] {
            let page = serde_json::to_string(&media_html(AssetSource::Served, kind, url)).unwrap();
            assert!(
                media_document_script(AssetSource::Served, kind, url).contains(&page),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn editor_navigation_document_carries_the_served_editor() {
        let script = editor_document_script(
            AssetSource::Served,
            r#"{"content":"","documentUrl":"/doc.html"}"#,
        );
        assert_no_inline_bundle(&script);
        assert!(script.contains(r#"<script src=\"/surfaces/codemirror.js\"></script>"#));
    }
}

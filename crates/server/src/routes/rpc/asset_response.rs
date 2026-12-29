//! Responses for the path-based asset endpoints that back the HTML preview.
//!
//! These endpoints exist so that relative references inside a served document
//! (`<link href="style.css">`, `<img src="../img/a.png">`) resolve to sibling
//! files through the same URL hierarchy. That same property makes a plain
//! `<a href="notes/todo.md">` navigate the preview frame onto the raw bytes of
//! another file, stranding the user outside the editor. Documents requested by
//! the preview frame therefore opt in to the preview bridge: a script that
//! reports link clicks back to the app instead (`preview_link_bridge.js`) and
//! the overlay that lets the user comment on elements of the rendered page
//! (`preview_annotation_overlay.js`).
//!
//! The browser client shows previews in a sandboxed frame with an opaque
//! origin, which sends no cookie. Its session grants it a capability prefix
//! (`/rpc/preview/<capability>/`) for one asset root instead: read only, and
//! revoked with the session (`web_session`). Those responses opt out of the
//! app's `require-corp` isolation for the frame itself.

pub(crate) use server_contract::AssetQuery;
use server_contract::{PreviewGrant, PreviewGrantRequest};
use std::path::PathBuf;

use axum::{
    body::{Body, Bytes},
    extract::{Extension, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use filesystem::WorkspaceBinaryFile;
use futures::{stream, StreamExt};
use local_runtime::ProjectFileService;

use tokio::fs::File;
use tokio_util::io::ReaderStream;

use super::path_resolve::stream_binary_response;
use crate::{asset_roots::AssetRoot, web_session::BrowserSession, ApiError, AppState};

/// Assets are edited live and re-read on every preview refresh, so they must
/// never be served from the webview cache.
pub(crate) const ASSET_CACHE_CONTROL: &str = "no-cache";

/// The bridge scripts, wrapped so they can be appended to a served document. A
/// trailing script element outside `</html>` is parsed into the document body
/// by every browser engine, which keeps the original bytes untouched. Each
/// script gets its own element so a failure in one cannot stop the other.
const PREVIEW_BRIDGE_SUFFIX: &str = concat!(
    "\n<script>\n",
    include_str!("preview_link_bridge.js"),
    "</script>\n<script>\n",
    include_str!("preview_annotation_overlay.js"),
    "</script>\n"
);

/// Keep the SVG inline and the annotation host at page scale. Only the root
/// SVG's viewport changes, so selection, links, :target and client rects keep
/// using the browser's own layout. Both native and framed previews use this.
const SVG_PREVIEW_PREFIX: &str = r#"<!doctype html><meta charset="utf-8"><style>
html,body{margin:0;height:100%;overflow-anchor:none}
body>svg{display:block;position:absolute;width:100%;height:100%;max-width:none;max-height:none}
</style><script>
document.addEventListener('DOMContentLoaded', () => {
  const svg = document.querySelector('body > svg');
  if (!svg) return;
  if (!svg.hasAttribute('viewBox')) {
    const length = name => {
      const value = (svg.getAttribute(name) || '').trim().replace(/px$/i, '');
      return Number(value);
    };
    const w = length('width'), h = length('height');
    if (w > 0 && h > 0 && Number.isFinite(w + h)) {
      svg.setAttribute('viewBox', '0 0 ' + w + ' ' + h);
    } else {
      const box = svg.getBBox();
      if (box.width > 0 && box.height > 0)
        svg.setAttribute('viewBox', [box.x, box.y, box.width, box.height].join(' '));
    }
  }

  let scale = 1;
  function zoom(next, x = innerWidth / 2, y = innerHeight / 2) {
    const box = svg.viewBox.baseVal;
    if (!(box.width > 0 && box.height > 0 && innerWidth && innerHeight)) return;
    const old = svg.getBoundingClientRect();
    scale = Math.max(0.25, Math.min(5, next));
    const fit = Math.min(innerWidth / box.width, innerHeight / box.height);
    const width = box.width * fit * scale, height = box.height * fit * scale;
    const left = Math.max(0, (innerWidth - width) / 2);
    const top = Math.max(0, (innerHeight - height) / 2);
    for (const [key, value] of Object.entries({width, height, left, top}))
      svg.style.setProperty(key, value + 'px', 'important');
    // Scroll only the overflowing axes. Keep the point under the fingers
    // fixed even when one axis crosses from centered to scrollable.
    window.scrollTo(width > innerWidth && old.width ? (x - old.left) * width / old.width - x : 0,
                    height > innerHeight && old.height ? (y - old.top) * height / old.height - y : 0);
  }
  // A newly attached frame can still have a zero-sized viewport here.
  // Its first rendering opportunity can precede the resize notification.
  const initialWidth = innerWidth, initialHeight = innerHeight;
  zoom(1);
  requestAnimationFrame(() => {
    if (innerWidth !== initialWidth || innerHeight !== initialHeight) zoom(scale);
  });
  window.addEventListener('resize', () => zoom(scale));
  window.chroSvgZoom = factor => zoom(factor ? scale * factor : 1);
  window.addEventListener('keydown', event => {
    if (event.defaultPrevented || !(event.metaKey || event.ctrlKey) || event.altKey) return;
    const factor = {'+': 1.25, '=': 1.25, '-': 0.8, '_': 0.8, '0': 0}[event.key];
    if (factor === undefined) return;
    event.preventDefault();
    window.chroSvgZoom(factor);
  });
  window.addEventListener('dblclick', event => {
    if (!event.defaultPrevented && !event.target.closest('a,text,tspan')) zoom(1);
  });

  // WebKit reports a cumulative gesture scale. Wheel deltas, in contrast,
  // are incremental. Never apply both streams during the same gesture.
  let gesture = null;
  window.addEventListener('gesturestart', event => {
    event.preventDefault();
    gesture = scale;
  }, {passive:false});
  window.addEventListener('gesturechange', event => {
    event.preventDefault();
    if (gesture !== null && event.scale > 0)
      zoom(gesture * event.scale, event.clientX, event.clientY);
  }, {passive:false});
  window.addEventListener('gestureend', event => {
    event.preventDefault();
    gesture = null;
  }, {passive:false});
  window.addEventListener('wheel', event => {
    if (!(event.ctrlKey || event.metaKey) || event.defaultPrevented) return;
    event.preventDefault();
    if (gesture !== null) return;
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? innerHeight : 1;
    zoom(scale * Math.exp(-event.deltaY * unit * 0.01), event.clientX, event.clientY);
  }, {passive:false});
});
</script><body>"#;

/// Whether a MIME type names an HTML document, ignoring parameters and case
/// (`text/html; charset=utf-8`).
fn is_html(mime_type: &str) -> bool {
    mime_type
        .split(';')
        .next()
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("text/html"))
}

/// The directory an asset root's URLs resolve against.
async fn asset_directory(state: &AppState, root: &AssetRoot) -> Result<PathBuf, ApiError> {
    match root {
        AssetRoot::Project(id) => Ok(super::projects::resolve_project_path(state, id).await?.1),
        AssetRoot::TaskRun(id) => super::task_runs::task_run_asset_directory(state, id).await,
        AssetRoot::Workspace(encoded) => {
            crate::asset_roots::registered_asset_root(state, encoded).await
        }
    }
}

/// Serve one file of an asset root by its root-relative URL path.
pub(super) async fn read_asset(
    state: &AppState,
    root: &AssetRoot,
    relative_path: &str,
    query: &AssetQuery,
    request_headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if relative_path.trim().is_empty() {
        return Err(ApiError::BadRequest("asset path is required".into()));
    }
    let directory = asset_directory(state, root).await?;
    let binary_file = ProjectFileService::new(state.runtime(), directory)
        .read_binary_file(relative_path)
        .await?;
    stream_asset_response(binary_file, query, request_headers).await
}

/// Grant the calling browser session a capability prefix for one asset root
/// the app has opened.
async fn grant_preview(
    State(state): State<AppState>,
    session: Option<Extension<BrowserSession>>,
    Json(request): Json<PreviewGrantRequest>,
) -> Response {
    let Some(Extension(session)) = session else {
        return (
            StatusCode::FORBIDDEN,
            "Preview capabilities belong to a browser session",
        )
            .into_response();
    };
    let Some(root) = AssetRoot::from_asset_path(&request.asset_path) else {
        return ApiError::BadRequest("asset_path does not name an asset root".into())
            .into_response();
    };
    if let Err(error) = asset_directory(&state, &root).await {
        return error.into_response();
    }
    match session.grant_preview(root) {
        Some(capability) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(PreviewGrant {
                prefix: format!("{}{capability}/", crate::auth::PREVIEW_PREFIX),
            }),
        )
            .into_response(),
        None => (StatusCode::UNAUTHORIZED, "Browser session ended").into_response(),
    }
}

/// Serve a file under a preview capability. Authentication resolved the
/// capability to its root, so the path segment itself is not consulted here.
async fn read_preview_asset(
    State(state): State<AppState>,
    Extension(root): Extension<AssetRoot>,
    Path((_capability, relative_path)): Path<(String, String)>,
    Query(query): Query<AssetQuery>,
    headers: HeaderMap,
) -> Response {
    let mut response = read_asset(&state, &root, &relative_path, &query, &headers)
        .await
        .into_response();
    // The frame is embedded by a `require-corp` document, so it must declare
    // an embedder policy of its own; `credentialless` lets the previewed page
    // load third-party subresources without credentials. Its own
    // subresources come from an opaque origin, so they must be embeddable
    // cross-origin.
    for (name, value) in [
        ("cross-origin-embedder-policy", "credentialless"),
        ("cross-origin-resource-policy", "cross-origin"),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/preview", post(grant_preview)).route(
        "/preview/:capability/*relative_path",
        get(read_preview_asset),
    )
}

/// Only a document preview may change the response. Images embedded in
/// other documents and gallery thumbnails keep the original SVG bytes.
pub(crate) async fn stream_asset_response(
    binary_file: WorkspaceBinaryFile,
    query: &AssetQuery,
    request_headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if query.editor_shell {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, ASSET_CACHE_CONTROL)
            .body(Body::from(
                "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>",
            ))
            .map_err(|error| ApiError::Internal(error.to_string()));
    }
    if query.wants_preview_bridge() {
        if binary_file.mime_type == "image/svg+xml" {
            return stream_svg_document(binary_file, PREVIEW_BRIDGE_SUFFIX).await;
        }
        if is_html(&binary_file.mime_type) {
            return stream_preview(binary_file, "", PREVIEW_BRIDGE_SUFFIX).await;
        }
    }
    stream_scoped_binary(binary_file, query, ASSET_CACHE_CONTROL, request_headers).await
}

/// Absolute paths outside registered roots arrive through a binary read.
/// Only change the representation of the file already authorized by the
/// caller. Its directory never becomes an asset root.
pub(super) async fn stream_scoped_binary(
    binary_file: WorkspaceBinaryFile,
    query: &AssetQuery,
    cache_control: &'static str,
    request_headers: &HeaderMap,
) -> Result<Response, ApiError> {
    if query.preview_bridge.as_deref() == Some("native") && binary_file.mime_type == "image/svg+xml"
    {
        return stream_svg_document(binary_file, "").await;
    }
    stream_binary_response(binary_file, cache_control, request_headers).await
}

async fn stream_svg_document(
    mut binary_file: WorkspaceBinaryFile,
    suffix: &'static str,
) -> Result<Response, ApiError> {
    binary_file.mime_type = "text/html; charset=utf-8".into();
    stream_preview(binary_file, SVG_PREVIEW_PREFIX, suffix).await
}

/// Keep the exact length without buffering the document in memory.
async fn stream_preview(
    binary_file: WorkspaceBinaryFile,
    prefix: &'static str,
    suffix: &'static str,
) -> Result<Response, ApiError> {
    let file = File::open(&binary_file.path)
        .await
        .map_err(filesystem::FilesystemError::Io)?;
    let size = file
        .metadata()
        .await
        .map_err(filesystem::FilesystemError::Io)?
        .len();
    let chunk = |text: &'static str| {
        stream::once(async move { Ok::<_, std::io::Error>(Bytes::from_static(text.as_bytes())) })
    };
    let body = Body::from_stream(
        chunk(prefix)
            .chain(ReaderStream::new(file))
            .chain(chunk(suffix)),
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, binary_file.mime_type)
        .header(
            header::CONTENT_LENGTH,
            size + (prefix.len() + suffix.len()) as u64,
        )
        .header(header::CACHE_CONTROL, ASSET_CACHE_CONTROL)
        .body(body)
        .map_err(|error| ApiError::Internal(format!("failed to build asset response: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn query(preview_bridge: Option<&str>) -> AssetQuery {
        AssetQuery {
            link_bridge: None,
            preview_bridge: preview_bridge.map(str::to_string),
            editor_shell: false,
        }
    }

    fn html_file(path: PathBuf, size: u64) -> WorkspaceBinaryFile {
        WorkspaceBinaryFile {
            relative_path: "index.html".to_string(),
            path,
            size,
            mime_type: "text/html".to_string(),
            modified: None,
        }
    }

    async fn body_string(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("collect body");
        String::from_utf8(bytes.to_vec()).expect("utf-8 body")
    }

    #[tokio::test]
    async fn editor_shell_keeps_the_asset_origin_without_executing_document_bytes() {
        let query: AssetQuery = serde_json::from_str(r#"{"editor_shell":true}"#).unwrap();
        let response = stream_asset_response(
            html_file(PathBuf::from("unused.md"), 0),
            &query,
            &HeaderMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(
            body_string(response).await,
            "<!doctype html><html><head><meta charset=\"utf-8\"></head><body></body></html>"
        );
    }

    #[test]
    fn only_the_explicit_opt_in_requests_the_bridge() {
        assert!(query(Some("1")).wants_preview_bridge());
        assert!(query(Some("true")).wants_preview_bridge());
        assert!(!query(Some("0")).wants_preview_bridge());
        assert!(!query(None).wants_preview_bridge());
    }

    #[test]
    fn html_is_detected_through_parameters_and_case() {
        assert!(is_html("text/html"));
        assert!(is_html("text/html; charset=utf-8"));
        assert!(is_html("TEXT/HTML"));
        assert!(!is_html("text/plain; charset=utf-8"));
        assert!(!is_html("application/xhtml+xml"));
    }

    /// Each script is embedded inside its own `<script>` element, so no
    /// script body may contain a closing tag that would terminate it early.
    #[test]
    fn bridge_suffix_is_two_self_contained_script_elements() {
        let bodies: Vec<&str> = PREVIEW_BRIDGE_SUFFIX
            .split("<script>")
            .skip(1)
            .map(|rest| rest.split("</script>").next().expect("closing tag"))
            .collect();
        assert_eq!(bodies.len(), 2);
        assert_eq!(PREVIEW_BRIDGE_SUFFIX.matches("</script").count(), 2);
        assert!(bodies[0].contains("chro:preview-link"));
        assert!(bodies[1].contains("chro:annotate-sync"));
    }

    /// The opted-in HTML document keeps its own bytes and gains the bridge, and
    /// the declared length covers both parts — a short `Content-Length` would
    /// truncate the script mid-parse.
    #[tokio::test]
    async fn html_opt_in_appends_the_bridge_and_declares_the_full_length() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("index.html");
        let source = "<html><body><a href=\"notes/todo.md\">todo</a></body></html>";
        std::fs::write(&path, source).expect("write html");

        let response = stream_asset_response(
            html_file(path, source.len() as u64),
            &query(Some("1")),
            &HeaderMap::new(),
        )
        .await
        .expect("response");

        let content_length: u64 = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .expect("content-length")
            .to_str()
            .expect("ascii")
            .parse()
            .expect("number");
        assert_eq!(
            content_length,
            (source.len() + PREVIEW_BRIDGE_SUFFIX.len()) as u64
        );

        let body = body_string(response).await;
        assert!(body.starts_with(source));
        assert!(body.ends_with(PREVIEW_BRIDGE_SUFFIX));
    }

    /// Sub-resource requests carry no opt-in, so the document is served byte
    /// for byte — a nested frame must not get a second bridge posting to the
    /// wrong window.
    #[tokio::test]
    async fn html_without_opt_in_is_served_verbatim() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("nested.html");
        let source = "<html><body>nested</body></html>";
        std::fs::write(&path, source).expect("write html");

        let response = stream_asset_response(
            html_file(path, source.len() as u64),
            &query(None),
            &HeaderMap::new(),
        )
        .await
        .expect("response");

        assert_eq!(body_string(response).await, source);
    }

    #[tokio::test]
    async fn svg_is_a_document_only_for_previews_and_only_frames_need_bridge_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("map.svg");
        for attrs in [
            r#"width="1960" height="1910" viewBox="0 0 1960 1910""#,
            r#"viewBox="0 0 1600 800""#,
            r#"width="1200" height="800""#,
        ] {
            let source = format!(
                r##"<svg {attrs}><a href="note.md"><text>Go</text></a><a href="#go"><text id="go">Here</text></a></svg>"##
            );
            std::fs::write(&path, &source).unwrap();
            for mode in [None, Some("native"), Some("1")] {
                let mut file = html_file(path.clone(), source.len() as u64);
                file.relative_path = "map.svg".into();
                file.mime_type = "image/svg+xml".into();
                let response = stream_asset_response(file, &query(mode), &HeaderMap::new())
                    .await
                    .unwrap();
                let (mime, expected) = match mode {
                    None => ("image/svg+xml", source.to_owned()),
                    Some(_) => {
                        let tail = if mode == Some("1") {
                            PREVIEW_BRIDGE_SUFFIX
                        } else {
                            ""
                        };
                        (
                            "text/html; charset=utf-8",
                            format!("{SVG_PREVIEW_PREFIX}{source}{tail}"),
                        )
                    }
                };
                assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
                assert_eq!(
                    response.headers()[header::CONTENT_LENGTH],
                    expected.len().to_string()
                );
                assert_eq!(body_string(response).await, expected);
            }
        }
    }

    /// Appending a script to a stylesheet or Markdown file would corrupt it.
    #[tokio::test]
    async fn non_html_is_served_verbatim_even_with_opt_in() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("notes.md");
        let source = "# heading\n";
        std::fs::write(&path, source).expect("write markdown");

        let mut binary_file = html_file(path, source.len() as u64);
        binary_file.relative_path = "notes.md".to_string();
        binary_file.mime_type = "text/plain; charset=utf-8".to_string();

        let response = stream_asset_response(binary_file, &query(Some("1")), &HeaderMap::new())
            .await
            .expect("response");

        assert_eq!(body_string(response).await, source);
    }
}

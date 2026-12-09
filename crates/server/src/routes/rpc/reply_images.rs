//! Images a session's replies name by an absolute path outside every checkout.
//!
//! An agent that saves a screenshot to `/tmp` or its tool's own folder and
//! writes `![shot](/tmp/shot.png)` shows the picture on the desktop, which reads
//! any host path. A phone reads checkouts only; this route serves it the one
//! thing more a reply needs: an image file, at a path the session's own run
//! logs name. Anything else answers "not found", as a missing file would.

use std::path::{Path as FsPath, PathBuf};

use axum::{
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Response,
    routing::get,
    Router,
};
use filesystem::WorkspaceBinaryFile;
use runtime::TaskService;
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::path_resolve::stream_binary_response;
use crate::{identifiers::resolve_task_id, ApiError, AppState, MAX_IMAGE_UPLOAD_BYTES};

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/tasks/:id/reply-image", get(reply_image))
}

#[derive(Deserialize)]
struct ReplyImageQuery {
    /// The absolute path as the reply wrote it, percent-decoded.
    path: String,
}

async fn reply_image(
    State(state): State<AppState>,
    Path(task_id): Path<String>,
    Query(query): Query<ReplyImageQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let written = query.path.trim();
    if !FsPath::new(written).is_absolute() {
        return Err(ApiError::BadRequest(
            "'path' must be an absolute path".into(),
        ));
    }
    let task_id = resolve_task_id(state.pool(), &task_id).await?;
    let runs: Vec<_> = TaskService::new(state.runtime())
        .list_task_runs(task_id)
        .await?
        .into_iter()
        .map(|run| run.id)
        .collect();
    let encoded = percent_encoded(written);
    let named = state
        .runtime()
        .run_logs_mention(&runs, &[written, encoded.as_str()])
        .await
        .map_err(|e| ApiError::Internal(format!("could not read the session's logs: {e}")))?;
    if !named {
        return Err(ApiError::NotFound);
    }
    let image = image_file(PathBuf::from(written))
        .await
        .ok_or(ApiError::NotFound)?;
    stream_binary_response(image, "private, max-age=3600", &headers).await
}

/// The file at `path` when it is an image within the upload size limit, typed
/// by its first bytes rather than its name.
async fn image_file(path: PathBuf) -> Option<WorkspaceBinaryFile> {
    let path = tokio::fs::canonicalize(&path).await.ok()?;
    let metadata = tokio::fs::metadata(&path).await.ok()?;
    if !metadata.is_file() || metadata.len() > MAX_IMAGE_UPLOAD_BYTES as u64 {
        return None;
    }
    let mut head = vec![0u8; 512];
    let mut file = tokio::fs::File::open(&path).await.ok()?;
    let read = file.read(&mut head).await.ok()?;
    head.truncate(read);
    let svg_named = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
    let mime_type = image_mime(&head, svg_named)?;
    Some(WorkspaceBinaryFile {
        relative_path: path.to_string_lossy().into_owned(),
        size: metadata.len(),
        mime_type: mime_type.to_string(),
        modified: metadata.modified().ok(),
        path,
    })
}

/// The image type the first bytes of a file show. An SVG has no magic number:
/// it must be named `.svg` and open as SVG markup.
fn image_mime(head: &[u8], svg_named: bool) -> Option<&'static str> {
    const SIGNATURES: &[(&[u8], &str)] = &[
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"BM", "image/bmp"),
        (b"II*\0", "image/tiff"),
        (b"MM\0*", "image/tiff"),
    ];
    if let Some((_, mime)) = SIGNATURES.iter().find(|(magic, _)| head.starts_with(magic)) {
        return Some(mime);
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return match &head[8..12] {
            b"avif" | b"avis" => Some("image/avif"),
            b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"msf1" => Some("image/heic"),
            _ => None,
        };
    }
    if svg_named {
        let text = String::from_utf8_lossy(head);
        let markup = text.trim_start_matches('\u{feff}').trim_start();
        if markup.starts_with("<svg") || (markup.starts_with("<?xml") && text.contains("<svg")) {
            return Some("image/svg+xml");
        }
    }
    None
}

/// `path` as a markdown link would percent-encode it: everything but
/// unreserved characters and `/`.
fn percent_encoded(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_typed_by_their_first_bytes() {
        assert_eq!(
            image_mime(b"\x89PNG\r\n\x1a\nrest", false),
            Some("image/png")
        );
        assert_eq!(image_mime(b"\xff\xd8\xff\xe0", false), Some("image/jpeg"));
        assert_eq!(
            image_mime(b"RIFF\0\0\0\0WEBPVP8 ", false),
            Some("image/webp")
        );
        assert_eq!(image_mime(b"\0\0\0\x18ftypheic", false), Some("image/heic"));
        assert_eq!(image_mime(b"\0\0\0\x18ftypmp42", false), None);
        assert_eq!(image_mime(b"#!/bin/sh\necho hi", false), None);
        assert_eq!(
            image_mime(b"-----BEGIN OPENSSH PRIVATE KEY-----", false),
            None
        );
    }

    #[test]
    fn an_svg_must_be_named_svg_and_open_as_markup() {
        assert_eq!(image_mime(b"<svg xmlns=\"\">", true), Some("image/svg+xml"));
        assert_eq!(
            image_mime(b"<?xml version=\"1.0\"?>\n<svg>", true),
            Some("image/svg+xml")
        );
        assert_eq!(image_mime(b"<svg xmlns=\"\">", false), None);
        assert_eq!(image_mime(b"secret=1", true), None);
    }

    /// The session's reply names `named.png`; `secret.txt` and `other.png`
    /// sit beside it, outside every checkout.
    #[tokio::test]
    async fn a_phone_gets_only_the_images_the_sessions_replies_name() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
        };
        use db::models::TaskRun;
        use log_types::LogEntry;
        use runtime::Runtime;
        use tower::ServiceExt;

        let app = crate::test_support::app().await;
        let project = app.project("repo").await;
        let task = app.task(&project, "Screenshots").await;
        let other_task = app.task(&project, "Elsewhere").await;
        let outside = tempfile::tempdir().unwrap();
        let png = b"\x89PNG\r\n\x1a\nfixture";
        let named = outside.path().join("named shot.png");
        std::fs::write(&named, png).unwrap();
        std::fs::write(outside.path().join("other.png"), png).unwrap();
        let secret = outside.path().join("secret.txt");
        std::fs::write(&secret, "token=1").unwrap();
        let run = TaskRun::new_local(task.id, None);
        run.insert(app.pool()).await.unwrap();
        let reply = format!(
            "Saved ![shot]({}) and wrote {}",
            percent_encoded(&named.to_string_lossy()),
            secret.display()
        );
        app.state
            .runtime()
            .append_logs(
                run.id,
                &[LogEntry::Stdout(
                    serde_json::json!({"text": reply}).to_string(),
                )],
            )
            .await
            .unwrap();
        let router = crate::mobile::dispatch::device_router(app.state.clone());
        let get = |task: uuid::Uuid, path: &FsPath| {
            let uri = format!(
                "/rpc/tasks/{task}/reply-image?path={}",
                percent_encoded(&path.to_string_lossy())
            );
            let mut request = Request::get(uri).body(Body::empty()).unwrap();
            request
                .extensions_mut()
                .insert(crate::operator::DeviceAdmission {
                    device_id: uuid::Uuid::new_v4(),
                });
            let router = router.clone();
            async move { router.oneshot(request).await.unwrap() }
        };

        let found = get(task.id, &named).await;
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(found.headers()["content-type"], "image/png");
        let bytes = axum::body::to_bytes(found.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&bytes[..], png);

        for (session, path) in [
            (task.id, outside.path().join("other.png")),
            (task.id, secret.clone()),
            (other_task.id, named.clone()),
        ] {
            let answer = get(session, &path).await;
            assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{}", path.display());
        }
    }

    #[test]
    fn paths_encode_as_markdown_links_do() {
        assert_eq!(
            percent_encoded("/tmp/a b/画.png"),
            "/tmp/a%20b/%E7%94%BB.png"
        );
        assert_eq!(
            percent_encoded("/tmp/plain-name_1.png"),
            "/tmp/plain-name_1.png"
        );
    }
}

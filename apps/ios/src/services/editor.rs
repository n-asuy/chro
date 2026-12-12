//! Opened files: reading and saving text, media bytes and note links.
//!
//! | call | endpoint |
//! |---|---|
//! | `read` | `GET …/file?relative_path=` |
//! | `write` | `PUT …/file` `{relative_path, content, expected_revision}` |
//! | `read_binary` | `GET …/binary-file?relative_path=` |
//! | `resolve` | `GET …/resolve-file?name=` |
//! | `read_asset` | `GET …/asset/<path>` (the HTML preview's document and its files) |
//!
//! The document model (undo, saves, merging disk changes into unsaved text)
//! is the desktop's: `editor_view::TextBuffer` and `AutosaveCoordinator`.
use super::checkout::{CheckoutScope, PanelCalls};
use super::Client;
use crate::api::ApiError;
use mobile_link::client::{RawRequest, RawResponse};
use mobile_link::routes;
use serde::Deserialize;
use server_contract::{ProjectFileEnvelope, WriteProjectFileRequest};

/// A text file as `GET …/file` returns it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    pub path: String,
    pub content: String,
    /// The file's size on disk in bytes.
    pub size: u64,
    /// The server returned only a preview of a file over 2 MiB; it must never be written back.
    pub truncated: bool,
    /// Opaque content revision (older servers send none).
    pub revision: Option<String>,
}

/// An answer of the asset endpoint, whatever its status: the preview hands
/// it to the page as the server gave it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetResponse {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Which viewer opens a file, by extension (the desktop's files-editor dispatch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewerKind {
    Image,
    Pdf,
    Scene,
    Base,
    Csv,
    Prose,
    Html,
    Code,
    Video,
    Audio,
}

const IMAGE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "ico", "tiff", "tif",
];
const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "webm", "mov", "avi", "mkv", "m4v"];
const AUDIO_EXTENSIONS: [&str; 6] = ["mp3", "wav", "ogg", "m4a", "flac", "aac"];

/// The lowercased last extension, empty when there is none (a leading dot does not start one).
pub fn extension(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

impl ViewerKind {
    pub fn of(path: &str) -> Self {
        let ext = extension(path);
        let ext = ext.as_str();
        if IMAGE_EXTENSIONS.contains(&ext) {
            Self::Image
        } else if VIDEO_EXTENSIONS.contains(&ext) {
            Self::Video
        } else if AUDIO_EXTENSIONS.contains(&ext) {
            Self::Audio
        } else {
            match ext {
                "pdf" => Self::Pdf,
                "excalidraw" => Self::Scene,
                "cbase" => Self::Base,
                "csv" | "tsv" => Self::Csv,
                "md" | "mdx" | "txt" => Self::Prose,
                "html" | "htm" => Self::Html,
                _ => Self::Code,
            }
        }
    }

    /// Read as UTF-8 text (`/file`) rather than bytes (`/binary-file`).
    pub fn is_text(self) -> bool {
        !matches!(self, Self::Image | Self::Pdf | Self::Video | Self::Audio)
    }
}

/// Byte counts as the editor's notices print them (files-editor.tsx `formatFileSize`).
pub fn file_size_label(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024. * 1024.))
    }
}

#[derive(Clone)]
pub struct EditorService {
    calls: PanelCalls,
}

impl EditorService {
    pub fn new(calls: PanelCalls) -> Self {
        Self { calls }
    }

    pub fn client(&self) -> &Client {
        self.calls.client()
    }

    /// A text file; a refusal carries the server's text (`path does not exist`, ...).
    pub async fn read(&self, path: &str, scope: &CheckoutScope) -> Result<TextFile, ApiError> {
        let request = self.calls.scoped(&routes::FILE, scope, &[]).await?;
        let envelope: ProjectFileEnvelope = self
            .calls
            .json(request.query("relative_path", path))
            .await?;
        Ok(text_file(envelope))
    }

    /// Saves `content` over the file as it was at `expected_revision` (the
    /// revision it was read or last written at). The server refuses the
    /// write when the file changed since, so a save never overwrites another
    /// writer's change; `None` only for a file whose server names no revision.
    pub async fn write(
        &self,
        path: &str,
        content: &str,
        expected_revision: Option<&str>,
        scope: &CheckoutScope,
    ) -> Result<TextFile, ApiError> {
        let request = self.calls.scoped(&routes::FILE_WRITE, scope, &[]).await?;
        let envelope: ProjectFileEnvelope = self
            .calls
            .json(request.body(&WriteProjectFileRequest {
                relative_path: path.to_owned(),
                content: content.to_owned(),
                expected_revision: expected_revision.map(str::to_owned),
            }))
            .await?;
        Ok(text_file(envelope))
    }

    /// A media file's bytes and content type.
    pub async fn read_binary(
        &self,
        path: &str,
        scope: &CheckoutScope,
    ) -> Result<(Vec<u8>, String), ApiError> {
        let request = self.calls.scoped(&routes::BINARY_FILE, scope, &[]).await?;
        self.calls.bytes(request.query("relative_path", path)).await
    }

    /// A file of the checkout as the asset endpoint serves it to a page
    /// (with `preview_bridge=1` the server appends its preview scripts to an
    /// HTML document). An unreachable desktop answers 502 with the reason.
    pub async fn read_asset(
        &self,
        path: &str,
        query: &[(String, String)],
        scope: &CheckoutScope,
    ) -> AssetResponse {
        let answer = async {
            let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let mut request = self.calls.scoped(&routes::ASSET, scope, &segments).await?;
            for (key, value) in query {
                request = request.query(key, value);
            }
            self.client().send(request).await
        };
        match answer.await {
            Ok(RawResponse::Binary {
                status,
                content_type,
                data,
            }) => AssetResponse {
                status,
                content_type,
                body: data,
            },
            Ok(RawResponse::Text {
                status,
                content_type,
                text,
            }) => AssetResponse {
                status,
                content_type,
                body: text.into_bytes(),
            },
            Ok(RawResponse::Json { status, body }) => AssetResponse {
                status,
                content_type: "application/json".into(),
                body: body.to_string().into_bytes(),
            },
            Err(error) => AssetResponse {
                status: 502,
                content_type: "text/plain; charset=utf-8".into(),
                body: error.message.into_bytes(),
            },
        }
    }

    /// The root-relative path a note link (`[[name]]`, a bare name or a path
    /// suffix) resolves to; `None` when none.
    pub async fn resolve(
        &self,
        reference: &str,
        scope: &CheckoutScope,
    ) -> Result<Option<String>, ApiError> {
        #[derive(Deserialize)]
        struct Resolved {
            relative_path: Option<String>,
        }
        let request = self.calls.scoped(&routes::RESOLVE_FILE, scope, &[]).await?;
        let resolved: Resolved = self.calls.json(request.query("name", reference)).await?;
        Ok(resolved.relative_path)
    }

    /// The editor's line height, shared with the desktop (`/rpc/preferences/editor`).
    pub async fn line_height(&self) -> Result<f32, ApiError> {
        let preferences: serde_json::Value = self
            .calls
            .json(RawRequest::route(&routes::PREFERENCES_EDITOR, &[]))
            .await?;
        preferences["editor"]["line_height"]
            .as_f64()
            .map(|h| h as f32)
            .ok_or_else(|| {
                ApiError::new(
                    server_contract::operator::ErrorCode::Internal,
                    "no line height",
                )
            })
    }
}

fn text_file(envelope: ProjectFileEnvelope) -> TextFile {
    let file = envelope.file;
    TextFile {
        path: file.relative_path,
        content: file.content,
        size: file.size,
        truncated: file.truncated,
        revision: file.revision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::testing::*;
    use serde_json::json;
    use server_contract::operator::ErrorCode;

    #[test]
    fn viewers_follow_the_extension() {
        assert_eq!(ViewerKind::of("a/b.PNG"), ViewerKind::Image);
        assert_eq!(ViewerKind::of("notes.md"), ViewerKind::Prose);
        assert_eq!(ViewerKind::of("data.tsv"), ViewerKind::Csv);
        assert_eq!(ViewerKind::of(".env"), ViewerKind::Code);
        assert_eq!(ViewerKind::of("Makefile"), ViewerKind::Code);
        assert!(!ViewerKind::of("clip.mov").is_text());
        assert_eq!(file_size_label(512), "512 B");
        assert_eq!(file_size_label(3 * 1024 * 1024 + 100), "3.0 MiB");
    }

    #[tokio::test(start_paused = true)]
    async fn files_read_and_write_in_their_checkout() {
        let file = |content: &str| json!({"file": {"relative_path": "src/a.ts", "content": content, "size": content.len(), "truncated": false, "modified_at": null, "revision": "r2"}});
        let desk = desk(
            move |method, path, query, body| match (method, path) {
                (_, "/rpc/tasks/s/runs") => reply(200, runs("r", Some("/w"))),
                ("GET", "/rpc/task-runs/r/file") if query["relative_path"] == "src/a.ts" => {
                    reply(200, file("one"))
                }
                ("GET", "/rpc/task-runs/r/file") => {
                    reply(404, json!({"message": "path does not exist"}))
                }
                ("PUT", "/rpc/task-runs/r/file") => {
                    assert_eq!(
                        body,
                        &json!({"relative_path": "src/a.ts", "content": "two", "expected_revision": "r2"})
                    );
                    reply(200, file("two"))
                }
                ("GET", "/rpc/task-runs/r/resolve-file") => {
                    reply(200, json!({"relative_path": "docs/Note.md"}))
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let editor = EditorService::new(PanelCalls::new(client(&desk)));
        let scope = CheckoutScope::Run("s".into());
        let read = editor.read("src/a.ts", &scope).await.unwrap();
        assert_eq!(read.content, "one");
        assert_eq!(read.revision.as_deref(), Some("r2"));
        let missing = editor.read("gone.ts", &scope).await.unwrap_err();
        assert!(missing.is(ErrorCode::NotFound));
        assert_eq!(missing.message, "path does not exist");
        assert_eq!(
            editor
                .write("src/a.ts", "two", read.revision.as_deref(), &scope)
                .await
                .unwrap()
                .content,
            "two"
        );
        assert_eq!(
            editor.resolve("Note", &scope).await.unwrap().as_deref(),
            Some("docs/Note.md")
        );
        editor.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn assets_keep_the_servers_status_and_query() {
        let desk = desk(
            |method, path, query, _| match (method, path) {
                ("GET", "/rpc/projects/p/asset/site/My%20Page.html") => {
                    assert_eq!(query["preview_bridge"], "1");
                    reply(200, json!({"ok": true}))
                }
                ("GET", "/rpc/projects/p/asset/site/missing.png") => {
                    reply(404, json!({"message": "path does not exist"}))
                }
                _ => None,
            },
            |_, _| vec![],
        );
        let editor = EditorService::new(PanelCalls::new(client(&desk)));
        let scope = CheckoutScope::Project("p".into());
        let page = editor
            .read_asset(
                "site/My Page.html",
                &[("preview_bridge".into(), "1".into())],
                &scope,
            )
            .await;
        assert_eq!(page.status, 200);
        assert_eq!(page.content_type, "application/json");
        assert_eq!(page.body, br#"{"ok":true}"#);
        let missing = editor.read_asset("site/missing.png", &[], &scope).await;
        assert_eq!(missing.status, 404);
        editor.client().link().stop();
    }
}

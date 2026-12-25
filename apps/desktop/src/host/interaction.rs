//! Desktop user interaction: the system clipboard, native file pickers and
//! prompts, downloads saved where the user chooses, and opening links,
//! files and workspaces in other applications.
//!
//! A picked file becomes a token. The token, not its path, is what shared UI
//! holds; reading, revealing or releasing it goes through this adapter, and a
//! released token is stale for good because tokens are never reused.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use futures::channel::oneshot;
use gpui::{AnyWindowHandle, AppContext as _, AsyncApp, ClipboardItem, Image, ImageFormat};
use ui_core::host::{
    Blob, Capability, Clipboard, Dialog, ExternalTarget, FileEntry, FileOperation, FileResult,
    Handle, HostError, HostFuture, Interaction, PickKind, PickRequest, PickedFile,
};

use super::open_in;
use ::shell::open_in::OpenInAppId;
use ui_core::external_url::ExternalUrl;

const IMAGE_FORMATS: [ImageFormat; 9] = [
    ImageFormat::Png,
    ImageFormat::Jpeg,
    ImageFormat::Webp,
    ImageFormat::Gif,
    ImageFormat::Svg,
    ImageFormat::Bmp,
    ImageFormat::Tiff,
    ImageFormat::Ico,
    ImageFormat::Pnm,
];

pub(crate) struct DesktopInteraction {
    app: AsyncApp,
    /// The window prompts attach to; the host view's own window.
    window: Option<AnyWindowHandle>,
    tokens: Rc<FileTokens>,
}

#[derive(Default)]
struct FileTokens {
    last: Cell<u64>,
    paths: RefCell<HashMap<u64, PathBuf>>,
}

impl FileTokens {
    fn grant(&self, path: PathBuf) -> PickedFile {
        let token = Handle(self.last.get() + 1);
        self.last.set(token.0);
        let picked = PickedFile {
            token,
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            mime: mime_type(&path).to_owned(),
        };
        self.paths.borrow_mut().insert(token.0, path);
        picked
    }

    fn path(&self, token: Handle) -> Result<PathBuf, HostError> {
        self.paths
            .borrow()
            .get(&token.0)
            .cloned()
            .ok_or(HostError::StaleHandle(token))
    }

    fn release(&self, token: Handle) -> Result<(), HostError> {
        self.paths
            .borrow_mut()
            .remove(&token.0)
            .map(drop)
            .ok_or(HostError::StaleHandle(token))
    }
}

impl DesktopInteraction {
    /// What the adapter supports on every desktop platform.
    pub(crate) fn capabilities() -> [Capability; 5] {
        [
            Capability::ClipboardRead,
            Capability::ClipboardWrite,
            Capability::FilePick,
            Capability::DirectoryPick,
            Capability::ExternalApp,
        ]
    }

    pub(crate) fn new(app: AsyncApp, window: Option<AnyWindowHandle>) -> Self {
        Self {
            app,
            window,
            tokens: Rc::default(),
        }
    }

    /// Issues a token for a path the user chose in a native picker.
    #[cfg(test)]
    pub(crate) fn grant(&self, path: PathBuf) -> PickedFile {
        self.tokens.grant(path)
    }
}

/// Whether `path` is a directory itself; a symbolic link is a file entry, so
/// listing never follows a link out of the granted tree.
fn is_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// Grants every path, after its kind was read off the foreground thread.
fn grant_entries(tokens: Rc<FileTokens>, entries: Vec<(PathBuf, bool)>) -> Vec<FileEntry> {
    entries
        .into_iter()
        .map(|(path, directory)| FileEntry {
            file: tokens.grant(path),
            directory,
        })
        .collect()
}

fn ready<T: 'static>(result: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(futures::future::ready(result))
}

fn io_error(error: std::io::Error) -> HostError {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => HostError::Denied,
        _ => HostError::Io(error.to_string()),
    }
}

/// Runs blocking filesystem work off the foreground thread.
fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
) -> HostFuture<T> {
    let (sender, receiver) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("chro-host-file".into())
        .spawn(move || {
            let _ = sender.send(work());
        });
    if let Err(error) = spawned {
        return ready(Err(io_error(error)));
    }
    Box::pin(async move { receiver.await.unwrap_or(Err(HostError::Cancelled)) })
}

fn mime_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "csv" => "text/csv",
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// The extension a pasted image's name carries.
fn pasted_extension(format: gpui::ImageFormat) -> &'static str {
    match format {
        gpui::ImageFormat::Png => "png",
        gpui::ImageFormat::Jpeg => "jpg",
        gpui::ImageFormat::Webp => "webp",
        gpui::ImageFormat::Gif => "gif",
        gpui::ImageFormat::Svg => "svg",
        gpui::ImageFormat::Bmp => "bmp",
        gpui::ImageFormat::Tiff => "tiff",
        gpui::ImageFormat::Ico => "ico",
        gpui::ImageFormat::Pnm => "pnm",
    }
}

fn image_blob(image: &Image) -> Blob {
    Blob {
        name: format!("pasted-image.{}", pasted_extension(image.format)),
        mime: image.format.mime_type().to_owned(),
        bytes: image.bytes.clone(),
    }
}

fn read_blob(path: &Path) -> Result<Blob, HostError> {
    Ok(Blob {
        name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        mime: mime_type(path).to_owned(),
        bytes: std::fs::read(path).map_err(io_error)?,
    })
}

/// The pasteboard's text plus every image it holds. macOS keeps every item
/// and its file URL; elsewhere the platform clipboard entries are used.
fn clipboard_contents(item: Option<ClipboardItem>) -> (Option<String>, Vec<PathBuf>, Vec<Blob>) {
    let text = item.as_ref().and_then(ClipboardItem::text);
    #[cfg(target_os = "macos")]
    {
        let images = super::composer_io::clipboard_images()
            .iter()
            .map(image_blob)
            .collect();
        (text, super::composer_io::clipboard_files(), images)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut paths = Vec::new();
        let mut images = Vec::new();
        for entry in item.iter().flat_map(ClipboardItem::entries) {
            match entry {
                gpui::ClipboardEntry::Image(image) => images.push(image_blob(image)),
                gpui::ClipboardEntry::ExternalPaths(external) => {
                    paths.extend(external.0.iter().cloned())
                }
                gpui::ClipboardEntry::String(_) => {}
            }
        }
        (text, paths, images)
    }
}

/// Every call that touches the app does so when its future runs, never
/// during the call, so shared UI may call from inside an update.
impl Interaction for DesktopInteraction {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        let app = self.app.clone();
        Box::pin(async move {
            let item = app.update(|cx| cx.read_from_clipboard());
            let (text, paths, images) = clipboard_contents(item);
            off_thread(move || {
                let mut files = paths
                    .iter()
                    .map(|path| read_blob(path))
                    .collect::<Result<Vec<_>, _>>()?;
                files.extend(images);
                Ok(Clipboard { text, files })
            })
            .await
        })
    }

    fn write_clipboard(&self, clipboard: Clipboard) -> HostFuture<()> {
        let item = match (clipboard.text, clipboard.files.as_slice()) {
            (Some(text), []) => ClipboardItem::new_string(text),
            (None, [blob]) => {
                let Some(format) = IMAGE_FORMATS
                    .into_iter()
                    .find(|format| format.mime_type() == blob.mime)
                else {
                    return ready(Err(HostError::InvalidInput(format!(
                        "the desktop clipboard cannot hold {}",
                        blob.mime
                    ))));
                };
                ClipboardItem::new_image(&Image::from_bytes(format, blob.bytes.clone()))
            }
            _ => {
                return ready(Err(HostError::InvalidInput(
                    "the desktop clipboard holds either text or one image".into(),
                )))
            }
        };
        let app = self.app.clone();
        Box::pin(async move {
            app.update(|cx| cx.write_to_clipboard(item));
            Ok(())
        })
    }

    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        let tokens = self.tokens.clone();
        let images_only = matches!(
            &request.kind,
            PickKind::Files { mime_types, .. }
                if !mime_types.is_empty() && mime_types.iter().all(|mime| mime.starts_with("image/"))
        );
        let app = self.app.clone();
        Box::pin(async move {
            let paths = if images_only {
                let title = request.title;
                let (sender, receiver) = oneshot::channel();
                app.update(|cx| {
                    cx.foreground_executor().spawn(async move {
                        let _ = sender.send(super::composer_io::choose_images(&title).await);
                    })
                })
                .detach();
                receiver
            } else {
                let (multiple, files, directories) = match request.kind {
                    PickKind::Files { multiple, .. } => (multiple, true, false),
                    PickKind::Directory => (false, false, true),
                };
                app.update(|cx| {
                    cx.prompt_for_paths(gpui::PathPromptOptions {
                        files,
                        directories,
                        multiple,
                        prompt: Some(request.title.into()),
                    })
                })
            };
            let paths = paths
                .await
                .map_err(|_| HostError::Cancelled)?
                .map_err(|error| HostError::Io(format!("{error:#}")))?;
            Ok(paths.map(|paths| paths.into_iter().map(|path| tokens.grant(path)).collect()))
        })
    }

    fn file(&self, operation: FileOperation) -> HostFuture<FileResult> {
        match operation {
            FileOperation::Read { token } => match self.tokens.path(token) {
                Ok(path) => {
                    off_thread(move || std::fs::read(path).map(FileResult::Bytes).map_err(io_error))
                }
                Err(error) => ready(Err(error)),
            },
            FileOperation::Metadata { token } => match self.tokens.path(token) {
                Ok(path) => off_thread(move || {
                    let metadata = std::fs::metadata(path).map_err(io_error)?;
                    let modified_millis = metadata
                        .modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok());
                    Ok(FileResult::Metadata {
                        length: metadata.len(),
                        modified_millis,
                    })
                }),
                Err(error) => ready(Err(error)),
            },
            FileOperation::Reveal { token } => match self.tokens.path(token) {
                Ok(path) => {
                    let app = self.app.clone();
                    Box::pin(async move {
                        app.update(|cx| cx.reveal_path(&path));
                        Ok(FileResult::Done)
                    })
                }
                Err(error) => ready(Err(error)),
            },
            FileOperation::Release { token } => {
                ready(self.tokens.release(token).map(|()| FileResult::Done))
            }
            FileOperation::List { token } => {
                let path = match self.tokens.path(token) {
                    Ok(path) => path,
                    Err(error) => return ready(Err(error)),
                };
                let tokens = self.tokens.clone();
                let children = off_thread(move || {
                    if !is_directory(&path) {
                        return Err(HostError::InvalidInput(format!(
                            "{} is not a directory",
                            path.display()
                        )));
                    }
                    let mut children = std::fs::read_dir(&path)
                        .map_err(io_error)?
                        .map(|entry| entry.map(|entry| entry.path()).map_err(io_error))
                        .collect::<Result<Vec<_>, _>>()?;
                    children.sort();
                    Ok(children
                        .into_iter()
                        .map(|child| {
                            let directory = is_directory(&child);
                            (child, directory)
                        })
                        .collect::<Vec<_>>())
                });
                Box::pin(
                    async move { Ok(FileResult::Entries(grant_entries(tokens, children.await?))) },
                )
            }
        }
    }

    fn save_download(&self, blob: Blob) -> HostFuture<()> {
        let directory = directories::UserDirs::new()
            .and_then(|directories| directories.download_dir().map(Path::to_path_buf))
            .or_else(|| directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf()))
            .unwrap_or_else(std::env::temp_dir);
        let app = self.app.clone();
        Box::pin(async move {
            let chosen = app.update(|cx| cx.prompt_for_new_path(&directory, Some(&blob.name)));
            let path = chosen
                .await
                .map_err(|_| HostError::Cancelled)?
                .map_err(|error| HostError::Io(format!("{error:#}")))?;
            let Some(path) = path else {
                return Err(HostError::Cancelled);
            };
            off_thread(move || {
                super::storage::replace_file_atomically(
                    &path,
                    &blob.bytes,
                    super::storage::NewFileMode::Default,
                )
                .map_err(io_error)
            })
            .await
        })
    }

    fn dialog(&self, dialog: Dialog) -> HostFuture<Option<usize>> {
        let Some(window) = self.window else {
            return ready(Err(HostError::Unsupported));
        };
        let mut app = self.app.clone();
        let count = dialog.buttons.len();
        let buttons = dialog.buttons.clone();
        Box::pin(async move {
            let labels = buttons.iter().map(String::as_str).collect::<Vec<_>>();
            let answer = app
                .update_window(window, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Info,
                        &dialog.title,
                        Some(&dialog.message),
                        &labels,
                        cx,
                    )
                })
                .map_err(|_| HostError::Cancelled)?;
            Ok(answer.await.ok().filter(|index| *index < count))
        })
    }

    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        match target {
            ExternalTarget::Url(raw) => {
                let url = match ExternalUrl::parse(&raw) {
                    Ok(url) => url,
                    Err(reason) => return ready(Err(HostError::InvalidInput(reason))),
                };
                let app = self.app.clone();
                Box::pin(async move {
                    app.update(|cx| cx.open_url(url.as_str()));
                    Ok(())
                })
            }
            ExternalTarget::Workspace {
                server_path,
                application,
            } => {
                let Some(application) = OpenInAppId::from_storage(&application) else {
                    return ready(Err(HostError::InvalidInput(format!(
                        "unknown application {application:?}"
                    ))));
                };
                off_thread(move || {
                    open_in::open_workspace(Path::new(&server_path), application)
                        .map_err(HostError::Io)
                })
            }
            ExternalTarget::WorkspaceDocument { server_path, root } => off_thread(move || {
                open_in::open_workspace_document(
                    Path::new(&server_path),
                    Path::new(&root),
                    open_in::open_file_with_default_app,
                )
                .map_err(HostError::Io)
            }),
            ExternalTarget::File {
                server_path,
                application: None,
            } => off_thread(move || {
                open_in::open_file_with_default_app(Path::new(&server_path)).map_err(HostError::Io)
            }),
            ExternalTarget::File {
                application: Some(application),
                ..
            } => ready(Err(HostError::InvalidInput(format!(
                "files open with their default application, not {application:?}"
            )))),
        }
    }

    fn grant_paths(&self, paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        let tokens = self.tokens.clone();
        let kinds = off_thread(move || {
            paths
                .into_iter()
                .map(|path| {
                    let path = PathBuf::from(path);
                    std::fs::symlink_metadata(&path).map_err(io_error)?;
                    let directory = is_directory(&path);
                    Ok((path, directory))
                })
                .collect::<Result<Vec<_>, HostError>>()
        });
        Box::pin(async move { Ok(grant_entries(tokens, kinds.await?)) })
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use gpui::TestAppContext;
    use ui_core::host::contract_tests;

    use super::*;

    #[gpui::test]
    fn desktop_interaction_passes_the_host_contract(cx: &mut TestAppContext) {
        let interaction = DesktopInteraction::new(cx.to_async(), None);
        let capabilities = DesktopInteraction::capabilities();
        futures::executor::block_on(contract_tests::interaction_rejects_unknown_file_tokens(
            &interaction,
            &capabilities,
        ));
        futures::executor::block_on(contract_tests::interaction_respects_capabilities(
            &interaction,
            &capabilities,
        ));

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.md");
        std::fs::write(&path, b"# picked").unwrap();
        let picked = interaction.grant(path);
        assert_eq!(picked.name, "notes.md");
        assert_eq!(picked.mime, "text/markdown");
        futures::executor::block_on(contract_tests::interaction_file_token_lifecycle(
            &interaction,
            picked.token,
            b"# picked",
        ));

        let tree = tempfile::tempdir().unwrap();
        std::fs::create_dir(tree.path().join("docs")).unwrap();
        std::fs::write(tree.path().join("a.txt"), b"a").unwrap();
        std::fs::write(tree.path().join("b.md"), b"b").unwrap();
        futures::executor::block_on(contract_tests::interaction_directory_tokens(
            &interaction,
            tree.path().to_string_lossy().into_owned(),
            &[("a.txt", false), ("b.md", false), ("docs", true)],
        ));
    }

    #[gpui::test]
    fn tokens_are_never_reused(cx: &mut TestAppContext) {
        let interaction = DesktopInteraction::new(cx.to_async(), None);
        let first = interaction.grant(PathBuf::from("/tmp/a.png")).token;
        block_on(interaction.file(FileOperation::Release { token: first })).unwrap();
        let second = interaction.grant(PathBuf::from("/tmp/a.png")).token;
        assert!(second.0 > first.0);
        assert_eq!(
            block_on(interaction.file(FileOperation::Read { token: first })),
            Err(HostError::StaleHandle(first))
        );
    }

    #[gpui::test]
    fn clipboard_text_round_trips(cx: &mut TestAppContext) {
        let interaction = DesktopInteraction::new(cx.to_async(), None);
        block_on(interaction.write_clipboard(Clipboard {
            text: Some("copied".into()),
            files: Vec::new(),
        }))
        .unwrap();
        assert_eq!(
            cx.update(|cx| cx.read_from_clipboard())
                .and_then(|item| item.text()),
            Some("copied".into())
        );
        assert!(matches!(
            block_on(interaction.write_clipboard(Clipboard {
                text: Some("both".into()),
                files: vec![Blob {
                    name: "a.png".into(),
                    mime: "image/png".into(),
                    bytes: Vec::new(),
                }],
            })),
            Err(HostError::InvalidInput(_))
        ));
    }

    #[gpui::test]
    fn external_urls_are_validated_before_opening(cx: &mut TestAppContext) {
        let interaction = DesktopInteraction::new(cx.to_async(), None);
        for raw in ["javascript:alert(1)", "https://user:secret@example.com/"] {
            assert!(matches!(
                block_on(interaction.open_external(ExternalTarget::Url(raw.into()))),
                Err(HostError::InvalidInput(_))
            ));
        }
        assert!(matches!(
            block_on(interaction.open_external(ExternalTarget::Workspace {
                server_path: "/work".into(),
                application: "no-such-app".into(),
            })),
            Err(HostError::InvalidInput(_))
        ));
        assert!(matches!(
            block_on(interaction.open_external(ExternalTarget::File {
                server_path: "relative.txt".into(),
                application: None,
            })),
            Err(HostError::Io(_))
        ));
    }

    #[gpui::test]
    fn a_dialog_without_a_window_is_unsupported(cx: &mut TestAppContext) {
        let interaction = DesktopInteraction::new(cx.to_async(), None);
        assert_eq!(
            block_on(interaction.dialog(Dialog {
                title: "Discard".into(),
                message: "Discard changes?".into(),
                buttons: vec!["Discard".into(), "Cancel".into()],
            })),
            Err(HostError::Unsupported)
        );
    }
}

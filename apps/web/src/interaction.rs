//! Browser user interaction: the async clipboard, file inputs, a modal
//! `<dialog>`, download links and new tabs.
//!
//! A picked file becomes a token. The token, not the browser `File`, is what
//! shared UI holds; reading or releasing it goes through this adapter, and a
//! released token is stale for good because tokens are never reused.
//!
//! What a page cannot do is `Unsupported`: picking a directory the server can
//! open, revealing a file in the system file manager, and launching native
//! applications.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures::channel::oneshot;
use js_sys::{Array, Object, Reflect};
use ui_core::external_url::ExternalUrl;
use ui_core::host::{
    Blob, Clipboard, Dialog, ExternalTarget, FileEntry, FileOperation, FileResult, Handle,
    HostError, HostFuture, Interaction, PickKind, PickRequest, PickedFile,
};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{HtmlButtonElement, HtmlDialogElement, HtmlInputElement};

use crate::js::{self, Listener, ready};

/// The one image type browsers let a page write to the clipboard.
const CLIPBOARD_IMAGE: &str = "image/png";

#[derive(Default)]
struct FileTokens {
    last: Cell<u64>,
    files: RefCell<HashMap<u64, web_sys::File>>,
}

impl FileTokens {
    fn grant(&self, file: web_sys::File) -> PickedFile {
        let token = Handle(self.last.get() + 1);
        self.last.set(token.0);
        let picked = PickedFile {
            token,
            name: file.name(),
            mime: if file.type_().is_empty() {
                "application/octet-stream".into()
            } else {
                file.type_()
            },
        };
        self.files.borrow_mut().insert(token.0, file);
        picked
    }

    fn file(&self, token: Handle) -> Result<web_sys::File, HostError> {
        self.files
            .borrow()
            .get(&token.0)
            .cloned()
            .ok_or(HostError::StaleHandle(token))
    }
}

pub struct WebInteraction {
    tokens: Rc<FileTokens>,
}

impl WebInteraction {
    pub fn new() -> Self {
        Self {
            tokens: Rc::default(),
        }
    }

    /// Issues a token for a file the user dropped on the page or picked.
    pub fn grant(&self, file: web_sys::File) -> PickedFile {
        self.tokens.grant(file)
    }
}

impl Default for WebInteraction {
    fn default() -> Self {
        Self::new()
    }
}

fn clipboard() -> Result<web_sys::Clipboard, HostError> {
    Ok(js::window()?.navigator().clipboard())
}

async fn promise(promise: js_sys::Promise) -> Result<JsValue, HostError> {
    JsFuture::from(promise)
        .await
        .map_err(|error| js::host_error(&error))
}

pub(crate) fn js_blob(bytes: &[u8], mime: &str) -> Result<web_sys::Blob, HostError> {
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    web_sys::Blob::new_with_u8_array_sequence_and_options(
        &Array::of1(&js::bytes_to_js(bytes)),
        &options,
    )
    .map_err(|error| js::host_error(&error))
}

async fn blob_bytes(blob: &web_sys::Blob) -> Result<Vec<u8>, HostError> {
    Ok(js::bytes_from_js(&promise(blob.array_buffer()).await?))
}

/// Hands `blob` to the browser's download manager, which saves it where the
/// user's browser saves downloads.
pub(crate) fn save_download(blob: Blob) -> Result<(), HostError> {
    let url = web_sys::Url::create_object_url_with_blob(&js_blob(&blob.bytes, &blob.mime)?)
        .map_err(|error| js::host_error(&error))?;
    let clicked = (|| {
        let link: web_sys::HtmlAnchorElement = js::document()?
            .create_element("a")
            .map_err(|error| js::host_error(&error))?
            .unchecked_into();
        link.set_href(&url);
        link.set_download(&blob.name);
        link.click();
        Ok(())
    })();
    // The browser has taken the blob for the download once the click
    // returns.
    let _ = web_sys::Url::revoke_object_url(&url);
    clicked
}

impl Interaction for WebInteraction {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        let clipboard = match clipboard() {
            Ok(clipboard) => clipboard,
            Err(error) => return ready(Err(error)),
        };
        Box::pin(async move {
            let items: Array = promise(clipboard.read()).await?.unchecked_into();
            let mut text = None;
            let mut files = Vec::new();
            for item in items.iter() {
                let item: web_sys::ClipboardItem = item.unchecked_into();
                for kind in item.types().iter().filter_map(|kind| kind.as_string()) {
                    let blob: web_sys::Blob = promise(item.get_type(&kind)).await?.unchecked_into();
                    if kind == "text/plain" {
                        if text.is_none() {
                            text = promise(blob.text()).await?.as_string();
                        }
                    } else if !kind.starts_with("text/") {
                        let extension = kind.rsplit('/').next().unwrap_or("bin").to_owned();
                        files.push(Blob {
                            name: format!("clipboard.{extension}"),
                            bytes: blob_bytes(&blob).await?,
                            mime: kind,
                        });
                    }
                }
            }
            Ok(Clipboard { text, files })
        })
    }

    fn write_clipboard(&self, clipboard_contents: Clipboard) -> HostFuture<()> {
        let written = (|| {
            let clipboard = clipboard()?;
            match (clipboard_contents.text, clipboard_contents.files.as_slice()) {
                (Some(text), []) => Ok(clipboard.write_text(&text)),
                (None, [blob]) if blob.mime == CLIPBOARD_IMAGE => {
                    let entries = Object::new();
                    Reflect::set(
                        &entries,
                        &CLIPBOARD_IMAGE.into(),
                        &js_blob(&blob.bytes, CLIPBOARD_IMAGE)?.into(),
                    )
                    .map_err(|error| js::host_error(&error))?;
                    let item =
                        web_sys::ClipboardItem::new_with_record_from_str_to_blob_promise(&entries)
                            .map_err(|error| js::host_error(&error))?;
                    Ok(clipboard.write(&Array::of1(&item)))
                }
                (None, [blob]) => Err(HostError::InvalidInput(format!(
                    "the browser clipboard cannot hold {}",
                    blob.mime
                ))),
                _ => Err(HostError::InvalidInput(
                    "the browser clipboard holds either text or one PNG image".into(),
                )),
            }
        })();
        match written {
            Ok(written) => Box::pin(async move { promise(written).await.map(drop) }),
            Err(error) => ready(Err(error)),
        }
    }

    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        let PickKind::Files {
            multiple,
            mime_types,
        } = request.kind
        else {
            // A browser directory pick yields client files, never a
            // directory the server can open.
            return ready(Err(HostError::Unsupported));
        };
        match FilePick::start(&request.title, multiple, &mime_types) {
            Ok(pick) => {
                let tokens = self.tokens.clone();
                Box::pin(async move {
                    let files = pick.chosen().await?;
                    Ok(files
                        .map(|files| files.into_iter().map(|file| tokens.grant(file)).collect()))
                })
            }
            Err(error) => ready(Err(error)),
        }
    }

    fn file(&self, operation: FileOperation) -> HostFuture<FileResult> {
        match operation {
            FileOperation::Read { token } => match self.tokens.file(token) {
                Ok(file) => {
                    Box::pin(async move { Ok(FileResult::Bytes(blob_bytes(&file).await?)) })
                }
                Err(error) => ready(Err(error)),
            },
            FileOperation::Metadata { token } => {
                ready(self.tokens.file(token).map(|file| FileResult::Metadata {
                    length: file.size() as u64,
                    modified_millis: Some(file.last_modified() as i64),
                }))
            }
            // A page cannot show a file in the system file manager.
            FileOperation::Reveal { token } => {
                ready(self.tokens.file(token).and(Err(HostError::Unsupported)))
            }
            // Every token this host issues names a file the user picked or
            // dropped; a browser hands over no directories.
            FileOperation::List { token } => ready(self.tokens.file(token).and(Err(
                HostError::InvalidInput("a picked file is not a directory".into()),
            ))),
            FileOperation::Release { token } => ready(
                self.tokens
                    .files
                    .borrow_mut()
                    .remove(&token.0)
                    .map(|_| FileResult::Done)
                    .ok_or(HostError::StaleHandle(token)),
            ),
        }
    }

    fn save_download(&self, blob: Blob) -> HostFuture<()> {
        ready(save_download(blob))
    }

    /// A browser delivers the contents of dropped and pasted files, never
    /// their paths; those arrive through [`WebInteraction::grant`].
    fn grant_paths(&self, _paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        ready(Err(HostError::Unsupported))
    }

    fn dialog(&self, dialog: Dialog) -> HostFuture<Option<usize>> {
        match ModalDialog::show(&dialog) {
            Ok(modal) => Box::pin(modal.answer()),
            Err(error) => ready(Err(error)),
        }
    }

    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        match target {
            ExternalTarget::Url(raw) => ready(
                ExternalUrl::parse(&raw)
                    .map_err(HostError::InvalidInput)
                    .and_then(|url| {
                        let opened = js::window()?
                            .open_with_url_and_target(url.as_str(), "_blank")
                            .map_err(|error| js::host_error(&error))?;
                        // A blocked pop-up opens nothing.
                        let opened = opened.ok_or(HostError::Denied)?;
                        // The opened page must not script this one.
                        let _ = Reflect::set(&opened, &"opener".into(), &JsValue::NULL);
                        Ok(())
                    }),
            ),
            // Launching a native application is outside the browser.
            ExternalTarget::Workspace { .. }
            | ExternalTarget::WorkspaceDocument { .. }
            | ExternalTarget::File { .. } => ready(Err(HostError::Unsupported)),
        }
    }
}

/// A hidden file input, clicked when created. It is removed from the page
/// when the pick settles or is dropped.
struct FilePick {
    input: HtmlInputElement,
    receiver: oneshot::Receiver<Option<Vec<web_sys::File>>>,
    _listeners: [Listener; 2],
}

impl FilePick {
    fn start(title: &str, multiple: bool, mime_types: &[String]) -> Result<Self, HostError> {
        let document = js::document()?;
        let input: HtmlInputElement = document
            .create_element("input")
            .map_err(|error| js::host_error(&error))?
            .unchecked_into();
        input.set_type("file");
        input.set_multiple(multiple);
        if !mime_types.is_empty() {
            input.set_accept(&mime_types.join(","));
        }
        let _ = input.set_attribute("aria-label", title);
        let _ = input.set_attribute("hidden", "");
        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let settle = move |sender: &Rc<RefCell<Option<oneshot::Sender<_>>>>, files| {
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(files);
            }
        };
        let on_change = Listener::new(&input, "change", {
            let input = input.clone();
            let sender = sender.clone();
            move |_| {
                let files = input
                    .files()
                    .map(|list| {
                        (0..list.length())
                            .filter_map(|index| list.get(index))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                settle(&sender, (!files.is_empty()).then_some(files));
            }
        })?;
        let on_cancel = Listener::new(&input, "cancel", move |_| settle(&sender, None))?;
        document
            .body()
            .ok_or_else(|| HostError::Io("the page has no body".into()))?
            .append_child(&input)
            .map_err(|error| js::host_error(&error))?;
        // Opening the chooser needs the user's activation from the click
        // that asked for it, so it happens now rather than on first poll.
        input.click();
        Ok(Self {
            input,
            receiver,
            _listeners: [on_change, on_cancel],
        })
    }

    async fn chosen(mut self) -> Result<Option<Vec<web_sys::File>>, HostError> {
        (&mut self.receiver).await.map_err(|_| HostError::Cancelled)
    }
}

impl Drop for FilePick {
    fn drop(&mut self) {
        self.input.remove();
    }
}

/// A modal `<dialog>` with one button per answer. Escape cancels it.
struct ModalDialog {
    dialog: HtmlDialogElement,
    receiver: oneshot::Receiver<Option<usize>>,
    _listeners: Vec<Listener>,
}

impl ModalDialog {
    fn show(spec: &Dialog) -> Result<Self, HostError> {
        let document = js::document()?;
        let element = |name: &str| {
            document
                .create_element(name)
                .map_err(|error| js::host_error(&error))
        };
        let dialog: HtmlDialogElement = element("dialog")?.unchecked_into();
        let heading = element("h2")?;
        heading.set_text_content(Some(&spec.title));
        let message = element("p")?;
        message.set_text_content(Some(&spec.message));
        let buttons = element("form")?;
        let _ = buttons.set_attribute("method", "dialog");
        let append = |parent: &web_sys::Element, child: &web_sys::Element| {
            parent
                .append_child(child)
                .map(drop)
                .map_err(|error| js::host_error(&error))
        };
        append(&dialog, &heading)?;
        append(&dialog, &message)?;
        append(&dialog, &buttons)?;

        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        let answer = move |sender: &Rc<RefCell<Option<oneshot::Sender<_>>>>, index| {
            if let Some(sender) = sender.borrow_mut().take() {
                let _ = sender.send(index);
            }
        };
        let mut listeners = Vec::new();
        for (index, label) in spec.buttons.iter().enumerate() {
            let button: HtmlButtonElement = element("button")?.unchecked_into();
            button.set_type("button");
            button.set_text_content(Some(label));
            append(&buttons, &button)?;
            let sender = sender.clone();
            listeners.push(Listener::new(&button, "click", move |_| {
                answer(&sender, Some(index));
            })?);
        }
        listeners.push(Listener::new(&dialog, "cancel", move |_| {
            answer(&sender, None)
        })?);
        document
            .body()
            .ok_or_else(|| HostError::Io("the page has no body".into()))?
            .append_child(&dialog)
            .map_err(|error| js::host_error(&error))?;
        if let Err(error) = dialog.show_modal() {
            dialog.remove();
            return Err(js::host_error(&error));
        }
        Ok(Self {
            dialog,
            receiver,
            _listeners: listeners,
        })
    }

    async fn answer(mut self) -> Result<Option<usize>, HostError> {
        (&mut self.receiver).await.map_err(|_| HostError::Cancelled)
    }
}

impl Drop for ModalDialog {
    fn drop(&mut self) {
        self.dialog.close();
        self.dialog.remove();
    }
}

#[cfg(test)]
mod tests;

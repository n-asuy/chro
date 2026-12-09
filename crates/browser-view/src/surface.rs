//! Platform-independent surface state: navigation, the content a surface is
//! asked to show, and the validated message channel a mounted surface uses to
//! reach its host. Nothing here creates or owns a platform view.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Messages kept for the owner before the oldest is dropped.
const MAX_QUEUED_MESSAGES: usize = 32;
/// Focus and Escape notifications are tiny; anything longer is content.
const MAX_CONTROL_MESSAGE_BYTES: usize = 128;

/// Address/navigation state, owned by the workspace and rendered by the
/// toolbar. Independent of whether a native view is actually mounted.
#[derive(Debug, Clone)]
pub struct BrowserState {
    pub url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            url: "about:blank".into(),
            can_go_back: false,
            can_go_forward: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeContentKind {
    Browser,
    HtmlPreview,
    Pdf,
    Video,
    Audio,
    Editor,
    Excalidraw,
}

/// What a native surface shows: the content kind, its URL or document, and
/// the per-frame presentation options.
#[derive(Clone, Debug)]
pub struct NativeSurfaceRequest {
    kind: NativeContentKind,
    content: String,
    authorization: Option<String>,
    scale: f32,
    rotation_degrees: u16,
    script: Option<String>,
}

impl NativeSurfaceRequest {
    pub fn new(kind: NativeContentKind, content: impl Into<String>) -> Self {
        Self {
            kind,
            content: content.into(),
            authorization: None,
            scale: 1.0,
            rotation_degrees: 0,
            script: None,
        }
    }

    /// The backend credential for content served by the backend. Media and
    /// editor documents cannot send it themselves, so the host attaches it.
    pub fn authorization(mut self, authorization: Option<String>) -> Self {
        self.authorization = authorization;
        self
    }

    /// Zoom and rotation for PDF and video players.
    pub fn transform(mut self, scale: f32, rotation_degrees: u16) -> Self {
        self.scale = scale;
        self.rotation_degrees = rotation_degrees;
        self
    }

    /// A script evaluated once the document is mounted, and again whenever it
    /// changes or the document is rebuilt.
    pub fn script(mut self, script: impl Into<String>) -> Self {
        self.script = Some(script.into());
        self
    }

    pub fn kind(&self) -> NativeContentKind {
        self.kind
    }

    /// The URL, inline document or editor configuration to show.
    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn authorization_value(&self) -> Option<&str> {
        self.authorization.as_deref()
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn rotation_degrees(&self) -> u16 {
        self.rotation_degrees
    }

    pub fn script_source(&self) -> Option<&str> {
        self.script.as_deref()
    }
}

/// The messages a mounted surface posts to its host.
///
/// Focus and Escape notifications are recognized, latched and consumed once;
/// every other message is queued for the owner, keeping only the newest
/// [`MAX_QUEUED_MESSAGES`]. Clones share one inbox, so the surface's message
/// handler and its owner can each hold one.
#[derive(Clone, Default)]
pub struct SurfaceInbox {
    messages: Rc<RefCell<Vec<String>>>,
    focus_requested: Rc<Cell<bool>>,
    escape_requested: Rc<Cell<bool>>,
}

impl SurfaceInbox {
    pub fn receive(&self, body: &str) {
        match control_message(body) {
            Some(ControlMessage::Focus) => self.focus_requested.set(true),
            Some(ControlMessage::Escape) => self.escape_requested.set(true),
            None => {
                let mut messages = self.messages.borrow_mut();
                if messages.len() >= MAX_QUEUED_MESSAGES {
                    messages.remove(0);
                }
                messages.push(body.to_owned());
            }
        }
    }

    /// A pointer press inside the surface must focus its owning workspace pane.
    pub fn take_focus_request(&self) -> bool {
        self.focus_requested.replace(false)
    }

    pub fn take_escape_request(&self) -> bool {
        self.escape_requested.replace(false)
    }

    pub fn take_messages(&self) -> Vec<String> {
        std::mem::take(&mut *self.messages.borrow_mut())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ControlMessage {
    Focus,
    Escape,
}

fn control_message(body: &str) -> Option<ControlMessage> {
    if body.len() >= MAX_CONTROL_MESSAGE_BYTES {
        return None;
    }
    let value = serde_json::from_str::<serde_json::Value>(body).ok()?;
    match value.get("type")?.as_str()? {
        "workspace_surface_focus" => Some(ControlMessage::Focus),
        "workspace_surface_escape" => Some(ControlMessage::Escape),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_and_escape_are_latched_once_and_never_queued() {
        let inbox = SurfaceInbox::default();
        inbox.receive(r#"{"type":"workspace_surface_focus"}"#);
        inbox.receive(r#"{"type":"workspace_surface_escape"}"#);
        assert!(inbox.take_focus_request());
        assert!(!inbox.take_focus_request());
        assert!(inbox.take_escape_request());
        assert!(!inbox.take_escape_request());
        assert!(inbox.take_messages().is_empty());
    }

    #[test]
    fn content_messages_reach_the_owner_in_order() {
        let inbox = SurfaceInbox::default();
        let owner = inbox.clone();
        let selection = r#"{"type":"selection","anchor":0,"head":2}"#;
        inbox.receive(selection);
        inbox.receive("invalid");
        assert_eq!(
            owner.take_messages(),
            vec![selection.to_owned(), "invalid".to_owned()]
        );
        assert!(!owner.take_focus_request());
        assert!(owner.take_messages().is_empty());
    }

    #[test]
    fn oversized_control_lookalikes_are_content() {
        let inbox = SurfaceInbox::default();
        let padded = format!(
            r#"{{"type":"workspace_surface_focus","pad":"{}"}}"#,
            "x".repeat(MAX_CONTROL_MESSAGE_BYTES)
        );
        inbox.receive(&padded);
        assert!(!inbox.take_focus_request());
        assert_eq!(inbox.take_messages(), vec![padded]);
    }

    #[test]
    fn the_queue_keeps_only_the_newest_messages() {
        let inbox = SurfaceInbox::default();
        for index in 0..MAX_QUEUED_MESSAGES + 3 {
            inbox.receive(&index.to_string());
        }
        let messages = inbox.take_messages();
        assert_eq!(messages.len(), MAX_QUEUED_MESSAGES);
        assert_eq!(messages.first().map(String::as_str), Some("3"));
        assert_eq!(
            messages.last().map(String::as_str),
            Some((MAX_QUEUED_MESSAGES + 2).to_string().as_str())
        );
    }
}

//! Portable host contract. Shared UI programs against `Rc<dyn Host>`; the
//! desktop and web entry points supply adapters.
//!
//! Rules every adapter follows:
//! - Handles are session-local, monotonically allocated and never reused.
//! - All inputs are owned. Futures run on the foreground executor and require
//!   neither `Send` nor `Sync`; an adapter may hand owned work to its own
//!   runtime and marshal the result back, but shared UI never blocks on it.
//! - [`HostError::Unsupported`] is a visible capability outcome, never
//!   successful empty data.
//! - Stream termination is observable. Dropping a future or stream cancels
//!   the request or subscription and removes its listeners. A dropped mutation
//!   future does not promise server rollback.
//! - A call naming a handle that is not live (closed, exited, released, or
//!   never issued by this host) fails with [`HostError::StaleHandle`]. Because
//!   handles are never reused, a stale handle can never reach a newer object.
//!
//! The generic checks in `contract_tests` (feature `contract-tests`) state
//! these rules executably; every adapter runs them in its own tests.
//!
//! This module depends only on std, serde, futures and accesskit. It never
//! reaches a platform runtime, an HTTP client, the filesystem or native
//! window handles.

use std::{fmt, future::Future, pin::Pin, time::Duration};

use futures::Stream;

#[cfg(feature = "contract-tests")]
pub mod contract_tests;
pub mod traffic;

pub type HostFuture<T> = Pin<Box<dyn Future<Output = Result<T, HostError>> + 'static>>;
pub type HostStream<T> = Pin<Box<dyn Stream<Item = Result<T, HostError>> + 'static>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The host cannot perform this operation at all.
    Unsupported,
    /// The user or platform refused permission.
    Denied,
    Cancelled,
    /// A revision check failed. Carries the revision currently committed, or
    /// `None` when the key is absent (a write or removal that expected an
    /// existing value).
    Conflict {
        actual_revision: Option<String>,
    },
    /// The handle does not name a live object: it was closed, exited or
    /// released, or this host never issued it.
    StaleHandle(Handle),
    Disconnected,
    InvalidInput(String),
    Io(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str("not supported by this host"),
            Self::Denied => f.write_str("permission denied"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Conflict {
                actual_revision: Some(revision),
            } => write!(f, "revision conflict (current revision {revision})"),
            Self::Conflict {
                actual_revision: None,
            } => f.write_str("revision conflict (the value does not exist)"),
            Self::StaleHandle(handle) => write!(f, "stale handle {}", handle.0),
            Self::Disconnected => f.write_str("disconnected"),
            Self::InvalidInput(message) => write!(f, "invalid input: {message}"),
            Self::Io(message) => write!(f, "i/o error: {message}"),
        }
    }
}

impl std::error::Error for HostError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle(pub u64);

/// Microseconds since this host instance started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tick(pub u64);

impl Tick {
    pub fn saturating_add(self, duration: Duration) -> Self {
        let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(micros))
    }

    /// Elapsed time since `earlier`, or zero when `earlier` is later.
    pub fn saturating_duration_since(self, earlier: Self) -> Duration {
        Duration::from_micros(self.0.saturating_sub(earlier.0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Pty,
    ChildSurface,
    ClipboardRead,
    ClipboardWrite,
    FilePick,
    DirectoryPick,
    ExternalApp,
    Notification,
    Speech,
    ScreenCapture,
    EdgeWindow,
    Update,
    CliInstall,
}

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    /// Relative backend API path; see [`validate_path_and_query`].
    pub path_and_query: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: Option<String>,
    pub revision: Option<String>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedFrame {
    Text(String),
    Binary(Vec<u8>),
}

/// Backend access. Base URL, header or cookie authentication, runtime files
/// and secrets belong to the adapter. Adapters do not retry mutations;
/// reconnect, backoff and patch recovery stay in the shared drivers.
pub trait Transport {
    fn request(&self, request: Request) -> HostFuture<Response>;
    /// Read-only feed. The stream starts with the server snapshot.
    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>>;
    /// Sends a frame on a bidirectional connection opened by [`Transport::connect`].
    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()>;
    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)>;
    /// Authenticated binary resource.
    fn asset(&self, path_and_query: String) -> HostFuture<Response>;
    /// Posts the existing feedback payload to the fixed feedback endpoint.
    /// Never carries backend credentials.
    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response>;
}

/// Accepts relative backend API paths only. Rejects a scheme or authority
/// (and therefore credentials), a protocol-relative `//` or `/\` prefix,
/// fragments, backslashes and control characters. Every adapter calls this
/// before issuing a request.
pub fn validate_path_and_query(path_and_query: &str) -> Result<(), HostError> {
    let reject = |reason: &str| {
        Err(HostError::InvalidInput(format!(
            "{reason}: {path_and_query:?}"
        )))
    };
    if !path_and_query.starts_with('/') {
        return reject("backend path must be relative and start with '/'");
    }
    if path_and_query.starts_with("//") {
        return reject("backend path must not name an authority");
    }
    if path_and_query.contains('\\') {
        return reject("backend path must not contain a backslash");
    }
    if path_and_query.contains('#') {
        return reject("backend path must not contain a fragment");
    }
    if path_and_query.chars().any(char::is_control) {
        return reject("backend path must not contain control characters");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredValue {
    pub bytes: Vec<u8>,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageWrite {
    /// Versioned logical name, for example `workspace-ui/v1`.
    pub key: String,
    /// `None` means create only, never an unconditional overwrite.
    pub expected_revision: Option<String>,
    pub bytes: Vec<u8>,
}

/// Local UI preferences. Not a substitute for backend workspace file APIs.
pub trait Storage {
    fn load(&self, key: String) -> HostFuture<Option<StoredValue>>;
    /// Returns the new revision, or [`HostError::Conflict`] with the
    /// committed revision (`None` when the key is absent) when the
    /// expectation does not hold.
    fn compare_and_swap(&self, write: StorageWrite) -> HostFuture<String>;
    /// Same conflict rule as [`Storage::compare_and_swap`]; removing an
    /// absent key is a conflict with `actual_revision: None`.
    fn remove(&self, key: String, expected_revision: String) -> HostFuture<()>;
    /// Resolves only after every pending write has committed.
    fn flush(&self) -> HostFuture<()>;
}

// ---------------------------------------------------------------------------
// Clock and environment
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub locale: String,
    pub timezone: String,
    pub reduced_motion: bool,
    pub platform: Platform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
    Web,
}

pub trait Clock {
    fn monotonic(&self) -> Tick;
    fn unix_millis(&self) -> i64;
    /// Dropping the future cancels the timer.
    fn sleep_until(&self, deadline: Tick) -> HostFuture<()>;
    fn environment(&self) -> Environment;
    /// Localized name of an IANA zone; `None` keeps the IANA fallback.
    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>>;
}

// ---------------------------------------------------------------------------
// Interaction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blob {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clipboard {
    pub text: Option<String>,
    pub files: Vec<Blob>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickKind {
    Files {
        multiple: bool,
        mime_types: Vec<String>,
    },
    Directory,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickRequest {
    pub title: String,
    pub kind: PickKind,
}

/// A user-picked client file. The token is not a server path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFile {
    pub token: Handle,
    pub name: String,
    pub mime: String,
}

/// One child of a directory token, or one granted path: a token of its own
/// and whether it is a directory (which [`FileOperation::List`] opens).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub file: PickedFile,
    pub directory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOperation {
    Read {
        token: Handle,
    },
    Metadata {
        token: Handle,
    },
    Reveal {
        token: Handle,
    },
    Release {
        token: Handle,
    },
    /// The children of a directory token, sorted by name, each granted a
    /// token. A file token is [`HostError::InvalidInput`].
    List {
        token: Handle,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileResult {
    Bytes(Vec<u8>),
    Metadata {
        length: u64,
        modified_millis: Option<i64>,
    },
    Entries(Vec<FileEntry>),
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub title: String,
    pub message: String,
    /// The answer is an index into this list, in input order.
    pub buttons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalTarget {
    Url(String),
    Workspace {
        server_path: String,
        application: String,
    },
    /// An automatic document handoff requires a local file inside this root.
    WorkspaceDocument {
        server_path: String,
        root: String,
    },
    File {
        server_path: String,
        application: Option<String>,
    },
}

/// User-facing platform interaction. No method exposes arbitrary process
/// execution. A cancelled pick or dialog is `Ok(None)`.
pub trait Interaction {
    fn read_clipboard(&self) -> HostFuture<Clipboard>;
    fn write_clipboard(&self, clipboard: Clipboard) -> HostFuture<()>;
    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>>;
    fn file(&self, operation: FileOperation) -> HostFuture<FileResult>;
    fn save_download(&self, blob: Blob) -> HostFuture<()>;
    fn dialog(&self, dialog: Dialog) -> HostFuture<Option<usize>>;
    fn open_external(&self, target: ExternalTarget) -> HostFuture<()>;
    /// Tokens for paths the platform delivered with a user's drop or paste,
    /// in input order. Only those paths are granted; a browser delivers file
    /// contents rather than paths and answers [`HostError::Unsupported`].
    fn grant_paths(&self, paths: Vec<String>) -> HostFuture<Vec<FileEntry>>;
}

// ---------------------------------------------------------------------------
// Terminals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PtySpec {
    /// The folder the terminal starts in. Empty, or a folder the host
    /// cannot start in, means the host's default folder.
    pub cwd: String,
    pub executable: Option<String>,
    pub args: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub columns: u16,
    pub rows: u16,
    pub login_shell: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PtyEvent {
    Output(Vec<u8>),
    Exit(Option<i32>),
}

pub trait Terminals {
    fn spawn_pty(&self, spec: PtySpec) -> HostFuture<(Handle, HostStream<PtyEvent>)>;
    fn write_pty(&self, id: Handle, bytes: Vec<u8>) -> HostFuture<()>;
    fn resize_pty(&self, id: Handle, columns: u16, rows: u16) -> HostFuture<()>;
    /// Closes terminal `id` when called, not when the returned future is
    /// polled: the handle is stale from this call on, and dropping the
    /// future does not keep the terminal open. The future reports the
    /// outcome, [`HostError::StaleHandle`] for a handle that was not live.
    fn close_pty(&self, id: Handle) -> HostFuture<()>;
}

// ---------------------------------------------------------------------------
// Child surfaces
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind {
    Browser,
    Html,
    Pdf,
    Video,
    Audio,
    Editor,
    Excalidraw,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceSpec {
    pub kind: SurfaceKind,
    pub resource: String,
    pub init_script: Option<String>,
    pub scale: f32,
    pub rotation_degrees: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Window-relative logical placement, sent during prepaint with the final
/// intersected clip. An invisible, clipped-out or suppressed surface cannot
/// receive input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceFrame {
    pub bounds: Rect,
    pub clip: Rect,
    pub z_index: i32,
    pub visible: bool,
    pub suppressed: bool,
    pub device_scale: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SurfaceCommand {
    Navigate(String),
    Back,
    Forward,
    Reload,
    Script(String),
    Focus,
    /// Shows the content at `scale` (positive) turned by `rotation_degrees`,
    /// without reloading it.
    Transform {
        scale: f32,
        rotation_degrees: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceEvent {
    Ready,
    Url(String),
    Message(String),
    Focused,
    Escape,
    Error(String),
}

pub trait Surfaces {
    fn create_surface(&self, spec: SurfaceSpec) -> HostFuture<(Handle, HostStream<SurfaceEvent>)>;
    fn surface_frame(&self, id: Handle, frame: SurfaceFrame) -> Result<(), HostError>;
    fn surface_command(&self, id: Handle, command: SurfaceCommand) -> HostFuture<()>;
    /// Called before the owner window closes.
    fn destroy_surface(&self, id: Handle) -> HostFuture<()>;
}

// ---------------------------------------------------------------------------
// Media
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub key: String,
    pub title: String,
    pub body: String,
    pub route: String,
    pub sound: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceCommand {
    Start {
        owner: String,
        generation: u64,
        language: Option<String>,
        live: bool,
    },
    Stop {
        owner: String,
    },
    Cancel {
        owner: String,
    },
    DownloadModel,
    CancelDownload,
    RemoveModel,
    OpenMicrophoneSettings,
    ProbeStatus,
}

/// Generations are the caller's, mapped from the engine's by the adapter.
/// Pieces are forwarded unjoined so error information survives.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    Started {
        owner: String,
        generation: u64,
    },
    Partial {
        owner: String,
        generation: u64,
        pieces: Vec<String>,
    },
    Final {
        owner: String,
        generation: u64,
        pieces: Vec<String>,
        error: Option<String>,
    },
    Level {
        owner: String,
        generation: u64,
        levels: Vec<f32>,
        interval_ms: f64,
    },
    Stopped {
        owner: String,
        generation: u64,
    },
    Blocked {
        owner: String,
        generation: u64,
        reason: String,
    },
    Status {
        supported: bool,
        model: SpeechModel,
        total_bytes: u64,
        /// (code, display name) pairs.
        languages: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechModel {
    Absent,
    Downloading { received_bytes: u64 },
    Failed(String),
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRegion {
    pub screen: Handle,
    pub rect: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Screen {
    pub id: Handle,
    pub bounds: Rect,
    pub scale: f32,
    pub primary: bool,
}

/// A demand-driven, display-pinned JPEG source, owned by the consenting UI.
pub type ScreenPreview = Box<dyn Fn() -> HostFuture<Vec<u8>>>;

pub trait Media {
    /// Only call from a user-initiated screen sharing confirmation.
    fn begin_screen_preview(&self) -> Result<ScreenPreview, HostError> {
        Err(HostError::Unsupported)
    }

    /// Font file bytes (collections included) used to populate image font
    /// databases. Desktop returns system fonts, web returns bundled fonts.
    fn font_resources(&self) -> HostFuture<Vec<Blob>>;
    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob>;
    fn voice(&self, command: VoiceCommand) -> HostFuture<()>;
    /// Subscribe before starting a voice session.
    fn voice_events(&self) -> HostStream<VoiceEvent>;
    fn screens(&self) -> HostFuture<Vec<Screen>>;
    fn capture_screen(&self, region: Option<ScreenRegion>) -> HostFuture<Blob>;
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lifecycle {
    WindowVisible,
    WindowActive(bool),
    /// Show `workspace` at `route`: focus the window already showing it,
    /// reuse this window when `reuse_current` and it shows no workspace, or
    /// open a new window.
    OpenWindow {
        workspace: String,
        route: String,
        reuse_current: bool,
    },
    CloseWindow,
    HideToEdge,
    RestoreFromEdge,
    ResumeBackend,
    RestartBackend,
    ProbeCli,
    ProbeSkills,
    ProbeOpenIn,
    CheckUpdate,
    /// Download and verify the release the last check found.
    DownloadUpdate,
    /// Install the downloaded release and restart; the app quits on success.
    InstallUpdate,
    RegisterCli,
    UnregisterCli,
    InstallSkills {
        dry_run: bool,
    },
    Quit,
    /// Show or remove the edge window ([`Capability::EdgeWindow`]).
    SetEdgeWindow {
        enabled: bool,
    },
    /// Bring the main workspace window forward (out of the edge if needed)
    /// and deliver `route` to it as [`HostEvent::Route`].
    ShowInMainWindow {
        route: String,
    },
    /// Save a diagnostic bundle (host logs plus `runtime_summary`, already
    /// scrubbed by the caller) where the user chooses, then reveal it.
    /// Unlike the other actions this resolves when the bundle is written;
    /// a dismissed save prompt is [`HostError::Cancelled`].
    ExportDiagnostics {
        runtime_summary: String,
    },
    /// The workspace this window shows changed; the host keys window reuse
    /// and window labels on it.
    SetWindowWorkspace {
        workspace: Option<String>,
    },
    /// Shared UI recovered from a panic and showed it; the host does not
    /// report it again at the next launch.
    PanicHandled,
    /// Show the host's log directory, where the host keeps logs.
    RevealLogs,
    /// Shared UI now shows `language` (a BCP 47 tag); host chrome such as
    /// an application menu follows it.
    SetLocale {
        language: String,
    },
}

/// The origin of backend resources shared UI hands to GPUI's own resource
/// loaders (image elements of components it does not own). Each host's GPUI
/// HTTP client serves this origin from the backend it connects to; other
/// paths go through [`Transport`].
pub const BACKEND_RESOURCE_ORIGIN: &str = "http://backend.invalid";

/// Phases of [`HostEvent::BackendStatus`].
pub const BACKEND_IDLE: &str = "idle";
pub const BACKEND_STARTING: &str = "starting";
pub const BACKEND_READY: &str = "ready";
pub const BACKEND_FAILED: &str = "failed";

/// The route a host publishes through [`HostEvent::Route`] when the
/// session it serves ended (a browser host whose sign-in expired); shared UI
/// shows the signed-out view for it.
pub const SESSION_ENDED_ROUTE: &str = "/session-ended";

#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    Route(String),
    CloseRequested,
    EnvironmentChanged(Environment),
    AccessibilityAction(accesskit::ActionRequest),
    /// The backend's phase, one of [`BACKEND_IDLE`], [`BACKEND_STARTING`],
    /// [`BACKEND_READY`] and [`BACKEND_FAILED`] (whose `message` says why).
    /// A view's first event is the current status, and every change follows.
    BackendStatus {
        phase: String,
        message: Option<String>,
    },
    /// Existing result schemas only, under the operation names `cli_status`,
    /// `update_status` and `skill_report`. Not a general native RPC channel.
    NativeResult {
        operation: String,
        json: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionStatus {
    Connected,
    Waiting,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowStatus {
    pub task_count: u32,
    pub attention: AttentionStatus,
}

pub trait Runtime {
    fn window_status(&self, status: WindowStatus) -> Result<(), HostError>;
    fn accessibility_update(&self, update: accesskit::TreeUpdate) -> Result<(), HostError>;
    fn capabilities(&self) -> Vec<Capability>;
    /// One subscriber per host view; a duplicate subscription yields
    /// [`HostError::InvalidInput`].
    fn events(&self) -> HostStream<HostEvent>;
    /// Resolves when the action is accepted, not when it completes; progress
    /// and results arrive through [`Runtime::events`].
    fn lifecycle(&self, action: Lifecycle) -> HostFuture<()>;
    fn notify(&self, notification: Notification) -> HostFuture<()>;
    /// Records a developer event (interaction and failure telemetry kept
    /// on the host, never user content) under `name` with `props`.
    fn developer_event(&self, name: &'static str, props: serde_json::Value);
}

pub trait Host:
    Transport + Storage + Clock + Interaction + Terminals + Surfaces + Media + Runtime
{
}

impl<T> Host for T where
    T: Transport + Storage + Clock + Interaction + Terminals + Surfaces + Media + Runtime
{
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_arithmetic_saturates_in_microseconds() {
        let start = Tick(1_000);
        assert_eq!(start.saturating_add(Duration::from_millis(2)), Tick(3_000));
        assert_eq!(
            Tick(u64::MAX - 1).saturating_add(Duration::from_secs(1)),
            Tick(u64::MAX)
        );
        assert_eq!(Tick(u64::MAX).saturating_add(Duration::MAX), Tick(u64::MAX));
        assert_eq!(
            Tick(4_500).saturating_duration_since(start),
            Duration::from_micros(3_500)
        );
        assert_eq!(start.saturating_duration_since(Tick(9_000)), Duration::ZERO);
    }

    #[test]
    fn relative_backend_paths_are_accepted() {
        for path in [
            "/",
            "/api/tasks",
            "/api/files?path=%2Fwork%2Fa.md&revision=r1",
            "/api/search?q=a@b",
        ] {
            assert_eq!(validate_path_and_query(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn absolute_and_ambiguous_paths_are_rejected() {
        for path in [
            "",
            "api/tasks",
            "https://example.com/api",
            "//example.com/api",
            "//user:secret@example.com/api",
            "/\\example.com/api",
            "/api\\tasks",
            "/api/tasks#fragment",
            "/api/tasks\n",
            "/api/\u{0}tasks",
        ] {
            assert!(
                matches!(
                    validate_path_and_query(path),
                    Err(HostError::InvalidInput(_))
                ),
                "{path:?}"
            );
        }
    }

    #[test]
    fn errors_render_their_detail() {
        assert_eq!(
            HostError::Conflict {
                actual_revision: Some("r2".into())
            }
            .to_string(),
            "revision conflict (current revision r2)"
        );
        assert_eq!(
            HostError::Conflict {
                actual_revision: None
            }
            .to_string(),
            "revision conflict (the value does not exist)"
        );
        assert_eq!(
            HostError::StaleHandle(Handle(7)).to_string(),
            "stale handle 7"
        );
        assert_eq!(
            HostError::Unsupported.to_string(),
            "not supported by this host"
        );
    }
}

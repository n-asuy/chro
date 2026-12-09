//! Service tests, one module per subject. Subject modules share this
//! module's imports and fixtures through `use super::*`.

use backend_protocol::{
    BranchListResponse, CbaseDocument, CbaseQueryRequest, CliStatusResponse, ContextRefRequest,
    EditorConfig, ExecutorInstallStatusResult, ExecutorProfileEnvelope, ImageResponse,
    ImageUploadMultipart, StreamEvent, TaskLastMessageResponse,
};
use chrono::{TimeZone, Utc};

use crate::files_state::SearchSort;
use crate::review_state::{ReviewOperation, ReviewSnapshot};
use crate::services::workspace_files::{
    build_external_import_plan, validate_workspace_file_operation,
};
use crate::services::*;

mod backend_requests;
mod conversation;
mod feed_protocols;
mod integrations;
mod optimistic_settings;
mod review_queues;
mod scripted_transport;
mod session_list_driver;
mod tasks;
mod ui_feed;
mod workspace_documents;

/// Drivers spawn onto the window's LocalSet, exactly as on the services thread.
/// The services' backend access over HTTP to a fixture server at
/// `base_url`.
pub(crate) fn http_backend(base_url: impl Into<String>) -> crate::services::backend::Backend {
    crate::services::backend::Backend::new(std::rc::Rc::new(
        backend_client::transport::HttpTransport::new(base_url),
    ))
}

fn block_on_services<F: std::future::Future>(future: F) -> F::Output {
    let runtime = ::tokio::runtime::Runtime::new().unwrap();
    ::tokio::task::LocalSet::new().block_on(&runtime, async {
        let _drivers = crate::services::rt::testing::install_tokio();
        future.await
    })
}

/// A backend status distinct for each `tick`, so publishing it revises the
/// feed.
/// Host services for drivers under test that never ask for them.
fn unused_host() -> crate::services::backend_drivers::DriverHost {
    crate::services::backend_drivers::DriverHost {
        media: unused_media(),
        interaction: std::rc::Rc::new(UnusedInteraction),
    }
}

struct UnusedInteraction;

impl ui_core::host::Interaction for UnusedInteraction {
    fn read_clipboard(&self) -> ui_core::host::HostFuture<ui_core::host::Clipboard> {
        refused()
    }
    fn write_clipboard(
        &self,
        _clipboard: ui_core::host::Clipboard,
    ) -> ui_core::host::HostFuture<()> {
        refused()
    }
    fn pick(
        &self,
        _request: ui_core::host::PickRequest,
    ) -> ui_core::host::HostFuture<Option<Vec<ui_core::host::PickedFile>>> {
        refused()
    }
    fn file(
        &self,
        _operation: ui_core::host::FileOperation,
    ) -> ui_core::host::HostFuture<ui_core::host::FileResult> {
        refused()
    }
    fn save_download(&self, _blob: ui_core::host::Blob) -> ui_core::host::HostFuture<()> {
        refused()
    }
    fn dialog(&self, _dialog: ui_core::host::Dialog) -> ui_core::host::HostFuture<Option<usize>> {
        refused()
    }
    fn open_external(
        &self,
        _target: ui_core::host::ExternalTarget,
    ) -> ui_core::host::HostFuture<()> {
        refused()
    }
    fn grant_paths(
        &self,
        _paths: Vec<String>,
    ) -> ui_core::host::HostFuture<Vec<ui_core::host::FileEntry>> {
        refused()
    }
}

fn refused<T: 'static>() -> ui_core::host::HostFuture<T> {
    Box::pin(futures::future::ready(Err(
        ui_core::host::HostError::Unsupported,
    )))
}

/// Media for drivers under test that never ask for it.
fn unused_media() -> std::rc::Rc<dyn ui_core::host::Media> {
    use ui_core::host::{
        Blob, HostFuture, HostStream, Media, Screen, ScreenRegion, VoiceCommand, VoiceEvent,
    };
    struct UnusedMedia;
    impl Media for UnusedMedia {
        fn font_resources(&self) -> HostFuture<Vec<Blob>> {
            refused()
        }
        fn video_thumbnail(&self, _source: Blob) -> HostFuture<Blob> {
            refused()
        }
        fn voice(&self, _command: VoiceCommand) -> HostFuture<()> {
            refused()
        }
        fn voice_events(&self) -> HostStream<VoiceEvent> {
            Box::pin(futures::stream::empty())
        }
        fn screens(&self) -> HostFuture<Vec<Screen>> {
            refused()
        }
        fn capture_screen(&self, _region: Option<ScreenRegion>) -> HostFuture<Blob> {
            refused()
        }
    }
    std::rc::Rc::new(UnusedMedia)
}

fn backend_tick(tick: u64) -> BackendState {
    BackendState::Failed(format!("test revision {tick}"))
}

fn save_operation(project_id: ProjectId, relative_path: &str) -> WorkspaceFileOperation {
    WorkspaceFileOperation::SaveFile {
        workspace_root: None,
        scope: WorkspaceScope::Project(project_id),
        relative_path: relative_path.into(),
        content: "edited".into(),
        revision: 2,
        expected_revision: None,
    }
}

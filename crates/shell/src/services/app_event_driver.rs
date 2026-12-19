//! Follows the server-owned global UI event bus for one window.

use super::backend::Backend;

use super::SharedApiState;

pub(super) async fn drive_app_events(client: Backend, api: SharedApiState) {
    let mut events = client.subscribe_app_events();
    while let Some(event) = events.recv().await {
        match event {
            backend_protocol::AppEventStreamEvent::Entry(backend_protocol::LogEntry::UiEvent(
                payload,
            )) => match payload.kind {
                // The services own the project list; the window sees the
                // reloaded list rather than the announcement.
                backend_protocol::UiEventKind::ProjectsChanged => api.mark_projects_stale(),
                _ => api.publish_ui_event(payload),
            },
            backend_protocol::AppEventStreamEvent::Disconnected(error) => {
                tracing::warn!(target: "backend", %error, "app-event stream disconnected");
            }
            backend_protocol::AppEventStreamEvent::Connected { .. }
            | backend_protocol::AppEventStreamEvent::Entry(_) => {}
        }
    }
}

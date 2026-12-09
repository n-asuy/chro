//! The agent hook listener. Hook payloads and run-lifecycle tracking stay on
//! the desktop; events cross into the shared services as
//! [`ui_core::host_events::HookEvent`].

use agent::{AgentLifecycle, HookServer};
use ui_core::host_events::{AgentRunState, HookEvent};
use uuid::Uuid;

use ::shell::services::SharedApiState;

/// Start the process-wide hook listener and forward its events to `api`.
pub(crate) fn spawn_hook_listener(api: SharedApiState) {
    let (hook, mut hook_events) = HookServer::channel(agent::hook_server::DEFAULT_HOOK_PORT);
    let server_api = api.clone();
    tokio::spawn(async move {
        if let Err(err) = hook.serve().await {
            tracing::warn!(target: "agent", %err, "hook server stopped");
            server_api.publish_hook_event(HookEvent {
                session: "hook-server".into(),
                kind: "server_error".into(),
                message: Some(format!("Agent hook server could not start: {err}")),
            });
        }
    });
    tokio::spawn(async move {
        let mut lifecycle = AgentLifecycle::new();
        while let Some(event) = hook_events.recv().await {
            api.publish_hook_event(accept_hook_event(&mut lifecycle, event));
        }
    });
}

/// Convert a listener event at the boundary and record the run state it
/// carries, if any.
fn accept_hook_event(lifecycle: &mut AgentLifecycle, event: agent::HookEvent) -> HookEvent {
    let event = HookEvent {
        session: event.session,
        kind: event.kind,
        message: event.message,
    };
    if let (Ok(run_id), Some(state)) = (
        Uuid::parse_str(&event.session),
        AgentRunState::from_hook_kind(&event.kind),
    ) {
        lifecycle.set(run_id, lifecycle_state(state));
    }
    event
}

fn lifecycle_state(state: AgentRunState) -> agent::AgentRunState {
    match state {
        AgentRunState::Starting => agent::AgentRunState::Starting,
        AgentRunState::Running => agent::AgentRunState::Running,
        AgentRunState::AwaitingApproval => agent::AgentRunState::AwaitingApproval,
        AgentRunState::Completed => agent::AgentRunState::Completed,
        AgentRunState::Failed => agent::AgentRunState::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener_event(session: &str, kind: &str) -> agent::HookEvent {
        agent::HookEvent {
            session: session.into(),
            kind: kind.into(),
            message: Some("detail".into()),
        }
    }

    #[test]
    fn hook_events_keep_their_fields_across_the_boundary() {
        let mut lifecycle = AgentLifecycle::new();
        let event = accept_hook_event(&mut lifecycle, listener_event("s1", "server_error"));
        assert_eq!(
            event,
            HookEvent {
                session: "s1".into(),
                kind: "server_error".into(),
                message: Some("detail".into()),
            }
        );
        assert_eq!(lifecycle.active(), 0);
    }

    #[test]
    fn run_scoped_hook_events_update_the_lifecycle() {
        let run = Uuid::from_u128(7);
        let mut lifecycle = AgentLifecycle::new();
        accept_hook_event(
            &mut lifecycle,
            listener_event(&run.to_string(), " Running "),
        );
        assert_eq!(lifecycle.state(run), Some(agent::AgentRunState::Running));
        accept_hook_event(
            &mut lifecycle,
            listener_event(&run.to_string(), "permission"),
        );
        assert_eq!(
            lifecycle.state(run),
            Some(agent::AgentRunState::AwaitingApproval)
        );
        accept_hook_event(&mut lifecycle, listener_event(&run.to_string(), "unknown"));
        assert_eq!(
            lifecycle.state(run),
            Some(agent::AgentRunState::AwaitingApproval)
        );
        accept_hook_event(&mut lifecycle, listener_event(&run.to_string(), "success"));
        assert_eq!(lifecycle.state(run), Some(agent::AgentRunState::Completed));
    }
}

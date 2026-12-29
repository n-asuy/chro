//! RPC route modules split by domain.
//!
//! This module organizes API endpoints by their domain/feature:
//! - `projects`: Project management
//! - `tasks`: Task CRUD and status updates
//! - `task_runs`: Task execution runs, logs, merges
//! - `sessions`: Executor sessions
//! - `session_list`: The paired phone's session list window and lookups
//! - `workspace`: File system operations
//! - `approvals`: Approval workflow
//! - `config`: Preferences and executor configuration
//! - `events`: Global event triggers
//! - `developer`: Developer tools (worktree management)
//! - `images`: Image upload/serve (merged from api.rs)
//! - `merges`: Merge record management (merged from api.rs)

mod agent_sign_in;
mod approvals;
mod asset_response;
mod automations;
mod byte_range;
mod cbase;
pub(crate) mod cli_status;
mod cloud;
pub(crate) mod config;
mod context_refs;
mod dev_events;
pub(crate) mod developer;
mod directory_map;
mod events;
mod filesystem;
mod flags;
mod git;
mod images;
mod merges;
mod model_catalog;
#[cfg(feature = "parity-fixture")]
mod parity_fixture;
#[cfg(feature = "parity-fixture")]
pub(crate) use parity_fixture::hold_fixture_runs;
mod path_link;
mod path_resolve;
mod plugins;
mod projects;
mod quiesce;
pub(crate) mod remote_hosts;
pub(crate) use remote_hosts::named_location;
mod reply_images;
pub(crate) mod session_list;
mod sessions;
mod skills;
mod task_runs;
mod tasks;
mod wire;
mod workspace;

use axum::Router;

use crate::AppState;

pub(crate) use dev_events::recorder as dev_events_recorder;

pub(crate) fn router() -> Router<AppState> {
    let router = Router::new()
        .merge(automations::router())
        .merge(plugins::router())
        .merge(projects::router())
        .merge(directory_map::router())
        .merge(tasks::router())
        .merge(task_runs::router())
        .merge(sessions::router())
        .merge(session_list::router())
        .merge(skills::router())
        .merge(workspace::router())
        .merge(approvals::router())
        .merge(config::router())
        .merge(cloud::router())
        .merge(quiesce::router())
        .merge(remote_hosts::router())
        .merge(agent_sign_in::router())
        .merge(events::router())
        .merge(developer::router())
        .merge(cli_status::router())
        .merge(flags::router())
        .merge(images::router())
        .merge(reply_images::router())
        .merge(merges::router())
        .merge(git::router())
        .merge(filesystem::router())
        .merge(cbase::router())
        .merge(asset_response::router())
        .merge(dev_events::router())
        .merge(crate::mobile::routes::router());
    #[cfg(feature = "parity-fixture")]
    let router = router.merge(parity_fixture::router());
    router
}

pub(crate) fn sessions_router() -> Router<AppState> {
    sessions::sessions_by_workspace_router()
}

pub(crate) use images::{process_image_upload, ImageEnvelope};

//! Directory map endpoints.
//!
//! The map is the gitignore-aware tree of a project's main checkout.

use std::{path::PathBuf, sync::Arc};

use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        Path, State,
    },
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use db::models::ProjectRecord;
use server_contract::{TreeEntryResponse, TreeResponse};

use crate::{ApiError, AppState};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/path-index-events", get(path_index_events))
        .route("/projects/:project_id/tree", get(project_tree))
        .route(
            "/projects/:project_id/tree-events",
            get(project_tree_events),
        )
}

/// One compact snapshot per desktop, including on reconnect. History-only
/// refreshes and checks that left the names untouched produce no frame.
async fn path_index_events(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |mut socket| async move {
        let _client = state.backend.connected();
        let cache = state.runtime().file_search_cache();
        let mut updates = cache.subscribe_updates();
        let mut previous = None;
        loop {
            let versions = cache.name_versions();
            if previous.as_ref() != Some(&versions) {
                let text = serde_json::to_string(&versions).expect("numeric index versions");
                if socket.send(Message::Text(text)).await.is_err() {
                    break;
                }
                previous = Some(versions);
            }
            tokio::select! {
                changed = updates.changed() => if changed.is_err() { break; },
                message = socket.recv() => match message {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => {},
                },
            }
        }
    })
}

async fn project_tree(
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<Json<TreeResponse>, ApiError> {
    let project = ProjectRecord::get_by_identifier(state.pool(), &project_id).await?;
    let repo_path = PathBuf::from(&project.git_repo_path);
    let index = state.runtime().file_search_cache().index(&repo_path).await;
    let mut entries: Vec<TreeEntryResponse> = index
        .files()
        .iter()
        .filter(|file| !file.is_ignored)
        .map(|file| TreeEntryResponse {
            path: file.path.replace('\\', "/"),
            is_file: file.is_file,
        })
        .collect();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Json(TreeResponse {
        entries,
        overflowed: index.is_overflowed(),
    }))
}

/// Invalidate the UI only after the name index has caught up with disk.
/// Raw filesystem notifications arrive before the asynchronous rebuild and
/// can otherwise cause the UI to fetch and retain the old tree indefinitely.
async fn project_tree_events(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(project_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let project = ProjectRecord::get_by_identifier(state.pool(), &project_id).await?;
    let repo_path = PathBuf::from(project.git_repo_path);
    Ok(ws.on_upgrade(move |mut socket| async move {
        let _client = state.backend.connected();
        let cache = state.runtime().file_search_cache();
        let mut updates = cache.subscribe_updates();
        let mut previous = None;
        loop {
            let index = cache.index(&repo_path).await;
            if previous
                .as_ref()
                .is_none_or(|prev| !Arc::ptr_eq(prev, &index))
            {
                // Also sent on connect/reconnect to cover missed changes.
                if socket.send(Message::Text("updated".into())).await.is_err() {
                    break;
                }
                previous = Some(index);
            }
            tokio::select! {
                changed = updates.changed() => if changed.is_err() { break; },
                message = socket.recv() => match message {
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                    _ => {},
                },
            }
        }
    }))
}

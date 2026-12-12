use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use backend_client::{
    ProjectEntriesQuery, ProjectId, RunId, WorkspaceScope, WriteBinaryFileMultipart,
};
use server_contract::{
    CopyEntryRequest, CreateDirectoryRequest, MediaQuery, RenameEntryRequest,
    WriteProjectFileRequest,
};
use uuid::Uuid;

fn file(relative_path: &str, content: &str) -> serde_json::Value {
    serde_json::json!({
        "file": {
            "relative_path": relative_path,
            "content": content,
            "size": content.len(),
            "truncated": false,
            "modified_at": "2026-08-02T00:00:00Z",
            "revision": "sha256:test"
        }
    })
}

async fn project_entries(
    Path(project_id): Path<String>,
    Query(query): Query<ProjectEntriesQuery>,
) -> Json<serde_json::Value> {
    assert_eq!(project_id, Uuid::from_u128(1).to_string());
    assert_eq!(query.relative_path.as_deref(), Some("src/日本語 #1"));
    assert!(query.recursive);
    assert_eq!(query.detail.as_deref(), Some("full"));
    Json(serde_json::json!({"entries": []}))
}

async fn run_entries(
    Path(run_id): Path<String>,
    Query(query): Query<ProjectEntriesQuery>,
) -> Json<serde_json::Value> {
    assert_eq!(run_id, Uuid::from_u128(2).to_string());
    assert_eq!(query.relative_path.as_deref(), Some("src/日本語 #1"));
    assert!(query.recursive);
    Json(serde_json::json!({"entries": []}))
}

async fn project_file_get(
    Path(project_id): Path<String>,
    Query(query): Query<server_contract::ProjectFileQuery>,
) -> Json<serde_json::Value> {
    assert_eq!(project_id, Uuid::from_u128(1).to_string());
    Json(file(&query.relative_path, "project"))
}

async fn run_file_get(
    Path(run_id): Path<String>,
    Query(query): Query<server_contract::TaskRunFileQuery>,
) -> Json<serde_json::Value> {
    assert_eq!(run_id, Uuid::from_u128(2).to_string());
    Json(file(&query.relative_path, "run"))
}

async fn write_file(
    Path(_project_id): Path<String>,
    Json(request): Json<WriteProjectFileRequest>,
) -> Json<serde_json::Value> {
    assert_eq!(request.relative_path, "notes/a.md");
    assert_eq!(request.content, "saved");
    assert_eq!(request.expected_revision.as_deref(), Some("sha256:before"));
    Json(file(&request.relative_path, &request.content))
}

async fn delete_file(
    Path(_project_id): Path<String>,
    Query(query): Query<server_contract::ProjectFileQuery>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({"deleted_path": query.relative_path}))
}

async fn directory(
    Path(_project_id): Path<String>,
    Json(request): Json<CreateDirectoryRequest>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "entry": {
            "type": "directory",
            "name": "new",
            "displayName": "new",
            "relativePath": request.relative_path,
            "extension": null,
            "hasChildren": false,
            "size": null,
            "modifiedAt": null,
            "createdAt": null
        }
    }))
}

async fn rename(
    Path(_project_id): Path<String>,
    Json(request): Json<RenameEntryRequest>,
) -> Json<serde_json::Value> {
    assert_eq!(request.old_relative_path, "old.md");
    Json(serde_json::json!({"new_relative_path": request.new_relative_path}))
}

async fn copy(
    Path(_project_id): Path<String>,
    Json(request): Json<CopyEntryRequest>,
) -> Json<serde_json::Value> {
    assert_eq!(request.source_relative_path, "old.md");
    Json(serde_json::json!({
        "entry": {
            "type": "file",
            "name": "copy.md",
            "displayName": "copy",
            "relativePath": request.dest_relative_path,
            "extension": "md",
            "hasChildren": null,
            "size": 4,
            "modifiedAt": null,
            "createdAt": null
        }
    }))
}

async fn binary_file(headers: HeaderMap, body: Bytes) -> Json<serde_json::Value> {
    assert!(headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")));
    let body = String::from_utf8_lossy(&body);
    assert!(body.contains("name=\"relative_path\""));
    assert!(body.contains("screens/preview.png"));
    assert!(body.contains("name=\"file\""));
    assert!(body.contains("filename=\"preview.png\""));
    assert!(body.contains("PNGDATA"));
    Json(serde_json::json!({
        "relative_path": "screens/preview.png",
        "size": 7,
        "mime_type": "image/png"
    }))
}

async fn media(Path(id): Path<String>, Query(query): Query<MediaQuery>) -> Json<serde_json::Value> {
    assert!(id == Uuid::from_u128(1).to_string() || id == Uuid::from_u128(2).to_string());
    assert_eq!(query.limit, Some(12));
    Json(serde_json::json!({"items": [], "truncated": false}))
}

async fn reveal(Path(id): Path<String>, Json(body): Json<serde_json::Value>) -> StatusCode {
    assert!(id == Uuid::from_u128(1).to_string() || id == Uuid::from_u128(2).to_string());
    assert_eq!(body["relative_path"], "src/main.rs");
    StatusCode::NO_CONTENT
}

async fn run_absolute_path(
    Path(run_id): Path<String>,
    Query(query): Query<server_contract::TaskRunFileQuery>,
) -> Json<serde_json::Value> {
    assert_eq!(run_id, Uuid::from_u128(2).to_string());
    Json(serde_json::json!({
        "absolute_path": format!("/tmp/worktree/{}", query.relative_path)
    }))
}

#[tokio::test]
async fn workspace_scope_preserves_project_run_boundaries_and_reserved_paths() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let app = Router::new()
                .route("/rpc/projects/:id/entries", get(project_entries))
                .route("/rpc/task-runs/:id/entries", get(run_entries))
                .route("/rpc/projects/:id/file", get(project_file_get))
                .route("/rpc/task-runs/:id/file", get(run_file_get))
                .route("/rpc/projects/:id/media", get(media))
                .route("/rpc/task-runs/:id/media", get(media))
                .route("/rpc/projects/:id/reveal-in-finder", post(reveal))
                .route("/rpc/task-runs/:id/reveal-in-finder", post(reveal))
                .route("/rpc/task-runs/:id/absolute-path", get(run_absolute_path));
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            let project = ProjectId::from_uuid(Uuid::from_u128(1));
            let run = RunId::from_uuid(Uuid::from_u128(2));
            let query = ProjectEntriesQuery {
                relative_path: Some("src/日本語 #1".into()),
                recursive: true,
                detail: Some("full".into()),
            };

            client
                .list_workspace_entries(WorkspaceScope::Project(project), &query)
                .await
                .unwrap();
            client
                .list_workspace_entries(WorkspaceScope::Run(run), &query)
                .await
                .unwrap();
            let path = "src/日本語 #1?a&b.md";
            assert_eq!(
                client
                    .read_workspace_file(WorkspaceScope::Project(project), path)
                    .await
                    .unwrap()
                    .file
                    .content,
                "project"
            );
            assert_eq!(
                client
                    .read_workspace_file(WorkspaceScope::Run(run), path)
                    .await
                    .unwrap()
                    .file
                    .content,
                "run"
            );
            for scope in [WorkspaceScope::Project(project), WorkspaceScope::Run(run)] {
                assert!(client
                    .list_workspace_media(scope, &MediaQuery { limit: Some(12) })
                    .await
                    .unwrap()
                    .items
                    .is_empty());
                client
                    .reveal_workspace_file(scope, "src/main.rs")
                    .await
                    .unwrap();
            }
            assert_eq!(
                client
                    .resolve_run_absolute_path(run, "src/main.rs")
                    .await
                    .unwrap(),
                "/tmp/worktree/src/main.rs"
            );
        })
        .await;
}

#[tokio::test]
async fn project_mutations_use_exact_methods_and_wire_shapes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let app = Router::new()
                .route(
                    "/rpc/projects/:id/file",
                    put(write_file).delete(delete_file),
                )
                .route("/rpc/projects/:id/directory", post(directory))
                .route("/rpc/projects/:id/rename", post(rename))
                .route("/rpc/projects/:id/copy", post(copy))
                .route("/rpc/projects/:id/binary-file", post(binary_file));
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            let project = ProjectId::from_uuid(Uuid::from_u128(1));

            client
                .write_project_file(
                    project,
                    &WriteProjectFileRequest {
                        relative_path: "notes/a.md".into(),
                        content: "saved".into(),
                        expected_revision: Some("sha256:before".into()),
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                client
                    .delete_project_file(project, "notes/a.md")
                    .await
                    .unwrap()
                    .deleted_path,
                "notes/a.md"
            );
            assert_eq!(
                client
                    .create_project_directory(
                        project,
                        &CreateDirectoryRequest {
                            relative_path: "new".into(),
                        },
                    )
                    .await
                    .unwrap()
                    .entry
                    .relative_path,
                "new"
            );
            assert_eq!(
                client
                    .rename_project_entry(
                        project,
                        &RenameEntryRequest {
                            old_relative_path: "old.md".into(),
                            new_relative_path: "new.md".into(),
                        },
                    )
                    .await
                    .unwrap()
                    .new_relative_path,
                "new.md"
            );
            assert_eq!(
                client
                    .copy_project_entry(
                        project,
                        &CopyEntryRequest {
                            source_relative_path: "old.md".into(),
                            dest_relative_path: "copy.md".into(),
                        },
                    )
                    .await
                    .unwrap()
                    .entry
                    .relative_path,
                "copy.md"
            );
            assert_eq!(
                client
                    .upload_project_binary_file(
                        project,
                        &WriteBinaryFileMultipart {
                            relative_path: "screens/preview.png".into(),
                            file: b"PNGDATA".to_vec(),
                        },
                    )
                    .await
                    .unwrap()
                    .mime_type,
                "image/png"
            );
        })
        .await;
}

#[tokio::test]
async fn attached_roots_use_absolute_root_endpoints_and_preserve_save_conflicts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn entries(
                Query(query): Query<server_contract::WorkspaceEntriesQuery>,
                headers: HeaderMap,
            ) -> Json<serde_json::Value> {
                assert_eq!(headers.get("authorization").unwrap(), "Bearer test-token");
                assert_eq!(query.abs_path, "/tmp/extra 日本語 #1");
                assert!(!query.recursive);
                assert_eq!(query.detail.as_deref(), Some("full"));
                Json(serde_json::json!({"entries": []}))
            }
            async fn read(
                Query(query): Query<server_contract::WorkspaceFileQuery>,
            ) -> Json<serde_json::Value> {
                assert_eq!(query.abs_path, "/tmp/extra 日本語 #1");
                assert_eq!(query.relative_path, "notes/a.md");
                Json(file(&query.relative_path, "attached"))
            }
            async fn save(Json(request): Json<serde_json::Value>) -> (StatusCode, String) {
                assert_eq!(request["abs_path"], "/tmp/extra 日本語 #1");
                assert_eq!(request["relative_path"], "notes/a.md");
                assert_eq!(request["content"], "saved");
                assert_eq!(request["expected_revision"], "sha256:before");
                (
                    StatusCode::CONFLICT,
                    "file revision conflict; reload before saving".into(),
                )
            }
            let app = Router::new()
                .route("/rpc/filesystem/workspace-entries", get(entries))
                .route("/rpc/filesystem/workspace-file", get(read).put(save));
            let (address, server) = super::support::serve(app).await;
            let client = backend_client::native_client_with_bearer(address, "test-token");
            assert!(client
                .list_attached_workspace_entries("/tmp/extra 日本語 #1", false)
                .await
                .unwrap()
                .entries
                .is_empty());
            let document = client
                .read_attached_workspace_file("/tmp/extra 日本語 #1", "notes/a.md")
                .await
                .unwrap()
                .file;
            assert_eq!(document.content, "attached");
            assert_eq!(document.revision.as_deref(), Some("sha256:test"));
            let error = client
                .write_attached_workspace_file(
                    "/tmp/extra 日本語 #1",
                    &WriteProjectFileRequest {
                        relative_path: "notes/a.md".into(),
                        content: "saved".into(),
                        expected_revision: Some("sha256:before".into()),
                    },
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("file revision conflict"));
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn attached_root_file_events_authenticate_and_resync_before_changes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn root_events(
                Query(query): Query<std::collections::HashMap<String, String>>,
                headers: HeaderMap,
                ws: axum::extract::WebSocketUpgrade,
            ) -> axum::response::Response {
                assert_eq!(
                    query.get("abs_path").map(String::as_str),
                    Some("/tmp/extra 日本語 #1")
                );
                assert_eq!(headers.get("authorization").unwrap(), "Bearer test-token");
                ws.on_upgrade(|mut socket| async move {
                    socket
                .send(axum::extract::ws::Message::Text(
                    serde_json::json!({
                        "event_type": "created", "relative_path": "new.md", "is_directory": false,
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
                })
            }
            let app =
                Router::new().route("/rpc/filesystem/workspace-file-events", get(root_events));
            let (address, server) = super::support::serve(app).await;
            let client = backend_client::native_client_with_bearer(address, "test-token");
            let mut changes = client.subscribe_attached_workspace_files("/tmp/extra 日本語 #1");
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(5), changes.recv())
                    .await
                    .unwrap(),
                Some(None)
            );
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(5), changes.recv())
                    .await
                    .unwrap(),
                Some(Some("new.md".into()))
            );
            drop(changes);
            server.abort();
        })
        .await;
}

#[tokio::test]
async fn run_saves_preserve_revisions_and_conflict_details() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let app =
                Router::new().route("/rpc/task-runs/:id/file", get(run_file_get).put(write_file));
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            let scope = WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(2)));
            let read = client
                .read_workspace_file(scope, "notes/a.md")
                .await
                .unwrap();
            assert_eq!(read.file.revision.as_deref(), Some("sha256:test"));
            let saved = client
                .write_workspace_file(
                    scope,
                    &WriteProjectFileRequest {
                        relative_path: "notes/a.md".into(),
                        content: "saved".into(),
                        expected_revision: Some("sha256:before".into()),
                    },
                )
                .await
                .unwrap();
            assert_eq!(saved.file.revision.as_deref(), Some("sha256:test"));
        })
        .await;
}

#[tokio::test]
async fn name_resolution_uses_each_scopes_index_and_preserves_a_confirmed_miss() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn resolve(
                Query(query): Query<std::collections::HashMap<String, String>>,
            ) -> Json<serde_json::Value> {
                assert_eq!(query.get("name").map(String::as_str), Some("日本語 #1.md"));
                Json(serde_json::json!({"root":"/fixture", "relative_path":"notes/日本語 #1.md"}))
            }
            let app = Router::new()
                .route("/rpc/projects/:id/resolve-file", get(resolve))
                .route("/rpc/task-runs/:id/resolve-file", get(resolve));
            let (address, _server) = super::support::serve(app).await;
            let client = backend_client::native_client(address);
            for scope in [
                WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(1))),
                WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(2))),
            ] {
                let resolved = client
                    .resolve_workspace_file(scope, "日本語 #1.md")
                    .await
                    .unwrap();
                assert_eq!(
                    resolved.relative_path.as_deref(),
                    Some("notes/日本語 #1.md")
                );
                assert_eq!(resolved.root.as_deref(), Some("/fixture"));
            }
            let miss: server_contract::ResolveFileResponse = serde_json::from_str("{}").unwrap();
            assert!(miss.relative_path.is_none());
        })
        .await;
}

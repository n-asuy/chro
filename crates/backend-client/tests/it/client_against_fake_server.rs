//! Client behavior against an in-process fake of the backend's HTTP surface:
//! health polling through boot delay, then a typed projects fetch.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};

#[derive(Clone)]
struct FakeState {
    health_calls: Arc<AtomicUsize>,
    /// Health returns 503 until this many calls have been made, simulating a
    /// child that is still booting when polling starts.
    healthy_after: usize,
    ui_state: Arc<Mutex<serde_json::Map<String, serde_json::Value>>>,
}

async fn health(State(state): State<FakeState>) -> impl IntoResponse {
    let calls = state.health_calls.fetch_add(1, Ordering::SeqCst) + 1;
    if calls >= state.healthy_after {
        (StatusCode::OK, Json(serde_json::json!({"status": "ok"})))
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "booting"})),
        )
    }
}

async fn trigger_ui_event(Json(body): Json<backend_client::UiEventRequest>) -> StatusCode {
    assert_eq!(body.kind, backend_client::UiEventKind::OpenSettings);
    assert_eq!(
        body.data,
        Some(serde_json::json!({"section": "agents", "source": "cli"}))
    );
    StatusCode::NO_CONTENT
}

async fn create_task(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    // Echo the request back in the live response shape.
    Json(serde_json::json!({
        "task": {
            "id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
            "slug": "tDJjdxaR",
            "project_id": body["project_id"],
            "parent_task_id": null,
            "title": body["title"],
            "description": body.get("description").cloned().unwrap_or(serde_json::Value::Null),
            "status": "pending",
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-07-19T07:31:15.653990Z",
            "updated_at": "2026-07-19T07:31:15.653990Z",
            "sort_order": 0,
            "last_executor": null,
            "last_summary": null,
            "forked_from_title": null,
            "delegated_from_title": null
        }
    }))
}

async fn send_task_message(
    Path(task_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    assert_eq!(body["prompt"], "<context>\nref\n</context>\nship it");
    assert_eq!(body["mode"], "auto");
    assert_eq!(
        body["selected_skill_ids"],
        serde_json::json!(["skill:release"])
    );
    assert_eq!(
        body["context_refs"],
        serde_json::json!([{
            "kind": "session",
            "task_id": "bd7a332a-897c-4f4c-9f4b-b477c9bcf808",
            "target_task_id": null,
            "session_id": null,
            "target_session_id": null,
            "path": null,
            "branch": "feature/x",
            "mode": "transcript",
            "label": null,
            "metadata": null
        }])
    );
    Json(serde_json::json!({
        "execution_id": "9b2790b2-c9c7-42e7-99c7-02eb84d4ef27",
        "task_run_id": "66dd9bc4-c05a-43e1-a777-6702ddf72413",
        "task_id": task_id,
        "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
        "executor_session_id": "ff9d8daa-3067-44e8-ab51-b5ae0d8a12e6",
        "task_slug": "tDJjdxaR",
        "task_run_slug": "run-a"
    }))
}

async fn projects() -> impl IntoResponse {
    Json(serde_json::json!({
        "projects": [
            {
                "id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
                "slug": "sunny-lake",
                "name": "demo",
                "git_repo_path": "/tmp/demo",
                "setup_script": null,
                "dev_script": null,
                "cleanup_script": null,
                "copy_files": null,
                "created_at": "2026-07-19T00:00:00Z",
                "updated_at": "2026-07-19T00:00:00Z",
                "is_general": false
            },
            {
                "id": "9b2c1a4e-8b1f-4a37-9d95-0d3a4be3c222",
                "slug": null,
                "name": "General",
                "git_repo_path": "/tmp/chats",
                "setup_script": null,
                "dev_script": null,
                "cleanup_script": null,
                "copy_files": null,
                "created_at": "2026-07-19T00:00:00Z",
                "updated_at": "2026-07-19T00:00:00Z",
                "is_general": true
            }
        ]
    }))
}

async fn project(Path(project_id): Path<String>) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    Json(serde_json::json!({
        "project": {
            "id": project_id,
            "slug": "sunny-lake",
            "name": "demo",
            "git_repo_path": "/tmp/demo",
            "setup_script": null,
            "dev_script": null,
            "cleanup_script": null,
            "copy_files": null,
            "created_at": "2026-07-19T00:00:00Z",
            "updated_at": "2026-07-19T00:00:00Z"
        },
        "is_general": false
    }))
}

async fn workspace_media(
    Path(scope_id): Path<String>,
    Query(query): Query<backend_client::MediaQuery>,
) -> impl IntoResponse {
    assert_eq!(query.limit, Some(2000));
    let run = scope_id == "66dd9bc4-c05a-43e1-a777-6702ddf72413";
    Json(serde_json::json!({
        "items": [{
            "relativePath": if run { "artifacts/demo.mp4" } else { "assets/hero.png" },
            "kind": if run { "video" } else { "image" },
            "size": 4096,
            "modifiedAt": "2026-08-02T00:00:00Z"
        }],
        "truncated": run
    }))
}

fn cbase_document_json() -> serde_json::Value {
    serde_json::json!({
        "definition": {
            "version": 1,
            "name": "Tasks",
            "dataset": {"include": ["tasks/**/*.md"]},
            "properties": {
                "p_title": {"key": "title", "label": "Title", "type": "text"},
                "p_done": {"key": "done", "type": "checkbox"}
            },
            "views": [{
                "id": "open",
                "name": "Open",
                "type": "table",
                "default": true,
                "table": {"columns": ["p_title", "p_done"]}
            }]
        },
        "properties": {
            "p_title": {"key": "title", "label": "Title", "type": "text"},
            "p_done": {"key": "done", "type": "checkbox"}
        },
        "views": [{
            "view": {
                "id": "open",
                "name": "Open",
                "type": "table",
                "default": true,
                "table": {"columns": ["p_title", "p_done"]}
            },
            "rows": [{
                "filePath": "tasks/today.md",
                "displayName": "today",
                "modifiedAt": "2026-08-03T00:00:00Z",
                "values": {"title": "Today", "done": false}
            }],
            "totalCount": 2,
            "pageOffset": 250,
            "hasMore": true
        }],
        "isQueryLanguage": false,
        "parseError": null
    })
}

async fn cbase_query(
    Path(project_id): Path<String>,
    Json(body): Json<backend_client::CbaseQueryRequest>,
) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    assert_eq!(body.content, "version: 1");
    assert_eq!(body.base_path.as_deref(), Some("tasks.cbase"));
    assert_eq!(body.view_id.as_deref(), Some("open"));
    assert_eq!(body.offset, Some(250));
    assert_eq!(body.limit, Some(250));
    Json(cbase_document_json())
}

async fn cbase_persist(
    Path(project_id): Path<String>,
    Json(body): Json<backend_client::PersistInput>,
) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    assert_eq!(body.base_path, "tasks.cbase");
    assert_eq!(body.expected_revision.as_deref(), Some("read-cbase"));
    assert_eq!(body.definition.name, "Tasks");
    assert_eq!(body.view_id.as_deref(), Some("open"));
    Json(serde_json::json!({
        "content": "version: 1\nname: Tasks\n",
        "document": cbase_document_json()
    }))
}

async fn cbase_set_property(
    Path(project_id): Path<String>,
    Json(body): Json<backend_client::SetPropertyRequest>,
) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    assert_eq!(body.file_path, "tasks/today.md");
    assert_eq!(body.expected_revision.as_deref(), Some("read-row"));
    assert_eq!(body.key, "done");
    assert_eq!(body.value, serde_json::Value::Bool(true));
    StatusCode::NO_CONTENT
}

async fn executor_profile() -> impl IntoResponse {
    Json(serde_json::json!({
        "profile": {
            "executor": "CODEX",
            "variant": "DEFAULT",
            "model": "gpt-5.6-terra",
            "reasoning_effort": "high"
        },
        "profiles": {
            "executors": {
                "CLAUDE_CODE": {"DEFAULT": {"CLAUDE_CODE": {}}},
                "CODEX": {"DEFAULT": {"CODEX": {}}},
                "PI": {"DEFAULT": {"PI": {}}},
                "GEMINI": {"DEFAULT": {"GEMINI": {}}},
                "GROK": {"DEFAULT": {"GROK": {}}}
            }
        }
    }))
}

async fn update_executor_profile(
    Json(body): Json<backend_client::UpdateExecutorProfileRequest>,
) -> impl IntoResponse {
    assert_eq!(
        body.executor,
        Some(backend_client::BaseCodingAgent::ClaudeCode)
    );
    assert_eq!(body.variant, Some(None));
    Json(serde_json::json!({
        "profile": {"executor": "CLAUDE_CODE", "variant": null},
        "profiles": {
            "executors": {
                "CLAUDE_CODE": {"DEFAULT": {"CLAUDE_CODE": {}}},
                "CODEX": {"DEFAULT": {"CODEX": {}}},
                "PI": {"DEFAULT": {"PI": {}}},
                "GEMINI": {"DEFAULT": {"GEMINI": {}}},
                "GROK": {"DEFAULT": {"GROK": {}}}
            }
        }
    }))
}

async fn agent_models(
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let refreshed = query.get("refresh").is_some_and(|value| value == "true");
    Json(serde_json::json!([{
        "value": if refreshed {"new-model"} else {"cached-model"},
        "label": "Agent supplied name", "executor": "CODEX",
        "effort_levels": ["low", "future-effort"], "default_effort": "future-effort",
        "future_metadata": {"ignored": true}
    }]))
}

async fn pi_models() -> impl IntoResponse {
    Json(serde_json::json!([
        {
            "value": "anthropic/claude-sonnet-4",
            "label": "Claude Sonnet 4",
            "provider": "anthropic"
        }
    ]))
}

async fn pi_credentials() -> impl IntoResponse {
    Json(serde_json::json!([
        {"provider": "openai", "kind": "api_key"},
        {"provider": "google", "kind": "oauth"}
    ]))
}

async fn set_pi_api_key(
    Json(body): Json<server_contract::SetPiApiKeyRequest>,
) -> impl IntoResponse {
    assert_eq!(body.provider, "openrouter");
    assert_eq!(body.key, "write-only-secret");
    Json(serde_json::json!({"ok": true, "message": "saved"}))
}

async fn delete_pi_credential(
    Query(query): Query<server_contract::PiProviderQuery>,
) -> impl IntoResponse {
    assert_eq!(query.provider, "openai");
    Json(serde_json::json!({"ok": true}))
}

async fn mcp_config(Query(query): Query<server_contract::McpConfigQuery>) -> impl IntoResponse {
    assert_eq!(
        query.executor,
        Some(server_contract::BaseCodingAgent::Codex)
    );
    Json(serde_json::json!({
        "config_path": "/tmp/codex.toml",
        "exists": true,
        "mcp_config": {
            "servers": {"docs": {"command": "docs-mcp"}},
            "servers_path": ["mcp_servers"],
            "template": {"model": "gpt-5", "mcp_servers": {}},
            "is_toml_config": true
        },
        "servers_count": 1,
        "parse_error": null,
        "raw_content": null
    }))
}

async fn save_mcp_config(
    Query(query): Query<server_contract::McpConfigQuery>,
    Json(body): Json<server_contract::SaveMcpConfigRequest>,
) -> impl IntoResponse {
    assert_eq!(
        query.executor,
        Some(server_contract::BaseCodingAgent::Codex)
    );
    assert_eq!(body.executor, Some(server_contract::BaseCodingAgent::Codex));
    assert_eq!(
        body.servers,
        serde_json::json!({"docs": {"command": "docs-mcp", "args": ["--stdio"]}})
    );
    Json(serde_json::json!({
        "config_path": "/tmp/codex.toml",
        "mcp_config": {
            "servers": body.servers,
            "servers_path": ["mcp_servers"],
            "template": {"model": "gpt-5", "mcp_servers": {}},
            "is_toml_config": true
        },
        "servers_count": 1
    }))
}

async fn mcp_status(
    Query(query): Query<server_contract::CheckMcpStatusQuery>,
) -> impl IntoResponse {
    assert_eq!(
        query.executor,
        Some(server_contract::BaseCodingAgent::ClaudeCode)
    );
    Json(serde_json::json!({
        "ok": true,
        "servers": [{
            "name": "docs",
            "command": "docs-mcp --stdio",
            "connected": true
        }],
        "error": null,
        "message": null
    }))
}

async fn cli_status() -> impl IntoResponse {
    Json(serde_json::json!({
        "agents": [
            {
                "name": "claude",
                "found": true,
                "path": "/opt/homebrew/bin/claude",
                "source": "claude",
                "version": "2.1.3 (Claude Code)",
                "install_hint": "Install Claude Code"
            },
            {
                "name": "codex",
                "found": false,
                "path": null,
                "source": null,
                "version": null,
                "install_hint": "Install Codex"
            }
        ],
        "server_version": "0.1.47",
        "latest_release": "v0.1.48",
        "update_available": true
    }))
}

async fn executor_install_status() -> impl IntoResponse {
    Json(serde_json::json!({
        "claude_code": {
            "installed": true,
            "command": "claude",
            "resolved_path": "/opt/homebrew/bin/claude",
            "detected_version": "2.1.3"
        },
        "codex": {
            "installed": false,
            "command": "codex",
            "resolved_path": null,
            "detected_version": null
        },
        "pi": {
            "installed": true,
            "command": "pi",
            "resolved_path": "/usr/local/bin/pi",
            "detected_version": "0.42.0"
        },
        "gemini": {
            "installed": true,
            "command": "gemini",
            "resolved_path": "/opt/homebrew/bin/gemini",
            "detected_version": "0.50.0"
        },
        "grok": {
            "installed": false,
            "command": "grok",
            "resolved_path": null,
            "detected_version": null
        },
        "git": {
            "installed": true,
            "command": "git",
            "resolved_path": "/usr/bin/git",
            "detected_version": "2.50.1"
        }
    }))
}

async fn editor_config() -> impl IntoResponse {
    Json(serde_json::json!({
        "editor": {
            "font_size": 15,
            "font_family": null,
            "line_height": 1.6,
            "show_line_numbers": false,
            "line_wrapping": true,
            "tab_size": 4,
            "indent_with_spaces": true,
            "vim_mode": false
        }
    }))
}

async fn appearance_config() -> impl IntoResponse {
    Json(serde_json::json!({
        "appearance": {"theme": "system", "accent": "#7c3aed"}
    }))
}

async fn update_appearance_config(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    assert_eq!(body, serde_json::json!({"theme": "dark"}));
    Json(serde_json::json!({
        "appearance": {"theme": "dark", "accent": "#7c3aed"}
    }))
}

async fn update_editor_config(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    assert_eq!(
        body,
        serde_json::json!({"font_size": 18, "line_height": 1.8})
    );
    Json(serde_json::json!({
        "editor": {
            "font_size": 18,
            "font_family": null,
            "line_height": 1.8,
            "show_line_numbers": false,
            "line_wrapping": true,
            "tab_size": 4,
            "indent_with_spaces": true,
            "vim_mode": false
        }
    }))
}

async fn notification_config() -> impl IntoResponse {
    Json(serde_json::json!({
        "notifications": {
            "enabled": true,
            "on_task_complete": true,
            "on_input_needed": true
        }
    }))
}

async fn preferences() -> impl IntoResponse {
    Json(serde_json::json!({
        "preferences": {
            "language": "en",
            "show_hidden_entries": false,
            "analytics_enabled": true,
            "telemetry_id": "telemetry-test"
        }
    }))
}

async fn update_preferences(
    Json(body): Json<backend_client::UpdatePreferencesRequest>,
) -> impl IntoResponse {
    assert_eq!(body.language, backend_client::LanguagePreference::Ja);
    assert_eq!(body.show_hidden_entries, Some(true));
    Json(serde_json::json!({
        "preferences": {
            "language": body.language,
            "show_hidden_entries": body.show_hidden_entries.unwrap_or(false),
            "telemetry_id": "telemetry-test"
        }
    }))
}

async fn merge_settings() -> impl IntoResponse {
    Json(serde_json::json!({
        "merge_commit_template": "{{title}} (chro {{task_short_id}}){{description_block}}"
    }))
}

async fn update_merge_settings(
    Json(body): Json<server_contract::UpdateMergeSettingsRequest>,
) -> impl IntoResponse {
    assert_eq!(
        body.merge_commit_template.as_deref(),
        Some("feat: {{title}} [{{task_short_id}}]")
    );
    Json(serde_json::json!({
        "merge_commit_template": body.merge_commit_template.unwrap()
    }))
}

async fn worktree_info() -> impl IntoResponse {
    Json(serde_json::json!({
        "base_dir": "/tmp/chro-worktrees",
        "entries": [
            {"path": "/tmp/chro-worktrees/a", "name": "a", "modified_at": "2026-08-01T00:00:00Z"},
            {"path": "/tmp/chro-worktrees/b", "name": "b", "modified_at": null}
        ]
    }))
}

async fn worktree_sizes() -> impl IntoResponse {
    Json(serde_json::json!({
        "sizes": {"/tmp/chro-worktrees/a": 1024, "/tmp/chro-worktrees/b": 2048},
        "total_size_bytes": 3072
    }))
}

async fn cleanup_worktrees(
    Json(body): Json<server_contract::CleanupWorktreesRequest>,
) -> impl IntoResponse {
    assert_eq!(body.paths, Some(vec!["/tmp/chro-worktrees/a".to_string()]));
    Json(serde_json::json!({
        "deleted_count": 1,
        "deleted_paths": ["/tmp/chro-worktrees/a"],
        "freed_bytes": 1024
    }))
}

async fn flag_registry() -> impl IntoResponse {
    Json(serde_json::json!({
        "flags": [{
            "key": "session_references_popover",
            "enabled": true
        }]
    }))
}

async fn update_notification_config(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    assert_eq!(body, serde_json::json!({"on_input_needed": false}));
    Json(serde_json::json!({
        "notifications": {
            "enabled": true,
            "on_task_complete": true,
            "on_input_needed": false
        }
    }))
}

async fn ensure_project(Json(body): Json<serde_json::Value>) -> impl IntoResponse {
    assert!(body.get("name").is_none());
    Json(serde_json::json!({
        "project": {
            "id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "slug": "sunny-lake",
            "name": "demo",
            "git_repo_path": body["git_repo_path"],
            "setup_script": null,
            "dev_script": null,
            "cleanup_script": null,
            "copy_files": null,
            "created_at": "2026-07-19T00:00:00Z",
            "updated_at": "2026-07-19T00:00:00Z"
        },
        "is_general": false
    }))
}

async fn project_entries(
    Path(project_id): Path<String>,
    Query(query): Query<backend_client::ProjectEntriesQuery>,
) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    assert_eq!(query.relative_path, None);
    assert!(!query.recursive);
    assert_eq!(query.detail.as_deref(), Some("basic"));
    Json(serde_json::json!({
        "entries": [{
            "type": "file",
            "name": "README.md",
            "displayName": "README.md",
            "relativePath": "README.md",
            "extension": "md",
            "hasChildren": false,
            "size": 42,
            "modifiedAt": "2026-07-19T00:00:00Z",
            "createdAt": null
        }]
    }))
}

async fn project_search(
    Path(project_id): Path<String>,
    Query(query): Query<backend_client::ProjectSearchQuery>,
) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    assert_eq!(query.q, "read");
    assert_eq!(query.limit, Some(50));
    Json(serde_json::json!({
        "results": [{
            "path": "README.md",
            "is_file": true,
            "match_type": "FileName",
            "line_matches": [],
            "modified_at": null
        }],
        "total_files": 1,
        "total_line_matches": 0,
        "truncated": false
    }))
}

async fn project_git_branches(Path(project_id): Path<String>) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    Json(serde_json::json!({
        "branches": [
            {
                "name": "main",
                "is_current": true,
                "is_remote": false,
                "last_commit_timestamp": 1_785_585_600
            },
            {
                "name": "feature/local",
                "is_current": false,
                "is_remote": false,
                "last_commit_timestamp": null
            },
            {
                "name": "origin/main",
                "is_current": false,
                "is_remote": true,
                "last_commit_timestamp": 1_785_585_600
            }
        ],
        "isRepository": true
    }))
}

async fn init_project_git(Path(project_id): Path<String>) -> impl IntoResponse {
    assert_eq!(project_id, "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111");
    Json(serde_json::json!({"branch": "main"}))
}

async fn skills(Query(query): Query<server_contract::ListSkillsQuery>) -> impl IntoResponse {
    assert_eq!(query.workspace_path.as_deref(), Some("/tmp/demo"));
    Json(serde_json::json!({
        "skills": [{
            "id": "workspace:.agents/skills:release",
            "name": "release",
            "description": "Ship a release",
            "source": "workspace_agents",
            "source_label": "Workspace Agent Skills",
            "source_path": ".agents/skills/release/SKILL.md",
            "base_dir": ".agents/skills",
            "abs_dir": "/tmp/demo/.agents/skills/release"
        }]
    }))
}

fn image_envelope() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "image": {
            "id": "c4bd1df4-85c5-4d2d-95bb-1790dd3da900",
            "file_path": ".chro/images/c4bd1df4-85c5-4d2d-95bb-1790dd3da900.png",
            "original_name": "preview.png",
            "mime_type": "image/png",
            "size_bytes": 4,
            "hash": "abcd",
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-01T00:00:00Z"
        }
    }))
}

fn assert_image_multipart(headers: &HeaderMap, body: &Bytes) {
    assert!(headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")));
    let body = String::from_utf8_lossy(body);
    assert!(body.contains("name=\"image\""));
    assert!(body.contains("filename=\"preview.png\""));
    assert!(body.contains("Content-Type: image/png"));
    assert!(body.contains("demo"));
}

async fn upload_image(headers: HeaderMap, body: Bytes) -> impl IntoResponse {
    assert_image_multipart(&headers, &body);
    image_envelope()
}

async fn upload_scoped_image(
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    assert!(matches!(
        id.as_str(),
        "6b7248a4-d95a-43e6-8206-e3a14daac4d8" | "66dd9bc4-c05a-43e1-a777-6702ddf72413"
    ));
    assert_image_multipart(&headers, &body);
    image_envelope()
}

async fn delete_image(Path(id): Path<String>) -> StatusCode {
    assert_eq!(id, "c4bd1df4-85c5-4d2d-95bb-1790dd3da900");
    StatusCode::NO_CONTENT
}

async fn image_file(Path(id): Path<String>) -> impl IntoResponse {
    assert_eq!(id, "c4bd1df4-85c5-4d2d-95bb-1790dd3da900");
    (
        [
            (axum::http::header::CONTENT_TYPE, "image/png"),
            (axum::http::header::CONTENT_LENGTH, "4"),
        ],
        Bytes::from_static(b"\x89PNG"),
    )
}

async fn image_metadata(Query(query): Query<server_contract::MetadataQuery>) -> impl IntoResponse {
    assert_eq!(query.path, ".chro-context/preview.png");
    Json(serde_json::json!({
        "exists": true,
        "id": "acbc40cc-2d63-44cf-b7c1-e8fba788d887",
        "path": query.path,
        "proxy_url": "/rpc/images/acbc40cc-2d63-44cf-b7c1-e8fba788d887/file",
        "file_name": "preview.png",
        "size_bytes": 4,
        "format": "png"
    }))
}

async fn task_last_message(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    Json(serde_json::json!({
        "user": "What changed?",
        "assistant": "The command palette now previews this exchange."
    }))
}

async fn task_context_refs(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    Json(serde_json::json!({
        "refs": [{
            "id": "0ce79b14-e126-4e12-9592-c309d856079e",
            "task_id": task_id,
            "task_session_id": null,
            "task_run_id": "66dd9bc4-c05a-43e1-a777-6702ddf72413",
            "kind": "fork",
            "target_task_id": "0a60dd12-4620-4a50-849c-a5d29be47d43",
            "target_session_id": null,
            "path": null,
            "branch": null,
            "mode": "native",
            "label": "Source task",
            "metadata_json": "{\"run_id\":\"59a9b081-3833-44ec-93dd-0115ca34b479\"}",
            "sort_order": 0,
            "created_at": "2026-08-01T12:00:00Z",
            "updated_at": "2026-08-01T12:00:01Z"
        }]
    }))
}

async fn task_referenced_by(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    Json(serde_json::json!({
        "refs": [{
            "id": "9dc5664f-9373-4f92-9613-83492de9a881",
            "task_id": "0a60dd12-4620-4a50-849c-a5d29be47d43",
            "task_session_id": null,
            "task_run_id": null,
            "kind": "task",
            "target_task_id": task_id,
            "target_session_id": null,
            "path": null,
            "branch": "main",
            "mode": "native",
            "label": "Consumer task",
            "metadata_json": null,
            "sort_order": 0,
            "created_at": "2026-08-01T12:00:00Z",
            "updated_at": "2026-08-01T12:00:01Z"
        }]
    }))
}

async fn task_pending_question(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    Json(serde_json::json!({"approval": null}))
}

async fn fork_task_latest(
    Path(source_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    assert!(matches!(
        source_id.as_str(),
        "6b7248a4-d95a-43e6-8206-e3a14daac4d8" | "66dd9bc4-c05a-43e1-a777-6702ddf72413"
    ));
    let workspace = body.get("workspace");
    assert!(
        workspace.is_none()
            || workspace == Some(&serde_json::json!("same"))
            || workspace == Some(&serde_json::json!("new_worktree"))
    );
    Json(serde_json::json!({
        "task": {
            "id": "7c8359b5-ea6b-44f7-9d2a-c18f1311b72c",
            "slug": "forked-task",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
            "title": "Forked task",
            "description": null,
            "status": "pending",
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-01T00:00:00Z",
            "sort_order": 0,
            "last_executor": null,
            "last_summary": null,
            "forked_from_title": "Source task",
            "delegated_from_title": null
        },
        "mode": if workspace.is_some() { "native" } else { "digest" }
    }))
}

async fn delegate_task(
    Path(source_id): Path<String>,
    Json(body): Json<server_contract::DelegateRequest>,
) -> impl IntoResponse {
    assert_eq!(source_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    assert_eq!(body.prompt, "Investigate the flaky test");
    Json(serde_json::json!({
        "task": {
            "id": "8d946ac6-fb7c-4508-ae3b-d2902422c83d",
            "slug": "delegated-task",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": source_id,
            "title": "Investigate the flaky test",
            "description": null,
            "status": "in_progress",
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-08-01T00:00:00Z",
            "updated_at": "2026-08-01T00:00:00Z",
            "sort_order": 0,
            "last_executor": "CODEX",
            "last_summary": null,
            "forked_from_title": null,
            "delegated_from_title": "Source task"
        }
    }))
}

async fn find_task_run_by_session(Path(session_id): Path<String>) -> impl IntoResponse {
    assert_eq!(session_id, "claude-session-42");
    Json(serde_json::json!("66dd9bc4-c05a-43e1-a777-6702ddf72413"))
}

async fn mark_worktree_deleted(Path(run_id): Path<String>) -> impl IntoResponse {
    assert_eq!(run_id, "66dd9bc4-c05a-43e1-a777-6702ddf72413");
    StatusCode::NO_CONTENT
}

async fn update_task_status(
    Path(task_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    assert_eq!(body, serde_json::json!({"status":"cancelled"}));
    Json(serde_json::json!({
        "task": {
            "id": task_id,
            "slug": "tDJjdxaR",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": null,
            "title": "archived task",
            "description": null,
            "status": body["status"],
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-07-19T07:31:15.653990Z",
            "updated_at": "2026-07-19T07:31:15.653990Z",
            "sort_order": 0,
            "last_executor": null,
            "last_summary": null,
            "forked_from_title": null,
            "delegated_from_title": null
        }
    }))
}

async fn update_task_title(
    Path(task_id): Path<String>,
    Json(body): Json<server_contract::UpdateTaskTitleRequest>,
) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    assert_eq!(body.title, "A clearer title");
    Json(serde_json::json!({
        "task": {
            "id": task_id,
            "slug": "tDJjdxaR",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": null,
            "title": body.title,
            "description": null,
            "status": "pending",
            "due_at": null,
            "branch": null,
            "worktree_path": null,
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-07-19T07:31:15.653990Z",
            "updated_at": "2026-07-19T07:31:15.653990Z",
            "sort_order": 0,
            "last_executor": null,
            "last_summary": null,
            "forked_from_title": null,
            "delegated_from_title": null
        }
    }))
}

async fn cancel_task(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    StatusCode::NO_CONTENT
}

async fn cancel_task_run(Path(run_id): Path<String>) -> impl IntoResponse {
    assert_eq!(run_id, "66dd9bc4-c05a-43e1-a777-6702ddf72413");
    StatusCode::NO_CONTENT
}

async fn task_run_with_task(Path(run_id): Path<String>) -> impl IntoResponse {
    assert_eq!(run_id, "66dd9bc4-c05a-43e1-a777-6702ddf72413");
    Json(serde_json::json!({
        "task_run": {
            "id": run_id,
            "slug": "run-a",
            "task_id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
            "execution_mode": "local",
            "status": "completed",
            "run_reason": null,
            "executor_action": null,
            "executor_action_type": null,
            "exit_code": 0,
            "dropped": false,
            "before_head_commit": null,
            "after_head_commit": "abcdef",
            "branch_name": "chro/deep-link",
            "target_branch": "main",
            "container_ref": null,
            "workspace_path": "/tmp/demo",
            "executor_label": "Codex",
            "resume_session_id": null,
            "worktree_deleted": false,
            "executor_job_id": null,
            "s3_prefix": null,
            "logs_uri": null,
            "summary_uri": null,
            "diffs_prefix": null,
            "logs_retrieval_failed": false,
            "started_at": "2026-08-02T00:00:00Z",
            "completed_at": "2026-08-02T00:01:00Z",
            "created_at": "2026-08-02T00:00:00Z",
            "updated_at": "2026-08-02T00:01:00Z"
        },
        "task": {
            "id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
            "slug": "tDJjdxaR",
            "project_id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "parent_task_id": null,
            "title": "Deep-link target",
            "description": null,
            "status": "completed",
            "due_at": null,
            "branch": "chro/deep-link",
            "worktree_path": "/tmp/demo",
            "worktree_deleted": false,
            "active_session_id": null,
            "awaiting_input": false,
            "created_at": "2026-08-02T00:00:00Z",
            "updated_at": "2026-08-02T00:01:00Z",
            "sort_order": 0,
            "last_executor": "codex",
            "last_summary": "Done",
            "forked_from_title": null,
            "delegated_from_title": null
        },
        "project": {
            "id": "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111",
            "slug": "sunny-lake",
            "name": "demo",
            "git_repo_path": "/tmp/demo",
            "setup_script": null,
            "dev_script": null,
            "cleanup_script": null,
            "copy_files": null,
            "created_at": "2026-07-19T00:00:00Z",
            "updated_at": "2026-08-02T00:01:00Z",
            "is_general": false
        }
    }))
}

async fn delete_task(Path(task_id): Path<String>) -> impl IntoResponse {
    assert_eq!(task_id, "6b7248a4-d95a-43e6-8206-e3a14daac4d8");
    StatusCode::NO_CONTENT
}

async fn reorder_tasks(
    Json(body): Json<server_contract::ReorderTasksRequest>,
) -> impl IntoResponse {
    assert_eq!(body.tasks.len(), 2);
    assert_eq!(
        body.tasks[0].id.to_string(),
        "6b7248a4-d95a-43e6-8206-e3a14daac4d8"
    );
    assert_eq!(body.tasks[0].sort_order, 10);
    assert_eq!(
        body.tasks[1].id.to_string(),
        "7c8359b5-ea6b-44f7-9d2a-c18f1311b72c"
    );
    assert_eq!(body.tasks[1].sort_order, 20);
    StatusCode::NO_CONTENT
}

fn approval_request_json() -> serde_json::Value {
    serde_json::json!({
        "id": "approval-ask-1",
        "task_run_id": "66dd9bc4-c05a-43e1-a777-6702ddf72413",
        "tool_name": "AskUserQuestion",
        "tool_input": {"questions": [{"question": "Ship it?"}]},
        "created_at": "2026-08-02T00:00:00Z",
        "timeout_at": "2026-08-02T00:05:00Z"
    })
}

async fn approvals_list() -> impl IntoResponse {
    Json(serde_json::json!({
        "pending": [{
            "approval_id": "approval-ask-1",
            "task_run_id": "66dd9bc4-c05a-43e1-a777-6702ddf72413",
            "tool_name": "AskUserQuestion",
            "requested_at": "2026-08-02T00:00:00Z",
            "timeout_at": "2026-08-02T00:05:00Z",
            "task_id": "6b7248a4-d95a-43e6-8206-e3a14daac4d8",
            "task_slug": "tDJjdxaR"
        }]
    }))
}

async fn create_approval(
    Json(body): Json<server_contract::CreateApprovalRequest>,
) -> impl IntoResponse {
    assert_eq!(
        body.task_run_id.to_string(),
        "66dd9bc4-c05a-43e1-a777-6702ddf72413"
    );
    assert_eq!(body.tool_name, "AskUserQuestion");
    assert_eq!(body.tool_input["questions"][0]["question"], "Ship it?");
    Json(approval_request_json())
}

async fn approval_detail(Path(approval_id): Path<String>) -> impl IntoResponse {
    assert_eq!(approval_id, "approval-ask-1");
    Json(serde_json::json!({
        "request": approval_request_json(),
        "status": {"status": "pending"}
    }))
}

async fn respond_approval(
    Path(approval_id): Path<String>,
    Json(raw_body): Json<serde_json::Value>,
) -> impl IntoResponse {
    assert_eq!(approval_id, "approval-ask-1");
    assert!(
        raw_body.get("responded_by").is_none(),
        "the desktop wire format omits the default user actor"
    );
    let body: server_contract::ApprovalResponse =
        serde_json::from_value(raw_body).expect("valid approval response");
    assert_eq!(body.status, server_contract::ApprovalStatus::Approved);
    assert_eq!(
        body.answers
            .as_ref()
            .and_then(|answers| answers.get("Which editor?"))
            .map(String::as_str),
        Some("Zed")
    );
    assert_eq!(body.responded_by, server_contract::ApprovalActor::User);
    Json(serde_json::json!({"status": {"status": "approved"}}))
}

async fn get_ui_state(State(state): State<FakeState>) -> impl IntoResponse {
    Json(serde_json::json!({
        "database": "fake-database-identity",
        "ui_state": state.ui_state.lock().unwrap().clone()
    }))
}

async fn update_ui_state(
    State(state): State<FakeState>,
    Json(patch): Json<serde_json::Map<String, serde_json::Value>>,
) -> impl IntoResponse {
    let mut ui_state = state.ui_state.lock().unwrap();
    for (key, value) in patch {
        if value.is_null() {
            ui_state.remove(&key);
        } else {
            ui_state.insert(key, value);
        }
    }
    Json(serde_json::json!({"database": "fake-database-identity", "ui_state": ui_state.clone()}))
}

async fn serve_fake(healthy_after: usize) -> String {
    let state = FakeState {
        health_calls: Arc::new(AtomicUsize::new(0)),
        healthy_after,
        ui_state: Arc::new(Mutex::new(serde_json::Map::new())),
    };
    let router = Router::new()
        .route("/health", get(health))
        .route("/rpc/projects", get(projects))
        .route("/rpc/projects/:id", get(project))
        .route("/rpc/projects/:project_id/cbase/query", post(cbase_query))
        .route(
            "/rpc/projects/:project_id/cbase/persist",
            post(cbase_persist),
        )
        .route(
            "/rpc/projects/:project_id/cbase/set-property",
            post(cbase_set_property),
        )
        .route(
            "/rpc/executor/profile",
            get(executor_profile).put(update_executor_profile),
        )
        .route("/rpc/executor/models", get(agent_models))
        .route("/rpc/executor/pi/models", get(pi_models))
        .route("/rpc/executor/pi/credentials", get(pi_credentials))
        .route(
            "/rpc/executor/pi/api-key",
            axum::routing::put(set_pi_api_key).delete(delete_pi_credential),
        )
        .route("/rpc/executor/mcp-status", get(mcp_status))
        .route("/rpc/executor/install-status", get(executor_install_status))
        .route("/rpc/mcp-config", get(mcp_config).put(save_mcp_config))
        .route("/rpc/cli-status", get(cli_status))
        .route(
            "/rpc/preferences/editor",
            get(editor_config).put(update_editor_config),
        )
        .route(
            "/rpc/preferences/appearance",
            get(appearance_config).put(update_appearance_config),
        )
        .route("/rpc/preferences", get(preferences).put(update_preferences))
        .route(
            "/rpc/preferences/notifications",
            get(notification_config).put(update_notification_config),
        )
        .route(
            "/rpc/preferences/merge",
            get(merge_settings).put(update_merge_settings),
        )
        .route("/rpc/developer/worktree-info", get(worktree_info))
        .route("/rpc/developer/worktree-sizes", get(worktree_sizes))
        .route(
            "/rpc/developer/worktree-cleanup",
            axum::routing::post(cleanup_worktrees),
        )
        .route("/rpc/flags/registry", get(flag_registry))
        .route("/rpc/skills", get(skills))
        .route("/rpc/images/upload", axum::routing::post(upload_image))
        .route("/rpc/images/metadata", get(image_metadata))
        .route("/rpc/images/:id", axum::routing::delete(delete_image))
        .route("/rpc/images/:id/file", get(image_file))
        .route(
            "/rpc/tasks/:id/images/upload",
            axum::routing::post(upload_scoped_image),
        )
        .route(
            "/rpc/task-runs/:id/images/upload",
            axum::routing::post(upload_scoped_image),
        )
        .route("/rpc/projects/ensure", axum::routing::post(ensure_project))
        .route("/rpc/projects/:id/entries", get(project_entries))
        .route("/rpc/projects/:id/media", get(workspace_media))
        .route("/rpc/projects/:id/search", get(project_search))
        .route("/rpc/projects/:id/git/branches", get(project_git_branches))
        .route(
            "/rpc/projects/:id/git/init",
            axum::routing::post(init_project_git),
        )
        .route("/rpc/tasks", axum::routing::post(create_task))
        .route("/rpc/tasks/reorder", axum::routing::post(reorder_tasks))
        .route("/rpc/tasks/:id", axum::routing::delete(delete_task))
        .route(
            "/rpc/tasks/:id/messages",
            axum::routing::post(send_task_message),
        )
        .route("/rpc/tasks/:id/last-message", get(task_last_message))
        .route("/rpc/tasks/:id/context-refs", get(task_context_refs))
        .route("/rpc/tasks/:id/referenced-by", get(task_referenced_by))
        .route(
            "/rpc/tasks/:id/pending-question",
            get(task_pending_question),
        )
        .route("/rpc/tasks/:id/fork", axum::routing::post(fork_task_latest))
        .route(
            "/rpc/tasks/:id/delegate",
            axum::routing::post(delegate_task),
        )
        .route(
            "/rpc/task-runs/:id/fork",
            axum::routing::post(fork_task_latest),
        )
        .route(
            "/rpc/task-runs/by-session/:session_id",
            get(find_task_run_by_session),
        )
        .route(
            "/rpc/task-runs/:id/worktree-deleted",
            axum::routing::patch(mark_worktree_deleted),
        )
        .route("/rpc/task-runs/:id/media", get(workspace_media))
        .route("/rpc/task-runs/:id/with-task", get(task_run_with_task))
        .route(
            "/rpc/tasks/:id/status",
            axum::routing::patch(update_task_status),
        )
        .route(
            "/rpc/tasks/:id/title",
            axum::routing::patch(update_task_title),
        )
        .route("/rpc/tasks/:id/cancel", axum::routing::post(cancel_task))
        .route(
            "/rpc/task-runs/:id/cancel",
            axum::routing::post(cancel_task_run),
        )
        .route(
            "/rpc/approvals/:id/respond",
            axum::routing::post(respond_approval),
        )
        .route("/rpc/approvals", get(approvals_list).post(create_approval))
        .route("/rpc/approvals/:id", get(approval_detail))
        .route("/rpc/ui-state", get(get_ui_state).put(update_ui_state))
        .route("/rpc/events/ui", axum::routing::post(trigger_ui_event))
        .with_state(state);
    let (addr, _server) = super::support::serve(router).await;
    addr
}

#[tokio::test]
async fn waits_through_boot_then_lists_projects() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(3).await;
            let client = backend_client::native_client(&base_url);

            client
                .wait_until_healthy(Duration::from_secs(5))
                .await
                .expect("becomes healthy after boot delay");

            let projects = client.list_projects().await.unwrap();
            assert_eq!(projects.len(), 2);
            assert_eq!(projects[0].name, "demo");
            assert!(projects[1].is_general);
        })
        .await;
}

#[tokio::test]
async fn ui_event_command_preserves_kind_data_and_no_content_ack() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            client
                .trigger_ui_event(&backend_client::UiEventRequest {
                    kind: backend_client::UiEventKind::OpenSettings,
                    data: Some(serde_json::json!({
                        "section": "agents",
                        "source": "cli"
                    })),
                })
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn project_task_and_approval_management_use_typed_contract_routes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let project_id = "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap();
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            let second_task_id = "7c8359b5-ea6b-44f7-9d2a-c18f1311b72c".parse().unwrap();
            let run_id = "66dd9bc4-c05a-43e1-a777-6702ddf72413".parse().unwrap();

            let linked = client.get_task_run_with_task(run_id).await.unwrap();
            assert_eq!(linked.task_run.id, run_id);
            assert_eq!(linked.task.title, "Deep-link target");
            assert_eq!(linked.project.name, "demo");
            assert!(!linked.project.is_general);

            let project = client.get_project(project_id).await.unwrap();
            assert_eq!(project.name, "demo");
            assert!(!project.is_general);

            client
                .reorder_tasks(&backend_client::ReorderTasksRequest {
                    tasks: vec![
                        backend_client::ReorderEntry {
                            id: task_id,
                            sort_order: 10,
                        },
                        backend_client::ReorderEntry {
                            id: second_task_id,
                            sort_order: 20,
                        },
                    ],
                })
                .await
                .unwrap();
            client.delete_task(task_id).await.unwrap();

            let pending = client.list_approvals().await.unwrap();
            assert_eq!(pending.pending[0].task_id, Some(task_id));
            let created = client
                .create_approval(&backend_client::CreateApprovalRequest {
                    task_run_id: run_id,
                    tool_name: "AskUserQuestion".into(),
                    tool_input: serde_json::json!({"questions": [{"question": "Ship it?"}]}),
                })
                .await
                .unwrap();
            assert_eq!(created.id, "approval-ask-1");
            let detail = client.get_approval(&created.id).await.unwrap();
            assert_eq!(detail.status, backend_client::ApprovalStatus::Pending);
            assert_eq!(detail.request.unwrap().tool_name, "AskUserQuestion");
        })
        .await;
}

#[tokio::test]
async fn executor_catalog_preserves_profile_capabilities_and_pi_models() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            let catalog = client.executor_profile().await.unwrap();
            assert_eq!(
                catalog.profile.executor,
                backend_client::BaseCodingAgent::Codex
            );
            assert_eq!(catalog.profile.variant.as_deref(), Some("DEFAULT"));
            assert_eq!(catalog.profile.model.as_deref(), Some("gpt-5.6-terra"));
            assert_eq!(
                catalog.profile.reasoning_effort,
                Some(backend_client::ReasoningEffort::High)
            );
            for executor in [
                backend_client::BaseCodingAgent::Pi,
                backend_client::BaseCodingAgent::Gemini,
                backend_client::BaseCodingAgent::Grok,
            ] {
                assert!(catalog.profiles.executors.contains_key(&executor));
            }

            let pi = client.pi_models().await.unwrap();
            assert_eq!(pi[0].value, "anthropic/claude-sonnet-4");
            assert_eq!(pi[0].provider, "anthropic");
        })
        .await;
}

#[tokio::test]
async fn default_executor_update_clears_variant_and_returns_fresh_catalog() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let updated = backend_client::native_client(&base_url)
                .update_executor_profile(&backend_client::UpdateExecutorProfileRequest {
                    executor: Some(backend_client::BaseCodingAgent::ClaudeCode),
                    variant: Some(None),
                    ..Default::default()
                })
                .await
                .unwrap();

            assert_eq!(
                updated.profile.executor,
                backend_client::BaseCodingAgent::ClaudeCode
            );
            assert_eq!(updated.profile.variant, None);
        })
        .await;
}

#[tokio::test]
async fn pi_credentials_are_secret_free_and_mutations_are_typed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            let credentials = client.pi_credentials().await.unwrap();
            assert_eq!(credentials.len(), 2);
            assert_eq!(credentials[0].provider, "openai");
            assert_eq!(credentials[0].kind, "api_key");
            assert_eq!(credentials[1].kind, "oauth");

            let saved = client
                .set_pi_api_key("openrouter", "write-only-secret")
                .await
                .unwrap();
            assert!(saved.ok);
            assert_eq!(saved.message.as_deref(), Some("saved"));

            let deleted = client.delete_pi_credential("openai").await.unwrap();
            assert!(deleted.ok);
        })
        .await;
}

#[tokio::test]
async fn mcp_config_and_status_preserve_executor_template_and_server_shapes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            let config = client
                .mcp_config(Some(backend_client::BaseCodingAgent::Codex))
                .await
                .unwrap();
            assert_eq!(config.config_path, "/tmp/codex.toml");
            assert!(config.mcp_config.is_toml_config);
            assert_eq!(config.mcp_config.servers_path, ["mcp_servers"]);
            assert_eq!(config.servers_count, 1);

            let saved = client
                .save_mcp_config(&backend_client::SaveMcpConfigRequest {
                    servers: serde_json::json!({
                        "docs": {"command": "docs-mcp", "args": ["--stdio"]}
                    }),
                    executor: Some(backend_client::BaseCodingAgent::Codex),
                })
                .await
                .unwrap();
            assert_eq!(saved.servers_count, 1);
            assert_eq!(saved.mcp_config.servers["docs"]["args"][0], "--stdio");

            let status = client
                .mcp_status(Some(backend_client::BaseCodingAgent::ClaudeCode))
                .await
                .unwrap();
            assert!(status.ok);
            assert!(status.servers[0].connected);
            assert_eq!(status.servers[0].command, "docs-mcp --stdio");
        })
        .await;
}

#[tokio::test]
async fn cli_status_preserves_paths_versions_hints_and_release_drift() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let status = backend_client::native_client(&base_url)
                .cli_status()
                .await
                .unwrap();

            assert_eq!(status.server_version, "0.1.47");
            assert_eq!(status.latest_release.as_deref(), Some("v0.1.48"));
            assert!(status.update_available);
            assert_eq!(
                status.agents[0].path.as_deref(),
                Some("/opt/homebrew/bin/claude")
            );
            assert_eq!(status.agents[1].install_hint, "Install Codex");
            assert!(!status.agents[1].found);
        })
        .await;
}

#[tokio::test]
async fn executor_install_status_preserves_agent_and_git_detection_details() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let status = backend_client::native_client(&base_url)
                .executor_install_status()
                .await
                .unwrap();

            assert!(status.claude_code.installed);
            assert_eq!(
                status.claude_code.detected_version.as_deref(),
                Some("2.1.3")
            );
            assert!(!status.codex.installed);
            assert_eq!(
                status.pi.resolved_path.as_deref(),
                Some("/usr/local/bin/pi")
            );
            assert_eq!(status.gemini.detected_version.as_deref(), Some("0.50.0"));
            assert!(!status.grok.installed);
            assert_eq!(status.git.command, "git");
            assert_eq!(status.git.detected_version.as_deref(), Some("2.50.1"));
        })
        .await;
}

#[tokio::test]
async fn editor_preferences_round_trip_sparse_updates() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let initial = client.editor_config().await.unwrap().editor;
            assert_eq!(initial.font_size, 15);
            assert_eq!(initial.line_height, 1.6);

            let updated = client
                .update_editor_config(&backend_client::UpdateEditorConfigRequest {
                    font_size: Some(18),
                    line_height: Some(1.8),
                    ..backend_client::UpdateEditorConfigRequest::default()
                })
                .await
                .unwrap()
                .editor;
            assert_eq!(updated.font_size, 18);
            assert_eq!(updated.line_height, 1.8);
        })
        .await;
}

#[tokio::test]
async fn appearance_patch_sends_only_the_theme_and_ignores_retained_keys() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let initial = client.appearance_config().await.unwrap().appearance;
            assert_eq!(initial.theme, backend_client::AppTheme::System);

            let updated = client
                .update_appearance_config(&backend_client::UpdateAppearanceConfigRequest {
                    accent: None,
                    theme: Some(backend_client::AppTheme::Dark),
                })
                .await
                .unwrap()
                .appearance;
            assert_eq!(updated.theme, backend_client::AppTheme::Dark);
        })
        .await;
}

#[tokio::test]
async fn general_preferences_round_trip_language_and_hidden_files() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let initial = client.preferences().await.unwrap().preferences;
            assert_eq!(initial.language, backend_client::LanguagePreference::En);
            assert!(!initial.show_hidden_entries);

            let updated = client
                .update_preferences(&backend_client::UpdatePreferencesRequest {
                    language: backend_client::LanguagePreference::Ja,
                    show_hidden_entries: Some(true),
                })
                .await
                .unwrap()
                .preferences;
            assert_eq!(updated.language, backend_client::LanguagePreference::Ja);
            assert!(updated.show_hidden_entries);
        })
        .await;
}

#[tokio::test]
async fn merge_worktree_and_flag_diagnostics_keep_typed_shapes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            let merge = client.merge_settings().await.unwrap();
            assert!(merge.merge_commit_template.contains("{{title}}"));
            let updated = client
                .update_merge_settings(&backend_client::UpdateMergeSettingsRequest {
                    merge_commit_template: Some("feat: {{title}} [{{task_short_id}}]".into()),
                })
                .await
                .unwrap();
            assert_eq!(
                updated.merge_commit_template,
                "feat: {{title}} [{{task_short_id}}]"
            );

            let info = client.worktree_info().await.unwrap();
            let sizes = client.worktree_sizes().await.unwrap();
            assert_eq!(info.entries.len(), 2);
            assert_eq!(sizes.total_size_bytes, 3072);
            assert_eq!(sizes.sizes[&info.entries[0].path], 1024);
            let cleaned = client
                .cleanup_worktrees(Some(vec![info.entries[0].path.clone()]))
                .await
                .unwrap();
            assert_eq!(cleaned.deleted_count, 1);
            assert_eq!(cleaned.freed_bytes, 1024);

            let flags = client.flag_registry().await.unwrap();
            assert_eq!(flags.flags.len(), 1);
            assert!(flags.flags[0].enabled);
        })
        .await;
}

#[tokio::test]
async fn notification_preferences_round_trip_sparse_updates() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let initial = client.notification_config().await.unwrap().notifications;
            assert_eq!(initial, backend_client::NotificationConfig::default());

            let updated = client
                .update_notification_config(&backend_client::UpdateNotificationConfigRequest {
                    enabled: None,
                    on_task_complete: None,
                    on_input_needed: Some(false),
                })
                .await
                .unwrap()
                .notifications;
            assert!(updated.enabled);
            assert!(updated.on_task_complete);
            assert!(!updated.on_input_needed);
        })
        .await;
}

#[tokio::test]
async fn create_task_round_trips_and_reports_http_errors() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);

            let task = client
                .create_task(&backend_client::CreateTaskRequest::titled(
                    "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap(),
                    "port the shell",
                ))
                .await
                .unwrap();
            assert_eq!(task.title, "port the shell");
            assert_eq!(task.status, backend_client::TaskStatus::Pending);

            // A non-2xx status must surface as an error, not a decode attempt.
            let dead_port = {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.local_addr().unwrap().port()
            };
            let bad = backend_client::native_client(format!("http://127.0.0.1:{dead_port}"));
            assert!(bad
                .create_task(&backend_client::CreateTaskRequest::titled(
                    backend_client::ProjectId::from_uuid(uuid::Uuid::nil()),
                    "x",
                ))
                .await
                .is_err());
        })
        .await;
}

#[tokio::test]
async fn send_task_message_preserves_structured_context_and_skills() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            let mut body =
                backend_client::SendTaskMessageRequest::auto("<context>\nref\n</context>\nship it");
            body.selected_skill_ids = vec!["skill:release".into()];
            body.context_refs = vec![backend_client::ContextRefRequest {
                kind: "session".into(),
                task_id: Some("bd7a332a-897c-4f4c-9f4b-b477c9bcf808".into()),
                target_task_id: None,
                session_id: None,
                target_session_id: None,
                path: None,
                branch: Some("feature/x".into()),
                mode: Some("transcript".into()),
                label: None,
                metadata: None,
            }];

            let started = client.send_task_message(task_id, &body).await.unwrap();
            assert_eq!(started.task_id, task_id);
            assert_eq!(started.task_slug.as_deref(), Some("tDJjdxaR"));
        })
        .await;
}

#[tokio::test]
async fn ensure_project_uses_the_original_sparse_request_and_decodes_the_envelope() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let project = backend_client::native_client(&base_url)
                .ensure_project("/tmp/new-demo")
                .await
                .unwrap();
            assert_eq!(project.name, "demo");
            assert_eq!(project.git_repo_path, "/tmp/new-demo");
            assert!(!project.is_general);
        })
        .await;
}

#[tokio::test]
async fn composer_context_sources_preserve_queries_and_wire_shapes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let project_id = "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap();

            let entries = client
                .list_project_entries(
                    project_id,
                    &backend_client::ProjectEntriesQuery {
                        relative_path: None,
                        recursive: false,
                        detail: Some("basic".into()),
                    },
                )
                .await
                .unwrap();
            assert_eq!(entries.entries[0].relative_path, "README.md");

            let results = client
                .search_project(
                    project_id,
                    &backend_client::ProjectSearchQuery {
                        files_only: None,
                        q: "read".into(),
                        mode: None,
                        kind: None,
                        case: None,
                        sort: None,
                        limit: Some(50),
                    },
                )
                .await
                .unwrap();
            assert_eq!(results.results[0].path, "README.md");

            let skills = client.list_skills(Some("/tmp/demo".into())).await.unwrap();
            assert_eq!(skills.skills[0].name, "release");
            assert_eq!(
                skills.skills[0].source,
                backend_client::SkillSource::WorkspaceAgents
            );
        })
        .await;
}

#[tokio::test]
async fn gallery_media_preserves_project_run_scope_limit_and_camel_case_items() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let project_id = "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap();
            let run_id = "66dd9bc4-c05a-43e1-a777-6702ddf72413".parse().unwrap();
            let query = backend_client::MediaQuery { limit: Some(2000) };

            let project = client
                .list_workspace_media(backend_client::WorkspaceScope::Project(project_id), &query)
                .await
                .unwrap();
            assert_eq!(project.items[0].relative_path, "assets/hero.png");
            assert_eq!(project.items[0].kind, "image");
            assert!(!project.truncated);

            let run = client
                .list_workspace_media(backend_client::WorkspaceScope::Run(run_id), &query)
                .await
                .unwrap();
            assert_eq!(run.items[0].relative_path, "artifacts/demo.mp4");
            assert_eq!(run.items[0].kind, "video");
            assert!(run.truncated);
        })
        .await;
}

#[tokio::test]
async fn cbase_query_persist_and_property_mutation_keep_exact_typed_shapes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let project_id = "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap();

            let document = client
                .query_cbase(
                    project_id,
                    &backend_client::CbaseQueryRequest {
                        content: "version: 1".into(),
                        base_path: Some("tasks.cbase".into()),
                        view_id: Some("open".into()),
                        offset: Some(250),
                        limit: Some(250),
                    },
                )
                .await
                .unwrap();
            assert_eq!(document.definition.as_ref().unwrap().name, "Tasks");
            assert_eq!(document.views[0].page_offset, 250);
            assert!(document.views[0].has_more);
            assert_eq!(document.views[0].rows[0].file_path, "tasks/today.md");

            let persisted = client
                .persist_cbase(
                    project_id,
                    &backend_client::PersistInput {
                        expected_revision: Some("read-cbase".into()),
                        base_path: "tasks.cbase".into(),
                        definition: document.definition.clone().unwrap(),
                        properties: document.properties.clone(),
                        view_id: Some("open".into()),
                    },
                )
                .await
                .unwrap();
            assert_eq!(persisted.content, "version: 1\nname: Tasks\n");
            assert_eq!(persisted.document.views[0].total_count, 2);

            client
                .set_cbase_property(
                    project_id,
                    &backend_client::SetPropertyRequest {
                        expected_revision: Some("read-row".into()),
                        file_path: "tasks/today.md".into(),
                        key: "done".into(),
                        value: serde_json::Value::Bool(true),
                    },
                )
                .await
                .unwrap();
        })
        .await;
}

#[tokio::test]
async fn project_execution_options_keep_repository_and_branch_metadata() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let project_id = "3e6c1a4e-8b1f-4a37-9d95-0d3a4be3c111".parse().unwrap();

            let response = client.list_project_git_branches(project_id).await.unwrap();
            assert!(response.is_repository);
            assert_eq!(response.branches.len(), 3);
            assert!(response.branches[0].is_current);
            assert!(response.branches[2].is_remote);

            let initialized = client.init_project_git(project_id).await.unwrap();
            assert_eq!(initialized.branch.as_deref(), Some("main"));
        })
        .await;
}

#[tokio::test]
async fn image_uploads_use_the_exact_multipart_field_and_scope_routes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let upload = backend_client::ImageUploadMultipart {
                file_name: "preview.png".into(),
                mime_type: Some("image/png".into()),
                bytes: b"demo".to_vec(),
            };
            let global = client.upload_image(&upload).await.unwrap();
            assert_eq!(global.image.original_name, "preview.png");

            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            assert_eq!(
                client
                    .upload_task_image(task_id, &upload)
                    .await
                    .unwrap()
                    .image
                    .size_bytes,
                4
            );
            let run_id = "66dd9bc4-c05a-43e1-a777-6702ddf72413".parse().unwrap();
            let image = client
                .upload_run_image(run_id, &upload)
                .await
                .unwrap()
                .image;
            let file = client.image_file(image.id).await.unwrap();
            assert_eq!(file.content_type.as_deref(), Some("image/png"));
            assert_eq!(file.content_length, Some(4));
            assert_eq!(file.bytes, b"\x89PNG");
            client.delete_image(image.id).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn image_metadata_preserves_the_markdown_path_and_proxy_contract() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let metadata = backend_client::native_client(&base_url)
                .image_metadata(".chro-context/preview.png")
                .await
                .unwrap();
            assert!(metadata.exists);
            assert_eq!(metadata.file_name.as_deref(), Some("preview.png"));
            assert_eq!(
                metadata.proxy_url.as_deref(),
                Some("/rpc/images/acbc40cc-2d63-44cf-b7c1-e8fba788d887/file")
            );
        })
        .await;
}

#[tokio::test]
async fn task_last_message_preserves_nullable_exchange_fields() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let exchange = client
                .task_last_message("6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap())
                .await
                .unwrap();
            assert_eq!(exchange.user.as_deref(), Some("What changed?"));
            assert_eq!(
                exchange.assistant.as_deref(),
                Some("The command palette now previews this exchange.")
            );
        })
        .await;
}

#[tokio::test]
async fn task_context_refs_preserve_fork_provenance_and_anchor_metadata() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let refs = backend_client::native_client(&base_url)
                .task_context_refs("6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap())
                .await
                .unwrap()
                .refs;
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0].kind, "fork");
            assert_eq!(refs[0].mode, "native");
            assert_eq!(refs[0].label.as_deref(), Some("Source task"));
            assert!(refs[0]
                .metadata_json
                .as_deref()
                .is_some_and(|metadata| metadata.contains("run_id")));
        })
        .await;
}

#[tokio::test]
async fn task_referenced_by_preserves_reverse_edge_identity() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let refs = backend_client::native_client(&base_url)
                .task_referenced_by("6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap())
                .await
                .unwrap()
                .refs;
            assert_eq!(refs.len(), 1);
            assert_eq!(refs[0].kind, "task");
            assert_eq!(refs[0].label.as_deref(), Some("Consumer task"));
            assert_eq!(refs[0].branch.as_deref(), Some("main"));
        })
        .await;
}

#[tokio::test]
async fn pending_question_preserves_nullable_approval() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let response = backend_client::native_client(&base_url)
                .task_pending_question("6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap())
                .await
                .unwrap();
            assert!(response.approval.is_none());
        })
        .await;
}

#[tokio::test]
async fn latest_task_fork_preserves_empty_and_explicit_workspace_requests() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            let scratch = client.fork_task_latest(task_id, None).await.unwrap();
            assert_eq!(scratch.mode, backend_client::ForkMode::Digest);
            assert_eq!(scratch.task.title, "Forked task");

            let worktree = client
                .fork_task_latest(task_id, Some(backend_client::ForkWorkspace::NewWorktree))
                .await
                .unwrap();
            assert_eq!(worktree.mode, backend_client::ForkMode::Native);
        })
        .await;
}

#[tokio::test]
async fn run_fork_uses_the_exact_anchor_instead_of_latest_task() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let result = backend_client::native_client(&base_url)
                .fork_task_run(
                    "66dd9bc4-c05a-43e1-a777-6702ddf72413".parse().unwrap(),
                    Some(backend_client::ForkWorkspace::Same),
                )
                .await
                .unwrap();
            assert_eq!(result.mode, backend_client::ForkMode::Native);
            assert_eq!(result.task.title, "Forked task");
        })
        .await;
}

#[tokio::test]
async fn delegation_session_discovery_and_worktree_terminal_fact_are_typed() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            let delegated = client
                .delegate_task(task_id, "Investigate the flaky test")
                .await
                .unwrap();
            assert_eq!(delegated.task.slug.as_deref(), Some("delegated-task"));
            assert_eq!(
                delegated.task.delegated_from_title.as_deref(),
                Some("Source task")
            );

            let run_id = client
                .find_task_run_by_session("claude-session-42")
                .await
                .unwrap()
                .expect("known external session");
            assert_eq!(run_id.to_string(), "66dd9bc4-c05a-43e1-a777-6702ddf72413");
            client.mark_worktree_deleted(run_id).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn archive_transport_uses_patch_status_and_post_cancel_routes() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            client.cancel_task(task_id).await.unwrap();
            client
                .cancel_task_run("66dd9bc4-c05a-43e1-a777-6702ddf72413".parse().unwrap())
                .await
                .unwrap();
            let task = client
                .update_task_status(task_id, backend_client::TaskStatus::Cancelled)
                .await
                .unwrap();
            assert_eq!(task.status, backend_client::TaskStatus::Cancelled);
        })
        .await;
}

#[tokio::test]
async fn task_title_update_uses_sparse_patch_and_returns_server_task() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let task_id = "6b7248a4-d95a-43e6-8206-e3a14daac4d8".parse().unwrap();
            let task = client
                .update_task_title(task_id, "A clearer title")
                .await
                .unwrap();
            assert_eq!(task.title, "A clearer title");
        })
        .await;
}

#[tokio::test]
async fn approval_answers_preserve_status_answer_map_and_user_actor() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let response = client
                .respond_approval(
                    "approval-ask-1",
                    &backend_client::ApprovalResponse {
                        status: backend_client::ApprovalStatus::Approved,
                        answers: Some(std::collections::HashMap::from([(
                            "Which editor?".into(),
                            "Zed".into(),
                        )])),
                        responded_by: backend_client::ApprovalActor::User,
                    },
                )
                .await
                .unwrap();
            assert_eq!(response.status, backend_client::ApprovalStatus::Approved);
        })
        .await;
}

#[tokio::test]
async fn health_deadline_fails_when_server_never_answers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            // Nothing is listening on this port (bound then dropped).
            let port = {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.local_addr().unwrap().port()
            };
            let client = backend_client::native_client(format!("http://127.0.0.1:{port}"));
            let result = client.wait_until_healthy(Duration::from_millis(300)).await;
            assert!(result.is_err());
        })
        .await;
}

#[tokio::test]
async fn generated_raw_route_preserves_status_headers_and_body() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            let route = server_contract::catalog()
                .route(server_contract::HttpMethod::Get, "/rpc/projects")
                .unwrap();
            let response = client
                .execute_raw(route, "/rpc/projects", &[], None)
                .await
                .unwrap();
            assert_eq!(response.status, 200);
            assert!(response.is_success());
            let value: serde_json::Value = response.json().unwrap();
            assert_eq!(value["projects"].as_array().unwrap().len(), 2);

            let mismatch = client
                .execute_raw(route, "/rpc/tasks", &[], None)
                .await
                .unwrap_err();
            assert!(mismatch.to_string().contains("does not match"));
        })
        .await;
}

#[tokio::test]
async fn ui_state_patch_merges_values_and_null_removes_keys() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let base_url = serve_fake(1).await;
            let client = backend_client::native_client(&base_url);
            assert!(client.get_ui_state().await.unwrap().is_empty());

            let mut patch = serde_json::Map::new();
            patch.insert("draft:a".into(), serde_json::json!({"version": 1}));
            let updated = client.update_ui_state(&patch).await.unwrap();
            assert_eq!(updated["draft:a"], serde_json::json!({"version": 1}));
            assert_eq!(client.get_ui_state().await.unwrap(), updated);

            patch.insert("draft:a".into(), serde_json::Value::Null);
            assert!(client.update_ui_state(&patch).await.unwrap().is_empty());
        })
        .await;
}

#[tokio::test]
async fn session_mutations_preserve_server_error_details() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            async fn refusal() -> (StatusCode, &'static str) {
                (
                    StatusCode::BAD_REQUEST,
                    "bad request: this session's checkpoint is gone (missing commit)",
                )
            }
            let router = Router::new()
                .route("/rpc/tasks", axum::routing::post(refusal))
                .route("/rpc/tasks/:id/messages", axum::routing::post(refusal))
                .route("/rpc/tasks/:id/fork", axum::routing::post(refusal))
                .route("/rpc/task-runs/:id/fork", axum::routing::post(refusal))
                .route("/rpc/tasks/:id/title", axum::routing::patch(refusal));
            let (addr, _server) = super::support::serve(router).await;
            let client = backend_client::native_client(addr);
            let task_id = backend_client::TaskId::from_uuid(uuid::Uuid::nil());
            let run_id = backend_client::RunId::from_uuid(uuid::Uuid::nil());
            let errors = [
                client
                    .create_task(&backend_client::CreateTaskRequest::titled(
                        backend_client::ProjectId::from_uuid(uuid::Uuid::nil()),
                        "test",
                    ))
                    .await
                    .unwrap_err(),
                client
                    .send_task_message(
                        task_id,
                        &backend_client::SendTaskMessageRequest::auto("test"),
                    )
                    .await
                    .unwrap_err(),
                client.fork_task_latest(task_id, None).await.unwrap_err(),
                client.fork_task_run(run_id, None).await.unwrap_err(),
                client.update_task_title(task_id, "test").await.unwrap_err(),
            ];
            for error in errors {
                assert_eq!(
                    backend_client::session_response_detail(&error),
                    Some("this session's checkpoint is gone (missing commit)")
                );
                assert_eq!(
                    error.to_string(),
                    "this session's checkpoint is gone (missing commit)"
                );
            }
        })
        .await;
}

#[tokio::test]
async fn session_failures_without_a_response_detail_allow_localized_fallbacks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new().route(
                "/rpc/task-runs/:id/fork",
                axum::routing::post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            );
            let (addr, _server) = super::support::serve(router).await;
            let client = backend_client::native_client(addr);
            let error = client
                .fork_task_run(backend_client::RunId::from_uuid(uuid::Uuid::nil()), None)
                .await
                .unwrap_err();
            assert_eq!(backend_client::session_response_detail(&error), None);
            assert!(error.to_string().contains("500 Internal Server Error"));
        })
        .await;
}

#[tokio::test]
async fn model_catalog_cached_and_refreshed_requests_preserve_future_efforts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let client = backend_client::native_client(serve_fake(1).await);
            let cached = client.agent_models(false).await.unwrap();
            assert_eq!(cached[0].value, "cached-model");
            let refreshed = client.agent_models(true).await.unwrap();
            assert_eq!(refreshed[0].value, "new-model");
            assert_eq!(refreshed[0].label, "Agent supplied name");
            assert_eq!(refreshed[0].effort_levels, ["low", "future-effort"]);
            assert_eq!(
                refreshed[0].default_effort.as_deref(),
                Some("future-effort")
            );
        })
        .await;
}

#[tokio::test]
async fn ui_state_envelope_preserves_database_identity_across_read_and_write() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let url = serve_fake(0).await;
            let client = backend_client::native_client(url);
            let initial = client.get_ui_state_envelope().await.unwrap();
            assert_eq!(initial.database, "fake-database-identity");
            let patch =
                serde_json::from_value(serde_json::json!({"edge_slots": {"task": 3}})).unwrap();
            let saved = client.update_ui_state_envelope(&patch).await.unwrap();
            assert_eq!(saved.database, initial.database);
            assert_eq!(saved.ui_state, patch);
            assert_eq!(client.get_ui_state_envelope().await.unwrap(), saved);
        })
        .await;
}

#[tokio::test]
async fn account_model_catalog_uses_antigravity_route_and_runtime() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let _driver_runtime = backend_api::test_support::install_tokio();
            let router = Router::new().route(
                "/rpc/executor/antigravity/models",
                get(|| async {
                    Json(serde_json::json!([{"value":"gemini-4-neon-high","label":"Neon High"}]))
                }),
            );
            let (addr, server) = super::support::serve(router).await;
            let models = backend_client::native_client(addr)
                .antigravity_models()
                .await
                .unwrap();
            assert_eq!(models.len(), 1);
            assert_eq!(
                models[0].executor,
                backend_client::BaseCodingAgent::Antigravity
            );
            assert_eq!(models[0].label, "Neon High");
            assert!(models[0].effort_levels.is_empty());
            server.abort();
        })
        .await;
}

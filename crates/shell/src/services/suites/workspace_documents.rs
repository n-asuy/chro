//! Workspace trees, documents, search, cbase, file operations and path probes.

use super::*;

#[test]
fn editor_link_search_results_are_scoped_and_delivered_once() {
    let (api, mut feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(44));
    let resource =
        FileResourceKey::new(WorkspaceScope::Project(project_id), "notes/current.md").unwrap();
    let id = api.request_editor_link_search(
        resource.clone(),
        "Design#decisions".into(),
        "Design.md".into(),
        true,
    );
    let request = api.drain_editor_link_searches().pop().unwrap();
    assert_eq!(request.id, id);
    assert_eq!(request.resource, resource);
    api.publish_editor_link_search(
        request,
        Ok(server_contract::ResolveFileResponse {
            root: None,
            relative_path: Some("docs/Design.md".into()),
        }),
    );
    let feed = feeds.take().unwrap();
    assert_eq!(feed.editor_link_search_results.len(), 1);
    assert_eq!(
        feed.editor_link_search_results[0].request.link_path,
        "Design#decisions"
    );
    api.request_editor_link_search(resource, "Other".into(), "Other.md".into(), true);
    assert!(feeds.take().is_none());
}

#[test]
fn workspace_tree_requests_coalesce_and_stale_hydration_cannot_cross_refresh() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(42)));
    assert!(api.request_workspace_tree(scope, None, false));
    assert!(!api.request_workspace_tree(scope, None, false));
    let root = api.drain_workspace_tree_loads().pop().unwrap();
    let directory = backend_protocol::ProjectEntry {
        entry_type: "directory".into(),
        name: "src".into(),
        display_name: "src".into(),
        relative_path: "src".into(),
        extension: None,
        has_children: Some(true),
        size: None,
        modified_at: None,
        created_at: None,
        children: None,
    };
    api.publish_workspace_tree(root, Ok(vec![directory]));
    assert!(api.request_workspace_tree(scope, Some("/src".into()), false));
    let child = api.drain_workspace_tree_loads().pop().unwrap();
    assert_eq!(child.relative_path.as_deref(), Some("src"));

    assert!(api.request_workspace_tree(scope, None, true));
    let refreshed_root = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(child, Err("stale".into()));
    api.publish_workspace_tree(refreshed_root, Ok(Vec::new()));
    let feed = feeds.take().unwrap();
    assert!(matches!(
        feed.workspace.trees.get(&scope),
        Some(WorkspaceTreeState::Ready(tree)) if tree.roots.is_empty()
    ));
}

#[test]
fn an_in_flight_workspace_tree_load_is_never_restarted_by_a_passive_request() {
    let (api, _feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(43)));
    assert!(api.request_workspace_tree(scope, None, false));
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    assert!(
        !api.request_workspace_tree(scope, None, false),
        "restarting the load would advance the generation and discard the listing in flight"
    );
    assert!(api.drain_workspace_tree_loads().is_empty());
    api.publish_workspace_tree(request, Ok(Vec::new()));
    assert!(matches!(
        api.inner
            .lock()
            .unwrap()
            .workspace
            .workspace_trees
            .get(&scope),
        Some(WorkspaceTreeState::Ready(_))
    ));
}

#[test]
fn a_failed_workspace_tree_load_waits_for_an_explicit_retry() {
    let (api, _feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(44)));
    assert!(api.request_workspace_tree(scope, None, false));
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Err("worktree is missing".into()));
    assert!(
        !api.request_workspace_tree(scope, None, false),
        "auto-retrying a failure alternates the panel between loading and failed"
    );
    assert!(api.drain_workspace_tree_loads().is_empty());
    assert!(matches!(
        api.inner
            .lock()
            .unwrap()
            .workspace
            .workspace_trees
            .get(&scope),
        Some(WorkspaceTreeState::Failed(error)) if error == "worktree is missing"
    ));
    assert!(api.request_workspace_tree(scope, None, true));
}

#[test]
fn an_in_flight_file_document_load_is_never_restarted_by_a_passive_request() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(45)));
    let resource = FileResourceKey::new(scope, "README.md").unwrap();
    assert!(api.request_file_document(resource.clone(), false));
    let request = api.drain_file_document_loads().pop().unwrap();
    assert!(
        !api.request_file_document(resource.clone(), false),
        "restarting the read would advance the generation and discard the read in flight"
    );
    assert!(api.drain_file_document_loads().is_empty());
    api.publish_file_document(request, Err("read failed".into()));
    assert!(
        !api.request_file_document(resource.clone(), false),
        "auto-retrying a failure alternates the tab between loading and failed"
    );
    assert!(api.drain_file_document_loads().is_empty());
    assert!(api.request_file_document(resource.clone(), true));

    // A background refresh keeps the document on screen while it reads, and a
    // failed read leaves it there.
    let file = backend_protocol::ProjectFile {
        relative_path: "a.md".into(),
        content: "shown".into(),
        size: 5,
        truncated: false,
        modified_at: None,
        revision: None,
    };
    let load = api.drain_file_document_loads().pop().unwrap();
    assert!(!load.refresh);
    api.publish_file_document(load, Ok(file.clone()));
    api.refresh_file_document(resource.clone());
    let refresh = api.drain_file_document_loads().pop().unwrap();
    assert!(refresh.refresh);
    api.publish_file_document(refresh, Err("gone".into()));
    assert_eq!(
        feeds.take().unwrap().file_documents.get(&resource),
        Some(&FileDocumentState::Ready(file.clone()))
    );

    // A read overtaken by a write never lands.
    api.refresh_file_document(resource.clone());
    let stale = api.drain_file_document_loads().pop().unwrap();
    api.discard_file_document_reads(&resource);
    let stale_generation = stale.generation;
    api.publish_file_document(
        stale,
        Ok(backend_protocol::ProjectFile {
            content: "older".into(),
            ..file.clone()
        }),
    );
    assert!(stale_generation != 0);
    assert!(feeds
        .take()
        .unwrap()
        .file_documents
        .get(&resource)
        .is_none_or(|state| state == &FileDocumentState::Ready(file.clone())));
}

#[test]
fn file_document_generation_rejects_a_late_older_read() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(7)));
    let resource = FileResourceKey::new(scope, "src\\main.rs").unwrap();
    assert_eq!(resource.relative_path, "src/main.rs");
    assert!(api.request_file_document(resource.clone(), false));
    let older = api.drain_file_document_loads().pop().unwrap();
    assert!(api.request_file_document(resource.clone(), true));
    let newer = api.drain_file_document_loads().pop().unwrap();
    let file = |content: &str| backend_protocol::ProjectFile {
        relative_path: resource.relative_path.clone(),
        content: content.into(),
        size: content.len() as u64,
        truncated: false,
        modified_at: None,
        revision: Some(format!("revision-{content}")),
    };
    api.publish_file_document(older, Ok(file("old")));
    api.publish_file_document(newer, Ok(file("new")));
    let feed = feeds.take().unwrap();
    assert!(matches!(
        feed.file_documents.get(&resource),
        Some(FileDocumentState::Ready(file)) if file.content == "new"
    ));
}

#[test]
fn project_search_generation_rejects_a_late_older_response() {
    let (api, mut feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(81));
    api.request_project_search(project_id, "old".into(), false, SearchSort::Relevance);
    let older = api.drain_project_searches().pop().unwrap();
    api.request_project_search(project_id, "new".into(), true, SearchSort::ModifiedDesc);
    let newer = api.drain_project_searches().pop().unwrap();
    let response = |path: &str| backend_protocol::ProjectSearchResponse {
        results: vec![backend_protocol::ProjectSearchResult {
            path: path.into(),
            is_file: true,
            match_type: "Content".into(),
            line_matches: Vec::new(),
            modified_at: None,
        }],
        total_files: 1,
        total_line_matches: 0,
        truncated: false,
    };
    api.publish_project_search(older, Ok(response("old.txt")));
    api.publish_project_search(newer, Ok(response("new.txt")));
    let feed = feeds.take().unwrap();
    assert!(matches!(
        feed.workspace.project_searches.get(&project_id),
        Some(Some(ProjectSearchState::Ready { query, response, .. }))
            if query == "new" && response.results[0].path == "new.txt"
    ));
}

#[test]
fn project_folder_suggestions_coalesce_and_ignore_stale_results() {
    let (api, mut feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(82));
    api.request_project_folder_suggestions(project_id, "sr".into());
    api.request_project_folder_suggestions(project_id, "src".into());
    let requests = api.drain_project_folder_suggestions();
    assert_eq!(
        requests.len(),
        1,
        "pending autocomplete is coalesced per project"
    );
    let newer = requests.into_iter().next().unwrap();
    assert_eq!(newer.partial, "src");

    let stale = FolderSuggestionRequest {
        project_id,
        partial: "sr".into(),
        generation: newer.generation.saturating_sub(1),
    };
    let entry = |path: &str, is_file: bool| backend_protocol::ProjectSearchResult {
        path: path.into(),
        is_file,
        match_type: "DirectoryName".into(),
        line_matches: Vec::new(),
        modified_at: None,
    };
    api.publish_project_folder_suggestions(stale, Ok(vec![entry("stale", false)]));
    api.publish_project_folder_suggestions(
        newer,
        Ok(vec![entry("src", false), entry("src/main.rs", true)]),
    );
    let feed = feeds.take().unwrap();
    assert_eq!(
        feed.workspace.project_folder_suggestions.get(&project_id),
        Some(&Some(FolderSuggestions {
            partial: "src".into(),
            folders: vec!["src".into()],
        }))
    );
}

#[test]
fn workspace_file_operations_preserve_scope_identity_and_deliver_results_once() {
    let (api, mut feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(91));
    let run_id = RunId::from_uuid(Uuid::from_u128(92));
    let create_id = api.request_workspace_file_operation(WorkspaceFileOperation::CreateDirectory {
        project_id,
        relative_path: "notes/new".into(),
    });
    let absolute_id =
        api.request_workspace_file_operation(WorkspaceFileOperation::ResolveRunAbsolutePath {
            run_id,
            relative_path: "src/main.rs".into(),
        });
    let requests = api.drain_workspace_file_operations();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().any(|request| {
        request.id == create_id && request.operation.scope() == WorkspaceScope::Project(project_id)
    }));
    let absolute = requests
        .into_iter()
        .find(|request| request.id == absolute_id)
        .unwrap();
    api.publish_workspace_file_operation(absolute, Ok(Some("/tmp/run/src/main.rs".into())));
    let feed = feeds.take().unwrap();
    assert!(matches!(
        feed.workspace_file_operation_results.as_slice(),
        [WorkspaceFileOperationResult { result: Ok(Some(path)), .. }]
            if path == "/tmp/run/src/main.rs"
    ));
    let next = api.request_workspace_file_operation(WorkspaceFileOperation::Reveal {
        scope: WorkspaceScope::Run(run_id),
        relative_path: "src/main.rs".into(),
    });
    let newer = feeds.take().unwrap();
    assert!(newer.workspace_file_operation_results.is_empty());
    assert_ne!(next, absolute_id);
}

#[test]
fn workspace_mutations_reject_noncanonical_and_escaping_paths_before_transport() {
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    for relative_path in ["../secret", "/etc/passwd", r"C:\Users\secret", "a/../b"] {
        let operation = WorkspaceFileOperation::Delete {
            project_id,
            relative_path: relative_path.into(),
        };
        assert!(
            validate_workspace_file_operation(&operation).is_err(),
            "accepted {relative_path}"
        );
    }
    assert!(
        validate_workspace_file_operation(&WorkspaceFileOperation::Rename {
            project_id,
            old_relative_path: "notes/old.md".into(),
            new_relative_path: "notes/new.md".into(),
        })
        .is_ok()
    );
    assert!(
        validate_workspace_file_operation(&WorkspaceFileOperation::ImportExternalFiles {
            project_id,
            files: vec![ExternalImportFile {
                file: ui_core::host::FileEntry {
                    file: ui_core::host::PickedFile {
                        token: ui_core::host::Handle(1),
                        name: "source.md".into(),
                        mime: String::new(),
                    },
                    directory: false,
                },
                dest_relative_path: "../../outside.md".into(),
            }],
        })
        .is_err()
    );
}

/// A dropped folder the host serves from memory: tokens 1.. name its
/// entries, a directory lists its children in the order given.
struct DroppedTree {
    entries: Vec<(&'static str, Option<Vec<u64>>)>,
    released: std::cell::RefCell<Vec<u64>>,
}

impl DroppedTree {
    fn entry(&self, token: u64) -> ui_core::host::FileEntry {
        let (name, children) = &self.entries[usize::try_from(token - 1).unwrap()];
        ui_core::host::FileEntry {
            file: ui_core::host::PickedFile {
                token: ui_core::host::Handle(token),
                name: (*name).into(),
                mime: String::new(),
            },
            directory: children.is_some(),
        }
    }
}

impl ui_core::host::Interaction for DroppedTree {
    fn read_clipboard(&self) -> ui_core::host::HostFuture<ui_core::host::Clipboard> {
        unreachable!()
    }
    fn write_clipboard(
        &self,
        _clipboard: ui_core::host::Clipboard,
    ) -> ui_core::host::HostFuture<()> {
        unreachable!()
    }
    fn pick(
        &self,
        _request: ui_core::host::PickRequest,
    ) -> ui_core::host::HostFuture<Option<Vec<ui_core::host::PickedFile>>> {
        unreachable!()
    }
    fn file(
        &self,
        operation: ui_core::host::FileOperation,
    ) -> ui_core::host::HostFuture<ui_core::host::FileResult> {
        use ui_core::host::{FileOperation, FileResult, HostError};
        let result = match operation {
            FileOperation::List { token } => match &self.entries[token.0 as usize - 1].1 {
                Some(children) => Ok(FileResult::Entries(
                    children.iter().map(|child| self.entry(*child)).collect(),
                )),
                None => Err(HostError::InvalidInput("not a directory".into())),
            },
            FileOperation::Read { token } => Ok(FileResult::Bytes(
                self.entries[token.0 as usize - 1].0.as_bytes().to_vec(),
            )),
            FileOperation::Release { token } => {
                self.released.borrow_mut().push(token.0);
                Ok(FileResult::Done)
            }
            _ => Err(HostError::Unsupported),
        };
        Box::pin(futures::future::ready(result))
    }
    fn save_download(&self, _blob: ui_core::host::Blob) -> ui_core::host::HostFuture<()> {
        unreachable!()
    }
    fn dialog(&self, _dialog: ui_core::host::Dialog) -> ui_core::host::HostFuture<Option<usize>> {
        unreachable!()
    }
    fn open_external(
        &self,
        _target: ui_core::host::ExternalTarget,
    ) -> ui_core::host::HostFuture<()> {
        unreachable!()
    }
    fn grant_paths(
        &self,
        _paths: Vec<String>,
    ) -> ui_core::host::HostFuture<Vec<ui_core::host::FileEntry>> {
        unreachable!()
    }
}

#[test]
fn external_import_plan_recurses_in_stable_parent_first_order() {
    block_on_services(async {
        // drop/{z.txt, nested/{a.md}}, listed out of order.
        let tree = DroppedTree {
            entries: vec![
                ("drop", Some(vec![2, 3])),
                ("z.txt", None),
                ("nested", Some(vec![4])),
                ("a.md", None),
            ],
            released: Default::default(),
        };
        let (plan, failures) = build_external_import_plan(
            &tree,
            &[ExternalImportFile {
                file: tree.entry(1),
                dest_relative_path: "imports/drop".into(),
            }],
        )
        .await;
        assert!(failures.is_empty());
        assert_eq!(
            plan.iter()
                .map(|entry| (entry.dest_relative_path.as_str(), entry.is_directory))
                .collect::<Vec<_>>(),
            [
                ("imports/drop", true),
                ("imports/drop/nested", true),
                ("imports/drop/nested/a.md", false),
                ("imports/drop/z.txt", false),
            ]
        );
    });
}

#[test]
fn cbase_bridge_coalesces_queries_and_delivers_events_once() {
    let (api, mut feeds) = SharedApiState::new();
    let project_id = ProjectId::from_uuid(Uuid::from_u128(601));
    let resource =
        FileResourceKey::new(WorkspaceScope::Project(project_id), "tasks.cbase").unwrap();
    let request = |generation, content: &str| CbaseQueryLoadRequest {
        resource: resource.clone(),
        project_id,
        request: CbaseQueryRequest {
            content: content.into(),
            base_path: Some("tasks.cbase".into()),
            view_id: Some("main".into()),
            offset: Some(0),
            limit: Some(knowledge_view::CBASE_PAGE_SIZE),
        },
        generation,
        append: false,
    };
    api.request_cbase_query(request(1, "old"));
    api.request_cbase_query(request(2, "new"));
    assert_eq!(api.drain_cbase_queries(), vec![request(2, "new")]);

    let latest = request(2, "new");
    api.publish_cbase_query(
        latest.clone(),
        Ok(CbaseDocument {
            definition: None,
            properties: Default::default(),
            views: Vec::new(),
            is_query_language: true,
            parse_error: None,
        }),
    );
    api.publish_cbase_invalidation(CbaseInvalidation {
        project_id,
        paths: Some(vec!["notes/a.md".into()]),
    });
    let mutation_id = api.request_cbase_property_mutation(
        resource.clone(),
        project_id,
        "notes/a.md".into(),
        "status".into(),
        Value::String("done".into()),
    );
    let mutation = api.drain_cbase_property_mutations().pop().unwrap();
    assert_eq!(mutation.id, mutation_id);
    api.publish_cbase_property_mutation(mutation, Ok(()));

    let feed = feeds.take().unwrap();
    assert_eq!(feed.cbase_query_results.len(), 1);
    assert_eq!(feed.cbase_query_results[0].request, latest);
    assert_eq!(feed.cbase_invalidations.len(), 1);
    assert_eq!(feed.cbase_property_mutation_results.len(), 1);
    api.publish_backend(backend_tick(10));
    let next = feeds.take().unwrap();
    assert!(next.cbase_query_results.is_empty());
    assert!(next.cbase_invalidations.is_empty());
    assert!(next.cbase_property_mutation_results.is_empty());

    api.sync_cbase_subscriptions(HashSet::from([project_id]));
    assert_eq!(
        api.take_cbase_subscription_change(),
        Some(HashSet::from([project_id]))
    );
    assert_eq!(api.take_cbase_subscription_change(), None);
}

#[test]
fn path_probes_are_deduplicated_and_published_by_request_order() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = backend_protocol::PathProbeScope::Task(TaskId::from_uuid(Uuid::from_u128(77)));
    api.request_path_probes(
        scope,
        vec!["src/lib.rs:8".into(), "src/lib.rs:8".into()],
        ui_core::host::Tick(0),
    );
    api.request_path_probes(scope, vec!["src/lib.rs:8".into()], ui_core::host::Tick(0));
    assert_eq!(
        api.drain_path_probes(ui_core::host::Tick(0))
            .remove(&scope)
            .unwrap(),
        vec!["src/lib.rs:8"]
    );
    api.publish_path_probes(
        scope,
        vec!["src/lib.rs:8".into()],
        vec![backend_protocol::PathProbe {
            exists: true,
            kind: Some("file".into()),
            absolute_path: Some("/repo/src/lib.rs".into()),
            root: Some("/repo".into()),
            relative_path: Some("src/lib.rs".into()),
            line: Some(8),
            column: None,
        }],
        ui_core::host::Tick(0),
    );
    let feed = feeds.take().unwrap();
    assert_eq!(
        feed.session
            .path_probes
            .get(&(scope, "src/lib.rs:8".into()))
            .and_then(Option::as_ref)
            .and_then(Option::as_ref)
            .and_then(|probe| probe.line),
        Some(8)
    );
}

#[test]
fn ses_27_failed_path_probes_retry_and_cached_misses_expire() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = PathProbeScope::Project(ProjectId(uuid::Uuid::from_u128(27)));
    api.request_path_probes(scope, vec!["new.md".into()], ui_core::host::Tick(0));
    api.drain_path_probes(ui_core::host::Tick(0));
    let revision = api.inner.lock().unwrap().ui.revision;
    api.fail_path_probes(scope, &["new.md".into()], ui_core::host::Tick(0));
    assert!(api.inner.lock().unwrap().ui.revision > revision);
    api.request_path_probes(scope, vec!["new.md".into()], ui_core::host::Tick(0));
    assert!(
        api.drain_path_probes(ui_core::host::Tick(0)).is_empty(),
        "a failed probe waits for its retry backoff"
    );
    assert!(
        !feeds
            .take()
            .unwrap()
            .session
            .path_probes
            .contains_key(&(scope, "new.md".into())),
        "a failed probe is not a confirmed miss"
    );
}

#[test]
fn refreshed_workspace_pages_keep_loaded_children_and_file_events_refresh_the_parent() {
    let (api, mut feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(904)));
    let directory: backend_protocol::ProjectEntry = serde_json::from_value(serde_json::json!({
        "type": "directory", "name": "src", "displayName": "src", "relativePath": "src"
    }))
    .unwrap();
    let file: backend_protocol::ProjectEntry = serde_json::from_value(serde_json::json!({
        "type": "file", "name": "note.md", "displayName": "note", "relativePath": "src/note.md"
    }))
    .unwrap();
    api.request_workspace_tree(scope, None, false);
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Ok(vec![directory.clone()]));
    api.request_workspace_tree(scope, Some("src".into()), false);
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Ok(vec![file]));
    api.request_workspace_tree(scope, None, true);
    let request = api.drain_workspace_tree_loads().pop().unwrap();
    api.publish_workspace_tree(request, Ok(vec![directory]));
    let feed = feeds.take().unwrap();
    let WorkspaceTreeState::Ready(tree) = &feed.workspace.trees[&scope] else {
        panic!("expected ready tree")
    };
    assert!(tree.node("src/note.md").is_some());
    assert_eq!(
        tree.unhydrated_expanded_directories(&HashSet::from(["src".into()])),
        ["src"]
    );
    api.refresh_workspace_tree_paths(scope, Some(vec!["src/new.md".into(), "src/note.md".into()]));
    let requests = api.drain_workspace_tree_loads();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].relative_path.as_deref(), Some("src"));
}

#[test]
fn attached_root_subscriptions_follow_mounted_trees_and_open_documents() {
    let (api, _feeds) = SharedApiState::new();
    let scope = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(905)));
    api.sync_attached_workspace_roots(
        scope,
        vec![crate::files_state::AttachedWorkspaceRoot {
            absolute_path: "/tmp/extra".into(),
            display_name: None,
        }],
    );
    assert!(api.attached_workspace_subscriptions().is_empty());
    api.sync_workspace_tree_subscription(Some(scope));
    assert_eq!(
        api.attached_workspace_subscriptions(),
        HashSet::from([(scope, "/tmp/extra".into())])
    );
    api.sync_workspace_tree_subscription(None);
    api.sync_open_document_subscriptions(HashSet::from([scope]));
    assert_eq!(api.attached_workspace_subscriptions().len(), 1);
    api.sync_open_document_subscriptions(HashSet::new());
    assert!(api.attached_workspace_subscriptions().is_empty());
}

#[test]
fn tree_entry_requests_include_metadata_for_visible_row_tooltips() {
    let query =
        crate::services::request_handlers::workspace_tree_entries_query(Some("notes".into()));
    assert_eq!(query.relative_path.as_deref(), Some("notes"));
    assert!(!query.recursive);
    assert_eq!(query.detail.as_deref(), Some("full"));
}

/// What the backend answers a document write that left the file at
/// `revision`.
fn document_written(content: &str, revision: &str) -> ui_core::host::Response {
    ui_core::host::Response {
        status: 200,
        content_type: Some("application/json".into()),
        revision: None,
        body: serde_json::to_vec(&serde_json::json!({
            "file": {
                "relative_path": "notes.md",
                "content": content,
                "size": content.len(),
                "truncated": false,
                "modified_at": null,
                "revision": revision,
            }
        }))
        .unwrap(),
    }
}

fn written_body(request: &ui_core::host::Request) -> (String, Option<String>) {
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    (
        body["content"].as_str().unwrap().to_owned(),
        body["expected_revision"].as_str().map(str::to_owned),
    )
}

fn notes_document(project: u128, disk_revision: Option<&str>) -> DocumentSession {
    let resource = FileResourceKey::new(
        WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(project))),
        "notes.md",
    )
    .unwrap();
    DocumentSession::new(resource, "v0", disk_revision.map(str::to_owned))
}

/// An edit made while the previous save is on its way, then the window
/// closing: the writer follows the first write with the newest text by
/// itself, and the window's flush waits for that second write. Nothing in
/// the window applies a result or asks for the follow-up.
#[test]
fn an_edit_during_a_write_is_written_before_the_closing_flush_settles() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let transport = ScriptedTransport::new();
    transport.hold.set(true);
    let client = backend::Backend::new(transport.clone());
    let (api, _feeds) = SharedApiState::new();
    let document = notes_document(61, Some("disk-0"));
    document.lock().buffer.replace_all("A");
    api.save_document(&document);
    crate::services::documents::start_writers(&client, &api);
    runtime.settle();
    assert_eq!(
        written_body(&transport.requests.borrow()[0]),
        ("A".into(), Some("disk-0".into()))
    );

    // B lands while A is out; the window closes, asks for every unsaved
    // document and waits. Its drivers stop: no writer is started again.
    document.lock().buffer.replace_all("AB");
    api.save_document(&document);
    let mut flushed = api.flush_writes();
    api.ui_state_flushed(api.ui_write_revision(), Ok(()));

    transport.answer(document_written("A", "disk-1"));
    runtime.settle();
    assert!(matches!(flushed.try_recv(), Ok(None)), "only A is on disk");
    assert_eq!(transport.requests.borrow().len(), 2);
    assert_eq!(
        written_body(&transport.requests.borrow()[1]),
        ("AB".into(), Some("disk-1".into())),
        "the follow-up expects the revision the first write left"
    );

    transport.answer(document_written("AB", "disk-2"));
    runtime.settle();
    assert!(matches!(flushed.try_recv(), Ok(Some(Ok(_)))));
    let state = document.lock();
    assert!(!state.has_unsaved_work());
    assert_eq!(state.disk_revision.as_deref(), Some("disk-2"));
}

/// A failed write fails the flush waiting for it and leaves the text
/// unsaved for the next save.
#[test]
fn a_failed_document_write_fails_the_flush_and_keeps_the_edit() {
    use super::scripted_transport::ScriptedTransport;
    let mut runtime = rt::testing::TestRuntime::new();
    let transport = ScriptedTransport::new();
    transport.hold.set(true);
    let client = backend::Backend::new(transport.clone());
    let (api, mut feeds) = SharedApiState::new();
    let document = notes_document(62, None);
    document.lock().buffer.replace_all("A");
    api.save_document(&document);
    let mut flushed = api.flush_writes();
    api.ui_state_flushed(api.ui_write_revision(), Ok(()));
    crate::services::documents::start_writers(&client, &api);
    runtime.settle();
    transport.answer(ui_core::host::Response {
        status: 507,
        content_type: None,
        revision: None,
        body: b"disk full".to_vec(),
    });
    runtime.settle();
    assert!(matches!(flushed.try_recv(), Ok(Some(Err(_)))));
    assert!(document.lock().buffer.is_dirty());
    assert!(document.lock().last_error().is_some());
    let feed = feeds.take().unwrap();
    assert_eq!(feed.document_write_results.len(), 1);
    assert!(feed.document_write_results[0].result.is_err());
}

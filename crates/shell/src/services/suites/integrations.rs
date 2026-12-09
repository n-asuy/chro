//! Images, composer suggestions, agents, MCP, gallery and other integration queues.

use super::*;

#[test]
fn image_upload_delete_and_result_queues_preserve_identity_and_are_one_shot() {
    let api = SharedApiState::new();
    let tab_id = Uuid::new_v4();
    let client_id = Uuid::new_v4();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    let first = PendingImageUpload {
        tab_id,
        client_id,
        target: ImageUploadTarget::Global,
        upload: ImageUploadMultipart {
            file_name: "old.png".into(),
            mime_type: Some("image/png".into()),
            bytes: vec![1],
        },
    };
    let latest = PendingImageUpload {
        tab_id,
        client_id,
        target: ImageUploadTarget::Task(task_id),
        upload: ImageUploadMultipart {
            file_name: "latest.png".into(),
            mime_type: Some("image/png".into()),
            bytes: vec![2, 3],
        },
    };
    api.request_image_upload(first);
    api.request_image_upload(latest.clone());
    assert_eq!(api.drain_image_uploads(), [latest]);
    assert!(api.drain_image_uploads().is_empty());

    let image_id = Uuid::new_v4();
    api.request_image_delete(image_id);
    api.request_image_delete(image_id);
    assert_eq!(api.drain_image_deletes(), [image_id]);
    assert!(api.drain_image_deletes().is_empty());

    let image = ImageResponse {
        id: image_id,
        file_path: "/uploads/latest.png".into(),
        original_name: "latest.png".into(),
        mime_type: Some("image/png".into()),
        size_bytes: 2,
        hash: "sha256".into(),
        created_at: "2026-08-01T00:00:00Z".parse().unwrap(),
        updated_at: "2026-08-01T00:00:00Z".parse().unwrap(),
    };
    api.publish_image_upload_result(ImageUploadResult {
        tab_id,
        client_id,
        result: Ok(image.clone()),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        feed.image_upload_results,
        [ImageUploadResult {
            tab_id,
            client_id,
            result: Ok(image),
        }]
    );
    assert!(api.ui_feed_if_newer(feed.revision).is_none());
}

#[test]
fn image_metadata_requests_are_scoped_deduplicated_and_cached_in_the_feed() {
    let api = SharedApiState::new();
    api.request_image_metadata("https://example.com/external.png".into());
    assert!(api.drain_image_metadata().is_empty());

    let path = ".chro-context/preview.png".to_string();
    api.request_image_metadata(path.clone());
    api.request_image_metadata(path.clone());
    assert_eq!(api.drain_image_metadata(), std::slice::from_ref(&path));
    assert!(api.drain_image_metadata().is_empty());

    let loading = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        loading.image_metadata.get(&path),
        Some(&ImageMetadataState::Loading)
    );
    let metadata = backend_protocol::ImageMetadataResponse {
        exists: true,
        id: Some(Uuid::new_v4()),
        path: Some(path.clone()),
        proxy_url: Some("http://127.0.0.1:31337/rpc/images/id/file".into()),
        file_name: Some("preview.png".into()),
        size_bytes: Some(42),
        format: Some("png".into()),
    };
    api.publish_image_metadata(path.clone(), ImageMetadataState::Ready(metadata.clone()));
    let ready = api.ui_feed_if_newer(loading.revision).unwrap();
    assert_eq!(
        ready.image_metadata.get(&path),
        Some(&ImageMetadataState::Ready(metadata))
    );
    api.request_image_metadata(path);
    assert!(api.drain_image_metadata().is_empty());
}

#[test]
fn composer_suggestion_requests_coalesce_per_tab_and_results_are_one_shot() {
    let api = SharedApiState::new();
    let tab_id = Uuid::new_v4();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let old = ComposerSuggestionRequest {
        tab_id,
        generation: 1,
        kind: ComposerSuggestionKind::At,
        query: "s".into(),
        project_id: Some(project_id),
        workspace_path: Some("/repo".into()),
        load_skills: true,
    };
    let latest = ComposerSuggestionRequest {
        generation: 2,
        kind: ComposerSuggestionKind::Skill,
        query: "ship".into(),
        ..old.clone()
    };
    api.request_composer_suggestions(old);
    api.request_composer_suggestions(latest.clone());
    assert_eq!(api.drain_composer_suggestions(), vec![latest.clone()]);
    assert!(api.drain_composer_suggestions().is_empty());

    api.publish_composer_suggestions(ComposerSuggestionResult {
        tab_id,
        generation: latest.generation,
        kind: latest.kind,
        result: Err("offline".into()),
    });
    let first = api.ui_feed_if_newer(0).expect("result revises feed");
    assert_eq!(first.composer_suggestion_results.len(), 1);
    api.publish_backend(backend_tick(5));
    let second = api.ui_feed_if_newer(first.revision).unwrap();
    assert!(second.composer_suggestion_results.is_empty());
}

#[test]
fn project_branch_requests_coalesce_per_tab_and_results_are_one_shot() {
    let api = SharedApiState::new();
    let tab_id = Uuid::new_v4();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let old = ProjectBranchesRequest {
        initialize_git: false,
        tab_id,
        generation: 1,
        project_id: Some(project_id),
        workspace_path: None,
    };
    let latest = ProjectBranchesRequest {
        generation: 2,
        ..old.clone()
    };
    api.request_project_branches(old);
    api.request_project_branches(latest.clone());
    assert_eq!(api.drain_project_branches(), vec![latest.clone()]);
    assert!(api.drain_project_branches().is_empty());

    let response = BranchListResponse {
        branches: vec![backend_protocol::BranchInfo {
            name: "main".into(),
            is_current: true,
            is_remote: false,
            last_commit_timestamp: None,
        }],
        is_repository: true,
        default_branch: Some("main".into()),
    };
    api.publish_project_branches(ProjectBranchesResult {
        tab_id,
        generation: latest.generation,
        project_id: Some(project_id),
        result: Ok(response.clone()),
    });
    let first = api.ui_feed_if_newer(0).expect("result revises feed");
    assert_eq!(
        first.project_branches_results,
        vec![ProjectBranchesResult {
            tab_id,
            generation: latest.generation,
            project_id: Some(project_id),
            result: Ok(response),
        }]
    );
    api.publish_backend(backend_tick(6));
    let second = api.ui_feed_if_newer(first.revision).unwrap();
    assert!(second.project_branches_results.is_empty());
}

#[test]
fn cli_status_refresh_is_single_flight_and_publishes_each_terminal_state() {
    let api = SharedApiState::new();
    assert!(api.request_cli_status());
    assert!(!api.request_cli_status());
    assert!(api.drain_cli_status_refresh());
    assert!(!api.drain_cli_status_refresh());

    let loading = api.ui_feed_if_newer(0).expect("loading revises the feed");
    assert_eq!(loading.cli_status, CliStatusState::Loading(None));

    let response = CliStatusResponse {
        agents: vec![backend_protocol::CliStatus {
            name: "codex".into(),
            found: true,
            path: Some("/opt/homebrew/bin/codex".into()),
            source: Some("path".into()),
            version: Some("codex 1.2.3".into()),
            install_hint: "Install Codex".into(),
        }],
        server_version: "0.1.47".into(),
        latest_release: Some("v0.1.48".into()),
        update_available: true,
    };
    api.publish_cli_status(Ok(response.clone()));
    let ready = api
        .ui_feed_if_newer(loading.revision)
        .expect("ready revises the feed");
    assert_eq!(ready.cli_status, CliStatusState::Ready(response.clone()));

    assert!(api.request_cli_status());
    assert!(api.drain_cli_status_refresh());
    api.publish_cli_status(Err("probe failed".into()));
    let failed = api
        .ui_feed_if_newer(ready.revision)
        .expect("failure revises the feed");
    assert_eq!(
        failed.cli_status,
        CliStatusState::Failed {
            last_good: Some(response),
            error: "probe failed".into(),
        }
    );
}

#[test]
fn executor_install_probe_is_single_flight_and_retains_last_good_detection() {
    let api = SharedApiState::new();
    assert!(api.request_executor_install_status());
    assert!(!api.request_executor_install_status());
    assert!(api.drain_executor_install_status_refresh());
    assert!(!api.drain_executor_install_status_refresh());

    let loading = api.ui_feed_if_newer(0).expect("loading revises the feed");
    assert_eq!(
        loading.executor_install_status,
        ExecutorInstallStatusState::Loading(None)
    );

    let info = |command: &str, installed: bool, version: Option<&str>| {
        backend_protocol::ExecutorInstallInfo {
            installed,
            command: command.into(),
            resolved_path: installed.then(|| format!("/usr/bin/{command}")),
            detected_version: version.map(str::to_owned),
        }
    };
    let response = ExecutorInstallStatusResult {
        claude_code: info("claude", true, Some("2.1.3")),
        codex: info("codex", false, None),
        pi: info("pi", true, Some("0.42.0")),
        gemini: info("gemini", true, Some("0.50.0")),
        grok: info("grok", false, None),
        antigravity: info("agy", false, None),
        hermes: info("hermes", false, None),
        git: info("git", true, Some("2.50.1")),
    };
    api.publish_executor_install_status(Ok(response.clone()));
    let ready = api
        .ui_feed_if_newer(loading.revision)
        .expect("ready revises the feed");
    assert_eq!(
        ready.executor_install_status,
        ExecutorInstallStatusState::Ready(response.clone())
    );

    assert!(api.request_executor_install_status());
    assert!(api.drain_executor_install_status_refresh());
    api.publish_executor_install_status(Err("probe failed".into()));
    let failed = api
        .ui_feed_if_newer(ready.revision)
        .expect("failure revises the feed");
    assert_eq!(
        failed.executor_install_status,
        ExecutorInstallStatusState::Failed {
            last_good: Some(response),
            error: "probe failed".into(),
        }
    );
}

#[test]
fn executor_profile_updates_are_single_flight_and_replace_the_catalog_atomically() {
    let api = SharedApiState::new();
    let initial: ExecutorProfileEnvelope = serde_json::from_value(serde_json::json!({
        "profile": {"executor": "CODEX", "variant": "DEFAULT"},
        "profiles": {"executors": {"CODEX": {"DEFAULT": {"CODEX": {}}}}}
    }))
    .unwrap();
    api.publish_executor_catalog(ExecutorCatalogState::Ready {
        envelope: initial,
        pi_models: Vec::new(),
        agent_models: server_contract::model_catalog::bundled_models(),
    });

    let request = UpdateExecutorProfileRequest {
        executor: Some(backend_protocol::BaseCodingAgent::ClaudeCode),
        variant: Some(None),
        ..Default::default()
    };
    assert!(api.request_executor_profile_update(request.clone()));
    assert!(!api.request_executor_profile_update(request.clone()));
    assert_eq!(api.drain_executor_profile_update(), Some(request));
    let saving = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(
        saving.executor_profile_update,
        ExecutorProfileUpdateState::Saving
    );

    let updated: ExecutorProfileEnvelope = serde_json::from_value(serde_json::json!({
        "profile": {"executor": "CLAUDE_CODE", "variant": null},
        "profiles": {"executors": {"CLAUDE_CODE": {"DEFAULT": {"CLAUDE_CODE": {}}}}}
    }))
    .unwrap();
    api.publish_executor_profile_update(Ok(updated.clone()));
    let ready = api.ui_feed_if_newer(saving.revision).unwrap();
    assert_eq!(
        ready.executor_profile_update,
        ExecutorProfileUpdateState::Idle
    );
    assert!(matches!(
        ready.executor_catalog,
        ExecutorCatalogState::Ready { envelope, .. } if envelope == updated
    ));
}

#[test]
fn skills_panel_requests_coalesce_and_results_are_one_shot() {
    let api = SharedApiState::new();
    api.request_skills_panel(SkillsPanelRequest {
        generation: 1,
        workspace_path: Some("/old".into()),
    });
    let newest = SkillsPanelRequest {
        generation: 2,
        workspace_path: Some("/repo".into()),
    };
    api.request_skills_panel(newest.clone());
    assert_eq!(api.drain_skills_panel(), Some(newest.clone()));
    assert_eq!(api.drain_skills_panel(), None);

    api.publish_skills_panel(SkillsPanelResult {
        generation: newest.generation,
        workspace_path: newest.workspace_path,
        result: Ok(Vec::new()),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.skills_panel_results.len(), 1);
    api.publish_backend(backend_tick(7));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.skills_panel_results.is_empty());
}

#[test]
fn gallery_requests_coalesce_per_scope_and_results_are_one_shot() {
    let api = SharedApiState::new();
    let project = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(501)));
    let run = WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(502)));
    api.request_gallery(project, 1);
    api.request_gallery(project, 2);
    api.request_gallery(run, 1);
    let mut pending = api.drain_gallery_loads();
    pending.sort_by_key(|(_, generation)| *generation);
    assert_eq!(pending.len(), 2);
    assert!(pending.contains(&(project, 2)));
    assert!(pending.contains(&(run, 1)));

    api.publish_gallery(GalleryResult {
        scope: project,
        generation: 2,
        result: Ok(backend_protocol::MediaEnvelope {
            items: vec![backend_protocol::MediaItem {
                relative_path: "assets/hero.png".into(),
                kind: "image".into(),
                size: Some(42),
                modified_at: None,
            }],
            truncated: false,
        }),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.gallery_results.len(), 1);
    api.publish_backend(backend_tick(8));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.gallery_results.is_empty());
}

#[test]
fn gallery_video_thumbnail_requests_coalesce_and_results_are_one_shot() {
    let api = SharedApiState::new();
    let project = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(511)));
    let run = WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(512)));
    api.request_gallery_video_thumbnail(project, "clips/demo.mp4".into());
    api.request_gallery_video_thumbnail(project, "clips/demo.mp4".into());
    api.request_gallery_video_thumbnail(run, "clips/demo.mp4".into());

    let mut pending = api.drain_gallery_video_thumbnails();
    pending.sort_by(|left, right| format!("{:?}", left).cmp(&format!("{:?}", right)));
    assert_eq!(pending.len(), 2);
    assert!(pending.contains(&(project, "clips/demo.mp4".into())));
    assert!(pending.contains(&(run, "clips/demo.mp4".into())));
    assert!(api.drain_gallery_video_thumbnails().is_empty());

    api.publish_gallery_video_thumbnail(GalleryVideoThumbnailResult {
        scope: project,
        relative_path: "clips/demo.mp4".into(),
        result: Ok(vec![0x89, b'P', b'N', b'G']),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert!(matches!(
        feed.gallery_video_thumbnail_results.as_slice(),
        [GalleryVideoThumbnailResult {
            scope,
            relative_path,
            result: Ok(bytes),
        }] if *scope == project
            && relative_path == "clips/demo.mp4"
            && bytes == &[0x89, b'P', b'N', b'G']
    ));
    api.publish_backend(backend_tick(9));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.gallery_video_thumbnail_results.is_empty());
}

#[test]
fn gallery_event_subscriptions_track_exact_open_scopes_and_generations() {
    let api = SharedApiState::new();
    let project = WorkspaceScope::Project(ProjectId::from_uuid(Uuid::from_u128(521)));
    let run = WorkspaceScope::Run(RunId::from_uuid(Uuid::from_u128(522)));
    let initial = HashMap::from([(project, 3), (run, 7)]);

    api.sync_gallery_subscriptions(initial.clone());
    assert_eq!(
        api.take_gallery_subscription_change(),
        Some(initial.clone())
    );
    assert_eq!(api.take_gallery_subscription_change(), None);
    api.sync_gallery_subscriptions(initial);
    assert_eq!(api.take_gallery_subscription_change(), None);

    let refreshed = HashMap::from([(project, 4)]);
    api.sync_gallery_subscriptions(refreshed.clone());
    assert_eq!(api.take_gallery_subscription_change(), Some(refreshed));
}

#[test]
fn mcp_requests_coalesce_by_operation_and_results_are_one_shot() {
    let api = SharedApiState::new();
    api.request_mcp_config(McpConfigRequest {
        generation: 1,
        executor: backend_protocol::BaseCodingAgent::ClaudeCode,
    });
    let newest = McpConfigRequest {
        generation: 2,
        executor: backend_protocol::BaseCodingAgent::Codex,
    };
    api.request_mcp_config(newest.clone());
    assert_eq!(api.drain_mcp_config(), Some(newest));
    assert_eq!(api.drain_mcp_config(), None);

    let save = McpSaveRequest {
        generation: 3,
        executor: backend_protocol::BaseCodingAgent::Codex,
        servers: serde_json::json!({"docs": {"command": "docs-mcp"}}),
    };
    api.request_mcp_save(save.clone());
    assert_eq!(api.drain_mcp_save(), Some(save));

    let status = McpStatusRequest {
        generation: 4,
        executor: backend_protocol::BaseCodingAgent::ClaudeCode,
    };
    api.request_mcp_status(status.clone());
    assert_eq!(api.drain_mcp_status(), Some(status));

    api.publish_mcp_config(McpConfigResult {
        generation: 2,
        executor: backend_protocol::BaseCodingAgent::Codex,
        result: Err("fixture".into()),
    });
    api.publish_mcp_save(McpSaveResult {
        generation: 3,
        executor: backend_protocol::BaseCodingAgent::Codex,
        result: Err("fixture".into()),
    });
    api.publish_mcp_status(McpStatusResult {
        generation: 4,
        executor: backend_protocol::BaseCodingAgent::ClaudeCode,
        result: Err("fixture".into()),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.mcp_config_results.len(), 1);
    assert_eq!(feed.mcp_save_results.len(), 1);
    assert_eq!(feed.mcp_status_results.len(), 1);
    api.publish_backend(backend_tick(11));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.mcp_config_results.is_empty());
    assert!(next.mcp_save_results.is_empty());
    assert!(next.mcp_status_results.is_empty());
}

#[test]
fn pi_credential_requests_are_coalesced_redacted_and_results_are_one_shot() {
    let api = SharedApiState::new();
    api.request_pi_credentials(PiCredentialsRequest { generation: 1 });
    api.request_pi_credentials(PiCredentialsRequest { generation: 2 });
    assert_eq!(
        api.drain_pi_credentials(),
        Some(PiCredentialsRequest { generation: 2 })
    );
    assert_eq!(api.drain_pi_credentials(), None);

    let mutation = PiCredentialMutationRequest::Set {
        generation: 2,
        provider: "openrouter".into(),
        key: "write-only-secret".into(),
    };
    assert!(!format!("{mutation:?}").contains("write-only-secret"));
    api.request_pi_credential_mutation(mutation.clone());
    assert_eq!(api.drain_pi_credential_mutation(), Some(mutation));

    api.publish_pi_credentials(PiCredentialsResult {
        generation: 2,
        result: Ok(vec![backend_protocol::PiCredentialInfo {
            provider: "openrouter".into(),
            kind: "api_key".into(),
        }]),
    });
    api.publish_pi_credential_mutation(PiCredentialMutationResult {
        generation: 2,
        provider: "openrouter".into(),
        kind: PiCredentialMutationKind::Set,
        result: Ok(backend_protocol::PiCredentialMutationResult {
            ok: true,
            message: None,
        }),
    });
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.pi_credentials_results.len(), 1);
    assert_eq!(feed.pi_credential_mutation_results.len(), 1);
    api.publish_backend(backend_tick(12));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.pi_credentials_results.is_empty());
    assert!(next.pi_credential_mutation_results.is_empty());
}

#[test]
fn merge_and_worktree_requests_coalesce_and_results_are_one_shot() {
    let api = SharedApiState::new();

    api.request_merge_settings(MergeSettingsRequest { generation: 1 });
    api.request_merge_settings(MergeSettingsRequest { generation: 2 });
    assert_eq!(
        api.drain_merge_settings(),
        Some(MergeSettingsRequest { generation: 2 })
    );
    assert_eq!(api.drain_merge_settings(), None);

    let merge_save = MergeSettingsSaveRequest {
        generation: 3,
        merge_commit_template: Some("Merge {{title}}".into()),
    };
    api.request_merge_settings_save(merge_save.clone());
    assert_eq!(api.drain_merge_settings_save(), Some(merge_save));

    api.request_worktree_diagnostics(WorktreeDiagnosticsRequest { generation: 4 });
    api.request_worktree_diagnostics(WorktreeDiagnosticsRequest { generation: 5 });
    assert_eq!(
        api.drain_worktree_diagnostics(),
        Some(WorktreeDiagnosticsRequest { generation: 5 })
    );
    assert_eq!(api.drain_worktree_diagnostics(), None);

    let cleanup = WorktreeCleanupRequest {
        generation: 6,
        paths: Some(vec!["/tmp/chro/worktrees/old".into()]),
    };
    api.request_worktree_cleanup(cleanup.clone());
    assert_eq!(api.drain_worktree_cleanup(), Some(cleanup));

    api.request_feature_flags(FeatureFlagsRequest { generation: 7 });
    api.request_feature_flags(FeatureFlagsRequest { generation: 8 });
    assert_eq!(
        api.drain_feature_flags(),
        Some(FeatureFlagsRequest { generation: 8 })
    );
    assert_eq!(api.drain_feature_flags(), None);

    api.publish_merge_settings(MergeSettingsResult {
        generation: 2,
        result: Ok(backend_protocol::MergeSettingsEnvelope {
            merge_commit_template: "Merge {{title}}".into(),
        }),
    });
    api.publish_merge_settings_save(MergeSettingsSaveResult {
        generation: 3,
        result: Ok(backend_protocol::MergeSettingsEnvelope {
            merge_commit_template: "Merge {{title}}".into(),
        }),
    });
    api.publish_worktree_diagnostics(WorktreeDiagnosticsResult {
        generation: 5,
        result: Ok(WorktreeDiagnosticsPayload {
            info: backend_protocol::WorktreeInfoResponse {
                base_dir: "/tmp/chro/worktrees".into(),
                entries: Vec::new(),
            },
            sizes: WorktreeSizesState::Ready(backend_protocol::WorktreeSizesResponse {
                sizes: HashMap::new(),
                total_size_bytes: 0,
            }),
        }),
    });
    api.publish_worktree_cleanup(WorktreeCleanupResult {
        generation: 6,
        result: Ok(backend_protocol::CleanupWorktreesResponse {
            deleted_count: 1,
            deleted_paths: vec!["/tmp/chro/worktrees/old".into()],
            freed_bytes: 4096,
        }),
    });
    api.publish_feature_flags(FeatureFlagsResult {
        generation: 8,
        result: Err("fixture".into()),
    });

    let feed = api.ui_feed_if_newer(0).unwrap();
    assert_eq!(feed.merge_settings_results.len(), 1);
    assert_eq!(feed.merge_settings_save_results.len(), 1);
    assert_eq!(feed.worktree_diagnostics_results.len(), 1);
    assert_eq!(feed.worktree_cleanup_results.len(), 1);
    assert_eq!(feed.feature_flags_results.len(), 1);

    api.publish_backend(backend_tick(13));
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.merge_settings_results.is_empty());
    assert!(next.merge_settings_save_results.is_empty());
    assert!(next.worktree_diagnostics_results.is_empty());
    assert!(next.worktree_cleanup_results.is_empty());
    assert!(next.feature_flags_results.is_empty());
}

#[test]
fn model_catalog_refresh_is_coalesced_and_failures_preserve_last_good() {
    let api = SharedApiState::new();
    let envelope: ExecutorProfileEnvelope = serde_json::from_value(serde_json::json!({
        "profile": {"executor":"CODEX", "variant":"DEFAULT"},
        "profiles": {"executors":{"CODEX":{"DEFAULT":{"CODEX":{}}}}}
    }))
    .unwrap();
    let catalog = server_contract::model_catalog::bundled_models();
    api.publish_executor_catalog(ExecutorCatalogState::Ready {
        envelope,
        pi_models: Vec::new(),
        agent_models: catalog.clone(),
    });
    api.request_agent_models_refresh();
    api.request_agent_models_refresh();
    assert!(api.drain_agent_models_refresh());
    assert!(!api.drain_agent_models_refresh());
    api.request_agent_models_refresh();
    assert!(!api.drain_agent_models_refresh());
    api.publish_agent_models(Vec::new());
    assert!(api.drain_agent_models_refresh());
    api.publish_agent_models(Vec::new());
    assert!(!api.drain_agent_models_refresh());
    assert!(matches!(api.ui_feed_if_newer(0).unwrap().executor_catalog,
        ExecutorCatalogState::Ready { agent_models, .. } if agent_models == catalog));
}

#[test]
fn launch_settings_bridge_delivers_refusals_once_and_wakes_the_feed() {
    let api = SharedApiState::new();
    let before = api.ui_feed_if_newer(u64::MAX).unwrap().revision;
    api.request_launch_settings(crate::agent_launch_settings::LaunchRequest {
        generation: 7,
        body: Some(serde_json::json!({"executor":"GEMINI","args":"--model x"})),
    });
    let requests = api.drain_launch_settings();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].body.as_ref().unwrap()["executor"], "GEMINI");
    assert!(api.drain_launch_settings().is_empty());
    api.publish_launch_settings(crate::agent_launch_settings::LaunchResult {
        generation: 7,
        body: requests[0].body.clone(),
        result: Err("{\"error\":{\"code\":\"reserved_flag\",\"flag\":\"--model\"}}".into()),
    });
    let feed = api.ui_feed_if_newer(u64::MAX).unwrap();
    assert!(feed.revision > before);
    assert_eq!(feed.launch_results.len(), 1);
    assert_eq!(feed.launch_results[0].generation, 7);
    assert!(api
        .ui_feed_if_newer(u64::MAX)
        .unwrap()
        .launch_results
        .is_empty());
}

#[test]
fn cdp_browser_state_reconciles_sessions_and_delivers_only_the_latest_frame_once() {
    let api = SharedApiState::new();
    let tab_id = Uuid::from_u128(77);
    let spec = CdpBrowserSpec {
        initial_url: Some("https://example.com".into()),
        headless: true,
        restart_nonce: 0,
    };
    api.sync_cdp_browser_sessions(HashMap::from([(tab_id, spec.clone())]));
    assert_eq!(
        api.take_cdp_browser_desired_change(),
        Some(HashMap::from([(tab_id, spec)]))
    );
    api.request_cdp_browser_command(tab_id, backend_protocol::BrowserInboundFrame::ListTabs);
    assert!(matches!(
        api.drain_cdp_browser_commands().as_slice(),
        [CdpBrowserCommand {
            tab_id: command_tab,
            command: backend_protocol::BrowserInboundFrame::ListTabs,
        }] if *command_tab == tab_id
    ));

    api.publish_cdp_browser_event(
        tab_id,
        backend_protocol::BrowserStreamEvent::Connected { reconnected: false },
    );
    api.publish_cdp_browser_event(
        tab_id,
        backend_protocol::BrowserStreamEvent::State(backend_protocol::PageState {
            target_id: "target-1".into(),
            url: "https://example.com/live".into(),
            title: "Example".into(),
        }),
    );
    let metadata = backend_protocol::ScreencastMetadata {
        offset_top: 0.0,
        page_scale_factor: 1.0,
        device_width: 800.0,
        device_height: 600.0,
        scroll_offset_x: 0.0,
        scroll_offset_y: 0.0,
    };
    for data in ["older", "latest"] {
        api.publish_cdp_browser_event(
            tab_id,
            backend_protocol::BrowserStreamEvent::Frame {
                data: data.into(),
                metadata: metadata.clone(),
            },
        );
    }
    let feed = api.ui_feed_if_newer(0).unwrap();
    assert!(matches!(
        feed.cdp_browser_statuses.get(&tab_id),
        Some(CdpBrowserStatus {
            state: CdpBrowserConnectionState::Open,
            page: Some(page),
            ..
        }) if page.url == "https://example.com/live"
    ));
    assert!(matches!(
        feed.cdp_browser_frames.as_slice(),
        [CdpBrowserFrame { data, .. }] if data == "latest"
    ));

    api.publish_cdp_browser_event(
        tab_id,
        backend_protocol::BrowserStreamEvent::Tabs(Vec::new()),
    );
    let next = api.ui_feed_if_newer(feed.revision).unwrap();
    assert!(next.cdp_browser_frames.is_empty());

    api.sync_cdp_browser_sessions(HashMap::new());
    let removed = api.ui_feed_if_newer(next.revision).unwrap();
    assert!(!removed.cdp_browser_statuses.contains_key(&tab_id));
}

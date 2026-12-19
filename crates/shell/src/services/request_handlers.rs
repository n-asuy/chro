use std::sync::Arc;

use super::backend::Backend;
use backend_protocol::{ProjectEntriesQuery, SetPropertyRequest};

use super::composer_suggestions::load_composer_suggestions;
use super::review::{execute_review_action, load_review_snapshot};
use super::workspace_files::run_workspace_file_operation;
use super::{
    rt, ComposerSuggestionResult, FeatureFlagsResult, GalleryResult, GalleryVideoThumbnailResult,
    ImageMetadataState, ImageUploadResult, ImageUploadTarget, McpConfigResult, McpSaveResult,
    McpStatusResult, MergeSettingsResult, MergeSettingsSaveResult, PiCredentialMutationKind,
    PiCredentialMutationRequest, PiCredentialMutationResult, PiCredentialsResult,
    ProjectBranchesResult, SharedApiState, SkillsPanelResult, WorktreeCleanupResult,
    WorktreeDiagnosticsPayload, WorktreeDiagnosticsResult, WorktreeSizesState,
};
use crate::search_suggestions::FOLDER_SUGGESTION_LIMIT;

pub(super) fn workspace_tree_entries_query(relative_path: Option<String>) -> ProjectEntriesQuery {
    ProjectEntriesQuery {
        relative_path,
        recursive: false,
        detail: Some("full".into()),
    }
}

pub(super) async fn drain_workspace_requests(
    client: &Backend,
    host: &super::backend_drivers::DriverHost,
    api: &SharedApiState,
) {
    super::documents::start_writers(client, api);
    if api.drain_agent_models_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let mut models = client.agent_models(true).await.unwrap_or_default();
            models.extend(client.antigravity_models().await.unwrap_or_default());
            api.publish_agent_models(models);
        });
    }
    for request in api.drain_workspace_tree_loads() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let query = workspace_tree_entries_query(request.relative_path.clone());
            let result = if let Some(path) = request
                .relative_path
                .as_deref()
                .filter(|path| std::path::Path::new(path).is_absolute())
            {
                client
                    .list_attached_workspace_entries(path, false)
                    .await
                    .map(|mut envelope| {
                        fn rebase(entries: &mut [backend_protocol::ProjectEntry], root: &str) {
                            for entry in entries {
                                entry.relative_path = format!(
                                    "{}/{}",
                                    root.trim_end_matches('/'),
                                    entry.relative_path.trim_start_matches('/')
                                );
                                if let Some(children) = &mut entry.children {
                                    rebase(children, root);
                                }
                            }
                        }
                        rebase(&mut envelope.entries, path);
                        envelope.entries
                    })
            } else {
                client
                    .list_workspace_entries(request.scope, &query)
                    .await
                    .map(|envelope| envelope.entries)
            }
            .map_err(|error| error.to_string());
            api.publish_workspace_tree(request, result);
        });
    }

    for request in api.drain_file_document_loads() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = if let Some(root) = &request.resource.workspace_root {
                let relative = std::path::Path::new(&request.resource.relative_path)
                    .strip_prefix(root)
                    .unwrap_or_else(|_| std::path::Path::new(""));
                client
                    .read_attached_workspace_file(root, &relative.to_string_lossy())
                    .await
            } else {
                client
                    .read_workspace_file(
                        request.resource.scope,
                        request.resource.relative_path.clone(),
                    )
                    .await
            }
            .map(|envelope| envelope.file)
            .map_err(|error| error.to_string());
            api.publish_file_document(request, result);
        });
    }

    for request in api.drain_cbase_queries() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .query_cbase(request.project_id, &request.request)
                .await
                .map_err(|error| error.to_string());
            api.publish_cbase_query(request, result);
        });
    }

    for request in api.drain_cbase_persists() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .persist_cbase(request.project_id, &request.request)
                .await
                .map_err(|error| error.to_string());
            api.publish_cbase_persist(request, result);
        });
    }

    for request in api.drain_cbase_property_mutations() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = async {
                let source = client
                    .read_workspace_file(
                        backend_protocol::WorkspaceScope::Project(request.project_id),
                        &request.file_path,
                    )
                    .await?;
                let expected_revision = source.file.revision.ok_or_else(|| {
                    anyhow::anyhow!("row file has no revision; reload before editing")
                })?;
                client
                    .set_cbase_property(
                        request.project_id,
                        &SetPropertyRequest {
                            expected_revision: Some(expected_revision),
                            file_path: request.file_path.clone(),
                            key: request.key.clone(),
                            value: request.value.clone(),
                        },
                    )
                    .await
            }
            .await
            .map_err(|error| error.to_string());
            api.publish_cbase_property_mutation(request, result);
        });
    }

    for request in api.drain_project_searches() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .search_project(
                    request.project_id,
                    &backend_protocol::ProjectSearchQuery {
                        files_only: None,
                        q: request.query.clone(),
                        mode: None,
                        kind: Some("content".into()),
                        case: request.match_case.then(|| "sensitive".into()),
                        sort: Some(request.sort.wire().into()),
                        limit: Some(50),
                    },
                )
                .await
                .map_err(|error| error.to_string());
            api.publish_project_search(request, result);
        });
    }

    for request in api.drain_project_folder_suggestions() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .search_project(
                    request.project_id,
                    &backend_protocol::ProjectSearchQuery {
                        files_only: None,
                        q: request.partial.clone(),
                        mode: None,
                        kind: Some("folder".into()),
                        case: None,
                        sort: None,
                        limit: Some(FOLDER_SUGGESTION_LIMIT),
                    },
                )
                .await
                .map(|response| response.results)
                .map_err(|error| error.to_string());
            api.publish_project_folder_suggestions(request, result);
        });
    }

    for request in api.drain_editor_link_searches() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = async {
                let mut resolved = client
                    .resolve_workspace_file(request.resource.scope, &request.query)
                    .await?;
                if resolved.relative_path.is_none() && request.create_on_miss {
                    if let backend_protocol::WorkspaceScope::Project(project_id) =
                        request.resource.scope
                    {
                        let name = request.query.trim_start_matches('/');
                        let path = if name.ends_with(".md") {
                            name.to_string()
                        } else {
                            format!("{name}.md")
                        };
                        crate::files_state::validate_canonical_workspace_relative_path(&path)
                            .map_err(anyhow::Error::msg)?;
                        client
                            .write_project_file(
                                project_id,
                                &backend_protocol::WriteProjectFileRequest {
                                    relative_path: path.clone(),
                                    content: String::new(),
                                    expected_revision: None,
                                },
                            )
                            .await?;
                        resolved.relative_path = Some(path);
                    }
                }
                Ok::<_, anyhow::Error>(resolved)
            }
            .await
            .map_err(|error| error.to_string());
            api.publish_editor_link_search(request, result);
        });
    }

    for request in api.drain_workspace_file_operations() {
        let client = client.clone();
        let api = api.clone();
        let interaction = host.interaction.clone();
        rt::spawn(async move {
            let result = run_workspace_file_operation(
                &client,
                &*interaction,
                &request.operation,
                Some((&api, request.id)),
            )
            .await;
            api.publish_workspace_file_operation(request, result);
        });
    }

    for pending in api.drain_image_uploads() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = match pending.target {
                ImageUploadTarget::Global => client.upload_image(&pending.upload).await,
                ImageUploadTarget::Task(task_id) => {
                    client.upload_task_image(task_id, &pending.upload).await
                }
                ImageUploadTarget::Run(run_id) => {
                    client.upload_run_image(run_id, &pending.upload).await
                }
            }
            .map(|envelope| envelope.image)
            .map_err(|error| error.to_string());
            api.publish_image_upload_result(ImageUploadResult {
                tab_id: pending.tab_id,
                client_id: pending.client_id,
                result,
            });
        });
    }
    for image_id in api.drain_image_deletes() {
        let client = client.clone();
        rt::spawn(async move {
            if let Err(error) = client.delete_image(image_id).await {
                tracing::warn!(target: "backend", %image_id, %error, "uploaded image delete failed");
            }
        });
    }
    for path in api.drain_image_metadata() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            // The proxy URL stays server-relative: shared UI reads it
            // through the host transport.
            let state = match client.image_metadata(path.clone()).await {
                Ok(metadata) => ImageMetadataState::Ready(metadata),
                Err(error) => ImageMetadataState::Failed(error.to_string()),
            };
            api.publish_image_metadata(path, state);
        });
    }
}

pub(super) async fn drain_integration_requests(
    client: &Backend,
    host: &super::backend_drivers::DriverHost,
    api: &SharedApiState,
    gallery_video_thumbnail_slots: &Arc<rt::sync::Semaphore>,
) {
    for request in api.drain_composer_suggestions() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = load_composer_suggestions(&client, &request)
                .await
                .map_err(|error| error.to_string());
            api.publish_composer_suggestions(ComposerSuggestionResult {
                tab_id: request.tab_id,
                generation: request.generation,
                kind: request.kind,
                result,
            });
        });
    }

    if let Some(request) = api.drain_skills_panel() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .list_skills(request.workspace_path.clone())
                .await
                .map(|envelope| envelope.skills)
                .map_err(|error| error.to_string());
            api.publish_skills_panel(SkillsPanelResult {
                generation: request.generation,
                workspace_path: request.workspace_path,
                result,
            });
        });
    }

    for (scope, generation) in api.drain_gallery_loads() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .list_workspace_media(scope, &backend_protocol::MediaQuery { limit: Some(2000) })
                .await
                .map_err(|error| error.to_string());
            api.publish_gallery(GalleryResult {
                scope,
                generation,
                result,
            });
        });
    }

    for (scope, relative_path) in api.drain_gallery_video_thumbnails() {
        let client = client.clone();
        let api = api.clone();
        let slots = gallery_video_thumbnail_slots.clone();
        let media = host.media.clone();
        rt::spawn(async move {
            let result = async {
                let _permit = slots.acquire_arc().await;
                let bytes = client
                    .read_workspace_binary(scope, &relative_path)
                    .await
                    .map_err(|error| error.to_string())?;
                media
                    .video_thumbnail(ui_core::host::Blob {
                        name: relative_path.clone(),
                        mime: "application/octet-stream".into(),
                        bytes,
                    })
                    .await
                    .map(|poster| poster.bytes)
                    .map_err(|error| error.to_string())
            }
            .await;
            api.publish_gallery_video_thumbnail(GalleryVideoThumbnailResult {
                scope,
                relative_path,
                result,
            });
        });
    }

    for request in api.drain_mobile() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            use crate::mobile_pairing::{MobileAction as A, MobileValue as V};
            let result = match &request.action {
                A::Interfaces => {
                    match futures::try_join!(
                        client.mobile_interfaces(),
                        client.mobile_address_preference()
                    ) {
                        Ok((interfaces, preference)) => {
                            Ok(V::Interfaces(interfaces.addresses, preference))
                        }
                        Err(error) => Err(error),
                    }
                }
                A::Devices { .. } => client
                    .mobile_devices()
                    .await
                    .map(|response| V::Devices(response.devices)),
                A::SaveAddress { preference, .. } => client
                    .update_mobile_address_preference(preference)
                    .await
                    .map(V::Address),
                A::Offer { request, .. } => {
                    client.mobile_pairing_offer(request).await.map(V::Offer)
                }
                A::Revoke(device) => client
                    .revoke_mobile_device(device.id)
                    .await
                    .map(|()| V::Revoked),
            }
            .map_err(|error| error.to_string());
            api.publish_mobile(crate::mobile_pairing::MobileResult { request, result });
        });
    }

    if let Some(request) = api.drain_mcp_config() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .mcp_config(Some(request.executor))
                .await
                .map_err(|error| error.to_string());
            api.publish_mcp_config(McpConfigResult {
                generation: request.generation,
                executor: request.executor,
                result,
            });
        });
    }

    if let Some(request) = api.drain_mcp_save() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .save_mcp_config(&backend_protocol::SaveMcpConfigRequest {
                    servers: request.servers,
                    executor: Some(request.executor),
                })
                .await
                .map_err(|error| error.to_string());
            api.publish_mcp_save(McpSaveResult {
                generation: request.generation,
                executor: request.executor,
                result,
            });
        });
    }

    if let Some(request) = api.drain_mcp_status() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .mcp_status(Some(request.executor))
                .await
                .map_err(|error| error.to_string());
            api.publish_mcp_status(McpStatusResult {
                generation: request.generation,
                executor: request.executor,
                result,
            });
        });
    }

    if let Some(request) = api.drain_pi_credentials() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .pi_credentials()
                .await
                .map_err(|error| error.to_string());
            api.publish_pi_credentials(PiCredentialsResult {
                generation: request.generation,
                result,
            });
        });
    }

    if let Some(request) = api.drain_pi_credential_mutation() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let (generation, provider, kind, result) = match request {
                PiCredentialMutationRequest::Set {
                    generation,
                    provider,
                    key,
                } => {
                    let result = client
                        .set_pi_api_key(&provider, &key)
                        .await
                        .map_err(|error| error.to_string());
                    (generation, provider, PiCredentialMutationKind::Set, result)
                }
                PiCredentialMutationRequest::Delete {
                    generation,
                    provider,
                } => {
                    let result = client
                        .delete_pi_credential(&provider)
                        .await
                        .map_err(|error| error.to_string());
                    (
                        generation,
                        provider,
                        PiCredentialMutationKind::Delete,
                        result,
                    )
                }
            };
            let succeeded = result.as_ref().is_ok_and(|result| result.ok);
            api.publish_pi_credential_mutation(PiCredentialMutationResult {
                generation,
                provider,
                kind,
                result,
            });
            if succeeded {
                match client.pi_models().await {
                    Ok(models) => api.publish_pi_models(models),
                    Err(error) => {
                        tracing::warn!(target: "backend", %error, "pi model refresh after credential mutation failed")
                    }
                }
            }
        });
    }

    if let Some(request) = api.drain_merge_settings() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .merge_settings()
                .await
                .map_err(|error| error.to_string());
            api.publish_merge_settings(MergeSettingsResult {
                generation: request.generation,
                result,
            });
        });
    }

    if let Some(request) = api.drain_merge_settings_save() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_merge_settings(&backend_protocol::UpdateMergeSettingsRequest {
                    merge_commit_template: request.merge_commit_template,
                })
                .await
                .map_err(|error| error.to_string());
            api.publish_merge_settings_save(MergeSettingsSaveResult {
                generation: request.generation,
                result,
            });
        });
    }

    if let Some(request) = api.drain_worktree_diagnostics() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let info = match client.worktree_info().await {
                Ok(info) => info,
                Err(error) => {
                    api.publish_worktree_diagnostics(WorktreeDiagnosticsResult {
                        generation: request.generation,
                        result: Err(error.to_string()),
                    });
                    return;
                }
            };
            api.publish_worktree_diagnostics(WorktreeDiagnosticsResult {
                generation: request.generation,
                result: Ok(WorktreeDiagnosticsPayload {
                    info: info.clone(),
                    sizes: WorktreeSizesState::Loading,
                }),
            });
            let sizes = match client.worktree_sizes().await {
                Ok(sizes) => WorktreeSizesState::Ready(sizes),
                Err(error) => WorktreeSizesState::Failed(error.to_string()),
            };
            api.publish_worktree_diagnostics(WorktreeDiagnosticsResult {
                generation: request.generation,
                result: Ok(WorktreeDiagnosticsPayload { info, sizes }),
            });
        });
    }

    if let Some(request) = api.drain_worktree_cleanup() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .cleanup_worktrees(request.paths)
                .await
                .map_err(|error| error.to_string());
            api.publish_worktree_cleanup(WorktreeCleanupResult {
                generation: request.generation,
                result,
            });
        });
    }

    if let Some(request) = api.drain_feature_flags() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .flag_registry()
                .await
                .map_err(|error| error.to_string());
            api.publish_feature_flags(FeatureFlagsResult {
                generation: request.generation,
                result,
            });
        });
    }

    for request in api.drain_project_branches() {
        tracing::debug!(target: "execution-options", tab = %request.tab_id, generation = request.generation, project = ?request.project_id, path = ?request.workspace_path, "loading project branches");
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let resolved_project_id = if let Some(project_id) = request.project_id {
                Ok(project_id)
            } else if let Some(path) = request.workspace_path.as_ref() {
                client.ensure_project(path.clone()).await.map(|project| {
                    let project_id = project.id;
                    api.publish_project_record(project);
                    project_id
                })
            } else {
                Err(anyhow::anyhow!("project branch request has no destination"))
            };
            let (project_id, result) = match resolved_project_id {
                Ok(project_id) => {
                    let result = async {
                        if request.initialize_git {
                            client.init_project_git(project_id).await?;
                        }
                        client.list_project_git_branches(project_id).await
                    }
                    .await
                    .map_err(|error| error.to_string());
                    (Some(project_id), result)
                }
                Err(error) => (None, Err(error.to_string())),
            };
            tracing::debug!(target: "execution-options", tab = %request.tab_id, generation = request.generation, project = ?project_id, ok = result.is_ok(), "project branches loaded");
            api.publish_project_branches(ProjectBranchesResult {
                tab_id: request.tab_id,
                generation: request.generation,
                project_id,
                result,
            });
        });
    }

    if api.drain_executor_profile_reload() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            match client.executor_profile().await {
                Ok(envelope) => api.publish_executor_profile_update(Ok(envelope)),
                Err(error) => {
                    tracing::warn!(target: "backend", %error, "default agent reload failed")
                }
            }
        });
    }

    if let Some(request) = api.drain_executor_profile_update() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_executor_profile(&request)
                .await
                .map_err(|error| error.to_string());
            api.publish_executor_profile_update(result);
        });
    }

    for request in api.drain_launch_settings() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = async {
                let value = match request.body.as_ref() {
                    Some(body) => {
                        client
                            .update_agent_launch_settings(&serde_json::from_value(body.clone())?)
                            .await?
                    }
                    None => client.agent_launch_settings().await?,
                };
                Ok::<_, anyhow::Error>(crate::agent_launch_settings::LaunchSettings::from(value))
            }
            .await
            .map_err(|error| error.to_string());
            api.publish_launch_settings(crate::agent_launch_settings::LaunchResult {
                generation: request.generation,
                body: request.body,
                result,
            });
        });
    }

    if api.drain_cli_status_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client.cli_status().await.map_err(|error| error.to_string());
            api.publish_cli_status(result);
        });
    }

    if api.drain_executor_install_status_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .executor_install_status()
                .await
                .map_err(|error| error.to_string());
            api.publish_executor_install_status(result);
        });
    }

    if let Some(request) = api.drain_appearance_config_update() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_appearance_config(&request)
                .await
                .map(|envelope| envelope.appearance)
                .map_err(|error| error.to_string());
            api.publish_appearance_config(result);
        });
    } else if api.drain_appearance_config_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .appearance_config()
                .await
                .map(|envelope| envelope.appearance)
                .map_err(|error| error.to_string());
            api.publish_appearance_config(result);
        });
    }

    if let Some(request) = api.drain_editor_config_update() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_editor_config(&request)
                .await
                .map(|envelope| envelope.editor)
                .map_err(|error| error.to_string());
            api.publish_editor_config(result);
        });
    } else if api.drain_editor_config_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .editor_config()
                .await
                .map(|envelope| envelope.editor)
                .map_err(|error| error.to_string());
            api.publish_editor_config(result);
        });
    }

    if let Some(request) = api.drain_preferences_update() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_preferences(&request)
                .await
                .map(|envelope| envelope.preferences)
                .map_err(|error| error.to_string());
            if result.is_err() {
                if let Ok(envelope) = client.preferences().await {
                    let mut inner = api.inner.lock().unwrap();
                    inner.settings.preferences_rollback = Some(envelope.preferences);
                }
            }
            api.publish_preferences(result);
        });
    } else if api.drain_preferences_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .preferences()
                .await
                .map(|envelope| envelope.preferences)
                .map_err(|error| error.to_string());
            api.publish_preferences(result);
        });
    }

    if let Some(request) = api.drain_notification_config_update() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .update_notification_config(&request)
                .await
                .map(|envelope| envelope.notifications)
                .map_err(|error| error.to_string());
            api.publish_notification_config(result);
        });
    } else if api.drain_notification_config_refresh() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let result = client
                .notification_config()
                .await
                .map(|envelope| envelope.notifications)
                .map_err(|error| error.to_string());
            api.publish_notification_config(result);
        });
    }
}

pub(super) async fn drain_review_requests(client: &Backend, api: &SharedApiState) {
    for (scope, generation) in api.drain_review_refreshes() {
        let client = client.clone();
        let api = api.clone();
        let include_diffs = api.claim_review_diffs(scope, rt::time::now());
        rt::spawn(async move {
            let result = load_review_snapshot(&client, scope, include_diffs)
                .await
                .map_err(|error| error.to_string());
            api.publish_review_refresh(scope, generation, result);
        });
    }

    for pending in api.drain_review_actions() {
        let client = client.clone();
        let api = api.clone();
        rt::spawn(async move {
            let operation = pending.action.operation();
            let result = execute_review_action(&client, pending.scope, pending.action)
                .await
                .map_err(crate::git_error::GitError::from);
            api.publish_review_action_result(pending.scope, operation, result);
            // Merge/rebase failures may leave conflicts and every
            // successful mutation changes status/diff. Refresh in
            // both cases so the panel follows server truth.
            api.request_review_refresh(
                pending.scope,
                crate::review_state::RefreshTrigger::Background,
            );
        });
    }

    // Every mounted session pane follows its own latest run.
}

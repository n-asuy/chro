//! Classify a feed where it changes, before moving its payload into the model.
//! Unknown command/result channels keep the conservative all-region boundary.
use super::*;

fn changed_keys<K: Copy + Eq + Hash, V: PartialEq>(
    before: &HashMap<K, V>,
    after: &HashMap<K, V>,
) -> HashSet<K> {
    before
        .keys()
        .chain(after.keys())
        .copied()
        .filter(|key| before.get(key) != after.get(key))
        .collect()
}
impl ChroShell {
    pub(in crate::shell) fn feed_region_invalidation(
        &self,
        feed: &UiFeedSnapshot,
        cx: &App,
    ) -> RegionInvalidation {
        let mut change = RegionInvalidation::default();
        let phase = match &feed.backend_phase {
            BackendState::Idle => HydrationState::ShellOnly,
            BackendState::Starting => HydrationState::LoadingMetadata,
            BackendState::Ready => HydrationState::Ready,
            BackendState::Failed(error) => HydrationState::Degraded(error.clone()),
        };
        // Preferences/appearance, startup and workspace layout can change every
        // region. They are uncommon data events, never hover/scroll ticks.
        change.all = self.hydration != phase
            || self.settings_state.preferences != feed.preferences
            || self.settings_state.appearance_config != feed.appearance_config
            || self.settings_state.editor_config != feed.editor_config
            || self.settings_state.notification_config != feed.notification_config
            || !feed.ui_events.is_empty();
        macro_rules! commands {
            ($($field:ident),* $(,)?) => {$(change.all |= !feed.$field.is_empty();)*};
        }
        commands!(
            api_commands,
            project_open_results,
            general_chat_results,
            task_promotions,
            prompt_dispatch_results,
            approval_response_results,
            session_queue_results,
            task_title_results,
            task_fork_results,
            skills_panel_results,
            gallery_results,
            gallery_video_thumbnail_results,
            mobile_results,
            mcp_config_results,
            mcp_save_results,
            mcp_status_results,
            pi_credentials_results,
            pi_credential_mutation_results,
            merge_settings_results,
            merge_settings_save_results,
            worktree_diagnostics_results,
            worktree_cleanup_results,
            feature_flags_results,
            image_upload_results,
            launch_results,
            review_action_results,
            cbase_query_results,
            cbase_persist_results,
            cbase_property_mutation_results,
            cbase_invalidations,
            open_document_invalidations,
            editor_link_search_results,
            workspace_file_operation_results
        );
        let ui = ui_state_invalidation(self.applied_feed_ui_state.as_ref(), feed.ui_state.as_ref());
        change.all |= ui.all;
        change.regions.extend(ui.regions);
        for result in &feed.composer_suggestion_results {
            change
                .regions
                .insert(Region::Composer(TabId(result.tab_id)));
        }
        for result in &feed.project_branches_results {
            change
                .regions
                .insert(Region::Composer(TabId(result.tab_id)));
        }
        let metadata = self.session_state.nav != feed.nav
            || self.session_state.backend_projects != feed.projects
            || self.session_state.backend_tasks.as_ref() != &feed.tasks;
        let chrome = metadata
            || self.cli_status != feed.cli_status
            || self.executor_install_status != feed.executor_install_status;
        if chrome {
            change.regions.insert(Region::TopBar);
        }
        if metadata
            || self.session_state.task_previews != feed.task_previews
            || self.task_last_messages != feed.task_last_messages
            || self.session_state.task_session_previews != feed.task_session_previews
        {
            change.regions.insert(Region::Sidebar);
        }
        let paths = self.session_state.path_probes != feed.path_probes;
        let files = !feed.workspace_trees.is_empty()
            || !feed.file_documents.is_empty()
            || self.review_store != feed.review_store
            || self.project_searches != feed.project_searches
            || self.project_folder_suggestions != feed.project_folder_suggestions
            || self.workspace_file_operation_progress != feed.workspace_file_operation_progress
            || paths;
        if files {
            change.regions.insert(Region::RightDock);
        }
        let mut tasks = feed
            .conversation_entries
            .keys()
            .copied()
            .collect::<HashSet<_>>();
        tasks.extend(changed_keys(&self.session_state.task_runs, &feed.task_runs));
        tasks.extend(changed_keys(
            &self.session_state.streaming_run_ids,
            &feed.streaming_run_ids,
        ));
        tasks.extend(changed_keys(&self.session_state.approvals, &feed.approvals));
        tasks.extend(changed_keys(
            &self.task_context_refs,
            &feed.task_context_refs,
        ));
        tasks.extend(changed_keys(&self.task_references, &feed.task_references));
        tasks.extend(changed_keys(
            &self.applied_task_executor_profiles,
            &feed.task_executor_profiles,
        ));
        let catalog = self.executor_catalog != feed.executor_catalog
            || self.executor_profile_update != feed.executor_profile_update;
        let old = self
            .session_state
            .backend_tasks
            .iter()
            .map(|task| (task.id, task))
            .collect::<HashMap<_, _>>();
        let next = feed
            .tasks
            .iter()
            .map(|task| (task.id, task))
            .collect::<HashMap<_, _>>();
        tasks.extend(changed_keys(&old, &next));
        let model = self.conversation_model.read(cx);
        for tab in self.workspace.layout.tabs().into_iter().chain(
            self.session_cards
                .surfaces
                .values()
                .map(|surface| &surface.tab),
        ) {
            let task = match tab.kind {
                TabKind::Session { task_id, .. } => task_id,
                _ => None,
            };
            let transcript = task.is_some_and(|id| {
                tasks.contains(&id) || model.stream(id) != feed.conversation_streams.get(&id)
            }) || self.image_metadata != feed.image_metadata
                || paths;
            if transcript {
                change.regions.extend([
                    Region::Transcript(tab.id),
                    Region::SessionHeader(tab.id),
                    Region::Composer(tab.id),
                ]);
            } else if catalog {
                change
                    .regions
                    .extend([Region::SessionHeader(tab.id), Region::Composer(tab.id)]);
            }
            // Non-conversation panes own independent model projections too.
            if (files || catalog || self.image_metadata != feed.image_metadata)
                && !matches!(tab.kind, TabKind::Session { .. } | TabKind::Overview)
            {
                change.regions.insert(Region::Center);
            }
        }
        if self.is_edge()
            && (metadata
                || !tasks.is_empty()
                || catalog
                || files
                || chrome
                || change.all
                || self.session_state.task_session_previews != feed.task_session_previews)
        {
            change.regions.insert(Region::Edge);
        }
        if !feed.cdp_browser_frames.is_empty()
            || self.cdp_browser_sessions.iter().any(|(id, session)| {
                feed.cdp_browser_statuses
                    .get(&id.as_uuid())
                    .is_some_and(|status| session.status != *status)
            })
        {
            change.regions.insert(Region::Center);
        }
        change
    }
}

fn ui_state_invalidation(
    before: Option<&serde_json::Map<String, serde_json::Value>>,
    after: Option<&serde_json::Map<String, serde_json::Value>>,
) -> RegionInvalidation {
    let mut change = RegionInvalidation::default();
    let (Some(before), Some(after)) = (before, after) else {
        change.all = before != after;
        return change;
    };
    for key in before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
    {
        if let Some(id) = key
            .strip_prefix("session:prompt-draft:v1:tab:")
            .and_then(|value| value.parse::<Uuid>().ok())
            .map(TabId)
        {
            change.regions.insert(Region::Composer(id));
        } else if key == crate::session_read_state::STORAGE_KEY {
            // Read state drives inbox badges and edge indicators as well as
            // sidebar rows, including echoes from another window.
            change
                .regions
                .extend([Region::Sidebar, Region::TopBar, Region::Edge]);
        } else if [
            crate::session_preferences::PIN_STORAGE_KEY,
            crate::session_preferences::SORT_STORAGE_KEY,
            crate::session_preferences::COLLAPSED_SECTIONS_STORAGE_KEY,
            crate::session_preferences::NEST_DELEGATIONS_STORAGE_KEY,
        ]
        .contains(&key.as_str())
        {
            change.regions.insert(Region::Sidebar);
        } else {
            change.all = true;
        }
    }
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn region_events_narrow_draft_and_read_state_echoes() {
        let tab = TabId(Uuid::from_u128(1));
        let key = storage_key(tab);
        let before = serde_json::Map::new();
        let mut after = before.clone();
        after.insert(key, serde_json::json!({"content":"typed"}));
        let draft = ui_state_invalidation(Some(&before), Some(&after));
        assert!(!draft.all);
        assert_eq!(draft.regions, HashSet::from([Region::Composer(tab)]));
        let mut read = before.clone();
        read.insert(
            crate::session_read_state::STORAGE_KEY.into(),
            serde_json::json!({"seen":1}),
        );
        let read = ui_state_invalidation(Some(&before), Some(&read));
        assert!(!read.all);
        assert_eq!(
            read.regions,
            HashSet::from([Region::Sidebar, Region::TopBar, Region::Edge])
        );
        let same = ui_state_invalidation(Some(&after), Some(&after));
        assert!(!same.all);
        assert!(same.regions.is_empty());
        after.insert("unknown-layout-setting".into(), serde_json::json!(true));
        assert!(
            ui_state_invalidation(Some(&before), Some(&after)).all,
            "new layout/settings keys retain conservative invalidation"
        );
    }
    #[test]
    fn region_read_marks_refresh_every_status_indicator() {
        let before = serde_json::Map::new();
        let mut after = before.clone();
        after.insert(
            crate::session_read_state::STORAGE_KEY.into(),
            serde_json::json!({"seen":1}),
        );
        let change = ui_state_invalidation(Some(&before), Some(&after));
        assert_eq!(
            change.regions,
            HashSet::from([Region::Sidebar, Region::TopBar, Region::Edge])
        );
        assert!(!change.all);
    }
    #[test]
    fn region_events_detect_task_removal_as_well_as_content_change() {
        let before = HashMap::from([(1, "same"), (2, "old"), (3, "removed")]);
        let after = HashMap::from([(1, "same"), (2, "new"), (4, "added")]);
        assert_eq!(changed_keys(&before, &after), HashSet::from([2, 3, 4]));
    }
}

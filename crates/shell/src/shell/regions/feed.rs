//! Which regions show what changed. Session, workspace, document, settings
//! and agent data reach the regions through their subscriptions to the
//! stores, which ask [`ChroShell::region_shows_session_change`],
//! [`ChroShell::region_shows_workspace_change`],
//! [`ChroShell::region_shows_document_change`],
//! [`ChroShell::region_shows_settings_change`] and
//! [`ChroShell::region_shows_agent_change`]; the rest of a feed is
//! classified here from what changed, before its payload moves into the
//! model. Unknown command/result channels keep the conservative all-region
//! boundary.
use super::*;
use crate::shell::session::SessionChanges;
use crate::shell::settings::{AgentChanges, SettingsChanges};

impl ChroShell {
    /// Whether the region `key` shows something the session store changed.
    pub(in crate::shell) fn region_shows_session_change(
        &self,
        key: Region,
        changes: &SessionChanges,
    ) -> bool {
        let activity = !changes.activity.is_empty();
        match key {
            Region::TopBar => changes.lists() || changes.relative_times || activity,
            Region::Sidebar => {
                changes.lists()
                    || changes.relative_times
                    || changes.previews
                    || [
                        self.session_ui.active_task,
                        self.sidebar_relation_hovered_session,
                    ]
                    .iter()
                    .flatten()
                    .any(|task| changes.references.contains(task))
                    || activity
            }
            Region::RightDock => changes.path_probes,
            // Non-conversation panes resolve paths through the probes too.
            Region::Center => {
                changes.path_probes
                    && self
                        .surface_tabs()
                        .iter()
                        .any(|tab| !matches!(tab.kind, TabKind::Session { .. } | TabKind::Overview))
            }
            Region::SessionHeader(tab) | Region::Transcript(tab) | Region::Composer(tab) => {
                changes.path_probes
                    || changes.local
                    || self.task_id_for_tab(tab).is_some_and(|task| {
                        changes.tasks.contains(&task)
                            || changes.activity.contains(&task)
                            || changes.reference_states.contains(&task)
                    })
            }
            Region::Edge => self.is_edge(),
            Region::Session(_) | Region::Tooltip => false,
        }
    }

    /// Whether the region `key` shows something the workspace store changed.
    pub(in crate::shell) fn region_shows_workspace_change(
        &self,
        key: Region,
        changes: &WorkspaceChanges,
        cx: &App,
    ) -> bool {
        match key {
            Region::RightDock => true,
            // File, diff and gallery panes show trees and review state.
            Region::Center => self
                .surface_tabs()
                .iter()
                .any(|tab| !matches!(tab.kind, TabKind::Session { .. } | TabKind::Overview)),
            // The composer shows the conflict tray of the tab's run.
            Region::Composer(tab) => self
                .selected_run_id_for_tab(tab, cx)
                .is_some_and(|run| changes.review(backend_protocol::GitScope::Run(run))),
            Region::Edge => self.is_edge(),
            Region::TopBar
            | Region::Tooltip
            | Region::Sidebar
            | Region::Session(_)
            | Region::SessionHeader(_)
            | Region::Transcript(_) => false,
        }
    }

    /// Whether the region `key` shows a document or image the document store
    /// changed.
    pub(in crate::shell) fn region_shows_document_change(
        &self,
        key: Region,
        changes: &DocumentChanges,
        cx: &App,
    ) -> bool {
        let shown = |resource: &FileResourceKey| changes.resources.contains(resource);
        match key {
            Region::Center => self.surface_tabs().iter().any(|tab| match &tab.kind {
                TabKind::File { path, task_run_id } => self
                    .file_resource(path, *task_run_id)
                    .is_some_and(|resource| shown(&resource)),
                _ => false,
            }),
            // A conversation shows the local images its messages attach.
            Region::Transcript(tab) => {
                !changes.images.is_empty()
                    && self.task_id_for_tab(tab).is_some_and(|task| {
                        self.conversation_model
                            .read(cx)
                            .shows_any_image(task, &changes.images)
                    })
            }
            // The edge's side panel shows files, its cards conversations.
            Region::Edge => self.is_edge(),
            Region::TopBar
            | Region::Tooltip
            | Region::Sidebar
            | Region::RightDock
            | Region::Session(_)
            | Region::SessionHeader(_)
            | Region::Composer(_) => false,
        }
    }

    /// Whether the region `key` shows something the settings store changed.
    /// Every region does: the language, the theme and the editor font are
    /// how all of them draw.
    pub(in crate::shell) fn region_shows_settings_change(
        &self,
        _key: Region,
        changes: &SettingsChanges,
        _cx: &App,
    ) -> bool {
        changes.states
    }

    /// Whether the region `key` shows something the agent store changed.
    pub(in crate::shell) fn region_shows_agent_change(
        &self,
        key: Region,
        changes: &AgentChanges,
        _cx: &App,
    ) -> bool {
        match key {
            // The agent status menu and the install prompt.
            Region::TopBar => changes.availability(),
            // A session's header and composer show the profile it runs with
            // and the models it can pick.
            Region::SessionHeader(_) | Region::Composer(_) => changes.profiles(),
            // Non-conversation panes (settings, automations) list agents too.
            Region::Center => {
                changes.profiles()
                    && self
                        .surface_tabs()
                        .iter()
                        .any(|tab| !matches!(tab.kind, TabKind::Session { .. } | TabKind::Overview))
            }
            Region::Edge => self.is_edge() && changes.any(),
            Region::Tooltip
            | Region::Sidebar
            | Region::RightDock
            | Region::Session(_)
            | Region::Transcript(_) => false,
        }
    }

    /// The regions that show what `feed` carries beyond the stores. Every
    /// part of the feed holds only what changed since the previous one, so
    /// nothing here compares the window's state with the feed's.
    pub(in crate::shell) fn feed_region_invalidation(
        &self,
        feed: &UiFeedSnapshot,
    ) -> RegionInvalidation {
        // The backend phase can change every region. It is an uncommon data
        // event, never a hover/scroll tick.
        let mut change = RegionInvalidation {
            all: feed.backend_phase.is_some() || !feed.ui_events.is_empty(),
            regions: HashSet::new(),
        };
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
        if let Some(keys) = &feed.ui_state {
            // The first document restores drafts, layout and onboarding.
            change.all |= !self.drafts_hydrated;
            let ui = ui_state_invalidation(keys.keys());
            change.all |= ui.all;
            change.regions.extend(ui.regions);
        }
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
        let conversation = |id: &TaskId| {
            feed.conversation_entries.contains_key(id) || feed.conversation_streams.contains_key(id)
        };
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
            if task.as_ref().is_some_and(conversation) {
                change.regions.extend([
                    Region::Transcript(tab.id),
                    Region::SessionHeader(tab.id),
                    Region::Composer(tab.id),
                ]);
            }
        }
        let conversations =
            !feed.conversation_entries.is_empty() || !feed.conversation_streams.is_empty();
        if self.capture_panel_open
            && self
                .active_surface_tab()
                .and_then(|tab| self.task_id_for_tab(tab.id))
                .as_ref()
                .is_some_and(conversation)
        {
            change.regions.insert(Region::RightDock);
        }
        if self.is_edge() && (conversations || change.all) {
            change.regions.insert(Region::Edge);
        }
        change
    }
}

/// The regions that show the UI-state keys a feed changed.
fn ui_state_invalidation<'a>(keys: impl IntoIterator<Item = &'a String>) -> RegionInvalidation {
    let mut change = RegionInvalidation::default();
    for key in keys {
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
        let draft = ui_state_invalidation([&storage_key(tab)]);
        assert!(!draft.all);
        assert_eq!(draft.regions, HashSet::from([Region::Composer(tab)]));
        let read = ui_state_invalidation([&crate::session_read_state::STORAGE_KEY.to_owned()]);
        assert!(!read.all);
        assert_eq!(
            read.regions,
            HashSet::from([Region::Sidebar, Region::TopBar, Region::Edge])
        );
        let none = ui_state_invalidation(std::iter::empty());
        assert!(!none.all);
        assert!(none.regions.is_empty());
        assert!(
            ui_state_invalidation([&"unknown-layout-setting".to_owned()]).all,
            "new layout/settings keys retain conservative invalidation"
        );
    }
}

/// What a window redraws when the services publish session data.
#[cfg(test)]
mod window_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;
    use crate::services::TaskReferencesState;
    use crate::shell::test_host::{open_fixture_project, open_window};

    struct Fixture {
        shell: Entity<ChroShell>,
        first: (TaskId, TabId),
        second: (TaskId, TabId),
    }

    /// A window showing two sessions of one project in two tabs, with every
    /// feed so far applied.
    fn two_open_sessions(cx: &mut gpui::TestAppContext) -> (Fixture, gpui::VisualTestContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let project = open_fixture_project(&shell, &mut window_cx);
        let (first, second) = window_cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let now = shell.utc_now();
                let tasks = ["First", "Second"].map(|title| {
                    let mut task =
                        optimistic_new_task_row(TabId(Uuid::new_v4()), project, title.into(), now);
                    task.status = backend_protocol::TaskStatus::Completed;
                    task
                });
                shell.api.publish_tasks(tasks.to_vec());
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                let mut opened = tasks.iter().map(|task| {
                    shell.open_session(task.id, task.title.clone(), cx);
                    let tab = shell
                        .workspace
                        .layout
                        .tabs()
                        .into_iter()
                        .find(|tab| {
                            matches!(tab.kind, TabKind::Session { task_id: Some(id), .. } if id == task.id)
                        })
                        .expect("a session tab")
                        .id;
                    (task.id, tab)
                });
                (opened.next().unwrap(), opened.next().unwrap())
            })
        });
        window_cx.run_until_parked();
        settle(&shell, &mut window_cx);
        (
            Fixture {
                shell,
                first,
                second,
            },
            window_cx,
        )
    }

    /// Every region the window can show: the fixed ones and each tab's.
    fn every_region(shell: &ChroShell) -> Vec<Region> {
        let mut regions = vec![
            Region::TopBar,
            Region::Tooltip,
            Region::Sidebar,
            Region::Center,
            Region::RightDock,
        ];
        for tab in shell.surface_tabs() {
            regions.extend([
                Region::Session(tab.id),
                Region::SessionHeader(tab.id),
                Region::Transcript(tab.id),
                Region::Composer(tab.id),
            ]);
        }
        regions
    }

    /// Applies what the services published since the window's last feed and
    /// returns the regions whose views were told to redraw, however the
    /// news reached them (the shell's feed classification or a store they
    /// subscribe to). Every region has a view first, drawn or not.
    fn settle(shell: &Entity<ChroShell>, cx: &mut gpui::VisualTestContext) -> RegionInvalidation {
        redraws(shell, cx, |shell, cx| {
            if let Some(feed) = shell.feed.take() {
                shell.apply_ui_feed(feed, cx);
            }
        })
    }

    /// The regions whose views were told to redraw for `change`.
    fn redraws(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
        change: impl FnOnce(&mut ChroShell, &mut Context<ChroShell>),
    ) -> RegionInvalidation {
        let all = Rc::new(Cell::new(false));
        let _subscription = cx.update(|_, cx| {
            let all = all.clone();
            cx.subscribe(shell, move |_, change: &RegionInvalidation, _| {
                all.set(all.get() || change.all);
            })
        });
        let before = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                for region in every_region(shell) {
                    shell.region(region, gpui::StyleRefinement::default(), cx);
                }
                shell.region_notifications(cx)
            })
        });
        cx.update(|_, cx| shell.update(cx, change));
        cx.run_until_parked();
        let after = cx.update(|_, cx| shell.read(cx).region_notifications(cx));
        RegionInvalidation {
            all: all.get(),
            regions: after
                .into_iter()
                .filter(|(region, count)| before.get(region).is_none_or(|was| count > was))
                .map(|(region, _)| region)
                .collect(),
        }
    }

    fn conversation(tab: TabId) -> [Region; 3] {
        [
            Region::Transcript(tab),
            Region::SessionHeader(tab),
            Region::Composer(tab),
        ]
    }

    #[gpui::test]
    fn a_changed_task_record_redraws_the_lists_and_its_own_conversation(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.first;
        let mut record = cx.update(|_, cx| {
            fixture
                .shell
                .read(cx)
                .sessions
                .read(cx)
                .backend_task(task)
                .cloned()
                .unwrap()
        });
        record.title = "Renamed".into();
        cx.update(|_, cx| fixture.shell.read(cx).api.publish_task_record(record));
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        for region in [Region::TopBar, Region::Sidebar]
            .into_iter()
            .chain(conversation(tab))
        {
            assert!(change.regions.contains(&region), "{region:?} in {change:?}");
        }
        for region in conversation(fixture.second.1) {
            assert!(
                !change.regions.contains(&region),
                "{region:?} in {change:?}"
            );
        }
    }

    #[gpui::test]
    fn region_views_redraw_from_the_session_store_they_subscribe_to(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.first;
        // A live log attaches straight in the store, past the shell's feed:
        // the session now runs, which its lists and conversation show.
        let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(11));
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.sessions.update(cx, |sessions, cx| {
                sessions.apply_feed(
                    crate::services::SessionFeedDelta {
                        streaming_run_ids: HashMap::from([(task, Some(run))]),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        let expected = [Region::TopBar, Region::Sidebar]
            .into_iter()
            .chain(conversation(tab))
            .collect::<HashSet<_>>();
        assert_eq!(change.regions, expected, "{change:?}");
    }

    /// What `task` references: `target`, as a mention does.
    fn references_to(task: TaskId, target: TaskId) -> crate::services::TaskReferenceLists {
        crate::services::TaskReferenceLists {
            outgoing: vec![serde_json::from_value(serde_json::json!({
                "id": Uuid::from_u128(1),
                "task_id": task,
                "task_session_id": null,
                "task_run_id": null,
                "kind": "session",
                "target_task_id": target,
                "target_session_id": null,
                "path": null,
                "branch": null,
                "mode": "link",
                "label": null,
                "metadata_json": null,
                "sort_order": 0,
                "created_at": "2026-12-24T00:00:00Z",
                "updated_at": "2026-12-24T00:00:00Z",
            }))
            .unwrap()],
            incoming: Vec::new(),
        }
    }

    /// Two open sessions, the second one selected. Opening them asked for
    /// their references; here neither has been asked for yet.
    fn selected_and_other(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<ChroShell>, TaskId, TaskId, gpui::VisualTestContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (other, selected) = (fixture.first.0, fixture.second.0);
        cx.update(|_, cx| {
            fixture.shell.update(cx, |shell, _| {
                shell.session_ui.active_task = Some(selected);
                shell.sidebar_relation_hovered_session = None;
            })
        });
        for task in [selected, other] {
            references_arrive(&fixture.shell, task, None, &mut cx);
        }
        (fixture.shell, selected, other, cx)
    }

    /// The regions that redraw when the references of `task` become `state`.
    fn references_arrive(
        shell: &Entity<ChroShell>,
        task: TaskId,
        state: Option<TaskReferencesState>,
        cx: &mut gpui::VisualTestContext,
    ) -> RegionInvalidation {
        let change = redraws(shell, cx, |shell, cx| {
            shell.sessions.update(cx, |sessions, cx| {
                sessions.apply_feed(
                    crate::services::SessionFeedDelta {
                        task_references: HashMap::from([(task, state)]),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        assert!(!change.regions.contains(&Region::TopBar), "{change:?}");
        change
    }

    /// The sessions the lists mark, and how.
    fn marks(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> HashMap<TaskId, crate::session_relations::ListRelation> {
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            shell
                .shown_relations(shell.sidebar_relation_hovered_session, cx)
                .map(|relations| relations.counterparts)
                .unwrap_or_default()
        })
    }

    #[gpui::test]
    fn asking_for_references_leaves_the_session_list(cx: &mut gpui::TestAppContext) {
        let (shell, selected, _, mut cx) = selected_and_other(cx);
        let loading = Some(TaskReferencesState::Loading(None));
        let change = references_arrive(&shell, selected, loading, &mut cx);
        assert!(!change.regions.contains(&Region::Sidebar), "{change:?}");
        // The composer counts them, so it shows that they are on the way.
        assert!(
            change
                .regions
                .iter()
                .any(|region| matches!(region, Region::Composer(_))),
            "{change:?}"
        );
    }

    #[gpui::test]
    fn arriving_references_of_the_selected_session_mark_its_counterparts(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, selected, other, mut cx) = selected_and_other(cx);
        assert!(marks(&shell, &mut cx).is_empty());
        let ready = Some(TaskReferencesState::Ready(references_to(selected, other)));
        let change = references_arrive(&shell, selected, ready, &mut cx);
        assert!(change.regions.contains(&Region::Sidebar), "{change:?}");
        assert_eq!(
            marks(&shell, &mut cx),
            HashMap::from([(other, crate::session_relations::ListRelation::Reference)])
        );
    }

    #[gpui::test]
    fn fetching_the_same_references_again_leaves_the_session_list(cx: &mut gpui::TestAppContext) {
        let (shell, selected, other, mut cx) = selected_and_other(cx);
        let lists = references_to(selected, other);
        let ready = Some(TaskReferencesState::Ready(lists.clone()));
        references_arrive(&shell, selected, ready.clone(), &mut cx);
        for state in [
            Some(TaskReferencesState::Loading(Some(lists.clone()))),
            ready,
            Some(TaskReferencesState::Failed {
                last_good: Some(lists),
                error: "offline".into(),
            }),
        ] {
            let change = references_arrive(&shell, selected, state, &mut cx);
            assert!(!change.regions.contains(&Region::Sidebar), "{change:?}");
            assert_eq!(marks(&shell, &mut cx).len(), 1, "the mark stays");
        }
    }

    #[gpui::test]
    fn references_of_a_session_the_list_does_not_follow_leave_it(cx: &mut gpui::TestAppContext) {
        let (shell, selected, other, mut cx) = selected_and_other(cx);
        let ready = || Some(TaskReferencesState::Ready(references_to(other, selected)));
        let change = references_arrive(&shell, other, ready(), &mut cx);
        assert!(!change.regions.contains(&Region::Sidebar), "{change:?}");

        // The same news counts once the pointer is on that session.
        references_arrive(&shell, other, None, &mut cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, _| {
                shell.sidebar_relation_hovered_session = Some(other)
            })
        });
        let change = references_arrive(&shell, other, ready(), &mut cx);
        assert!(change.regions.contains(&Region::Sidebar), "{change:?}");
    }

    #[gpui::test]
    fn removing_the_shown_references_clears_their_marks(cx: &mut gpui::TestAppContext) {
        let (shell, selected, other, mut cx) = selected_and_other(cx);
        let ready = Some(TaskReferencesState::Ready(references_to(selected, other)));
        references_arrive(&shell, selected, ready, &mut cx);
        let change = references_arrive(&shell, selected, None, &mut cx);
        assert!(change.regions.contains(&Region::Sidebar), "{change:?}");
        assert!(marks(&shell, &mut cx).is_empty());
    }

    /// References, the pointer and the open session change which lines and
    /// marks stand out, never what the lines join.
    #[gpui::test]
    fn the_lists_structure_outlives_references_hover_and_selection(cx: &mut gpui::TestAppContext) {
        let (shell, selected, other, mut cx) = selected_and_other(cx);
        let held = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                let rows = shell.sidebar_rows_cached(cx);
                (rows, shell.sidebar_delegation_tree.borrow().clone())
            })
        };
        let (rows, tree) = held(&mut cx);
        let lists = references_to(selected, other);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.apply_feed(
                        crate::services::SessionFeedDelta {
                            task_context_refs: HashMap::from([(
                                selected,
                                Some(lists.outgoing.clone()),
                            )]),
                            task_references: HashMap::from([(
                                selected,
                                Some(TaskReferencesState::Ready(lists)),
                            )]),
                            ..Default::default()
                        },
                        cx,
                    );
                });
                shell.sidebar_relation_hovered_session = Some(other);
            })
        });
        let (after_rows, after_tree) = held(&mut cx);
        assert!(Rc::ptr_eq(&rows, &after_rows), "the rows are kept");
        assert!(Rc::ptr_eq(&tree, &after_tree));

        cx.update(|_, cx| shell.update(cx, |shell, _| shell.session_ui.active_task = Some(other)));
        let (_, after_tree) = held(&mut cx);
        assert!(Rc::ptr_eq(&tree, &after_tree), "selection keeps the tree");
    }

    /// A relative-time label crossing a boundary changes how the session
    /// lists read and nothing else.
    #[gpui::test]
    fn a_relative_time_boundary_redraws_only_the_session_lists(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.sessions.update(cx, |sessions, cx| {
                sessions.apply_feed(
                    crate::services::SessionFeedDelta {
                        relative_times: true,
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        assert_eq!(
            change.regions,
            HashSet::from([Region::TopBar, Region::Sidebar]),
            "{change:?}"
        );
    }

    /// The language, theme and editor font are how every region draws.
    #[gpui::test]
    fn a_settings_change_redraws_every_region(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.settings.update(cx, |settings, cx| {
                settings.apply_feed(
                    crate::services::SettingsFeedDelta {
                        notification_config: Some(
                            crate::services::NotificationConfigState::Failed {
                                last_good: None,
                                error: "offline".into(),
                            },
                        ),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        let every = cx.update(|_, cx| every_region(fixture.shell.read(cx)));
        assert_eq!(
            change.regions,
            every.into_iter().collect::<HashSet<_>>(),
            "{change:?}"
        );
    }

    /// The agent CLI status shows in the top bar's agent menu only.
    #[gpui::test]
    fn an_agent_status_change_redraws_only_the_top_bar(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.agents.update(cx, |agents, cx| {
                agents.apply_feed(
                    crate::services::AgentFeedDelta {
                        cli_status: Some(crate::services::CliStatusState::Loading(None)),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        assert_eq!(
            change.regions,
            HashSet::from([Region::TopBar]),
            "{change:?}"
        );
    }

    /// The executor catalog is what each session's header and composer
    /// pick a profile and model from.
    #[gpui::test]
    fn a_catalog_change_redraws_every_session_header_and_composer(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.agents.update(cx, |agents, cx| {
                agents.apply_feed(
                    crate::services::AgentFeedDelta {
                        executor_catalog: Some(crate::services::ExecutorCatalogState::Failed(
                            "offline".into(),
                        )),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        let expected = cx.update(|_, cx| {
            every_region(fixture.shell.read(cx))
                .into_iter()
                .filter(|region| matches!(region, Region::SessionHeader(_) | Region::Composer(_)))
                .collect::<HashSet<_>>()
        });
        for tab in [fixture.first.1, fixture.second.1] {
            assert!(expected.contains(&Region::Composer(tab)));
        }
        assert_eq!(change.regions, expected, "{change:?}");
    }

    #[gpui::test]
    fn a_run_change_redraws_only_that_sessions_conversation(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.second;
        cx.update(|_, cx| {
            fixture
                .shell
                .read(cx)
                .api
                .publish_task_runs(task, Vec::new())
        });
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        assert_eq!(
            change.regions,
            HashSet::from(conversation(tab)),
            "{change:?}"
        );
    }

    #[gpui::test]
    fn an_approval_change_redraws_only_that_sessions_conversation(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.first;
        let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(7));
        cx.update(|_, cx| {
            fixture
                .shell
                .read(cx)
                .api
                .publish_run_approvals(task, run, Vec::new())
        });
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        assert_eq!(
            change.regions,
            HashSet::from(conversation(tab)),
            "{change:?}"
        );
    }

    #[gpui::test]
    fn an_unrelated_result_redraws_no_session_region(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (_, tab) = fixture.first;
        cx.update(|_, cx| {
            fixture.shell.read(cx).api.publish_composer_suggestions(
                crate::services::ComposerSuggestionResult {
                    tab_id: tab.as_uuid(),
                    generation: 0,
                    kind: crate::services::ComposerSuggestionKind::At,
                    result: Err("offline".into()),
                },
            )
        });
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        assert_eq!(change.regions, HashSet::from([Region::Composer(tab)]));
    }

    fn modified(path: &str) -> backend_protocol::WorkingDiffEntry {
        backend_protocol::WorkingDiffEntry {
            path: path.into(),
            diff: backend_protocol::Diff {
                change: backend_protocol::DiffChangeKind::Modified,
                old_path: None,
                new_path: None,
                old_content: Some("old".into()),
                new_content: Some("new".into()),
                content_omitted: false,
                additions: Some(1),
                deletions: Some(1),
                is_binary: false,
                content_signature: None,
            },
        }
    }

    /// Publishes a review of the fixture project listing `paths` as changed.
    fn publish_review(
        shell: &Entity<ChroShell>,
        scope: backend_protocol::GitScope,
        paths: &[&str],
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            let generation =
                api.request_review_refresh(scope, crate::review_state::RefreshTrigger::User);
            api.publish_review_refresh(
                scope,
                generation,
                Ok(crate::review_state::ReviewSnapshot {
                    working_diffs: paths.iter().map(|path| modified(path)).collect(),
                    ..Default::default()
                }),
            );
        });
    }

    #[gpui::test]
    fn a_review_change_redraws_the_right_dock_and_resizes_its_diff_list(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let project = cx.update(|_, cx| {
            fixture
                .shell
                .read(cx)
                .sessions
                .read(cx)
                .backend_projects()
                .first()
                .map(|project| project.id)
                .unwrap()
        });
        let scope = backend_protocol::GitScope::Project(project);
        publish_review(&fixture.shell, scope, &["a.rs", "b.rs"], &mut cx);
        settle(&fixture.shell, &mut cx);
        let list = cx.update(|_, cx| fixture.shell.read(cx).diff_list_state(scope, 2));

        publish_review(&fixture.shell, scope, &["a.rs", "b.rs", "c.rs"], &mut cx);
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        assert!(change.regions.contains(&Region::RightDock), "{change:?}");
        for region in [Region::TopBar, Region::Sidebar] {
            assert!(
                !change.regions.contains(&region),
                "{region:?} in {change:?}"
            );
        }
        assert_eq!(
            list.item_count(),
            3,
            "the diff list follows the changed repository's entries"
        );
    }

    #[gpui::test]
    fn region_views_redraw_from_the_workspace_store_they_subscribe_to(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let project =
            cx.update(|_, cx| fixture.shell.read(cx).sessions.read(cx).backend_projects()[0].id);
        // A file tree arrives straight in the store, past the shell's feed:
        // only the dock that lists files shows it.
        let change = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.workspace_store.update(cx, |workspace, cx| {
                workspace.apply_feed(
                    crate::services::WorkspaceFeedDelta {
                        trees: HashMap::from([(
                            backend_protocol::WorkspaceScope::Project(project),
                            WorkspaceTreeState::Loading,
                        )]),
                        ..Default::default()
                    },
                    cx,
                );
            });
        });
        assert!(!change.all, "{change:?}");
        assert_eq!(change.regions, HashSet::from([Region::RightDock]));
    }

    #[gpui::test]
    fn a_review_of_a_sessions_run_redraws_its_composer(cx: &mut gpui::TestAppContext) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.first;
        let mut record =
            crate::shell::tests::run_fixture(13, backend_protocol::RunStatus::Completed, 1);
        record.task_id = task;
        let run = record.id;
        cx.update(|_, cx| {
            fixture
                .shell
                .read(cx)
                .api
                .publish_task_runs(task, vec![record])
        });
        settle(&fixture.shell, &mut cx);

        // The run's review reports, say, a conflict: its tray is in the
        // composer.
        publish_review(
            &fixture.shell,
            backend_protocol::GitScope::Run(run),
            &["a.rs"],
            &mut cx,
        );
        let change = settle(&fixture.shell, &mut cx);
        assert!(!change.all, "{change:?}");
        assert!(
            change.regions.contains(&Region::Composer(tab)),
            "{change:?}"
        );
        assert!(
            !change.regions.contains(&Region::Composer(fixture.second.1)),
            "{change:?}"
        );
        assert!(!change.regions.contains(&Region::Sidebar), "{change:?}");
    }

    #[gpui::test]
    fn the_file_pane_redraws_from_the_document_store_for_its_own_file(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let scope = cx.update(|_, cx| {
            let project = fixture.shell.read(cx).sessions.read(cx).backend_projects()[0].id;
            backend_protocol::WorkspaceScope::Project(project)
        });
        cx.update(|_, cx| {
            fixture.shell.update(cx, |shell, cx| {
                shell.open_workspace_file(scope, "notes.md".into(), cx)
            })
        });
        settle(&fixture.shell, &mut cx);
        let read = |path: &str| {
            HashMap::from([(
                FileResourceKey::new(scope, path).expect("a workspace path"),
                FileDocumentState::Ready(backend_protocol::ProjectFile {
                    relative_path: path.into(),
                    content: "on disk".into(),
                    size: 7,
                    truncated: false,
                    modified_at: None,
                    revision: Some("disk-1".into()),
                }),
            )])
        };

        // Another file is read: nothing shows it.
        let other = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.documents.update(cx, |documents, cx| {
                documents.apply_feed(read("todo.md"), HashMap::new(), cx);
            });
        });
        assert!(!other.all, "{other:?}");
        assert!(other.regions.is_empty(), "{other:?}");

        // The open file is read: its pane redraws, and nothing else.
        let own = redraws(&fixture.shell, &mut cx, |shell, cx| {
            shell.documents.update(cx, |documents, cx| {
                documents.apply_feed(read("notes.md"), HashMap::new(), cx);
            });
        });
        assert!(!own.all, "{own:?}");
        assert_eq!(own.regions, HashSet::from([Region::Center]), "{own:?}");
    }

    #[gpui::test]
    fn an_unrelated_feed_update_does_not_rerun_the_conversation_projection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (fixture, mut cx) = two_open_sessions(cx);
        let (task, tab) = fixture.second;
        let say = |text: &'static str, run: u128, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let shell = fixture.shell.read(cx);
                let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(run));
                let now = shell.utc_now();
                let entry =
                    crate::shell::session::optimistic_conversation_entry(tab, run, text, now);
                shell
                    .api
                    .publish_run_conversation(task, run, now, vec![entry]);
            });
        };
        let builds = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                fixture
                    .shell
                    .read(cx)
                    .conversation_views
                    .row_projection_builds
                    .get()
            })
        };
        say("Hello", 21, &mut cx);
        settle(&fixture.shell, &mut cx);
        let projected = builds(&mut cx);
        assert!(projected > 0, "the open conversation was projected");

        let project =
            cx.update(|_, cx| fixture.shell.read(cx).sessions.read(cx).backend_projects()[0].id);
        type Publish = Box<dyn Fn(&crate::services::SharedApiState)>;
        let unrelated: Vec<(&str, Publish)> = vec![
            (
                "an image no open conversation shows",
                Box::new(|api| {
                    api.publish_image_metadata(
                        "/elsewhere/picture.png".into(),
                        crate::services::ImageMetadataState::Loading,
                    )
                }),
            ),
            (
                "the agent CLI status",
                Box::new(|api| api.publish_cli_status(Err("offline".into()))),
            ),
            (
                "the agent catalog",
                Box::new(|api| {
                    api.publish_executor_catalog(crate::services::ExecutorCatalogState::Failed(
                        "offline".into(),
                    ))
                }),
            ),
            (
                "a pinned session",
                Box::new(|api| {
                    api.set_ui_value(
                        crate::session_preferences::PIN_STORAGE_KEY.into(),
                        Some(serde_json::json!({})),
                    )
                }),
            ),
            (
                "a review of the project",
                Box::new(move |api| {
                    let scope = backend_protocol::GitScope::Project(project);
                    let generation = api
                        .request_review_refresh(scope, crate::review_state::RefreshTrigger::User);
                    api.publish_review_refresh(scope, generation, Ok(Default::default()));
                }),
            ),
        ];
        for (label, publish) in unrelated {
            cx.update(|_, cx| publish(&fixture.shell.read(cx).api));
            let change = settle(&fixture.shell, &mut cx);
            assert!(
                !change.all && !change.regions.contains(&Region::Transcript(tab)),
                "{label} redrew the transcript: {change:?}"
            );
            assert_eq!(
                builds(&mut cx),
                projected,
                "{label} re-ran the conversation projection"
            );
        }

        // A new turn of the conversation does.
        say("Again", 22, &mut cx);
        settle(&fixture.shell, &mut cx);
        assert!(builds(&mut cx) > projected);

        // So does an answer about an image the conversation shows.
        let image = ".chro-context/shot.png";
        say("![shot](.chro-context/shot.png)", 23, &mut cx);
        settle(&fixture.shell, &mut cx);
        let shown = builds(&mut cx);
        cx.update(|_, cx| {
            fixture.shell.read(cx).api.publish_image_metadata(
                image.into(),
                crate::services::ImageMetadataState::Failed("missing".into()),
            )
        });
        let change = settle(&fixture.shell, &mut cx);
        assert!(
            change.regions.contains(&Region::Transcript(tab)),
            "{change:?}"
        );
        assert!(
            !change
                .regions
                .contains(&Region::Transcript(fixture.first.1)),
            "{change:?}"
        );
        assert!(builds(&mut cx) > shown);
    }
}

//! The local operator API over one window's services: it reads the snapshot
//! the shell publishes and queues commands for the shell, both through
//! [`SharedApiState`]; backend status comes from the process-wide broker.

use uuid::Uuid;

use local_api::{CommandRefusal, LocalApiSurface};
use workspace::{RefreshState, RightDockPanel, TabKind};

use super::supervisor::BackendBroker;
use ::shell::{
    services::{ApiCommand, ApiSnapshot, CommandError, SharedApiState},
    workspace_actions::ViewAction,
};

/// The right-dock panel by the name `chro desktop open --panel` takes.
fn right_panel(name: &str) -> Result<RightDockPanel, CommandRefusal> {
    match name {
        "files" => Ok(RightDockPanel::FileTree),
        "search" => Ok(RightDockPanel::Search),
        "git" => Ok(RightDockPanel::SourceControl),
        other => Err(CommandRefusal::Invalid(format!(
            "no panel '{other}'; use files, search, or git"
        ))),
    }
}

/// The surface the local API serves for the window that owns the listener.
#[derive(Clone)]
pub struct OperatorApi {
    api: SharedApiState,
    broker: BackendBroker,
}

impl OperatorApi {
    pub fn new(api: SharedApiState, broker: BackendBroker) -> Self {
        Self { api, broker }
    }
}

fn tab_kind(kind: &TabKind) -> local_api::LayoutTabKindResponse {
    match kind {
        TabKind::Overview => local_api::LayoutTabKindResponse::Overview,
        TabKind::Session { task_id, run_id } => local_api::LayoutTabKindResponse::Session {
            task_id: *task_id,
            run_id: *run_id,
        },
        TabKind::File { path, task_run_id } => local_api::LayoutTabKindResponse::File {
            path: path.clone(),
            task_run_id: *task_run_id,
        },
        TabKind::Diff { run_id } => local_api::LayoutTabKindResponse::Diff { run_id: *run_id },
        TabKind::ProjectDiff { project_id } => local_api::LayoutTabKindResponse::ProjectDiff {
            project_id: *project_id,
        },
        TabKind::Browser { browser_id, url } => local_api::LayoutTabKindResponse::Browser {
            browser_id: browser_id.map(|id| id.as_uuid()),
            url: url.clone(),
        },
        TabKind::CdpBrowser { browser_id, url } => local_api::LayoutTabKindResponse::CdpBrowser {
            browser_id: browser_id.map(|id| id.as_uuid()),
            url: url.clone(),
        },
        TabKind::Terminal { terminal_id, cwd } => local_api::LayoutTabKindResponse::Terminal {
            terminal_id: *terminal_id,
            cwd: cwd.clone(),
        },
        TabKind::Settings => local_api::LayoutTabKindResponse::Settings,
        TabKind::Skills => local_api::LayoutTabKindResponse::Skills,
        TabKind::Automations => local_api::LayoutTabKindResponse::Automations,
        TabKind::Gallery { task_run_id } => local_api::LayoutTabKindResponse::Gallery {
            task_run_id: *task_run_id,
        },
        TabKind::Recovery {
            original_type,
            payload,
        } => local_api::LayoutTabKindResponse::Recovery {
            original_type: original_type.clone(),
            payload: payload.clone(),
        },
    }
}

fn layout_views(snapshot: &ApiSnapshot) -> local_api::LayoutViewsResponse {
    local_api::LayoutViewsResponse {
        focused_pane_id: snapshot.focused_pane_id.map(|id| id.as_uuid()),
        panes: snapshot
            .panes
            .iter()
            .map(|pane| local_api::LayoutPaneResponse {
                id: pane.id.as_uuid(),
                active_tab_id: pane.active_tab_id.map(|id| id.as_uuid()),
                tabs: pane
                    .tabs
                    .iter()
                    .map(|tab| local_api::LayoutTabResponse {
                        id: tab.id.as_uuid(),
                        title: tab.title.clone(),
                        kind: tab_kind(&tab.kind),
                    })
                    .collect(),
            })
            .collect(),
    }
}

impl LocalApiSurface for OperatorApi {
    fn layout_views(&self) -> local_api::LayoutViewsResponse {
        layout_views(&self.api.snapshot())
    }
    fn worktree_status(&self) -> local_api::WorktreeStatusResponse {
        let git = self.api.snapshot().git;
        local_api::WorktreeStatusResponse {
            branch: git.branch,
            target_branch: git.target_branch,
            state: match git.state {
                RefreshState::Pending => local_api::WorktreeRefreshStateResponse::Pending,
                RefreshState::Refreshing => local_api::WorktreeRefreshStateResponse::Refreshing,
                RefreshState::Ready => local_api::WorktreeRefreshStateResponse::Ready,
                RefreshState::Failed => local_api::WorktreeRefreshStateResponse::Failed,
            },
        }
    }
    fn diff_summary(&self) -> local_api::DiffSummaryResponse {
        let summary = self.api.snapshot().git.summary;
        local_api::DiffSummaryResponse {
            files_changed: summary.files_changed,
            additions: summary.additions,
            deletions: summary.deletions,
        }
    }
    fn providers(&self) -> local_api::ProvidersResponse {
        local_api::ProvidersResponse(
            self.api
                .snapshot()
                .providers
                .into_iter()
                .map(|(provider, available)| local_api::ProviderStatusResponse {
                    provider: provider.label().to_owned(),
                    available,
                })
                .collect(),
        )
    }
    fn backend(&self) -> local_api::BackendResponse {
        local_api::BackendResponse {
            projects: self.api.projects(),
            ..self.broker.backend_response()
        }
    }
    fn sessions(&self) -> local_api::SessionsResponse {
        local_api::SessionsResponse(
            self.api
                .nav()
                .iter()
                .map(|project| local_api::SessionProjectResponse {
                    id: project.id,
                    name: project.name.clone(),
                    git_repo_path: project.git_repo_path.clone(),
                    is_general: project.is_general,
                    tasks: project
                        .tasks
                        .iter()
                        .map(|task| local_api::SessionTaskResponse {
                            id: task.id,
                            title: task.title.clone(),
                            status: task.status.clone(),
                            awaiting_input: task.awaiting_input,
                            updated_at: task.updated_at.to_rfc3339(),
                            relative: task.relative.clone(),
                        })
                        .collect(),
                })
                .collect(),
        )
    }
    fn set_tab_title(&self, tab: Uuid, title: String) -> bool {
        self.api
            .push_api_command(ApiCommand::SetTabTitle { tab, title });
        true
    }
    fn open(&self, link: &str, panel: Option<&str>) -> Result<u64, CommandRefusal> {
        let target = ::shell::deep_link::parse(link)
            .map_err(|error| CommandRefusal::Invalid(error.to_string()))?;
        let panel = panel.map(right_panel).transpose()?;
        Ok(self.api.push_view_command(|ticket| ApiCommand::Open {
            ticket,
            target,
            panel,
        }))
    }
    fn run_action(&self, name: &str) -> Result<u64, CommandRefusal> {
        let action = ViewAction::from_name(name).ok_or_else(|| {
            CommandRefusal::NotFound(format!(
                "no window action '{name}'; use {}",
                ViewAction::names().collect::<Vec<_>>().join(", ")
            ))
        })?;
        Ok(self
            .api
            .push_view_command(|ticket| ApiCommand::Action { ticket, action }))
    }
    fn command_outcome(&self, ticket: u64) -> Option<Result<(), CommandRefusal>> {
        self.api.take_command_outcome(ticket).map(|outcome| {
            outcome.map_err(|error| match error {
                CommandError::NotFound(message) => CommandRefusal::NotFound(message),
                CommandError::Failed(message) => CommandRefusal::Failed(message),
            })
        })
    }
    fn forget_command(&self, ticket: u64) {
        self.api.forget_command(ticket);
    }
    fn accessibility_tree(&self) -> serde_json::Value {
        self.api
            .accessibility()
            .map_or(serde_json::Value::Null, |tree| tree.outline())
    }
    fn discovery_project_ids(&self) -> Vec<Uuid> {
        self.api
            .projects()
            .iter()
            .map(|project| project.id.into_uuid())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use backend_protocol::{BackendPhase, ProjectId};
    use local_api::BackendResponse;

    use super::*;

    fn operator() -> (OperatorApi, BackendBroker) {
        let broker = BackendBroker::new(crate::host::clock::DesktopClock::new(
            std::time::Instant::now(),
        ));
        (
            OperatorApi::new(SharedApiState::new(), broker.clone()),
            broker,
        )
    }

    /// The supervisor no longer fetches projects before readiness, so the local
    /// API's backend status takes them from the session driver's published list:
    /// one projects request at startup, and the status never lags the sidebar.
    #[test]
    fn local_api_backend_status_lists_the_published_projects() {
        let (operator, broker) = operator();
        broker.publish(
            BackendResponse {
                phase: local_api::BackendPhaseResponse::Ready,
                base_url: Some("http://127.0.0.1:4310".into()),
                ..BackendResponse::default()
            },
            BackendPhase::Ready {
                base_url: "http://127.0.0.1:4310".into(),
            },
        );
        assert!(operator.backend().projects.is_empty());
        let now = chrono::Utc::now();
        let project = backend_protocol::Project {
            id: ProjectId::from_uuid(uuid::Uuid::new_v4()),
            slug: None,
            name: "fixture".into(),
            git_repo_path: "/tmp/fixture".into(),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: now,
            updated_at: now,
            is_general: false,
        };
        operator.api.publish_projects(vec![project.clone()]);
        let status = operator.backend();
        assert_eq!(status.projects, vec![project]);
        assert_eq!(status.phase, local_api::BackendPhaseResponse::Ready);
        assert_eq!(status.base_url.as_deref(), Some("http://127.0.0.1:4310"));
    }

    #[test]
    fn queued_api_commands_wake_the_ui_feed_without_a_render() {
        let (operator, _broker) = operator();
        let api = operator.api.clone();
        let before = api.ui_feed_if_newer(0).map_or(0, |feed| feed.revision);
        assert!(api.ui_feed_if_newer(before).is_none());
        assert!(operator.set_tab_title(Uuid::from_u128(99), "Renamed".into()));
        let feed = api.ui_feed_if_newer(before).expect(
            "an API command must wake the model instead of waiting for an unrelated input frame",
        );
        assert!(
            matches!(feed.api_commands.as_slice(),[ApiCommand::SetTabTitle{tab,title}] if *tab==Uuid::from_u128(99) && title=="Renamed")
        );
        assert!(
            api.ui_feed_if_newer(feed.revision).is_none(),
            "drained commands must not keep the window awake"
        );
    }

    #[test]
    fn view_commands_are_queued_with_tickets_and_report_their_outcome() {
        let (operator, _broker) = operator();
        let first = operator
            .open("chro://settings/editor", Some("git"))
            .unwrap();
        let second = operator.run_action("close-tab").unwrap();
        assert_eq!(second, first + 1);
        let feed = operator.api.ui_feed_if_newer(0).unwrap();
        assert!(matches!(
            feed.api_commands.as_slice(),
            [
                ApiCommand::Open {
                    ticket,
                    target: ::shell::deep_link::DeepLinkTarget::Settings(Some(_)),
                    panel: Some(RightDockPanel::SourceControl),
                },
                ApiCommand::Action {
                    action: ViewAction::CloseTab,
                    ..
                },
            ] if *ticket == first
        ));

        assert_eq!(operator.command_outcome(first), None);
        operator
            .api
            .settle_view_command(ApiSnapshot::default(), first, Ok(()));
        assert_eq!(operator.command_outcome(first), Some(Ok(())));
        assert_eq!(
            operator.command_outcome(first),
            None,
            "an outcome is read once"
        );
        operator.api.settle_view_command(
            ApiSnapshot::default(),
            second,
            Err(CommandError::NotFound("gone".into())),
        );
        assert_eq!(
            operator.command_outcome(second),
            Some(Err(CommandRefusal::NotFound("gone".into())))
        );
    }

    #[test]
    fn bad_view_commands_are_refused_before_queueing() {
        let (operator, _broker) = operator();
        assert!(matches!(
            operator.open("home", None),
            Err(CommandRefusal::Invalid(_))
        ));
        assert!(matches!(
            operator.open("chro://home", Some("terminal")),
            Err(CommandRefusal::Invalid(_))
        ));
        assert!(matches!(
            operator.run_action("quit"),
            Err(CommandRefusal::NotFound(message)) if message.contains("close-tab")
        ));
        assert!(operator
            .api
            .ui_feed_if_newer(0)
            .is_none_or(|feed| feed.api_commands.is_empty()));
    }

    #[test]
    fn the_edge_action_is_the_one_this_app_registers() {
        use gpui::Action;
        assert_eq!(
            ViewAction::SwitchToEdge.gpui_name(),
            crate::native_menu::SwitchToEdge.name()
        );
    }

    #[test]
    fn layout_views_map_every_pane_and_tab_kind() {
        let (operator, _broker) = operator();
        let pane = workspace::PaneId::new();
        let tab = workspace::TabId::new();
        operator.api.publish(ApiSnapshot {
            focused_pane_id: Some(pane),
            panes: vec![::shell::services::ApiSnapshotPane {
                id: pane,
                active_tab_id: Some(tab),
                tabs: vec![::shell::services::ApiSnapshotTab {
                    id: tab,
                    title: "Settings".into(),
                    kind: TabKind::Settings,
                }],
            }],
            ..ApiSnapshot::default()
        });
        let views = operator.layout_views();
        assert_eq!(views.focused_pane_id, Some(pane.as_uuid()));
        assert_eq!(views.panes[0].active_tab_id, Some(tab.as_uuid()));
        assert_eq!(
            views.panes[0].tabs[0].kind,
            local_api::LayoutTabKindResponse::Settings
        );
    }
}

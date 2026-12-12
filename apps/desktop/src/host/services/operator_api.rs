//! The local operator API: one server for the process, whose requests reach
//! a live workspace window through [`OperatorWindows`]. It reads the
//! snapshot that window's shell publishes and queues commands for that
//! shell, both through the window's [`SharedApiState`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use uuid::Uuid;

use local_api::{CommandRefusal, LocalApiSurface};
use workspace::{RightDockPanel, TabKind};

use ::shell::{
    services::{ApiCommand, ApiSnapshot, CommandError, SharedApiState},
    workspace_actions::ViewAction,
};

/// The workspace windows the operator API reaches, by window id, the most
/// recently active first. The window coordinator registers a window when it
/// opens and removes it when it closes, so no request lands in a closed
/// window's state. Auxiliary windows (the edge) are not registered: they
/// have no pane layout to report and no window actions to run.
#[derive(Clone, Default)]
pub struct OperatorWindows(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    windows: Vec<(String, SharedApiState)>,
    /// The window each issued ticket went to, with that window's own
    /// ticket: every window numbers its commands from one.
    tickets: HashMap<u64, (String, u64)>,
    last_ticket: u64,
}

impl Registry {
    fn window(&self, id: &str) -> Option<&SharedApiState> {
        self.windows
            .iter()
            .find_map(|(window, api)| (window == id).then_some(api))
    }
}

impl OperatorWindows {
    /// Makes `id`'s window reachable, as the most recently active one.
    pub fn register(&self, id: &str, api: SharedApiState) {
        let mut registry = self.lock();
        registry.windows.retain(|(window, _)| window != id);
        registry.windows.insert(0, (id.to_owned(), api));
    }

    /// The window closed: nothing reaches it any more.
    pub fn unregister(&self, id: &str) {
        self.lock().windows.retain(|(window, _)| window != id);
    }

    /// The user activated `id`'s window, so requests go there from now on.
    pub fn activate(&self, id: &str) {
        let mut registry = self.lock();
        if let Some(index) = registry.windows.iter().position(|(window, _)| window == id) {
            let entry = registry.windows.remove(index);
            registry.windows.insert(0, entry);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The most recently active window's state.
    fn active(&self) -> Option<SharedApiState> {
        self.lock().windows.first().map(|(_, api)| api.clone())
    }

    fn all(&self) -> Vec<SharedApiState> {
        self.lock()
            .windows
            .iter()
            .map(|(_, api)| api.clone())
            .collect()
    }

    /// Queues a view command in the most recently active window and returns
    /// the operator's ticket for it.
    fn dispatch(&self, command: impl FnOnce(u64) -> ApiCommand) -> Result<u64, CommandRefusal> {
        let mut registry = self.lock();
        let (id, api) = registry
            .windows
            .first()
            .cloned()
            .ok_or_else(|| CommandRefusal::NotFound("no workspace window is open".into()))?;
        let window_ticket = api.push_view_command(command);
        registry.last_ticket += 1;
        let ticket = registry.last_ticket;
        registry.tickets.insert(ticket, (id, window_ticket));
        Ok(ticket)
    }

    /// The outcome of `ticket`'s command, once; a command whose window
    /// closed before applying it reports that.
    fn outcome(&self, ticket: u64) -> Option<Result<(), CommandRefusal>> {
        let mut registry = self.lock();
        let (id, window_ticket) = registry.tickets.get(&ticket)?.clone();
        let outcome = match registry.window(&id) {
            Some(api) => api.take_command_outcome(window_ticket)?.map_err(refusal),
            None => Err(CommandRefusal::Failed(
                "the window closed before it applied the command".into(),
            )),
        };
        registry.tickets.remove(&ticket);
        Some(outcome)
    }

    fn forget(&self, ticket: u64) {
        let mut registry = self.lock();
        if let Some((id, window_ticket)) = registry.tickets.remove(&ticket) {
            if let Some(api) = registry.window(&id) {
                api.forget_command(window_ticket);
            }
        }
    }
}

fn refusal(error: CommandError) -> CommandRefusal {
    match error {
        CommandError::NotFound(message) => CommandRefusal::NotFound(message),
        CommandError::Failed(message) => CommandRefusal::Failed(message),
    }
}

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

/// The surface the local API serves: requests about a window answer for
/// the most recently active live one.
#[derive(Clone)]
pub struct OperatorApi {
    windows: OperatorWindows,
}

impl OperatorApi {
    pub fn new(windows: OperatorWindows) -> Self {
        Self { windows }
    }

    /// What the most recently active window shows; nothing with no window.
    fn snapshot(&self) -> ApiSnapshot {
        self.windows
            .active()
            .map(|api| api.snapshot())
            .unwrap_or_default()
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
        layout_views(&self.snapshot())
    }
    fn set_tab_title(&self, tab: Uuid, title: String) -> bool {
        let owner = self.windows.all().into_iter().find(|api| {
            api.snapshot()
                .panes
                .iter()
                .any(|pane| pane.tabs.iter().any(|shown| shown.id.as_uuid() == tab))
        });
        let Some(owner) = owner else {
            return false;
        };
        owner.push_api_command(ApiCommand::SetTabTitle { tab, title });
        true
    }
    fn open(&self, link: &str, panel: Option<&str>) -> Result<u64, CommandRefusal> {
        let target = ::shell::deep_link::parse(link)
            .map_err(|error| CommandRefusal::Invalid(error.to_string()))?;
        let panel = panel.map(right_panel).transpose()?;
        self.windows.dispatch(|ticket| ApiCommand::Open {
            ticket,
            target,
            panel,
        })
    }
    fn run_action(&self, name: &str) -> Result<u64, CommandRefusal> {
        let action = ViewAction::from_name(name).ok_or_else(|| {
            CommandRefusal::NotFound(format!(
                "no window action '{name}'; use {}",
                ViewAction::names().collect::<Vec<_>>().join(", ")
            ))
        })?;
        self.windows
            .dispatch(|ticket| ApiCommand::Action { ticket, action })
    }
    fn command_outcome(&self, ticket: u64) -> Option<Result<(), CommandRefusal>> {
        self.windows.outcome(ticket)
    }
    fn forget_command(&self, ticket: u64) {
        self.windows.forget(ticket);
    }
    fn accessibility_tree(&self) -> serde_json::Value {
        self.windows
            .active()
            .and_then(|api| api.accessibility())
            .map_or(serde_json::Value::Null, |tree| tree.outline())
    }
    /// The projects of every live window.
    fn discovery_project_ids(&self) -> Vec<Uuid> {
        self.windows
            .all()
            .iter()
            .flat_map(|api| api.projects())
            .map(|project| project.id.into_uuid())
            .collect()
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    /// A live window as the operator reaches it: its bridge, and the feed
    /// its shell would apply.
    struct Window {
        api: SharedApiState,
        feed: ::shell::services::UiFeedReceiver,
    }

    impl Window {
        fn open(windows: &OperatorWindows, name: &str) -> Self {
            let (api, feed) = SharedApiState::new();
            windows.register(name, api.clone());
            Self { api, feed }
        }

        /// The window actions queued since the shell last drained them.
        fn queued_actions(&mut self) -> usize {
            self.feed.take().map_or(0, |feed| {
                feed.api_commands
                    .iter()
                    .filter(|command| matches!(command, ApiCommand::Action { .. }))
                    .count()
            })
        }
    }

    /// An operator over one live window.
    fn operator() -> (OperatorApi, Window) {
        let windows = OperatorWindows::default();
        let window = Window::open(&windows, "primary");
        (OperatorApi::new(windows), window)
    }

    /// An operator over two live windows, `second` opened last.
    fn two_windows() -> (OperatorApi, OperatorWindows, Window, Window) {
        let windows = OperatorWindows::default();
        let first = Window::open(&windows, "first");
        let second = Window::open(&windows, "second");
        (OperatorApi::new(windows.clone()), windows, first, second)
    }

    fn snapshot_with_tab(tab: workspace::TabId) -> ApiSnapshot {
        let pane = workspace::PaneId::new();
        ApiSnapshot {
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
        }
    }

    /// A command goes to the window the user last activated, and to a live
    /// one once that window closes; never to a closed window's state.
    #[test]
    fn view_commands_follow_the_most_recently_active_live_window() {
        let (operator, windows, mut first, mut second) = two_windows();
        operator.run_action("close-tab").unwrap();
        assert_eq!((first.queued_actions(), second.queued_actions()), (0, 1));

        windows.activate("first");
        operator.run_action("close-tab").unwrap();
        assert_eq!((first.queued_actions(), second.queued_actions()), (1, 0));

        windows.unregister("first");
        operator.run_action("close-tab").unwrap();
        assert_eq!(
            (first.queued_actions(), second.queued_actions()),
            (0, 1),
            "a closed window gets nothing"
        );
    }

    #[test]
    fn with_no_window_open_view_commands_are_refused() {
        let operator = OperatorApi::new(OperatorWindows::default());
        assert!(matches!(
            operator.run_action("close-tab"),
            Err(CommandRefusal::NotFound(_))
        ));
        assert!(matches!(
            operator.open("chro://home", None),
            Err(CommandRefusal::NotFound(_))
        ));
        assert!(!operator.set_tab_title(Uuid::from_u128(1), "Renamed".into()));
        assert_eq!(
            operator.layout_views(),
            local_api::LayoutViewsResponse::default()
        );
        assert_eq!(operator.accessibility_tree(), serde_json::Value::Null);
    }

    /// Each window numbers its own commands; the operator's tickets stay
    /// distinct across windows and report the outcome of the right one.
    #[test]
    fn tickets_name_one_command_across_windows() {
        let (operator, windows, first, second) = two_windows();
        let on_second = operator.run_action("close-tab").unwrap();
        windows.activate("first");
        let on_first = operator.run_action("close-tab").unwrap();
        assert_ne!(on_first, on_second);

        // Both windows gave their command their own ticket 1.
        first
            .api
            .settle_view_command(ApiSnapshot::default(), 1, Ok(()));
        assert_eq!(operator.command_outcome(on_second), None);
        assert_eq!(operator.command_outcome(on_first), Some(Ok(())));
        second.api.settle_view_command(
            ApiSnapshot::default(),
            1,
            Err(CommandError::Failed("busy".into())),
        );
        assert_eq!(
            operator.command_outcome(on_second),
            Some(Err(CommandRefusal::Failed("busy".into())))
        );
    }

    #[test]
    fn a_command_whose_window_closed_reports_that_instead_of_timing_out() {
        let (operator, windows, _first, _second) = two_windows();
        let ticket = operator.run_action("close-tab").unwrap();
        windows.unregister("second");
        assert!(matches!(
            operator.command_outcome(ticket),
            Some(Err(CommandRefusal::Failed(message))) if message.contains("closed")
        ));
        assert_eq!(operator.command_outcome(ticket), None, "reported once");
    }

    /// A tab title goes to the window that shows the tab, whichever is
    /// active; a tab no window shows is not renamed.
    #[test]
    fn tab_titles_go_to_the_window_showing_the_tab() {
        let (operator, _windows, mut first, mut second) = two_windows();
        let tab = workspace::TabId::new();
        first.api.publish(snapshot_with_tab(tab));
        assert!(operator.set_tab_title(tab.as_uuid(), "Renamed".into()));
        assert!(first.feed.take().is_some_and(|feed| matches!(
            feed.api_commands.as_slice(),
            [ApiCommand::SetTabTitle { title, .. }] if title == "Renamed"
        )));
        assert!(second
            .feed
            .take()
            .is_none_or(|feed| feed.api_commands.is_empty()));
        assert!(!operator.set_tab_title(Uuid::from_u128(7), "Nowhere".into()));
    }

    /// Layout describes the window commands would go to.
    #[test]
    fn layout_is_read_from_the_most_recently_active_window() {
        let (operator, windows, first, _second) = two_windows();
        let tab = workspace::TabId::new();
        first.api.publish(snapshot_with_tab(tab));
        assert!(operator.layout_views().panes.is_empty());
        windows.activate("first");
        assert_eq!(operator.layout_views().panes[0].tabs[0].id, tab.as_uuid());
    }

    /// The supervisor no longer fetches projects before readiness, so the local
    /// API's backend status takes them from the session driver's published list:
    /// one projects request at startup, and the status never lags the sidebar.
    #[test]
    fn queued_api_commands_wake_the_ui_feed_without_a_render() {
        let (operator, mut window) = operator();
        let tab = workspace::TabId::new();
        window.api.publish(snapshot_with_tab(tab));
        window.feed.take();
        assert!(window.feed.take().is_none());
        assert!(operator.set_tab_title(tab.as_uuid(), "Renamed".into()));
        let feed = window.feed.take().expect(
            "an API command must wake the model instead of waiting for an unrelated input frame",
        );
        assert!(
            matches!(feed.api_commands.as_slice(),[ApiCommand::SetTabTitle{tab: renamed,title}] if *renamed==tab.as_uuid() && title=="Renamed")
        );
        assert!(
            window.feed.take().is_none(),
            "drained commands must not keep the window awake"
        );
    }

    #[test]
    fn view_commands_are_queued_with_tickets_and_report_their_outcome() {
        let (operator, mut window) = operator();
        let first = operator
            .open("chro://settings/editor", Some("git"))
            .unwrap();
        let second = operator.run_action("close-tab").unwrap();
        assert_ne!(second, first);
        let feed = window.feed.take().unwrap();
        let [ApiCommand::Open {
            ticket: open_ticket,
            target: ::shell::deep_link::DeepLinkTarget::Settings(Some(_)),
            panel: Some(RightDockPanel::SourceControl),
        }, ApiCommand::Action {
            ticket: action_ticket,
            action: ViewAction::CloseTab,
        }] = feed.api_commands.as_slice()
        else {
            panic!("unexpected commands: {:?}", feed.api_commands);
        };

        assert_eq!(operator.command_outcome(first), None);
        window
            .api
            .settle_view_command(ApiSnapshot::default(), *open_ticket, Ok(()));
        assert_eq!(operator.command_outcome(first), Some(Ok(())));
        assert_eq!(
            operator.command_outcome(first),
            None,
            "an outcome is read once"
        );
        window.api.settle_view_command(
            ApiSnapshot::default(),
            *action_ticket,
            Err(CommandError::NotFound("gone".into())),
        );
        assert_eq!(
            operator.command_outcome(second),
            Some(Err(CommandRefusal::NotFound("gone".into())))
        );
    }

    #[test]
    fn bad_view_commands_are_refused_before_queueing() {
        let (operator, mut window) = operator();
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
        assert!(window
            .feed
            .take()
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
        let (operator, window) = operator();
        let tab = workspace::TabId::new();
        let snapshot = snapshot_with_tab(tab);
        let pane = snapshot.focused_pane_id.map(|pane| pane.as_uuid());
        window.api.publish(snapshot);
        let views = operator.layout_views();
        assert_eq!(views.focused_pane_id, pane);
        assert_eq!(views.panes[0].active_tab_id, Some(tab.as_uuid()));
        assert_eq!(
            views.panes[0].tabs[0].kind,
            local_api::LayoutTabKindResponse::Settings
        );
    }
}

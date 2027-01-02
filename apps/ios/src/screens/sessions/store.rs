//! The live workspace the left panel, the palette and Home read: sessions,
//! projects and the shared list preferences, kept current from the services'
//! watches, plus the left panel's own browsing state.
use super::attention::{session_inbox_state, InboxItem, InboxState};
use super::layout::{
    related_sessions, LayoutInput, LeadingMarker, Nesting, SessionListLayout, SessionListRow,
    StatusMarker, Subline,
};
use crate::api::ApiError;
use crate::screens::home::composer::ComposerModel;
use crate::screens::system::run_notifications::{AlertSwitches, RunNotifier};
use crate::services::automations::AutomationsModel;
use crate::services::composer::ComposerService;
use crate::services::connection::Connection;
use crate::services::conversation::{ConversationService, PREFETCH_LIMIT};
use crate::services::model::notify_on_change;
use crate::services::onboarding::OnboardingService;
use crate::services::projects::{ProjectRow, ProjectSummary, ProjectsService, ProjectsState};
use crate::services::sessions::{SessionCounts, SessionSummary, SessionsService, SessionsSnapshot};
use crate::services::settings::DeviceSettings;
use crate::services::ui_state::{
    ChatOrder, PullRequestFilter, SessionGroupMode, SessionListPreferences, SessionListSection,
    SessionSortMode, ShowOption, SidebarFilters, StatusFilter, UiSnapshot, UiStateService,
};
use crate::services::Client;
use crate::shell::{
    Navigator, PanelRoute, Route, Shell, Tab, TabBadges, Toast, ToastAction, DEFAULT_DURATION,
};
use chrono::Utc;
use futures::StreamExt;
use gpui::{App, AppContext, Context, Entity, SharedString, Task, WeakEntity, Window};
use server_contract::TaskId;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// The services of one desktop, built over its link.
#[derive(Clone)]
pub struct WorkspaceServices {
    pub ui: UiStateService,
    pub files: crate::services::files::FilesService,
    pub projects: ProjectsService,
    pub composer: ComposerService,
    pub sessions: SessionsService,
    pub onboarding: OnboardingService,
}

impl WorkspaceServices {
    pub fn new(client: Client) -> Self {
        let files = crate::services::files::FilesService::new(
            crate::services::checkout::PanelCalls::new(client.clone()),
        );
        let ui = UiStateService::new(client.clone());
        let projects = ProjectsService::new(client.clone(), ui.clone());
        let composer = ComposerService::new(client.clone(), projects.clone());
        let sessions = SessionsService::new(
            client.clone(),
            ui.clone(),
            projects.clone(),
            composer.clone(),
        );
        let onboarding = OnboardingService::new(client, ui.clone(), sessions.clone());
        Self {
            files,
            ui,
            projects,
            composer,
            sessions,
            onboarding,
        }
    }
}

/// Which screens of other modules exist, read once from the navigator's factory.
#[derive(Clone, Copy, Debug, Default)]
pub struct Screens {
    pub session: bool,
    pub release_notes: bool,
    pub skills: bool,
    pub gallery: bool,
}

pub struct Workspace {
    pub services: WorkspaceServices,
    /// Whether the desktop answers, as the screens show it.
    pub connection: Entity<Connection>,
    pub shell: Shell,
    /// Settings, agent status, feedback and release notes for the title bar.
    pub system: Option<crate::screens::system::SystemContext>,
    /// The desktop's automations: which sessions they run in, which are quiet, their runs.
    pub automations: AutomationsModel,
    /// Posts the local notifications of runs that end or wait while the app is away.
    run_notifier: Entity<RunNotifier>,
    conversation: ConversationService,
    navigator: Option<WeakEntity<Navigator>>,
    /// The root tab shown under the pushed screens.
    tab: Tab,
    pub(super) pending_search: Option<String>,
    screens: Option<Screens>,
    sessions: SessionsSnapshot,
    held_counts: std::cell::OnceCell<HashMap<String, usize>>,
    ui: UiSnapshot,
    rows: Arc<Vec<ProjectRow>>,
    projects: ProjectsState,
    preferences: SessionListPreferences,
    /// The session last opened from the list: highlighted, with its relations drawn.
    pub focused_session_id: Option<String>,
    pub collapsed_projects: HashSet<String>,
    pub collapsed_groups: HashSet<String>,
    pub collapsed_delegations: HashSet<String>,
    /// Delegators whose finished sessions are all listed.
    pub unfolded_delegations: HashSet<String>,
    pub unfolded_groups: HashSet<String>,
    /// The project New chat starts in, as chosen beside the button; None is
    /// a chat outside any project.
    new_chat_project: Option<String>,
    drafts: HashMap<String, Entity<ComposerModel>>,
    /// Sessions whose delete is confirmed: hidden everywhere until the stream drops them.
    deleting: HashSet<String>,
    /// Archived sessions under delete that the host's counts still include, per project.
    still_counted: HashMap<String, Vec<String>>,
    _watches: Vec<Task<()>>,
}

impl Workspace {
    pub fn new(client: Client, shell: Shell, cx: &mut Context<Self>) -> Self {
        let automations = AutomationsModel::new(client.clone());
        let connection = cx.new(|cx| Connection::new(client.clone(), cx));
        let conversation = ConversationService::new(client.clone());
        let mut states = client.link().states();
        let services = WorkspaceServices::new(client);
        services.sessions.start();
        let mut watches = Vec::new();
        notify_on_change(automations.changes(), cx);
        let mut notices = automations.notices();
        let toasts = shell.toasts.clone();
        watches.push(cx.spawn(async move |_, cx| {
            while let Some(notice) = notices.next().await {
                toasts.update(cx, |toasts, cx| toasts.title(notice.text(), cx));
            }
        }));
        watches.push(cx.spawn(async move |this, cx| {
            while states.changed().await.is_ok() {
                let connected = matches!(
                    *states.borrow_and_update(),
                    mobile_link::client::LinkState::Connected
                );
                if this
                    .update(cx, |this, _| {
                        this.conversation.clear_warm();
                        if connected {
                            this.prefetch();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        let mut sessions = services.sessions.changes();
        watches.push(cx.spawn(async move |this, cx| {
            while sessions.changed().await.is_ok() {
                let snapshot = sessions.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| this.receive_sessions(snapshot, cx))
                    .is_err()
                {
                    return;
                }
            }
        }));
        if let Some(launch) = launch_automation_action(automations.clone(), cx) {
            watches.push(launch);
        }
        let mut ui = services.ui.changes();
        watches.push(cx.spawn(async move |this, cx| {
            while ui.changed().await.is_ok() {
                let snapshot = ui.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        let pins = std::mem::take(&mut this.preferences.pins);
                        this.ui = snapshot;
                        this.derive(cx);
                        if pins != this.preferences.pins {
                            this.prefetch();
                        }
                        this.automations
                            .note_views(task_ids(&this.preferences.viewed_at));
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        let mut rows = services.projects.changes();
        watches.push(cx.spawn(async move |this, cx| {
            while rows.changed().await.is_ok() {
                let snapshot = rows.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        this.rows = snapshot;
                        this.derive(cx);
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        let workspace = Self {
            sessions: services.sessions.snapshot(),
            held_counts: Default::default(),
            ui: services.ui.snapshot(),
            rows: services.projects.rows(),
            projects: ProjectsState::default(),
            preferences: services.ui.snapshot().preferences(),
            services,
            connection,
            shell,
            system: None,
            automations,
            conversation: conversation.clone(),
            run_notifier: cx.new(|cx| RunNotifier::new(conversation, cx)),
            navigator: None,
            tab: Tab::default(),
            pending_search: None,
            screens: None,
            focused_session_id: None,
            collapsed_projects: HashSet::new(),
            collapsed_groups: HashSet::new(),
            collapsed_delegations: HashSet::new(),
            unfolded_delegations: HashSet::new(),
            unfolded_groups: HashSet::new(),
            new_chat_project: None,
            drafts: HashMap::new(),
            deleting: HashSet::new(),
            still_counted: HashMap::new(),
            _watches: watches,
        };
        workspace.prefetch();
        workspace
    }

    fn prefetch(&self) {
        if !self.sessions.received
            || !matches!(
                self.conversation.client().link().state(),
                mobile_link::client::LinkState::Connected
            )
        {
            return;
        }
        let mut rows: Vec<_> = self
            .held()
            .filter(|s| s.status != crate::services::sessions::ARCHIVED_STATUS)
            .collect();
        let rank = |s: &&SessionSummary| {
            std::cmp::Reverse((
                s.awaiting_input,
                s.is_running,
                self.is_pinned(&s.id),
                s.updated_at,
            ))
        };
        if rows.len() > PREFETCH_LIMIT {
            rows.select_nth_unstable_by_key(PREFETCH_LIMIT, rank);
            rows.truncate(PREFETCH_LIMIT);
        }
        rows.sort_unstable_by_key(rank);
        self.conversation
            .warm(&rows.into_iter().map(|s| s.id.clone()).collect::<Vec<_>>());
    }

    #[cfg(test)]
    pub(crate) fn install_list_fixture(
        &mut self,
        projects: Vec<ProjectSummary>,
        sessions: Vec<SessionSummary>,
    ) {
        // Keep the fake desktop's empty snapshots from replacing the fixture.
        self._watches.clear();
        self.conversation.clear_warm();
        self.projects.open_projects = projects;
        self.projects.is_loaded = true;
        self.held_counts.take();
        self.sessions.sessions = Arc::new(sessions);
        self.sessions.received = true;
        self.preferences.nest_delegations = true;
    }

    /// General projects for the Chats section, each with `archived` sessions counted.
    #[cfg(test)]
    pub(crate) fn install_chats_fixture(&mut self, generals: &[(&str, usize)]) {
        for (id, archived) in generals {
            self.projects.scratch_project_ids.insert((*id).to_owned());
            Arc::make_mut(&mut self.sessions.counts).insert(
                (*id).to_owned(),
                SessionCounts {
                    live: 0,
                    archived: *archived,
                },
            );
        }
    }

    fn receive_sessions(&mut self, snapshot: SessionsSnapshot, cx: &mut Context<Self>) {
        // The host's counts changed: archived sessions it counted out are not subtracted again.
        for (project_id, waiting) in self.still_counted.iter_mut() {
            let before = self
                .sessions
                .counts
                .get(project_id)
                .map_or(0, |c| c.archived);
            let after = snapshot.counts.get(project_id).map_or(0, |c| c.archived);
            let counted_out = before.saturating_sub(after);
            waiting.drain(..counted_out.min(waiting.len()));
        }
        let live: HashSet<_> = snapshot
            .sessions
            .iter()
            .filter(|s| s.status != crate::services::sessions::ARCHIVED_STATUS)
            .map(|s| s.id.as_str())
            .collect();
        for session in self.sessions.sessions.iter() {
            if !live.contains(session.id.as_str()) {
                self.conversation.evict(&session.id);
            }
        }
        self.held_counts.take();
        self.sessions = snapshot;
        self.prefetch();
        // A run starting or ending anywhere changes an automation's last result and next run.
        self.automations.follow(
            self.sessions
                .sessions
                .iter()
                .filter_map(|s| Some((s.id.parse::<TaskId>().ok()?, s.is_running))),
        );
        let switches = self.system.as_ref().map_or(AlertSwitches::OFF, |system| {
            AlertSwitches::read(&DeviceSettings::new(system.defaults.clone()))
        });
        let sessions = &self.sessions.sessions;
        self.run_notifier
            .update(cx, |notifier, cx| notifier.observe(sessions, switches, cx));
        cx.notify();
    }

    fn derive(&mut self, cx: &mut Context<Self>) {
        self.projects = ProjectsState::derive(&self.ui, &self.rows);
        self.preferences = self.ui.preferences();
        cx.notify();
    }

    pub fn set_navigator(&mut self, navigator: WeakEntity<Navigator>) {
        self.navigator = Some(navigator);
    }

    // MARK: Reading

    /// The desktop's projects arrived, and the list and UI state sent their first value.
    pub fn is_loaded(&self) -> bool {
        self.projects.is_loaded && self.sessions.received
    }

    pub fn projects(&self) -> &ProjectsState {
        &self.projects
    }

    /// The projects New chat can start in: the open ones, scratch chats' own left out.
    pub fn new_chat_projects(&self) -> impl Iterator<Item = &ProjectSummary> {
        self.projects
            .open_projects
            .iter()
            .filter(|project| !self.is_scratch(&project.id))
    }

    /// The project New chat starts in, while it is still open.
    pub fn new_chat_project(&self) -> Option<&ProjectSummary> {
        let id = self.new_chat_project.as_deref()?;
        self.new_chat_projects().find(|project| project.id == id)
    }

    pub fn set_new_chat_project(&mut self, project_id: Option<String>, cx: &mut Context<Self>) {
        self.new_chat_project = project_id;
        cx.notify();
    }

    pub fn preferences(&self) -> &SessionListPreferences {
        &self.preferences
    }

    /// The held sessions as every screen shows them: one whose delete is
    /// confirmed leaves before the desktop finishes removing it.
    pub fn sessions(&self) -> Vec<SessionSummary> {
        self.held().cloned().collect()
    }

    /// The held sessions without the ones being deleted.
    pub fn held(&self) -> impl Iterator<Item = &SessionSummary> {
        self.sessions
            .sessions
            .iter()
            .filter(|s| !self.deleting.contains(&s.id))
    }

    pub fn session(&self, id: &str) -> Option<SessionSummary> {
        if self.deleting.contains(id) {
            return None;
        }
        self.sessions.sessions.iter().find(|s| s.id == id).cloned()
    }

    pub fn layout(&self) -> SessionListLayout {
        let sessions = self.sessions();
        let quiet_session_ids: HashSet<String> = sessions
            .iter()
            .filter(|s| {
                s.id.parse::<TaskId>()
                    .is_ok_and(|id| self.automations.is_quiet(id))
            })
            .map(|s| s.id.clone())
            .collect();
        SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &self.projects.open_projects,
            scratch_project_ids: &self.projects.scratch_project_ids,
            pins: &self.preferences.pins,
            viewed_at: &self.preferences.viewed_at,
            quiet_session_ids: &quiet_session_ids,
            sort_mode: self.preferences.sort_mode,
            group_mode: self.preferences.group_mode,
            chat_order: self.preferences.chat_order,
            filters: &self.preferences.filters,
            nesting: self.preferences.nest_delegations.then_some(Nesting {
                collapsed: &self.collapsed_delegations,
                unfolded: &self.unfolded_delegations,
            }),
            now: Utc::now(),
        })
    }

    /// Attention state of a session in open/scratch projects (`None` when idle & read).
    pub fn inbox_state(&self, session: &SessionSummary) -> Option<InboxState> {
        let quiet = session
            .id
            .parse::<TaskId>()
            .is_ok_and(|id| self.automations.is_quiet(id));
        session_inbox_state(
            session,
            self.preferences.viewed_at.get(&session.id).copied(),
            quiet,
        )
    }

    /// All sessions in open or scratch projects that currently carry an inbox attention state.
    pub fn inbox_items(&self) -> Vec<InboxItem> {
        let open: HashSet<&str> = self
            .projects
            .open_projects
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        self.sessions()
            .into_iter()
            .filter(|s| {
                open.contains(s.project_id.as_str())
                    || self.projects.scratch_project_ids.contains(&s.project_id)
            })
            .filter_map(|s| {
                let state = self.inbox_state(&s)?;
                Some(InboxItem {
                    id: s.id,
                    state,
                    updated_at: s.updated_at,
                })
            })
            .collect()
    }

    /// What the tab bar's badges count: sessions waiting on the user, and
    /// automations whose last run is unread.
    pub fn tab_badges(&self) -> TabBadges {
        TabBadges {
            inbox: self
                .inbox_items()
                .iter()
                .filter(|item| item.state == InboxState::Waiting)
                .count(),
            automations: self
                .automations
                .automations()
                .into_iter()
                .filter(|a| a.unread)
                .count(),
        }
    }

    pub fn related(&self) -> HashSet<String> {
        related_sessions(self.focused_session_id.as_deref(), &self.sessions())
    }

    /// Live sessions of these projects the host has not sent yet.
    pub fn unheld(&self, project_ids: &[String]) -> usize {
        let counts = self.held_counts.get_or_init(|| {
            let mut counts = HashMap::new();
            for session in self.sessions.sessions.iter() {
                if let Some(count) = counts.get_mut(&session.project_id) {
                    *count += 1;
                } else {
                    counts.insert(session.project_id.clone(), 1);
                }
            }
            counts
        });
        project_ids
            .iter()
            .map(|id| {
                let held = counts.get(id).copied().unwrap_or_default();
                self.sessions
                    .counts
                    .get(id)
                    .map_or(0, |c: &SessionCounts| c.live)
                    .saturating_sub(held)
            })
            .sum()
    }

    pub fn has_archived(&self, project_id: &str) -> bool {
        let counted = self
            .sessions
            .counts
            .get(project_id)
            .map_or(0, |c| c.archived);
        let under_delete = self.still_counted.get(project_id).map_or(0, Vec::len);
        counted.saturating_sub(under_delete) > 0
    }

    /// The General projects holding the Chats section's sessions.
    pub fn scratch_project_ids(&self) -> Vec<String> {
        self.projects.scratch_project_ids()
    }

    pub fn has_archived_chats(&self) -> bool {
        self.projects
            .scratch_project_ids
            .iter()
            .any(|id| self.has_archived(id))
    }

    pub fn project(&self, id: &str) -> Option<&ProjectSummary> {
        self.projects.project(id)
    }

    pub fn is_scratch(&self, project_id: &str) -> bool {
        self.projects.is_scratch(project_id)
    }

    /// The name a session row shows for its project; scratch chats read "Chats".
    pub fn project_name(&self, project_id: &str) -> Option<String> {
        if self.is_scratch(project_id) {
            return Some(SessionListSection::Chats.title().to_owned());
        }
        self.project(project_id).map(|p| p.name.clone())
    }

    /// Search also returns sessions outside open and recent projects.
    pub(super) fn search_project(&self, id: &str) -> String {
        self.project_name(id)
            .or_else(|| {
                self.rows
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.name.clone())
            })
            .unwrap_or_default()
    }

    pub fn is_pinned(&self, id: &str) -> bool {
        self.preferences.pins.contains_key(id)
    }

    /// The unread mark (use-session-read-state.ts): a session whose last
    /// automation run stays out of the inbox reads as viewed.
    pub fn marker(&self, session: &SessionSummary) -> Option<StatusMarker> {
        let task = session.id.parse::<TaskId>().ok();
        StatusMarker::derive(
            session,
            self.preferences.viewed_at.get(&session.id).copied(),
            task.is_some_and(|id| self.automations.is_quiet(id)),
        )
    }

    /// What leads the session's row. Only the session list tells scheduled
    /// sessions apart by their clock (session-row.tsx); the palette shows the icon.
    pub fn leading_marker(&self, session: &SessionSummary, shows_schedule: bool) -> LeadingMarker {
        let scheduled = shows_schedule
            && session
                .id
                .parse::<TaskId>()
                .is_ok_and(|id| self.automations.automation_for_session(id).is_some());
        LeadingMarker::resolve(
            self.marker(session),
            session.icon.as_deref(),
            scheduled,
            self.preferences.session_icons,
        )
    }

    /// The line under a row's title. `names_project` where the row does not
    /// already stand under its project.
    pub fn subline(&self, row: &SessionListRow, names_project: bool) -> Option<Subline> {
        let session = &row.session;
        let delegator = session.delegated_from_id.as_deref().and_then(|id| {
            self.sessions
                .sessions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.display_title().to_owned())
        });
        Subline::derive(
            session,
            delegator.as_deref(),
            names_project
                .then(|| self.project_name(&session.project_id))
                .flatten()
                .as_deref(),
            row.depth > 0,
            self.preferences.show.summary,
        )
    }

    // MARK: Screens and navigation

    pub fn navigator(&self) -> Option<Entity<Navigator>> {
        self.navigator.as_ref().and_then(WeakEntity::upgrade)
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// Shows `tab` at the root of the stack.
    pub fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            cx.notify();
        }
    }

    pub fn close_session(&self, session_id: &str, cx: &mut App) {
        if let Some(navigator) = self.navigator() {
            navigator.update(cx, |nav, cx| nav.close_session(session_id, cx));
        }
    }

    /// Opens a session's conversation when that screen exists; the row is
    /// focused either way. The push runs after this update, so the screen
    /// being built may read the workspace.
    pub fn open_session(&mut self, session_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.note_opened(session_id, cx);
        let workspace = cx.entity().downgrade();
        let route = Route::Session {
            id: session_id.to_owned(),
        };
        window.defer(cx, move |window, cx| {
            if screens(&workspace, window, cx).session {
                push(&workspace, route, window, cx);
            }
        });
    }

    pub fn toast(&self, title: impl Into<SharedString>, description: Option<String>, cx: &mut App) {
        let toast = Toast {
            title: title.into(),
            description: description.map(Into::into),
            action: None,
        };
        self.shell
            .toasts
            .update(cx, |toasts, cx| toasts.show(toast, DEFAULT_DURATION, cx));
    }

    pub fn toast_with_action(
        &self,
        title: impl Into<SharedString>,
        action: ToastAction,
        duration: Duration,
        cx: &mut App,
    ) {
        let toast = Toast {
            title: title.into(),
            description: None,
            action: Some(action),
        };
        self.shell
            .toasts
            .update(cx, |toasts, cx| toasts.show(toast, duration, cx));
    }

    pub fn set_default_agent(
        &mut self,
        agent: crate::services::composer::AgentKind,
        cx: &mut Context<Self>,
    ) {
        self.services.sessions.set_profile_agent(agent.clone());
        let runtime = crate::services::composer::RuntimeChoice::new(agent);
        for draft in self.drafts.values() {
            draft.update(cx, |m, cx| m.apply_default(runtime.clone(), cx));
        }
    }

    pub fn session_started(&mut self, id: &str, cx: &mut Context<Self>) {
        self.receive_sessions(self.services.sessions.snapshot(), cx);
        self.note_opened(id, cx);
    }

    /// The composer draft of a project's launcher; drafts survive leaving it.
    pub fn draft(&mut self, project_id: &str, cx: &mut Context<Self>) -> Entity<ComposerModel> {
        if let Some(existing) = self.drafts.get(project_id) {
            return existing.clone();
        }
        let scratch = self.is_scratch(project_id);
        let services = self.services.clone();
        let project = project_id.to_owned();
        let model = cx.new(|cx| {
            let mut model = ComposerModel::new(project, scratch, services, cx);
            if let Some(system) = &self.system {
                model.follow_cloud(system.cloud.clone(), cx);
            }
            model
        });
        self.drafts.insert(project_id.to_owned(), model.clone());
        model
    }

    // MARK: Actions

    /// New chat (use-new-chat.ts): ensures the General project on the host,
    /// which has none until the first chat, then opens the launcher on it.
    pub fn open_scratch_chat(
        &self,
        open: impl FnOnce(String, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let projects = self.services.projects.clone();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = projects.ensure_scratch_project().await;
            let _ = handle.update(cx, |_, window, cx| match result {
                Ok(id) => open(id, window, cx),
                Err(error) => {
                    this.update(cx, |this, cx| {
                        this.toast("Failed to start session", Some(error.message), cx)
                    })
                    .ok();
                }
            });
        })
        .detach();
    }

    /// Opening a session records the view (clearing its unread mark) and focuses its row.
    pub fn note_opened(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.focused_session_id = Some(session_id.to_owned());
        cx.notify();
        let (sessions, ui) = (self.services.sessions.clone(), self.services.ui.clone());
        let id = session_id.to_owned();
        cx.spawn(async move |_, _| {
            // A search result outside the held window stays current while it is open.
            sessions.hold(std::slice::from_ref(&id)).await;
            let _ = ui.mark_viewed(&id, Utc::now()).await;
        })
        .detach();
    }

    /// "Show more" past the held rows: the host sends the projects' next page.
    pub fn show_more(
        &self,
        project_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), ApiError>> {
        let sessions = self.services.sessions.clone();
        let wanted: Vec<String> = project_ids
            .into_iter()
            .filter(|id| self.unheld(std::slice::from_ref(id)) > 0)
            .collect();
        cx.spawn(async move |_, _| {
            for project_id in wanted {
                sessions.show_more(&project_id).await?;
            }
            Ok(())
        })
    }

    /// Runs a UI-state change; the store follows its watch.
    fn write_ui<F, Fut>(&self, change: F, cx: &mut Context<Self>)
    where
        F: FnOnce(UiStateService) -> Fut + 'static,
        Fut: std::future::Future<Output = Result<(), ApiError>> + 'static,
    {
        let ui = self.services.ui.clone();
        cx.spawn(async move |_, _| {
            let _ = change(ui).await;
        })
        .detach();
    }

    pub fn toggle_pin(&self, session_id: &str, cx: &mut Context<Self>) {
        let id = session_id.to_owned();
        self.write_ui(
            move |ui| async move { ui.toggle_pin(&id, Utc::now()).await },
            cx,
        );
    }

    pub fn set_sort_mode(&self, mode: SessionSortMode, cx: &mut Context<Self>) {
        self.write_ui(move |ui| async move { ui.set_sort_mode(mode).await }, cx);
    }

    pub fn set_group_mode(&self, mode: SessionGroupMode, cx: &mut Context<Self>) {
        self.write_ui(move |ui| async move { ui.set_group_mode(mode).await }, cx);
    }

    pub fn set_chat_order(&self, order: ChatOrder, cx: &mut Context<Self>) {
        self.write_ui(move |ui| async move { ui.set_chat_order(order).await }, cx);
    }

    pub fn toggle_show_option(&self, option: ShowOption, cx: &mut Context<Self>) {
        let next = self.preferences.show.toggled(option);
        self.write_ui(move |ui| async move { ui.set_show_options(next).await }, cx);
    }

    pub fn toggle_session_icons(&self, cx: &mut Context<Self>) {
        let next = !self.preferences.session_icons;
        self.write_ui(
            move |ui| async move { ui.set_session_icons(next).await },
            cx,
        );
    }

    pub fn toggle_nest_delegations(&self, cx: &mut Context<Self>) {
        let next = !self.preferences.nest_delegations;
        self.write_ui(
            move |ui| async move { ui.set_nest_delegations(next).await },
            cx,
        );
    }

    pub fn toggle_status_filter(&self, filter: StatusFilter, cx: &mut Context<Self>) {
        let mut next = self.preferences.filters.clone();
        if !next.status.remove(&filter) {
            next.status.insert(filter);
        }
        self.write_ui(move |ui| async move { ui.set_filters(&next).await }, cx);
    }

    pub fn toggle_pr_filter(&self, filter: PullRequestFilter, cx: &mut Context<Self>) {
        let mut next = self.preferences.filters.clone();
        if !next.pull_request.remove(&filter) {
            next.pull_request.insert(filter);
        }
        self.write_ui(move |ui| async move { ui.set_filters(&next).await }, cx);
    }

    pub fn reset_filters(&self, cx: &mut Context<Self>) {
        let next = SidebarFilters::default();
        self.write_ui(move |ui| async move { ui.set_filters(&next).await }, cx);
    }

    /// Marks a session viewed and its automation run read, without moving `focused_session_id`.
    pub fn mark_viewed_quietly(&self, session_id: &str, cx: &mut Context<Self>) {
        let (sessions, ui) = (self.services.sessions.clone(), self.services.ui.clone());
        let automations = self.automations.clone();
        let id = session_id.to_owned();
        cx.spawn(async move |_, _| {
            sessions.hold(std::slice::from_ref(&id)).await;
            let _ = ui.mark_viewed(&id, Utc::now()).await;
            if let Ok(task_id) = id.parse::<TaskId>() {
                if let Some(auto) = automations.automation_for_session(task_id) {
                    if auto.unread {
                        automations.mark_read(auto.id).await;
                    }
                }
            }
        })
        .detach();
    }

    /// Marks every unread finished session and unread automation run as read.
    pub fn mark_all_read(&self, cx: &mut Context<Self>) {
        let now = Utc::now();
        let entries: Vec<(String, chrono::DateTime<Utc>)> = self
            .sessions()
            .into_iter()
            .filter(|s| {
                matches!(
                    self.marker(s),
                    Some(StatusMarker::CompletedUnread | StatusMarker::FailedUnread)
                )
            })
            .map(|s| (s.id.clone(), s.updated_at.max(now)))
            .collect();
        let automations = self.automations.clone();
        let unread_automations: Vec<_> = automations
            .automations()
            .into_iter()
            .filter(|a| a.unread)
            .map(|a| a.id)
            .collect();
        let ui = self.services.ui.clone();
        cx.spawn(async move |_, _| {
            let _ = ui.mark_all_viewed(entries).await;
            for id in unread_automations {
                automations.mark_read(id).await;
            }
        })
        .detach();
    }

    /// Updates a session's icon on the paired desktop (`PATCH /v1/sessions/:id`).
    pub fn set_session_icon(&self, session_id: &str, icon: &str, cx: &mut Context<Self>) {
        let sessions = self.services.sessions.clone();
        let id = session_id.to_owned();
        let icon = icon.to_owned();
        cx.spawn(async move |this, cx| {
            if let Err(error) = sessions.set_icon(&id, &icon).await {
                let _ = this.update(cx, |this, cx| {
                    this.toast("Failed to update icon", Some(error.message), cx);
                });
            }
        })
        .detach();
    }

    pub fn toggle_section(&self, section: SessionListSection, cx: &mut Context<Self>) {
        let mut sections = self.preferences.collapsed_sections.clone();
        if !sections.remove(&section) {
            sections.insert(section);
        }
        self.write_ui(
            move |ui| async move { ui.set_collapsed_sections(&sections).await },
            cx,
        );
    }

    pub fn toggle_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.collapsed_projects, project_id);
        cx.notify();
    }

    pub fn toggle_session_group(&mut self, key: &str, cx: &mut Context<Self>) {
        toggle(&mut self.collapsed_groups, key);
        cx.notify();
    }

    /// Collapse every project or status/date group, or expand them all when all are collapsed.
    pub fn toggle_all_projects(&mut self, cx: &mut Context<Self>) {
        let layout = self.layout();
        if layout.group_mode == SessionGroupMode::Project {
            let ids: HashSet<String> = layout.projects.into_iter().map(|g| g.project.id).collect();
            if ids.is_subset(&self.collapsed_projects) {
                self.collapsed_projects.retain(|id| !ids.contains(id));
            } else {
                self.collapsed_projects.extend(ids);
            }
        } else {
            let keys: HashSet<String> = layout
                .groups
                .into_iter()
                .filter(|g| g.title.is_some())
                .map(|g| g.key)
                .collect();
            if keys.is_subset(&self.collapsed_groups) {
                self.collapsed_groups.retain(|k| !keys.contains(k));
            } else {
                self.collapsed_groups.extend(keys);
            }
        }
        cx.notify();
    }

    pub fn toggle_delegation(&mut self, session_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.collapsed_delegations, session_id);
        cx.notify();
    }

    /// Shows every finished session of a delegation, or folds them again.
    pub fn toggle_finished_delegations(&mut self, session_id: &str, cx: &mut Context<Self>) {
        toggle(&mut self.unfolded_delegations, session_id);
        cx.notify();
    }

    pub fn toggle_unfolded(&mut self, key: &str, cx: &mut Context<Self>) {
        toggle(&mut self.unfolded_groups, key);
        cx.notify();
    }

    /// Live sessions of any project matching `query`, searched on the host.
    pub fn search(&self, query: String, cx: &mut Context<Self>) -> Task<Vec<SessionSummary>> {
        let sessions = self.services.sessions.clone();
        cx.spawn(async move |this, cx| {
            let found = sessions.search(&query).await.unwrap_or_default();
            this.read_with(cx, |this, _| {
                found
                    .into_iter()
                    .filter(|s| !this.deleting.contains(&s.id))
                    .collect()
            })
            .unwrap_or_default()
        })
    }

    // MARK: Removal bookkeeping (screens/sessions/removal.rs drives it)

    pub(super) fn begin_delete(
        &mut self,
        session: &SessionSummary,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.deleting.insert(session.id.clone()) {
            return false;
        }
        if session.status == crate::services::sessions::ARCHIVED_STATUS {
            self.still_counted
                .entry(session.project_id.clone())
                .or_default()
                .push(session.id.clone());
        }
        if self.focused_session_id.as_deref() == Some(&session.id) {
            self.focused_session_id = None;
        }
        self.conversation.evict(&session.id);
        self.close_session(&session.id, cx);
        cx.notify();
        true
    }

    pub(super) fn end_delete(
        &mut self,
        session: &SessionSummary,
        failed: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(waiting) = self.still_counted.get_mut(&session.project_id) {
            waiting.retain(|id| id != &session.id);
        }
        if failed {
            self.deleting.remove(&session.id);
        }
        cx.notify();
    }

    pub fn is_deleting(&self, session_id: &str) -> bool {
        self.deleting.contains(session_id)
    }
}

fn toggle(set: &mut HashSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

/// The navigator of the workspace, taken out so no lease on the workspace is
/// held while a screen is built (screens read the workspace as they start).
fn navigator(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<Entity<Navigator>> {
    workspace.upgrade().and_then(|w| w.read(cx).navigator())
}

pub fn push(workspace: &WeakEntity<Workspace>, route: Route, window: &mut Window, cx: &mut App) {
    if let Some(navigator) = navigator(workspace, cx) {
        navigator.update(cx, |nav, cx| nav.push(route, window, cx));
    }
}

/// New chat: a session in the project chosen beside the button, else a
/// chat outside any project.
pub fn start_new_chat(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let target = workspace.downgrade();
    let project = workspace
        .read(cx)
        .new_chat_project()
        .map(|project| project.id.clone());
    match project {
        Some(project_id) => push(&target, Route::NewSession { project_id }, window, cx),
        None => workspace.update(cx, |w, cx| {
            w.open_scratch_chat(
                move |project_id, window, cx| {
                    push(&target, Route::NewSession { project_id }, window, cx);
                },
                window,
                cx,
            )
        }),
    }
}

pub fn pop(workspace: &WeakEntity<Workspace>, cx: &mut App) {
    if let Some(navigator) = navigator(workspace, cx) {
        navigator.update(cx, |nav, cx| nav.pop(cx));
    }
}

pub fn reset(
    workspace: &WeakEntity<Workspace>,
    routes: Vec<Route>,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(navigator) = navigator(workspace, cx) {
        navigator.update(cx, |nav, cx| nav.reset(routes, window, cx));
    }
}

pub fn replace_top(
    workspace: &WeakEntity<Workspace>,
    route: Route,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(navigator) = navigator(workspace, cx) {
        navigator.update(cx, |nav, cx| nav.replace_top(route, window, cx));
    }
}

pub fn top(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<Route> {
    navigator(workspace, cx).and_then(|nav| nav.read(cx).top().cloned())
}

/// Which screens of other modules exist; read once from the navigator's
/// factory, with no lease on the workspace held.
pub fn screens(workspace: &WeakEntity<Workspace>, window: &mut Window, cx: &mut App) -> Screens {
    let Some(entity) = workspace.upgrade() else {
        return Screens::default();
    };
    if let Some(known) = entity.read(cx).screens {
        return known;
    }
    let Some(navigator) = entity.read(cx).navigator() else {
        return Screens::default();
    };
    let found = navigator.update(cx, |nav, cx| {
        let mut can = |route: Route| nav.can_open(&route, window, cx);
        Screens {
            session: can(Route::Session { id: String::new() }),
            release_notes: can(Route::Panel(PanelRoute::ReleaseNotes)),
            skills: can(Route::Panel(PanelRoute::Skills {
                project_id: String::new(),
            })),
            gallery: can(Route::Panel(PanelRoute::Gallery {
                project_id: String::new(),
                session_id: None,
            })),
        }
    });
    entity.update(cx, |w, _| w.screens = Some(found));
    found
}

/// The active desktop's workspace, for the screen factory: set by the
/// workspace root that owns it, replaced when another desktop is active.
/// `-ChroAutomation`: once the list knows the `-ChroFocus` session's
/// automation, runs that action as its menu would (scripted checks).
fn launch_automation_action(
    automations: AutomationsModel,
    cx: &mut Context<Workspace>,
) -> Option<Task<()>> {
    let options = crate::launch::LaunchOptions::current();
    let action = options.automation_action?;
    let session: TaskId = options.focused_session_id?.parse().ok()?;
    let mut changes = automations.changes();
    Some(cx.spawn(async move |_, _| loop {
        if let Some(automation) = automations.automation_for_session(session) {
            automations.perform(action, &automation).await;
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }))
}

/// The read watermarks keyed as the automations know sessions.
fn task_ids(
    viewed_at: &HashMap<String, chrono::DateTime<Utc>>,
) -> HashMap<TaskId, chrono::DateTime<Utc>> {
    viewed_at
        .iter()
        .filter_map(|(id, at)| Some((id.parse().ok()?, *at)))
        .collect()
}

pub struct ActiveWorkspace(pub WeakEntity<Workspace>);

impl gpui::Global for ActiveWorkspace {}

pub fn active(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<ActiveWorkspace>()
        .and_then(|a| a.0.upgrade())
}

#[cfg(test)]
mod automation_tests {
    //! The list's automation markers and toasts against a fake desktop.
    use super::*;
    use crate::services::composer::AgentKind;
    use crate::shell::{Sheets, Toasts};
    use chrono::TimeZone;
    use gpui::TestAppContext;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk, Received};
    use serde_json::{json, Value};

    const AUTOMATION: &str = "00000000-0000-0000-0000-00000000000a";
    const SCHEDULED: &str = "00000000-0000-0000-0000-000000000001";
    const QUIET: &str = "00000000-0000-0000-0000-000000000002";
    const PLAIN: &str = "00000000-0000-0000-0000-000000000003";

    fn run(id: u8, session: &str, outcome: &str, trigger: &str) -> Value {
        json!({
            "id": format!("00000000-0000-0000-0000-000000000b0{id}"),
            "automation_id": AUTOMATION,
            "scheduled_for": "2026-12-01T09:00:00Z",
            "started_at": "2026-12-01T09:00:00Z",
            "finished_at": "2026-12-01T09:05:00Z",
            "trigger": trigger,
            "outcome": outcome,
            "session_id": session,
            "read_at": null,
        })
    }

    fn list() -> Value {
        json!({
            "automations": [{
                "id": AUTOMATION, "project_id": "00000000-0000-0000-0000-000000000000",
                "project_name": "P", "name": "Nightly", "prompt": "check",
                "schedule": {"kind": "daily", "time": "09:00"}, "timezone": "Asia/Tokyo",
                "executor_profile": null, "use_worktree": false, "reuse_session": false,
                "session_id": null, "precheck_command": null, "precheck_timeout_secs": 60,
                "notify": "reported", "missed_run_grace_minutes": 60, "enabled": true,
                "completed": false, "next_run_at": null,
                "created_at": "2026-11-01T00:00:00Z", "updated_at": "2026-11-01T00:00:00Z",
                "last_run": run(1, SCHEDULED, "reported", "schedule"), "unread": false,
                "session_ids": [SCHEDULED, QUIET],
            }],
            "quiet_session_ids": [QUIET],
            "session_runs": [run(1, SCHEDULED, "reported", "schedule"), run(2, QUIET, "no_report", "schedule")],
        })
    }

    fn answer(r: &Received, body: Value) -> Vec<mobile_link::client::testing::Answer> {
        vec![ok(&r.id, json!({"status": 200, "body": body}))]
    }

    fn session(id: &str) -> SessionSummary {
        let at = chrono::Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap();
        SessionSummary {
            id: id.to_owned(),
            short_id: id[..4].to_owned(),
            project_id: "p".to_owned(),
            title: Some("Nightly check".to_owned()),
            status: "completed".to_owned(),
            is_running: false,
            awaiting_input: false,
            worktree_deleted: false,
            delegated_from_id: None,
            forked_from_title: None,
            note: None,
            summary: None,
            agent: AgentKind::claude_code(),
            last_executor: None,
            model: None,
            branch: None,
            target_branch: None,
            merge_state: None,
            icon: None,
            created_at: at,
            updated_at: at,
        }
    }

    #[gpui::test]
    fn saved_default_follows_existing_drafts_except_explicit_choices(cx: &mut TestAppContext) {
        use crate::services::composer::AgentKind;

        cx.update(crate::theme::Theme::install_for_tests);
        cx.executor().allow_parking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, runtime.handle().clone());
        let toasts = cx.new(|_| Toasts::default());
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: toasts.clone(),
        };
        let workspace = cx.new(|cx| Workspace::new(client, shell, cx));
        workspace.update(cx, |w, cx| {
            let draft = w.draft("p1", cx);
            let manual = w.draft("p2", cx);
            manual.update(cx, |m, cx| m.pick_default(cx));
            let agy = AgentKind("ANTIGRAVITY".into());
            w.set_default_agent(agy.clone(), cx);
            assert_eq!(draft.read(cx).runtime.agent, agy);
            assert_eq!(w.draft("p3", cx).read(cx).runtime.agent, agy);
            assert_eq!(manual.read(cx).runtime.agent, AgentKind::claude_code());
        });
    }

    #[gpui::test]
    fn automations_lead_their_rows_quiet_runs_read_as_viewed_and_notices_toast(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        desk.answer(|r| {
            if r.method != "request" {
                return default_answer(r);
            }
            match r.params["path"].as_str().unwrap_or("") {
                "/rpc/automations" => answer(r, list()),
                path if path == format!("/rpc/automations/{AUTOMATION}/run") => {
                    answer(r, run(3, SCHEDULED, "running", "manual"))
                }
                _ => default_answer(r),
            }
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, runtime.handle().clone());
        let toasts = cx.new(|_| Toasts::default());
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: toasts.clone(),
        };
        let workspace = cx.new(|cx| Workspace::new(client, shell, cx));
        let automations = workspace.read_with(cx, |w, _| w.automations.clone());
        futures::executor::block_on(automations.refresh());
        cx.run_until_parked();

        workspace.read_with(cx, |w, _| {
            assert!(
                w.preferences().nest_delegations,
                "the defaults hold before the desktop's choices arrive"
            );
            assert_eq!(
                w.leading_marker(&session(SCHEDULED), true),
                LeadingMarker::Clock(Some(super::super::layout::Badge::Completed))
            );
            assert_eq!(
                w.leading_marker(&session(SCHEDULED), false),
                LeadingMarker::Icon("chat".into(), Some(super::super::layout::Badge::Completed)),
                "only the list shows the clock"
            );
            assert_eq!(
                w.marker(&session(QUIET)),
                None,
                "a quiet run reads as viewed"
            );
            assert_eq!(
                w.leading_marker(&session(PLAIN), true),
                LeadingMarker::Icon("chat".into(), Some(super::super::layout::Badge::Completed))
            );
        });

        let automation = automations.automations()[0].clone();
        futures::executor::block_on(automations.run_now(&automation));
        cx.run_until_parked();
        let shown = toasts.read_with(cx, |t, _| t.current().map(|t| t.title.to_string()));
        assert_eq!(shown.as_deref(), Some("Started a run of “Nightly”."));
    }
}

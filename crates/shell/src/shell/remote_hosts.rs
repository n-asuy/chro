//! Remote hosts in the shell: the new-session location picker rows, the
//! session header's host chip, the composer's connection notice, the host
//! name on sidebar rows and Refs, and Settings › Cloud・接続先 with its edit dialog.
//! Host actions require the opt-in `remote_hosts` beta.

use super::native_button;
use super::settings::settings_card;
use super::*;
use crate::remote_hosts::{
    agent_label, choose_location, display_address, filter_options, fixed_agent, host_agent,
    host_summary, location_label, location_options, probe_details, protocol_label,
    reconnect_failure, reconnect_failure_text, FormSubmission, HostForm, LocationChoice,
    LocationLabel, LocationOption, RemoteHostRegistry, RemoteTurnNotice, StatusTone,
    TurnNoticeView, TurnPhase, BETA_KEY,
};
use crate::services::{RemoteHostAnswer, RemoteHostOperation, RemoteHostRequest};
use backend_protocol::{
    BaseCodingAgent, ExecutionLocation, NormalizedEntryType, RemoteHost, RemoteHostDetails,
    RemoteHostId, RemoteHostProtocol, SshAgent, UpdateRemoteHost, UpdateRemoteHostRequest,
};

/// How often a running turn on a host is asked about its connection.
const TURN_POLL: Duration = Duration::from_secs(3);

/// How often the host list (and each host's status) is read again, so hosts
/// added from the CLI or another window show up and statuses stay current.
const LIST_REFRESH: Duration = Duration::from_secs(60);

const DIALOG_WIDTH: f32 = 480.0;

/// The prompt 再試行 sends: a new turn on the host that picks the work up.
const RETRY_PROMPT: &str = "The previous turn lost its connection to the remote host before it finished. Continue from where you left off.";

pub(super) struct RemoteHostsUi {
    pub(super) registry: RemoteHostRegistry,
    listed: bool,
    expanded: Option<RemoteHostId>,
    candidates: SshCandidates,
    candidates_revision: u64,
    pub(super) notices: HashMap<TaskId, RemoteTurnNotice>,
    /// Where sessions that may run on a host run, for rows that are not open.
    task_locations: HashMap<TaskId, ExecutionLocation>,
    looked_up: HashSet<TaskId>,
    pub(super) dialog: Option<HostDialog>,
    pub(super) row_menu: Option<RemoteHostId>,
    pub(super) removing: Option<RemoteHost>,
    saving_enabled: HashSet<RemoteHostId>,
    refresh_scheduled: bool,
    /// The agent a host fixes a new session to.
    hermes: ExecutorProfileId,
}

impl Default for RemoteHostsUi {
    fn default() -> Self {
        Self {
            registry: RemoteHostRegistry::default(),
            listed: false,
            expanded: None,
            candidates: SshCandidates::Loading,
            candidates_revision: 0,
            notices: HashMap::new(),
            task_locations: HashMap::new(),
            looked_up: HashSet::new(),
            dialog: None,
            row_menu: None,
            removing: None,
            saving_enabled: HashSet::new(),
            refresh_scheduled: false,
            hermes: ExecutorProfileId {
                executor: BaseCodingAgent::Hermes,
                variant: None,
                model: None,
                reasoning_effort: None,
                speed: None,
            },
        }
    }
}

/// The add/edit dialog. The key input is masked and its text is dropped with
/// the dialog; it is never filled from a saved host.
pub(super) struct HostDialog {
    form: HostForm,
    attempted: bool,
    saving: bool,
    error: Option<String>,
    revision: u64,
    name: Entity<TextInput>,
    address: Entity<TextInput>,
    remote_dir: Entity<TextInput>,
    identity_file: Entity<TextInput>,
    key: Entity<PromptInput>,
}

/// The `~/.ssh/config` aliases a new SSH host can start from.
enum SshCandidates {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

/// Which dialog field a text input writes.
#[derive(Clone, Copy)]
enum FormField {
    Name,
    Address,
    RemoteDir,
    IdentityFile,
}

impl ChroShell {
    pub(super) fn remote_hosts_enabled(&self) -> bool {
        self.feature_flag_enabled(BETA_KEY, true)
    }

    fn remote_host_request(&self, revision: u64, operation: RemoteHostOperation) {
        self.api.request_remote_host(RemoteHostRequest {
            revision,
            operation,
        });
    }

    /// Where a started session runs: its open tab's answer, else the answer
    /// looked up for its row.
    pub(super) fn session_location(&self, task: TaskId) -> Option<ExecutionLocation> {
        self.cloud
            .session_locations
            .get(&task)
            .and_then(|machine| machine.location)
            .or_else(|| self.remote_hosts.task_locations.get(&task).copied())
    }

    /// The host a started session runs on, by name, while the beta is on.
    pub(super) fn session_host_name(&self, task: TaskId) -> Option<String> {
        if !self.remote_hosts_enabled() {
            return None;
        }
        let location = self.session_location(task)?;
        location.remote_host()?;
        match location_label(location, &self.remote_hosts.registry) {
            LocationLabel::Host(name) => Some(name),
            LocationLabel::Computer | LocationLabel::Cloud => None,
        }
    }

    /// Where a session runs, as the left panel groups and filters it. A host
    /// counts only while the beta is on, like its name on the row; a session
    /// not started yet runs on this computer.
    pub(super) fn session_environment(&self, task: TaskId) -> LocationLabel {
        match self
            .session_location(task)
            .map(|location| location_label(location, &self.remote_hosts.registry))
        {
            Some(LocationLabel::Host(_)) if !self.remote_hosts_enabled() => LocationLabel::Computer,
            Some(label) => label,
            None => LocationLabel::Computer,
        }
    }

    /// Every listed session that runs somewhere other than this computer.
    pub(super) fn session_environments(&self, cx: &App) -> HashMap<TaskId, LocationLabel> {
        self.sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .map(|task| (task.id, self.session_environment(task.id)))
            .filter(|(_, label)| *label != LocationLabel::Computer)
            .collect()
    }

    /// A tab whose session runs, or will start, on a host.
    pub(super) fn tab_on_remote_host(&self, tab: TabId, cx: &App) -> bool {
        match self.task_id_for_tab(tab) {
            Some(task) => self.session_host_name(task).is_some(),
            None => self
                .cloud_submission_location(tab, cx)
                .is_some_and(|location| location.remote_host().is_some()),
        }
    }

    /// The fixed agent of a new session on a host: Hermes.
    pub(super) fn fixed_profile_for_tab(&self, tab: TabId, cx: &App) -> Option<&ExecutorProfileId> {
        self.cloud_submission_location(tab, cx)
            .and_then(fixed_agent)
            .map(|_| &self.remote_hosts.hermes)
    }

    /// The agent an SSH host runs for this tab's session, started or about to
    /// start there. The composer shows it in place of the Hermes profile the
    /// turn carries on the wire.
    pub(super) fn remote_host_agent_for_tab(&self, tab: TabId, cx: &App) -> Option<SshAgent> {
        if !self.remote_hosts_enabled() {
            return None;
        }
        let location = match self.task_id_for_tab(tab) {
            Some(task) => self.session_location(task),
            None => self.cloud_submission_location(tab, cx),
        }?;
        self.remote_hosts
            .registry
            .host(location.remote_host()?)
            .and_then(host_agent)
    }

    // -- sync ---------------------------------------------------------------

    pub(super) fn sync_remote_hosts(&mut self, cx: &mut Context<Self>) {
        if !self.remote_hosts_enabled() {
            self.remote_hosts.notices.clear();
            self.remote_hosts.listed = false;
            for _ in self.api.take_remote_host_results() {}
            return;
        }
        if !self.remote_hosts.listed {
            self.remote_hosts.listed = true;
            self.reload_remote_hosts();
        }
        // Rows of sessions that may run on a host learn where they run once:
        // a session never moves to or from a host.
        let lookups = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| {
                task.last_executor
                    .as_deref()
                    .is_some_and(|executor| executor.eq_ignore_ascii_case("HERMES"))
            })
            .map(|task| task.id)
            .filter(|task| self.remote_hosts.looked_up.insert(*task))
            .collect::<Vec<_>>();
        for task in lookups {
            self.cloud_request(0, crate::services::CloudOperation::Location(task));
        }
        self.sync_turn_notices(cx);
        for answer in self.api.take_remote_host_results() {
            self.apply_remote_host_answer(answer.request, answer.result, cx);
        }
    }

    /// Records where a session runs, from a location answer.
    pub(super) fn record_session_location(&mut self, task: TaskId, location: ExecutionLocation) {
        self.remote_hosts.task_locations.insert(task, location);
        // A host this window has not listed yet (added from the CLI or
        // another window): read the list again to learn its name.
        if location
            .remote_host()
            .is_some_and(|id| self.remote_hosts.registry.host(id).is_none())
            && self.remote_hosts_enabled()
        {
            self.reload_remote_hosts();
        }
    }

    /// Reads the host list again, each host probed for its status.
    pub(super) fn reload_remote_hosts(&mut self) {
        let revision = self.remote_hosts.registry.begin_load();
        self.remote_host_request(revision, RemoteHostOperation::List);
    }

    fn refresh_list_later(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.remote_hosts.refresh_scheduled, true) {
            return;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(LIST_REFRESH).await;
            let _ = shell.update(cx, |shell, _cx| {
                shell.remote_hosts.refresh_scheduled = false;
                if shell.remote_hosts_enabled() {
                    shell.reload_remote_hosts();
                }
            });
        })
        .detach();
    }

    fn sync_turn_notices(&mut self, cx: &mut Context<Self>) {
        let open = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session {
                    task_id: Some(task),
                    ..
                } => Some(task),
                _ => None,
            })
            .filter(|task| {
                self.session_location(*task)
                    .is_some_and(|location| location.remote_host().is_some())
            })
            .collect::<HashSet<_>>();
        self.remote_hosts
            .notices
            .retain(|task, _| open.contains(task));
        for task in open {
            let phase = self.turn_phase(task, cx);
            if let Some((run, revision)) = self
                .remote_hosts
                .notices
                .entry(task)
                .or_default()
                .observe(phase)
            {
                self.remote_host_request(revision, RemoteHostOperation::Turn(task, run));
            }
        }
    }

    /// The session's newest turn, and for one that ended, whether it ended
    /// because the host stayed unreachable.
    fn turn_phase(&self, task: TaskId, cx: &App) -> TurnPhase {
        let Some(run) = self
            .sessions
            .read(cx)
            .task_runs()
            .get(&task)
            .and_then(|state| backend_protocol::latest_run(state.runs()))
        else {
            return TurnPhase::None;
        };
        match run.status {
            backend_protocol::RunStatus::Running | backend_protocol::RunStatus::Pending => {
                TurnPhase::Running(run.id)
            }
            backend_protocol::RunStatus::Failed => TurnPhase::Ended {
                run: run.id,
                failure: self
                    .conversation_model
                    .read(cx)
                    .entries(task)
                    .iter()
                    .rev()
                    .filter(|entry| entry.run_id == run.id)
                    .filter_map(backend_protocol::DisplayEntry::normalized)
                    .find(|entry| {
                        matches!(entry.entry_type, NormalizedEntryType::ErrorMessage { .. })
                    })
                    .and_then(|entry| reconnect_failure(&entry.content)),
            },
            _ => TurnPhase::Ended {
                run: run.id,
                failure: None,
            },
        }
    }

    fn poll_turn_later(&self, task: TaskId, cx: &mut Context<Self>) {
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(TURN_POLL).await;
            let _ = shell.update(cx, |shell, _cx| {
                if let Some((run, revision)) = shell
                    .remote_hosts
                    .notices
                    .get(&task)
                    .and_then(RemoteTurnNotice::poll)
                {
                    shell.remote_host_request(revision, RemoteHostOperation::Turn(task, run));
                }
            });
        })
        .detach();
    }

    fn apply_remote_host_answer(
        &mut self,
        request: RemoteHostRequest,
        result: Result<RemoteHostAnswer, String>,
        cx: &mut Context<Self>,
    ) {
        let revision = request.revision;
        match request.operation {
            RemoteHostOperation::List => {
                let result = match result {
                    Ok(RemoteHostAnswer::Hosts(hosts)) => Ok(hosts),
                    Err(error) => Err(error),
                    _ => return,
                };
                if self.remote_hosts.registry.apply_list(revision, result) {
                    cx.notify();
                }
                self.refresh_list_later(cx);
            }
            RemoteHostOperation::SshCandidates => {
                if revision != self.remote_hosts.candidates_revision {
                    return;
                }
                self.remote_hosts.candidates = match result {
                    Ok(RemoteHostAnswer::SshCandidates(candidates)) => SshCandidates::Ready(
                        candidates
                            .into_iter()
                            .map(|candidate| candidate.alias)
                            .collect(),
                    ),
                    Ok(_) => return,
                    Err(error) => SshCandidates::Failed(error),
                };
                cx.notify();
            }
            RemoteHostOperation::Add(_) | RemoteHostOperation::Update(..) => {
                let enabled_toggle = match &request.operation {
                    RemoteHostOperation::Update(id, update) if update.host.enabled.is_some() => {
                        self.remote_hosts.saving_enabled.remove(id);
                        true
                    }
                    _ => false,
                };
                let dialog_request = !enabled_toggle
                    && self
                        .remote_hosts
                        .dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.revision == revision);
                match result {
                    Ok(RemoteHostAnswer::Saved(host)) => {
                        self.remote_hosts.registry.apply_saved(host);
                        if !enabled_toggle {
                            self.reload_ssh_candidates();
                        }
                        if dialog_request {
                            self.remote_hosts.dialog = None;
                        }
                    }
                    Err(error) => {
                        if dialog_request {
                            if let Some(dialog) = self.remote_hosts.dialog.as_mut() {
                                dialog.saving = false;
                                dialog.error = Some(error);
                            }
                        } else {
                            self.remote_hosts.registry.error = Some(error);
                        }
                    }
                    _ => {}
                }
                cx.notify();
            }
            RemoteHostOperation::Remove(id) => {
                match result {
                    Ok(_) => {
                        self.remote_hosts.registry.apply_removed(id);
                        self.reload_ssh_candidates();
                    }
                    Err(error) => self.remote_hosts.registry.error = Some(error),
                }
                cx.notify();
            }
            RemoteHostOperation::Check(id) => {
                let result = match result {
                    Ok(RemoteHostAnswer::Probe(probe)) => Ok(probe),
                    Err(error) => Err(error),
                    _ => return,
                };
                self.remote_hosts.registry.apply_check(id, result);
                cx.notify();
            }
            RemoteHostOperation::Turn(task, _) => {
                let result = match result {
                    Ok(RemoteHostAnswer::Turn(connection)) => Ok(connection),
                    Err(error) => Err(error),
                    _ => return,
                };
                let Some(notice) = self.remote_hosts.notices.get_mut(&task) else {
                    return;
                };
                if notice.apply_connection(revision, result) {
                    if notice.poll().is_some() {
                        self.poll_turn_later(task, cx);
                    }
                    cx.notify();
                }
            }
            RemoteHostOperation::Reconnect(task, run) => {
                let result = match result {
                    Ok(_) => Ok(()),
                    Err(error) => Err(error),
                };
                if let Some(notice) = self.remote_hosts.notices.get_mut(&task) {
                    notice.apply_reconnect(revision, result);
                }
                // Ask again now: the poll the server just ran may have found
                // the turn's end.
                self.remote_host_request(revision, RemoteHostOperation::Turn(task, run));
                cx.notify();
            }
        }
    }

    // -- location picker ----------------------------------------------------

    /// The new-session location rows for a tab whose composer offers them.
    pub(super) fn new_session_location_options(&self, tab: TabId, cx: &App) -> Vec<LocationOption> {
        if !self.cloud_new_session_eligible(tab, cx) {
            return Vec::new();
        }
        let cloud = self.feature_flag_enabled("cloud_sessions", true);
        let hosts = if self.remote_hosts_enabled() {
            self.remote_hosts.registry.hosts()
        } else {
            &[]
        };
        let options = location_options(cloud, self.local_only_agent(tab, cx), hosts);
        if options.len() > 1 {
            options
        } else {
            Vec::new()
        }
    }

    pub(super) fn filtered_location_options(&self, tab: TabId, cx: &App) -> Vec<LocationOption> {
        let query = self
            .execution_options
            .get(&tab)
            .map(|state| state.branch_query.as_str())
            .unwrap_or_default();
        filter_options(
            self.new_session_location_options(tab, cx),
            query,
            self.locale(),
        )
    }

    pub(super) fn choose_new_session_location(
        &mut self,
        tab: TabId,
        option: &LocationOption,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match choose_location(option) {
            Some(LocationChoice::Check(host)) => return self.recheck_remote_host(host, cx),
            Some(LocationChoice::Select(location)) => {
                self.cloud.locations.insert(tab, location);
            }
            None => return,
        }
        self.execution_menu = None;
        if let Some(composer) = self.composers.get(&tab) {
            composer.read(cx).focus_handle().focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn select_active_location(
        &mut self,
        tab: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.execution_menu else {
            return;
        };
        if let Some(option) = self
            .filtered_location_options(tab, cx)
            .get(menu.active_index)
            .cloned()
        {
            self.choose_new_session_location(tab, &option, window, cx);
        }
    }

    /// The tray chip that opens the location picker.
    pub(super) fn location_chip(&self, tab: TabId, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.new_session_location_options(tab, cx).is_empty() {
            return None;
        }
        let location = self.cloud_submission_location(tab, cx).unwrap_or_default();
        let registry = &self.remote_hosts.registry;
        let label = location_label(location, registry);
        let open = self
            .execution_menu
            .is_some_and(|menu| menu.tab_id == tab && menu.view == ExecutionMenuView::Location);
        Some(
            div()
                .id(SharedString::from(format!(
                    "execution-location-trigger-{tab}"
                )))
                .min_w_0()
                .max_w(px(200.0))
                .h(px(30.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .rounded_full()
                .text_size(px(13.0))
                .cursor_pointer()
                .when(open, |chip| chip.bg(p::primary_alpha(0.06)))
                .hover(|style| style.bg(p::primary_alpha(0.06)))
                .on_click(
                    cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.open_execution_menu(tab, ExecutionMenuView::Location, window, cx);
                        }
                    }),
                )
                .child(icon(label.icon(), 16.0, p::muted()))
                .child(div().min_w_0().truncate().child(label.text(self.locale())))
                .into_any_element(),
        )
    }

    /// The picker's rows, inside the execution popover.
    pub(super) fn location_menu_rows(
        &self,
        tab: TabId,
        active_index: usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let current = self.cloud_submission_location(tab, cx).unwrap_or_default();
        self.filtered_location_options(tab, cx)
            .into_iter()
            .enumerate()
            .map(|(index, option)| {
                let action = choose_location(&option);
                let mut row = self.location_row(
                    format!("execution-location-{tab}-{index}"),
                    &option,
                    current,
                    cx,
                );
                if let Some(LocationChoice::Check(id)) = action {
                    row = row.child(self.location_connect_button(id, index == active_index, cx));
                } else if let Some(LocationChoice::Select(location)) = action {
                    row = row
                        .when(index == active_index, |row| row.bg(p::hover()))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_hover(cx.surface_listener(move |shell, hovering: &bool, _, cx| {
                            if *hovering {
                                if let Some(menu) = shell.execution_menu.as_mut() {
                                    if menu.tab_id == tab
                                        && menu.view == ExecutionMenuView::Location
                                    {
                                        menu.active_index = index;
                                        cx.notify();
                                    }
                                }
                            }
                        }))
                        .on_click(cx.surface_listener(
                            move |shell, event: &ClickEvent, window, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    // A refresh may have changed the host since this row was drawn.
                                    if let Some(current) = shell
                                        .new_session_location_options(tab, cx)
                                        .into_iter()
                                        .find(|row| row.location == location && !row.disabled)
                                    {
                                        shell
                                            .choose_new_session_location(tab, &current, window, cx);
                                    }
                                }
                            },
                        ));
                }
                row.into_any_element()
            })
            .collect()
    }

    fn location_row(
        &self,
        id: String,
        option: &LocationOption,
        current: ExecutionLocation,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(SharedString::from(id))
            .h(px(31.0))
            .flex()
            .items_center()
            .gap(px(9.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .text_size(px(13.0))
            .text_color(if option.disabled {
                p::muted()
            } else {
                p::text()
            })
            .when_some(option.tooltip(self.locale()), |row, tooltip| {
                row.opacity(0.5)
                    .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
            })
            .child(icon(
                option.label.icon(),
                16.0,
                if option.disabled {
                    p::quiet_text()
                } else {
                    p::muted()
                },
            ))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(option.label.text(self.locale())),
            )
            .when(current == option.location && !option.disabled, |row| {
                row.child(icon("check", 16.0, p::text()))
            })
    }

    fn location_connect_button(
        &self,
        id: RemoteHostId,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let checking = self.remote_hosts.registry.checking(id);
        div()
            .id(SharedString::from(format!("location-connect-{id}")))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(22.0))
            .px(px(7.0))
            .rounded(px(5.0))
            .text_size(px(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when(checking, |button| {
                button.child(crate::icons::spinner(11.0, p::muted()))
            })
            .when(!checking, |button| {
                button
                    .cursor_pointer()
                    .when(active, |button| button.bg(p::hover()))
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.recheck_remote_host(id, cx);
                            }
                        }),
                    )
            })
            .child(self.text(if checking {
                T::RemoteHostConnecting
            } else {
                T::RemoteHostConnect
            }))
            .into_any_element()
    }

    // -- session header, refs and notice --------------------------------------

    /// Host sessions have a fixed badge. Local and Cloud sessions share the
    /// same location rows as the composer, with moves only between turns.
    pub(super) fn remote_host_header_chip(
        &self,
        tab: TabId,
        task: Option<TaskId>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = task?;
        let location = self.session_location(task)?;
        if location.remote_host().is_none() {
            return self.open_session_location_picker(tab, task, location, cx);
        }
        let name = self.session_host_name(task)?;
        let address = location
            .remote_host()
            .and_then(|id| self.remote_hosts.registry.host(id))
            .map(|details| display_address(details.host.protocol, &details.host.base_url));
        Some(
            div()
                .id(SharedString::from(format!("remote-host-chip-{tab}")))
                .when_some(address, |chip, address| {
                    chip.tooltip_text(cx, address, ui_core::MOTION.tooltip_delay)
                })
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.0))
                .h(px(29.0))
                .max_w(px(240.0))
                .px(px(10.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(p::card_border())
                .text_size(px(12.0))
                .child(icon("server", 14.0, p::text()))
                .child(div().min_w_0().truncate().child(name))
                .into_any_element(),
        )
    }

    fn open_session_location_picker(
        &self,
        tab: TabId,
        task: TaskId,
        current: ExecutionLocation,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.feature_flag_enabled("cloud_sessions", true) {
            return None;
        }
        let session = self.cloud.session_locations.get(&task)?;
        let running = self.session_turn_running(tab, task, cx);
        let open = self.cloud.location_menu == Some(task) && !running;
        let label = location_label(current, &self.remote_hosts.registry);
        let trigger = div()
            .id(SharedString::from(format!("cloud-location-{task}")))
            .focusable()
            .tab_stop(true)
            .flex()
            .items_center()
            .gap(px(5.0))
            .h(px(26.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .text_size(px(12.0))
            .child(icon(label.icon(), 14.0, p::muted()))
            .child(label.text(self.locale()))
            .child(icon("chevron-down", 12., p::muted()))
            .when(open, |b| b.bg(p::hover()))
            .when(running, |b| b.opacity(0.5))
            .when(!running, |b| {
                b.cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .on_click(cx.surface_listener(move |shell, _, _, cx| {
                        shell.cloud.location_menu = (!open).then_some(task);
                        shell.cloud.menu = None;
                        cx.notify();
                    }))
            });
        let control = div().flex_none().flex().items_center().gap(px(8.));
        let chip = div().relative().child(trigger);
        if !open {
            return Some(
                control
                    .child(chip)
                    .child(self.cloud_machine_control(tab, task, cx))
                    .into_any_element(),
            );
        }
        // The move RPC accepts only Computer and Cloud. Hosts are chosen at creation.
        let options = location_options(true, self.local_only_agent(tab, cx), &[]);
        let rows = options
            .iter()
            .map(|option| {
                let value = option.location;
                self.location_row(
                    format!("cloud-location-option-{value:?}"),
                    option,
                    current,
                    cx,
                )
                .when(session.moving == Some(value), |row| {
                    row.child(crate::icons::spinner(14.0, p::muted()))
                })
                .when(!option.disabled && session.moving.is_none(), |row| {
                    row.focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.surface_listener(move |shell, _, _, cx| {
                            shell.request_session_move(tab, task, value, cx)
                        }))
                })
            })
            .collect::<Vec<_>>();
        let menu = div()
            .id("cloud-location-menu")
            .occlude()
            .absolute()
            .top(px(32.0))
            .right_0()
            .w(px(288.0))
            .p(px(6.0))
            .flex()
            .flex_col()
            .rounded(px(9.0))
            .bg(p::card_bg())
            .border_1()
            .border_color(p::card_border())
            .shadow_lg()
            .on_mouse_down_out(cx.surface_listener(|shell, _, _, cx| {
                shell.cloud.location_menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(
                cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        shell.cloud.location_menu = None;
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(self.text(T::CloudWorkIn)),
            )
            .children(rows)
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(self.text(T::CloudMoveHint)),
            )
            .when_some(session.move_error, |menu, error| {
                menu.child(
                    div()
                        .px(px(8.0))
                        .text_size(px(12.0))
                        .text_color(p::deleted())
                        .child(self.text(error)),
                )
            })
            .child(div().h(px(1.0)).my(px(4.0)).bg(p::card_border()))
            .children(self.location_menu_manage_row(cx));
        Some(
            control
                .child(chip.child(gpui::deferred(menu).with_priority(50)))
                .child(self.cloud_machine_control(tab, task, cx))
                .into_any_element(),
        )
    }

    fn request_session_move(
        &mut self,
        tab: TabId,
        task: TaskId,
        location: ExecutionLocation,
        cx: &mut Context<Self>,
    ) {
        use crate::cloud_sessions::MoveStart;
        let running = self.session_turn_running(tab, task, cx);
        let local_only = self.local_only_agent(tab, cx).is_some();
        let Some(session) = self.cloud.session_locations.get_mut(&task) else {
            return;
        };
        match session.begin_move(location, running, local_only) {
            MoveStart::AlreadyThere => self.cloud.location_menu = None,
            MoveStart::Refused => return,
            MoveStart::Request(revision) => self.cloud_request(
                revision,
                crate::services::CloudOperation::Move { task, location },
            ),
        }
        cx.notify();
    }

    /// The composer notice of a session's turn on a host: the stream dropped
    /// (再接続), or the turn ended because the host stayed unreachable (再試行).
    pub(super) fn remote_turn_notice(
        &self,
        tab: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task = self.task_id_for_tab(tab)?;
        let host = self.session_host_name(task)?;
        let (line, button, busy) = match self.remote_hosts.notices.get(&task)?.view() {
            TurnNoticeView::Hidden => return None,
            TurnNoticeView::Disconnected { reconnecting } => (
                self.text(T::RemoteHostDisconnected)
                    .replace("{host}", &host),
                T::RemoteHostReconnect,
                reconnecting,
            ),
            TurnNoticeView::Failed(failure) => (
                reconnect_failure_text(self.locale(), &failure),
                T::RemoteHostRetry,
                self.tab_is_sending(tab, cx),
            ),
        };
        Some(
            div()
                .id(SharedString::from(format!("remote-turn-notice-{tab}")))
                .mt(px(-4.0))
                .mb(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(p::hover())
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(div().min_w_0().flex_1().child(line))
                .child(native_button(
                    "remote-turn-notice-action",
                    self.text(button),
                    true,
                    busy,
                    ui_core::ButtonVariant::Outline,
                    cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.remote_turn_notice_action(tab, cx)
                    }),
                ))
                .into_any_element(),
        )
    }

    fn remote_turn_notice_action(&mut self, tab: TabId, cx: &mut Context<Self>) {
        let Some(task) = self.task_id_for_tab(tab) else {
            return;
        };
        let Some(notice) = self.remote_hosts.notices.get_mut(&task) else {
            return;
        };
        match notice.view() {
            TurnNoticeView::Disconnected { .. } => {
                if let Some((run, revision)) = notice.reconnect() {
                    self.remote_host_request(revision, RemoteHostOperation::Reconnect(task, run));
                }
            }
            TurnNoticeView::Failed(_) => {
                if notice.retry().is_some() {
                    self.retry_conversation_turn(tab, RETRY_PROMPT, cx);
                }
            }
            TurnNoticeView::Hidden => {}
        }
        cx.notify();
    }

    // -- Settings › Cloud・接続先 --------------------------------------------------------

    pub(super) fn ensure_remote_hosts_loaded(&mut self) {
        if self.remote_hosts_enabled() {
            self.remote_hosts.listed = true;
            self.reload_remote_hosts();
            self.reload_ssh_candidates();
        }
    }

    fn reload_ssh_candidates(&mut self) {
        self.remote_hosts.candidates_revision += 1;
        self.remote_host_request(
            self.remote_hosts.candidates_revision,
            RemoteHostOperation::SshCandidates,
        );
    }

    pub(super) fn remote_hosts_settings_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let registry = &self.remote_hosts.registry;
        let body = if !registry.loaded() {
            match &registry.error {
                Some(error) => self.connections_message(
                    self.text(T::RemoteHostsLoadFailed)
                        .replace("{error}", error),
                    true,
                ),
                None => div()
                    .px(px(16.0))
                    .py(px(14.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(crate::icons::spinner(13.0, p::muted()))
                    .child(self.text(T::LoadingMessage))
                    .into_any_element(),
            }
        } else if registry.hosts().is_empty() {
            self.connections_message(self.text(T::RemoteHostsEmpty).to_string(), false)
        } else {
            div()
                .flex()
                .flex_col()
                .children(
                    registry
                        .hosts()
                        .iter()
                        .enumerate()
                        .map(|(index, host)| self.remote_host_row(index, host, cx)),
                )
                .into_any_element()
        };
        let stale_error = registry.loaded().then(|| registry.error.clone()).flatten();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(crate::settings_view::SETTINGS_SECTION_GAP))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .px(px(2.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(
                                        crate::settings_view::SETTINGS_SECTION_TITLE_SIZE,
                                    ))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_SECTION_TITLE_LINE_HEIGHT,
                                    ))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p::text())
                                    .child(self.text(T::RemoteHostsTitle)),
                            )
                            .child(native_button(
                                "remote-host-add",
                                self.text(T::RemoteHostAddDialog),
                                false,
                                false,
                                ui_core::ButtonVariant::Primary,
                                cx.surface_listener(|shell, _event, window, cx| {
                                    shell.open_remote_host_dialog(None, window, cx)
                                }),
                            )),
                    )
                    .child(settings_card().overflow_hidden().child(body)),
            )
            .children(self.ssh_candidate_list(cx))
            .when_some(stale_error, |section, error| {
                section.child(
                    div()
                        .px(px(2.0))
                        .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                        .text_color(p::error_text())
                        .child(error),
                )
            })
            .into_any_element()
    }

    fn ssh_candidate_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = match &self.remote_hosts.candidates {
            SshCandidates::Loading => {
                self.connections_message(self.text(T::LoadingMessage).into(), false)
            }
            SshCandidates::Failed(error) => self.connections_message(error.clone(), true),
            SshCandidates::Ready(aliases) if aliases.is_empty() => return None,
            SshCandidates::Ready(aliases) => div()
                .flex()
                .flex_col()
                .children(aliases.iter().enumerate().map(|(index, alias)| {
                    let candidate = alias.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
                        .py(px(10.0))
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(p::card_border_alpha(0.3))
                        })
                        .child(icon("terminal", 16.0, p::muted()))
                        .child(div().min_w_0().flex_1().truncate().child(alias.clone()))
                        .child(
                            div()
                                .id(("remote-host-add-candidate", index))
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .h(px(28.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p::card_border())
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::hover()))
                                .on_click(cx.surface_listener(move |shell, _, window, cx| {
                                    shell.open_remote_host_dialog(None, window, cx);
                                    shell.use_remote_host_candidate(&candidate, cx);
                                    shell.submit_remote_host_dialog(cx);
                                }))
                                .child(icon("plus", 13.0, p::muted()))
                                .child(self.text(T::RemoteHostAdd)),
                        )
                }))
                .into_any_element(),
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(2.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(self.text(T::RemoteHostCandidates)),
                )
                .child(settings_card().child(body))
                .into_any_element(),
        )
    }

    fn connections_message(&self, text: String, error: bool) -> AnyElement {
        div()
            .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
            .py(px(crate::settings_view::SETTINGS_ROW_PADDING_Y))
            .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
            .text_color(if error { p::error_text() } else { p::muted() })
            .child(text)
            .into_any_element()
    }

    fn remote_host_row(
        &self,
        index: usize,
        details: &RemoteHostDetails,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &details.host;
        let (tone, summary) = host_summary(self.locale(), details);
        let dot = match tone {
            StatusTone::Connected => p::added(),
            StatusTone::Offline => p::quiet_text(),
            StatusTone::Attention => p::deleted(),
        };
        let id = host.id;
        let enabled = host.enabled;
        let menu_open = self.remote_hosts.row_menu == Some(id);
        let saving = self.remote_hosts.saving_enabled.contains(&id);
        let checking = self.remote_hosts.registry.checking(id);
        let expanded = self.remote_hosts.expanded == Some(id);
        let row = div()
            .id(("remote-host-row", index))
            .px(px(crate::settings_view::SETTINGS_ROW_PADDING_X))
            .py(px(11.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .when(index > 0, |row| {
                row.border_t_1().border_color(p::card_border_alpha(0.3))
            })
            .child(icon("server", 16.0, p::icon_fg()))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(crate::settings_view::SETTINGS_ROW_TITLE_SIZE))
                                    .line_height(px(
                                        crate::settings_view::SETTINGS_ROW_TITLE_LINE_HEIGHT,
                                    ))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p::text())
                                    .child(host.name.clone()),
                            )
                            .child(protocol_badge(host.protocol)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(crate::settings_view::SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(16.0))
                            .text_color(p::quiet_text())
                            .child(if checking {
                                crate::icons::spinner(10.0, p::muted()).into_any_element()
                            } else {
                                div()
                                    .size(px(6.0))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(dot)
                                    .into_any_element()
                            })
                            .child(div().min_w_0().truncate().child(summary)),
                    ),
            )
            .child(
                div()
                    .id(("remote-host-check", index))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p::card_border())
                    .text_size(px(12.0))
                    .when(!checking, |button| {
                        button
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                shell.recheck_remote_host(id, cx)
                            }))
                            .child(icon("refresh-cw", 13.0, p::muted()))
                    })
                    .child(self.text(if checking {
                        T::RemoteHostChecking
                    } else {
                        T::RemoteHostCheck
                    })),
            )
            .child(
                div()
                    .id(("remote-host-details", index))
                    .size(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .tooltip_text(
                        cx,
                        self.text(T::RemoteHostDetails),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .on_click(cx.surface_listener(move |shell, _, _, cx| {
                        shell.remote_hosts.expanded = (!expanded).then_some(id);
                        cx.notify();
                    }))
                    .child(icon(
                        if expanded {
                            "chevron-up"
                        } else {
                            "chevron-down"
                        },
                        14.0,
                        p::muted(),
                    )),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        div()
                            .id(("remote-host-more", index))
                            .size(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .when(menu_open, |button| button.bg(p::hover()))
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(T::RemoteHostMore),
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(cx.surface_listener(
                                move |shell, event: &ClickEvent, _, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        shell.remote_hosts.row_menu =
                                            (shell.remote_hosts.row_menu != Some(id)).then_some(id);
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(icon("ellipsis", 16.0, p::muted())),
                    )
                    .when(menu_open, |anchor| {
                        anchor.child(
                            gpui::deferred(self.remote_host_row_menu(details, cx))
                                .with_priority(50),
                        )
                    }),
            )
            .child(crate::settings_view::switch(
                SharedString::from(format!("remote-host-enabled-{index}")),
                enabled,
                saving,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.set_remote_host_enabled(id, !enabled, cx)
                }),
            ));
        div()
            .flex()
            .flex_col()
            .child(row)
            .when(expanded, |section| {
                section.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .pl(px(44.0))
                        .pr(px(16.0))
                        .pb(px(12.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .children(
                            probe_details(self.locale(), details)
                                .into_iter()
                                .map(|line| {
                                    let (glyph, color) = match tone {
                                        StatusTone::Connected => ("circle-check", p::added()),
                                        _ => ("circle-alert", p::deleted()),
                                    };
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(icon(glyph, 14.0, color))
                                        .child(div().min_w_0().flex_1().child(line))
                                }),
                        ),
                )
            })
            .into_any_element()
    }

    fn remote_host_row_menu(
        &self,
        details: &RemoteHostDetails,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let edit_host = details.clone();
        let remove_host = details.host.clone();
        let item = |element_id: &'static str, label: &'static str| {
            div()
                .id(element_id)
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(5.0))
                .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()))
                .child(label)
        };
        div()
            .id("remote-host-row-menu")
            .occlude()
            .absolute()
            .top(px(32.0))
            .right_0()
            .w(px(180.0))
            .p(px(4.0))
            .flex()
            .flex_col()
            .rounded(px(9.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow_lg()
            .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
                shell.remote_hosts.row_menu = None;
                cx.notify();
            }))
            .child(
                item("remote-host-edit", self.text(T::RemoteHostEdit)).on_click(
                    cx.surface_listener(move |shell, _event, window, cx| {
                        shell.remote_hosts.row_menu = None;
                        shell.open_remote_host_dialog(Some(&edit_host), window, cx);
                    }),
                ),
            )
            .child(
                item("remote-host-remove", self.text(T::RemoteHostRemove))
                    .text_color(p::deleted())
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.remote_hosts.row_menu = None;
                        shell.remote_hosts.removing = Some(remove_host.clone());
                        cx.notify();
                    })),
            )
            .popup_motion(PopupSide::Bottom)
            .into_any_element()
    }

    /// Probes a host again; its row shows a spinner until the answer.
    pub(super) fn recheck_remote_host(&mut self, id: RemoteHostId, cx: &mut Context<Self>) {
        if self.remote_hosts.registry.begin_check(id) {
            self.remote_host_request(0, RemoteHostOperation::Check(id));
        }
        cx.notify();
    }

    pub(super) fn set_remote_host_enabled(
        &mut self,
        id: RemoteHostId,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.remote_hosts.saving_enabled.insert(id) {
            return;
        }
        self.remote_host_request(
            0,
            RemoteHostOperation::Update(
                id,
                UpdateRemoteHostRequest {
                    host: UpdateRemoteHost {
                        enabled: Some(enabled),
                        ..UpdateRemoteHost::default()
                    },
                    ..UpdateRemoteHostRequest::default()
                },
            ),
        );
        cx.notify();
    }

    pub(super) fn remote_host_remove_confirmation(
        &self,
        host: RemoteHost,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = host.id;
        self.blocking_confirmation_dialog(
            "remote-host-remove-backdrop",
            "remote-host-remove-dialog",
            400.0,
            self.text(T::RemoteHostRemoveTitle)
                .replace("{host}", &host.name),
            self.text(T::RemoteHostRemoveDescription),
            None,
            "remote-host-remove-cancel",
            "remote-host-remove-confirm",
            self.text(T::RemoteHostRemove),
            cx.surface_listener(move |shell, _event, _window, cx| {
                if shell
                    .remote_hosts
                    .removing
                    .as_ref()
                    .is_some_and(|removing| removing.id == id)
                {
                    shell.activate_blocking_confirmation(cx);
                }
            }),
            cx,
        )
    }

    /// The blocking confirmation's confirm: removes the host being removed.
    pub(super) fn confirm_remote_host_removal(&mut self) -> bool {
        let Some(host) = self.remote_hosts.removing.take() else {
            return false;
        };
        self.remote_host_request(0, RemoteHostOperation::Remove(host.id));
        true
    }

    // -- edit dialog ------------------------------------------------------------

    pub(super) fn open_remote_host_dialog(
        &mut self,
        editing: Option<&RemoteHostDetails>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = editing
            .map(HostForm::edit)
            .unwrap_or_else(HostForm::new_host);
        let shell = cx.weak_entity();
        let field = |cx: &mut Context<Self>, field: FormField, value: &str, placeholder: &str| {
            let input = crate::input_chrome::build_text_input(cx, placeholder.to_owned());
            let change = shell.clone();
            let submit = shell.clone();
            let value = value.to_owned();
            input.update(cx, |input, cx| {
                input.set_content(value, cx);
                input.set_on_change(move |value, _window, cx| {
                    let value = value.to_owned();
                    let _ = change.update(cx, |shell, cx| {
                        if let Some(dialog) = shell.remote_hosts.dialog.as_mut() {
                            let target = match field {
                                FormField::Name => &mut dialog.form.name,
                                FormField::Address => &mut dialog.form.address,
                                FormField::RemoteDir => &mut dialog.form.remote_dir,
                                FormField::IdentityFile => &mut dialog.form.identity_file,
                            };
                            *target = value;
                        }
                        cx.notify();
                    });
                });
                input.set_on_submit(move |_value, _window, cx| {
                    let _ = submit.update(cx, |shell, cx| shell.submit_remote_host_dialog(cx));
                });
            });
            input
        };
        let name = field(cx, FormField::Name, &form.name, "spark");
        let address = field(cx, FormField::Address, &form.address, "");
        let remote_dir = field(cx, FormField::RemoteDir, &form.remote_dir, "~");
        let identity_file = field(
            cx,
            FormField::IdentityFile,
            &form.identity_file,
            "~/.ssh/id_ed25519",
        );
        let key_placeholder = if editing.is_some() {
            self.text(T::RemoteHostKeyUnchangedPlaceholder)
        } else {
            ""
        };
        let key = PromptInput::build(cx, key_placeholder);
        {
            let change = shell.clone();
            let submit = shell.clone();
            key.update(cx, |input, cx| {
                input.set_single_line(true);
                input.set_submit_on_plain_enter(true);
                input.set_masked(true, cx);
                input.set_editor_presentation(
                    false,
                    crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE,
                    18.0,
                    cx,
                );
                input.set_max_height(32.0, cx);
                input.set_element_id("remote-host-key", cx);
                input.set_on_change(move |value, _window, cx| {
                    let value = value.to_owned();
                    let _ = change.update(cx, |shell, cx| {
                        if let Some(dialog) = shell.remote_hosts.dialog.as_mut() {
                            dialog.form.key = value;
                        }
                        cx.notify();
                    });
                });
                input.set_on_submit(move |_value, _window, cx| {
                    let _ = submit.update(cx, |shell, cx| shell.submit_remote_host_dialog(cx));
                });
            });
        }
        // A new host starts from the aliases of ~/.ssh/config; the server
        // reads them without connecting to any host.
        if editing.is_none() {
            self.reload_ssh_candidates();
        }
        window.focus(&name.read(cx).focus_handle(), cx);
        self.remote_hosts.row_menu = None;
        self.remote_hosts.dialog = Some(HostDialog {
            form,
            attempted: false,
            saving: false,
            error: None,
            revision: 0,
            name,
            address,
            remote_dir,
            identity_file,
            key,
        });
        cx.notify();
    }

    pub(super) fn close_remote_host_dialog(&mut self, cx: &mut Context<Self>) {
        // Dropping the dialog drops the typed key with it.
        self.remote_hosts.dialog = None;
        cx.notify();
    }

    /// The protocol of a new host. An existing host keeps its protocol.
    pub(super) fn set_remote_host_dialog_protocol(
        &mut self,
        protocol: RemoteHostProtocol,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self.remote_hosts.dialog.as_mut() {
            if dialog.form.editing.is_none() && dialog.form.protocol != protocol {
                dialog.form.protocol = protocol;
                dialog.attempted = false;
                dialog.error = None;
                cx.notify();
            }
        }
    }

    pub(super) fn set_remote_host_dialog_agent(&mut self, agent: SshAgent, cx: &mut Context<Self>) {
        if let Some(dialog) = self.remote_hosts.dialog.as_mut() {
            dialog.form.agent = agent;
            cx.notify();
        }
    }

    /// A candidate chip fills the destination, and the name unless the
    /// person typed one.
    pub(super) fn use_remote_host_candidate(&mut self, alias: &str, cx: &mut Context<Self>) {
        let Some(dialog) = self.remote_hosts.dialog.as_mut() else {
            return;
        };
        dialog.form.use_candidate(alias);
        let (name, address) = (dialog.form.name.clone(), dialog.form.address.clone());
        dialog
            .name
            .update(cx, |input, cx| input.set_content(name, cx));
        dialog
            .address
            .update(cx, |input, cx| input.set_content(address, cx));
        cx.notify();
    }

    fn submit_remote_host_dialog(&mut self, cx: &mut Context<Self>) {
        let others = self.remote_hosts.registry.hosts().to_vec();
        let Some(dialog) = self.remote_hosts.dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.attempted = true;
        dialog.error = None;
        let operation = match dialog.form.validate(&others) {
            Err(_) => {
                cx.notify();
                return;
            }
            Ok(FormSubmission::Unchanged) => {
                self.close_remote_host_dialog(cx);
                return;
            }
            Ok(FormSubmission::Add(add)) => RemoteHostOperation::Add(add),
            Ok(FormSubmission::Update(id, update)) => RemoteHostOperation::Update(id, update),
        };
        // Each save is its own request; a late answer to an earlier one is
        // told apart by the revision.
        dialog.revision = dialog.revision.wrapping_add(1).max(1);
        dialog.saving = true;
        let revision = dialog.revision;
        self.remote_host_request(revision, operation);
        cx.notify();
    }

    pub(super) fn remote_host_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.remote_hosts.dialog.as_ref() else {
            return div().into_any_element();
        };
        let ja = self.locale() == Locale::Ja;
        let editing = dialog.form.editing.is_some();
        let ssh = dialog.form.protocol == RemoteHostProtocol::Ssh;
        let errors = if dialog.attempted {
            dialog
                .form
                .validate(self.remote_hosts.registry.hosts())
                .err()
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let field_box = |content: AnyElement, focus: gpui::Stateful<gpui::Div>| {
            focus
                .w_full()
                .h(px(32.0))
                .flex()
                .items_center()
                .px(px(8.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::canvas())
                .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
                .child(content)
                .into_any_element()
        };
        let text_field = |input: &Entity<TextInput>, cx: &App| {
            field_box(input.clone().into_any_element(), input_chrome(input, cx))
        };
        let labeled = |label: &str, hint: Option<&str>, control: AnyElement| {
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::muted())
                                .child(label.to_owned()),
                        )
                        .when_some(hint, |row, hint| {
                            row.child(div().text_color(p::quiet_text()).child(hint.to_owned()))
                        }),
                )
                .child(control)
                .into_any_element()
        };
        let optional = if ja { "任意" } else { "Optional" };
        let title = if editing {
            self.text(T::RemoteHostEdit).to_string()
        } else if ja {
            "ホストを追加".to_string()
        } else {
            "Add host".to_string()
        };
        let description = match (ssh, ja) {
            (true, true) => "SSH でログインできるホスト上で Codex または Claude Code を実行します。API キーは不要です。",
            (true, false) => "Run Codex or Claude Code on a machine you can log in to over SSH. No API key is needed.",
            (false, true) => "API キーを使って Hermes エージェントの HTTP API に接続します。",
            (false, false) => "Connect to a Hermes agent's HTTP API with its API key.",
        };
        let mut body = div().flex().flex_col().gap(px(12.0)).child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .line_height(px(24.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(18.0))
                        .text_color(p::muted())
                        .child(description),
                ),
        );
        if !editing {
            body = body.child(labeled(
                if ja { "接続方法" } else { "Connection" },
                None,
                segmented(vec![
                    dialog_segment(
                        "remote-host-protocol-ssh",
                        if ja {
                            "SSH（推奨）"
                        } else {
                            "SSH (recommended)"
                        },
                        ssh,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.set_remote_host_dialog_protocol(RemoteHostProtocol::Ssh, cx)
                        }),
                    ),
                    dialog_segment(
                        "remote-host-protocol-hermes",
                        self.text(T::RemoteHostProtocolHermesApi),
                        !ssh,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.set_remote_host_dialog_protocol(RemoteHostProtocol::HermesApi, cx)
                        }),
                    ),
                ]),
            ));
        }
        if ssh && !editing {
            body = body.child(self.remote_host_candidates(
                &self.remote_hosts.candidates,
                &dialog.form,
                cx,
            ));
        }
        body = body.child(
            div()
                .flex()
                .gap(px(12.0))
                .child(labeled(
                    self.text(T::RemoteHostFieldName),
                    None,
                    text_field(&dialog.name, cx),
                ))
                .child(labeled(
                    if ssh {
                        if ja {
                            "接続先"
                        } else {
                            "Destination"
                        }
                    } else {
                        self.text(T::RemoteHostFieldAddress)
                    },
                    ssh.then_some(if ja {
                        "エイリアスまたは user@host[:port]"
                    } else {
                        "alias or user@host[:port]"
                    }),
                    text_field(&dialog.address, cx),
                )),
        );
        if ssh {
            body = body
                .child(
                    div()
                        .flex()
                        .gap(px(12.0))
                        .child(labeled(
                            if ja {
                                "接続先の作業ディレクトリ"
                            } else {
                                "Remote working directory"
                            },
                            Some(optional),
                            text_field(&dialog.remote_dir, cx),
                        ))
                        .child(labeled(
                            if ja { "鍵ファイル" } else { "Key file" },
                            Some(optional),
                            text_field(&dialog.identity_file, cx),
                        )),
                )
                .child(labeled(
                    if ja {
                        "使用するエージェント"
                    } else {
                        "Agent"
                    },
                    None,
                    segmented(
                        [SshAgent::Codex, SshAgent::Claude]
                            .into_iter()
                            .map(|agent| {
                                dialog_segment(
                                    match agent {
                                        SshAgent::Codex => "remote-host-agent-codex",
                                        SshAgent::Claude => "remote-host-agent-claude",
                                    },
                                    agent_label(agent),
                                    dialog.form.agent == agent,
                                    cx.surface_listener(move |shell, _event, _window, cx| {
                                        shell.set_remote_host_dialog_agent(agent, cx)
                                    }),
                                )
                            })
                            .collect(),
                    ),
                ));
        } else {
            body = body.child(labeled(
                self.text(T::RemoteHostFieldKey),
                None,
                field_box(
                    dialog.key.clone().into_any_element(),
                    input_chrome(&dialog.key, cx),
                ),
            ));
        }
        let saving = dialog.saving;
        let locale = self.locale();
        let body = body
            .when(!errors.is_empty() || dialog.error.is_some(), |body| {
                body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .text_size(px(12.0))
                        .text_color(p::error_text())
                        .children(
                            errors
                                .into_iter()
                                .map(|error| div().child(error.text(locale)).into_any_element()),
                        )
                        .when_some(dialog.error.clone(), |list, error| {
                            list.child(
                                div().child(
                                    self.text(T::RemoteHostSaveFailed)
                                        .replace("{error}", &error),
                                ),
                            )
                        }),
                )
            })
            .when(saving && ssh, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(crate::icons::spinner(12.0, p::muted()))
                        .child(if ja {
                            "SSH 接続を確認しています…"
                        } else {
                            "Checking the SSH connection…"
                        }),
                )
            })
            .child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(native_button(
                        "remote-host-dialog-cancel",
                        self.text(T::CancelButtonLabel),
                        false,
                        false,
                        ui_core::ButtonVariant::Outline,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.close_remote_host_dialog(cx)
                        }),
                    ))
                    .child(native_button(
                        "remote-host-dialog-save",
                        self.text(if editing {
                            T::RemoteHostSave
                        } else {
                            T::RemoteHostAdd
                        }),
                        false,
                        saving,
                        ui_core::ButtonVariant::Primary,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.submit_remote_host_dialog(cx)
                        }),
                    )),
            );
        div()
            .id("remote-host-dialog-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(
                cx.surface_listener(|shell, _event, _window, cx| {
                    shell.close_remote_host_dialog(cx)
                }),
            )
            .child(
                div()
                    .id("remote-host-dialog")
                    .w(px(DIALOG_WIDTH))
                    .max_w_full()
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .on_key_down(
                        cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.close_remote_host_dialog(cx);
                            }
                        }),
                    )
                    .child(body)
                    .dialog_content_motion(),
            )
            .into_any_element()
    }

    /// The candidate chips of the add dialog: one per unregistered alias of
    /// `~/.ssh/config`; the chip in use is marked.
    fn remote_host_candidates(
        &self,
        candidates: &SshCandidates,
        form: &HostForm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ja = self.locale() == Locale::Ja;
        let content = match candidates {
            SshCandidates::Loading => div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_color(p::muted())
                .child(crate::icons::spinner(11.0, p::muted()))
                .child(if ja {
                    "~/.ssh/config を読み込んでいます…"
                } else {
                    "Reading ~/.ssh/config…"
                })
                .into_any_element(),
            SshCandidates::Failed(error) => div()
                .text_color(p::error_text())
                .child(if ja {
                    format!("~/.ssh/config を読み込めませんでした（{error}）")
                } else {
                    format!("Couldn't read ~/.ssh/config: {error}")
                })
                .into_any_element(),
            SshCandidates::Ready(aliases) if aliases.is_empty() => div()
                .text_color(p::quiet_text())
                .child(if ja {
                    "~/.ssh/config から追加できるホストはありません。"
                } else {
                    "~/.ssh/config has no hosts that aren't added yet."
                })
                .into_any_element(),
            SshCandidates::Ready(aliases) => div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .children(aliases.iter().enumerate().map(|(index, alias)| {
                    let chosen = form.address.trim() == alias;
                    let click = alias.clone();
                    div()
                        .id(("remote-host-candidate", index))
                        .h(px(26.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .rounded_full()
                        .border_1()
                        .border_color(if chosen {
                            p::primary_alpha(0.5)
                        } else {
                            p::card_border()
                        })
                        .when(chosen, |chip| chip.bg(p::primary_alpha(0.08)))
                        .text_size(px(12.0))
                        .font_family(p::MONO_FONT)
                        .text_color(p::text())
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                            shell.use_remote_host_candidate(&click, cx)
                        }))
                        .child(icon(
                            if chosen { "check" } else { "plus" },
                            12.0,
                            p::muted(),
                        ))
                        .child(alias.clone())
                        .into_any_element()
                }))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .text_size(px(12.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .child(self.text(T::RemoteHostCandidates)),
            )
            .child(content)
            .into_any_element()
    }

    /// The execution picker's last row: Settings › Cloud・接続先, where hosts are added.
    pub(super) fn location_menu_manage_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(
            div()
                .id("execution-location-manage-hosts")
                .focusable()
                .tab_stop(true)
                .h(px(31.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .text_size(px(13.0))
                .text_color(p::muted())
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()).text_color(p::text()))
                .on_click(
                    cx.surface_listener(|shell, event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.open_remote_host_settings(cx);
                        }
                    }),
                )
                .child(icon("settings", 16.0, p::muted()))
                .child(self.text(T::CloudManageLocations))
                .into_any_element(),
        )
    }

    pub(super) fn open_remote_host_settings(&mut self, cx: &mut Context<Self>) {
        self.execution_menu = None;
        self.cloud.location_menu = None;
        self.settings_state.settings_section =
            crate::settings_view::SettingsSection::CloudLocations;
        self.open_settings(cx);
    }
}

/// The small "SSH" / "Hermes" badge beside a host's name.
fn protocol_badge(protocol: RemoteHostProtocol) -> AnyElement {
    div()
        .flex_none()
        .h(px(18.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(p::card_border())
        .text_size(px(11.0))
        .line_height(px(14.0))
        .text_color(p::muted())
        .child(protocol_label(protocol))
        .into_any_element()
}

/// One choice of a two-way control in the host dialog.
fn dialog_segment(
    id: &'static str,
    label: &'static str,
    on: bool,
    listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex_1()
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .text_size(px(12.0))
        .cursor_pointer()
        .when(on, |segment| {
            segment
                .bg(p::card_bg())
                .text_color(p::text())
                .shadow(p::raised_shadows())
        })
        .when(!on, |segment| {
            segment
                .text_color(p::muted())
                .hover(|style| style.text_color(p::text()))
        })
        .on_click(listener)
        .child(label)
        .into_any_element()
}

fn segmented(segments: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .p(px(2.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::surface_secondary())
        .children(segments)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::shell::host::ManualClock;
    use crate::shell::test_host::open_window;
    use backend_protocol::{RemoteHostStatus, SshHostCandidate, SshOptions};

    fn take_requests(
        shell: &Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<RemoteHostOperation> {
        cx.update(|_, cx| {
            shell
                .read(cx)
                .api
                .take_remote_host_requests()
                .into_iter()
                .map(|request| request.operation)
                .collect()
        })
    }

    #[gpui::test]
    fn checking_keeps_the_picker_open_until_the_connected_host_is_selected(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        let id = RemoteHostId::from_uuid(uuid::Uuid::from_u128(12));
        let tab = TabId(uuid::Uuid::from_u128(34));
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.remote_hosts.registry.apply_saved(RemoteHostDetails {
                    host: RemoteHost {
                        id,
                        name: "build-box".into(),
                        base_url: "build-box".into(),
                        protocol: RemoteHostProtocol::Ssh,
                        enabled: true,
                        status: RemoteHostStatus::Offline,
                    },
                    ssh: Some(SshOptions::default()),
                    environment: None,
                });
                let menu = ExecutionMenuState { tab_id: tab, view: ExecutionMenuView::Location, active_index: 2 };
                shell.execution_menu = Some(menu);
                shell.cloud.locations.insert(tab, ExecutionLocation::Cloud);
                let options = location_options(true, None, shell.remote_hosts.registry.hosts());
                for _ in 0..2 {
                    shell.choose_new_session_location(tab, &options[2], window, cx);
                }
                assert!(shell.remote_hosts.registry.checking(id));
                assert_eq!(shell.execution_menu, Some(menu));
                assert_eq!(shell.cloud.locations[&tab], ExecutionLocation::Cloud);
                let requests = shell.api.take_remote_host_requests();
                assert!(matches!(requests.as_slice(), [RemoteHostRequest { operation: RemoteHostOperation::Check(host), .. }] if *host == id));
                shell.apply_remote_host_answer(requests.into_iter().next().unwrap(),
                    Ok(RemoteHostAnswer::Probe(server_contract::RemoteHostProbe {
                        status: RemoteHostStatus::Connected,
                        environment: None,
                    })), cx);
                assert!(!shell.remote_hosts.registry.checking(id));
                assert_eq!(shell.execution_menu, Some(menu));
                assert_eq!(shell.cloud.locations[&tab], ExecutionLocation::Cloud);
                let options = location_options(true, None, shell.remote_hosts.registry.hosts());
                shell.choose_new_session_location(tab, &options[2], window, cx);
                assert!(shell.execution_menu.is_none());
                assert_eq!(shell.cloud.locations[&tab], ExecutionLocation::RemoteHost(id));
            })
        });
    }

    #[gpui::test]
    fn manage_locations_closes_both_pickers_and_opens_cloud_locations(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.execution_menu = Some(ExecutionMenuState {
                    tab_id: TabId(uuid::Uuid::from_u128(1)),
                    view: ExecutionMenuView::Location,
                    active_index: 0,
                });
                shell.cloud.location_menu = Some(TaskId::from_uuid(uuid::Uuid::from_u128(2)));
                assert!(shell.location_menu_manage_row(cx).is_some());
                shell.open_remote_host_settings(cx);
                assert!(shell.execution_menu.is_none());
                assert!(shell.cloud.location_menu.is_none());
                assert!(shell.settings_state.settings_modal_open);
                assert_eq!(
                    shell.settings_state.settings_section,
                    crate::settings_view::SettingsSection::CloudLocations
                );
            })
        });
    }

    #[gpui::test]
    fn the_add_dialog_fills_an_ssh_config_candidate_and_adds_an_ssh_host(
        cx: &mut gpui::TestAppContext,
    ) {
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_remote_host_dialog(None, window, cx)
            })
        });
        cx.run_until_parked();
        let requests = take_requests(&shell, &mut cx);
        assert!(
            matches!(requests.as_slice(), [RemoteHostOperation::SshCandidates]),
            "{requests:?}"
        );
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_remote_host_answer(
                    RemoteHostRequest {
                        revision: shell.remote_hosts.candidates_revision,
                        operation: RemoteHostOperation::SshCandidates,
                    },
                    Ok(RemoteHostAnswer::SshCandidates(vec![
                        SshHostCandidate {
                            alias: "alice-work".into(),
                        },
                        SshHostCandidate {
                            alias: "spark".into(),
                        },
                    ])),
                    cx,
                );
                shell.use_remote_host_candidate("alice-work", cx);
                shell.set_remote_host_dialog_agent(SshAgent::Claude, cx);
                shell.submit_remote_host_dialog(cx);
            })
        });
        cx.run_until_parked();
        let (name, address) = cx.update(|_, cx| {
            let dialog = shell.read(cx).remote_hosts.dialog.as_ref().unwrap();
            assert!(
                matches!(&shell.read(cx).remote_hosts.candidates, SshCandidates::Ready(aliases) if aliases.len() == 2)
            );
            (
                dialog.name.read(cx).content().to_string(),
                dialog.address.read(cx).content().to_string(),
            )
        });
        assert_eq!(
            (name.as_str(), address.as_str()),
            ("alice-work", "alice-work")
        );
        let requests = take_requests(&shell, &mut cx);
        let [RemoteHostOperation::Add(add)] = requests.as_slice() else {
            panic!("{requests:?}");
        };
        assert_eq!(add.protocol, RemoteHostProtocol::Ssh);
        assert_eq!(
            (add.host.base_url.as_str(), add.host.key.as_str()),
            ("alice-work", "")
        );
        assert_eq!(add.ssh.agent, SshAgent::Claude);

        // The saved host closes the dialog and appears with its agent.
        let saved = RemoteHostDetails {
            host: RemoteHost {
                id: RemoteHostId::from_uuid(uuid::Uuid::from_u128(5)),
                name: "alice-work".into(),
                base_url: "alice-work".into(),
                protocol: RemoteHostProtocol::Ssh,
                enabled: true,
                status: RemoteHostStatus::Connected,
            },
            ssh: Some(SshOptions {
                agent: SshAgent::Claude,
                ..SshOptions::default()
            }),
            environment: None,
        };
        let revision = cx.update(|_, cx| {
            shell
                .read(cx)
                .remote_hosts
                .dialog
                .as_ref()
                .unwrap()
                .revision
        });
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.apply_remote_host_answer(
                    RemoteHostRequest {
                        revision,
                        operation: RemoteHostOperation::Add(add.clone()),
                    },
                    Ok(RemoteHostAnswer::Saved(saved.clone())),
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.remote_hosts.dialog.is_none());
            let hosts = shell.remote_hosts.registry.hosts();
            assert_eq!(hosts.len(), 1);
            assert_eq!(host_agent(&hosts[0]), Some(SshAgent::Claude));
        });
    }

    #[gpui::test]
    fn switching_to_hermes_asks_for_a_key_and_an_http_address(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_remote_host_dialog(None, window, cx);
                shell.set_remote_host_dialog_protocol(RemoteHostProtocol::HermesApi, cx);
                shell.use_remote_host_candidate("spark", cx);
                shell.submit_remote_host_dialog(cx);
            })
        });
        cx.run_until_parked();
        let requests = take_requests(&shell, &mut cx);
        assert!(
            matches!(requests.as_slice(), [RemoteHostOperation::SshCandidates]),
            "an invalid Hermes form sends nothing: {requests:?}"
        );
        cx.update(|_, cx| {
            let dialog = shell.read(cx).remote_hosts.dialog.as_ref().unwrap();
            assert!(dialog.attempted);
            assert_eq!(
                dialog.form.validate(&[]).unwrap_err(),
                vec![
                    crate::remote_hosts::FormError::AddressInvalid,
                    crate::remote_hosts::FormError::KeyMissing
                ]
            );
        });
    }
}

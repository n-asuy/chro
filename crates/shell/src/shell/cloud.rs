use super::settings::{settings_card, settings_row};
use super::*;
use crate::cloud_sessions::{AccessAction, ExecutionLocation, MoveStart, NoticeView};
use crate::services::{CloudAnswer, CloudOperation, CloudRequest};
use backend_protocol::CloudResultChoice;

impl ChroShell {
    pub(super) fn cloud_new_session_eligible(&self, tab: TabId, cx: &App) -> bool {
        self.task_id_for_tab(tab).is_none()
            && self.execution_options.get(&tab).is_some_and(|state| {
                state.is_repository
                    && !state.loading
                    && state.project_id.is_some_and(|id| {
                        self.sessions
                            .read(cx)
                            .backend_projects()
                            .iter()
                            .any(|project| project.id == id && !project.is_general)
                    })
            })
    }

    /// Where a new session on this tab starts: the location chosen in the
    /// picker while the picker still offers it, else this computer. `None`
    /// for a started session.
    pub(super) fn cloud_submission_location(
        &self,
        tab: TabId,
        cx: &App,
    ) -> Option<ExecutionLocation> {
        if self.task_id_for_tab(tab).is_some() {
            return None;
        }
        let chosen = self.cloud.locations.get(&tab).copied().unwrap_or_default();
        let offered = self
            .new_session_location_options(tab, cx)
            .iter()
            .any(|option| option.location == chosen && !option.disabled);
        Some(if offered {
            chosen
        } else {
            ExecutionLocation::Computer
        })
    }

    /// A new session on this tab is set to start in Cloud.
    pub(super) fn cloud_chosen(&self, tab: TabId, cx: &App) -> bool {
        self.cloud_submission_location(tab, cx) == Some(ExecutionLocation::Cloud)
    }

    /// The tab's agent label when that agent cannot run in Cloud. A host's
    /// fixed agent does not count: it applies only while the host is chosen.
    pub(super) fn local_only_agent(&self, tab: TabId, cx: &App) -> Option<&'static str> {
        self.chosen_profile_for_tab(tab, cx)
            .and_then(crate::runtime_options::local_only_agent_label)
    }

    pub(super) fn session_turn_running(&self, tab: TabId, task: TaskId, cx: &App) -> bool {
        self.tab_is_sending(tab, cx)
            || self
                .sessions
                .read(cx)
                .task_runs()
                .get(&task)
                .is_some_and(|state| {
                    state.runs().iter().any(|run| {
                        matches!(
                            run.status,
                            backend_protocol::RunStatus::Running
                                | backend_protocol::RunStatus::Pending
                        )
                    })
                })
    }

    fn task_in_general_project(&self, task: TaskId, cx: &App) -> bool {
        self.sessions
            .read(cx)
            .display_task(task)
            .is_some_and(|task| {
                self.sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .any(|project| project.id == task.project_id && project.is_general)
            })
    }

    pub(super) fn cloud_request(&self, revision: u64, operation: CloudOperation) {
        self.api.request_cloud(CloudRequest {
            revision,
            operation,
        });
    }

    pub(super) fn cloud_access_action(&mut self, action: AccessAction, cx: &mut Context<Self>) {
        if let Some(revision) = self.cloud.access.begin(action) {
            self.cloud.copied = false;
            self.cloud_request(revision, CloudOperation::Access(action));
            cx.notify();
        }
    }

    fn cloud_poll_later(
        &self,
        revision: u64,
        operation: CloudOperation,
        delay: u64,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = shell.update(cx, |shell, _cx| {
                let current = match &operation {
                    CloudOperation::Access(_) => shell.cloud.access.revision == revision,
                    CloudOperation::Agents(task) => shell
                        .cloud
                        .machines
                        .get(task)
                        .is_some_and(|m| m.revision == revision),
                    _ => false,
                };
                if current {
                    shell.cloud_request(revision, operation);
                }
            });
        })
        .detach();
    }

    pub(super) fn sync_cloud(&mut self, cx: &mut Context<Self>) {
        // The edge toolbar never shows cloud sign-in or per-tab cloud state;
        // polling from it wastes requests and wakes the idle edge window.
        if self.is_edge() {
            return;
        }
        if !self.cloud.started {
            self.cloud.started = true;
            self.cloud_request(0, CloudOperation::Access(AccessAction::Poll));
        }
        let tasks = self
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
            .collect::<HashSet<_>>();
        self.cloud.machines.retain(|task, _| tasks.contains(task));
        self.cloud.notices.retain(|task, _| tasks.contains(task));
        self.cloud.codes.retain(|(task, _), _| tasks.contains(task));
        if self.cloud.menu.is_some_and(|task| !tasks.contains(&task)) {
            self.cloud.menu = None;
        }
        if self
            .cloud
            .location_menu
            .is_some_and(|task| !tasks.contains(&task))
        {
            self.cloud.location_menu = None;
        }
        let watch_results = self.feature_flag_enabled("cloud_sessions", true);
        for task in tasks {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.cloud.machines.entry(task)
            {
                entry.insert(Default::default());
                self.cloud_request(0, CloudOperation::Location(task));
            }
            // A cloud result can wait only after a turn ends, so look again
            // whenever a turn of the session starts or ends.
            let Some(runs) = self
                .sessions
                .read(cx)
                .task_runs()
                .get(&task)
                .filter(|state| watch_results && !state.loading)
            else {
                continue;
            };
            if self.task_in_general_project(task, cx) {
                continue;
            }
            let key = crate::cloud_sessions::turns_key(
                runs.runs().iter().map(|run| (run.id, &run.status)),
            );
            if let Some(revision) = self
                .cloud
                .notices
                .entry(task)
                .or_default()
                .observe_turns(key)
            {
                self.cloud_request(revision, CloudOperation::WaitingResult(task));
            }
        }
        for answer in self.api.take_cloud_results() {
            let revision = answer.request.revision;
            match answer.request.operation {
                CloudOperation::Access(_) => {
                    let result = match answer.result {
                        Ok(CloudAnswer::Access(status)) => Ok(status),
                        Err(error) => Err(error),
                        _ => continue,
                    };
                    let received_status = result.is_ok();
                    let before = (
                        self.cloud.access.configured,
                        self.cloud.access.pending,
                        self.cloud.access.error,
                        self.cloud.access.status.clone(),
                    );
                    if self.cloud.access.apply(revision, result) {
                        let changed = before
                            != (
                                self.cloud.access.configured,
                                self.cloud.access.pending,
                                self.cloud.access.error,
                                self.cloud.access.status.clone(),
                            );
                        let signed_in = self.cloud.access.enabled();
                        if received_status && self.beta.enabled("cloud_sessions", true) != signed_in
                        {
                            self.beta.set("cloud_sessions", signed_in);
                        }
                        self.cloud_poll_later(
                            revision,
                            CloudOperation::Access(AccessAction::Poll),
                            if self.cloud.access.busy() {
                                750
                            } else {
                                30_000
                            },
                            cx,
                        );
                        if changed {
                            cx.notify();
                        }
                    }
                }
                CloudOperation::Location(task) => {
                    if let Ok(CloudAnswer::Location(location)) = answer.result {
                        self.record_session_location(task, location);
                        let open = match self.cloud.machines.get_mut(&task) {
                            Some(machine) => {
                                machine.set_location(location);
                                true
                            }
                            None => false,
                        };
                        if open && location == ExecutionLocation::Cloud {
                            self.cloud_request(0, CloudOperation::Agents(task));
                        }
                        cx.notify();
                    }
                }
                CloudOperation::Move { task, location } => {
                    let result = match answer.result {
                        Ok(CloudAnswer::Moved) => Ok(()),
                        Err(error) => Err(error),
                        _ => continue,
                    };
                    let moved = result.is_ok();
                    let Some(machine) = self.cloud.machines.get_mut(&task) else {
                        continue;
                    };
                    if !machine.apply_move(revision, location, result) {
                        continue;
                    }
                    if moved {
                        if self.cloud.location_menu == Some(task) {
                            self.cloud.location_menu = None;
                        }
                        if location == ExecutionLocation::Cloud {
                            let machine_revision = machine.revision;
                            self.cloud_request(machine_revision, CloudOperation::Agents(task));
                        } else if self.cloud.menu == Some(task) {
                            self.cloud.menu = None;
                        }
                    }
                    cx.notify();
                }
                CloudOperation::WaitingResult(task) => {
                    let result = match answer.result {
                        Ok(CloudAnswer::Waiting(waiting)) => Ok(waiting),
                        Err(error) => Err(error),
                        _ => continue,
                    };
                    if let Some(notice) = self.cloud.notices.get_mut(&task) {
                        if notice.apply_waiting(revision, result) {
                            cx.notify();
                        }
                    }
                }
                CloudOperation::Resolve { task, .. } => {
                    let result = match answer.result {
                        Ok(CloudAnswer::Resolved(resolution)) => Ok(resolution),
                        Err(error) => Err(error),
                        _ => continue,
                    };
                    if let Some(notice) = self.cloud.notices.get_mut(&task) {
                        notice.apply_resolution(revision, result);
                        cx.notify();
                    }
                }
                CloudOperation::Agents(task) | CloudOperation::Agent { task, .. } => {
                    let Some(machine) = self.cloud.machines.get_mut(&task) else {
                        continue;
                    };
                    if machine.revision != revision {
                        continue;
                    }
                    let urls = match answer.result {
                        Ok(CloudAnswer::Agents(agents)) => machine.apply_agents(agents.agents),
                        Err(error) => {
                            machine.agents = None;
                            if let CloudOperation::Agent { ref agent, .. } =
                                answer.request.operation
                            {
                                machine.open_pages.remove(agent);
                                machine.error = Some(error);
                            }
                            Vec::new()
                        }
                        _ => continue,
                    };
                    let polling = machine.polling();
                    for url in urls {
                        self.open_external_url(&url, cx);
                    }
                    if polling {
                        self.cloud_poll_later(revision, CloudOperation::Agents(task), 1500, cx);
                    }
                    cx.notify();
                }
                CloudOperation::Screen(task) => {
                    let Some(machine) = self.cloud.machines.get_mut(&task) else {
                        continue;
                    };
                    machine.opening_screen = false;
                    match answer.result {
                        Ok(CloudAnswer::Screen(url)) => self.open_external_url(&url, cx),
                        Err(error) => machine.error = Some(error),
                        _ => {}
                    }
                    cx.notify();
                }
            }
        }
        self.sync_remote_hosts(cx);
    }

    fn cloud_agent_action(
        &mut self,
        task: TaskId,
        agent: String,
        action: &str,
        cx: &mut Context<Self>,
    ) {
        let code = if action == "code" {
            self.cloud
                .codes
                .get(&(task, agent.clone()))
                .map(|input| input.read(cx).content().trim().to_owned())
        } else {
            None
        };
        if action == "code" && code.as_ref().is_none_or(|c| c.is_empty()) {
            return;
        }
        let machine = self.cloud.machines.entry(task).or_default();
        machine.revision += 1;
        machine.error = None;
        if action == "start" {
            machine.open_pages.insert(agent.clone());
        }
        let revision = machine.revision;
        if action != "code" {
            if let Some(input) = self.cloud.codes.get(&(task, agent.clone())) {
                input.update(cx, |input, cx| input.set_content("", cx));
            }
        }
        if action == "cancel" {
            machine.open_pages.remove(&agent);
        }
        self.cloud_request(
            revision,
            CloudOperation::Agent {
                task,
                agent,
                action: action.into(),
                code,
            },
        );
        cx.notify();
    }

    fn toggle_cloud_menu(&mut self, task: TaskId, cx: &mut Context<Self>) {
        if self.cloud.menu == Some(task) {
            self.cloud.menu = None;
        } else {
            self.cloud.menu = Some(task);
            let machine = self.cloud.machines.entry(task).or_default();
            machine.revision += 1;
            let revision = machine.revision;
            self.cloud_request(revision, CloudOperation::Agents(task));
            for agent in ["claude", "codex"] {
                let key = (task, agent.to_string());
                let placeholder = self.text(T::CloudAgentPasteCode);
                if let std::collections::hash_map::Entry::Vacant(entry) =
                    self.cloud.codes.entry(key)
                {
                    let input = PromptInput::build(cx, placeholder);
                    let owner = cx.weak_entity();
                    let changes = owner.clone();
                    input.update(cx, |input, _| {
                        input.set_on_change(move |_, _, cx| {
                            let _ = changes.update(cx, |_, cx| cx.notify());
                        });
                        input.set_single_line(true);
                        input.set_submit_on_plain_enter(true);
                        input.set_on_submit(move |_, _, cx| {
                            let owner = owner.clone();
                            cx.defer(move |cx| {
                                let _ = owner.update(cx, |shell, cx| {
                                    shell.cloud_agent_action(task, agent.into(), "code", cx)
                                });
                            });
                        });
                    });
                    entry.insert(input);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn cloud_access_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let access = &self.cloud.access;
        let signing_in = access.status.busy
            || matches!(
                access.pending,
                Some(AccessAction::Login | AccessAction::Cancel)
            );
        let description = if access.configured == Some(false) {
            T::CloudUnavailable
        } else if signing_in {
            T::CloudContinueInBrowser
        } else {
            T::CloudSignInDescription
        };
        let mut row = settings_row(self.text(T::CloudSignInTitle), Some(self.text(description)));
        if access.configured == Some(true) {
            let enabled = access.enabled();
            row = row.child(crate::settings_view::switch(
                "cloud-sign-in-switch",
                enabled,
                access.busy(),
                cx.surface_listener(move |shell, _, _, cx| {
                    shell.cloud_access_action(
                        if enabled {
                            AccessAction::Logout
                        } else {
                            AccessAction::Login
                        },
                        cx,
                    );
                }),
            ));
        }
        let mut detail = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .px(px(16.0))
            .pb(px(12.0))
            .text_size(px(12.0));
        if access.configured != Some(false) {
            if let Some(error) = access.error {
                detail = detail.child(div().text_color(p::deleted()).child(self.text(error)));
            }
        }
        if access.configured.is_none() {
            detail = detail.child(self.cloud_button(
                "cloud-retry",
                T::CloudRetryConnection,
                false,
                cx,
                |shell, cx| shell.cloud_access_action(AccessAction::Refresh, cx),
            ));
        } else if access.configured == Some(true) {
            if signing_in {
                detail = detail.child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(crate::icons::spinner(12.0, p::muted()))
                        .child(self.text(T::CloudSigningIn)),
                );
                detail = detail.child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(self.cloud_button(
                            "cloud-copy-link",
                            if self.cloud.copied {
                                T::CloudLinkCopied
                            } else {
                                T::CloudCopySignInLink
                            },
                            access.status.sign_in_url.is_none(),
                            cx,
                            |shell, cx| {
                                if let Some(url) = &shell.cloud.access.status.sign_in_url {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        url.clone(),
                                    ));
                                    shell.cloud.copied = true;
                                    cx.notify();
                                }
                            },
                        ))
                        .child(self.cloud_button(
                            "cloud-cancel",
                            T::CancelButtonLabel,
                            false,
                            cx,
                            |shell, cx| shell.cloud_access_action(AccessAction::Cancel, cx),
                        )),
                );
            } else if access.enabled() {
                detail = detail
                    .child(
                        access
                            .status
                            .email
                            .clone()
                            .unwrap_or_else(|| self.text(T::CloudSignedIn).into()),
                    )
                    .child(self.cloud_button(
                        "cloud-sign-out",
                        T::CloudSignOut,
                        access.busy(),
                        cx,
                        |shell, cx| shell.cloud_access_action(AccessAction::Logout, cx),
                    ));
            } else {
                detail = detail.child(self.cloud_button(
                    "cloud-sign-in",
                    T::CloudSignIn,
                    false,
                    cx,
                    |shell, cx| shell.cloud_access_action(AccessAction::Login, cx),
                ));
            }
        }
        settings_card().child(row).child(detail).into_any_element()
    }

    fn cloud_button(
        &self,
        id: impl Into<SharedString>,
        key: T,
        disabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut ChroShell, &mut Context<ChroShell>) + 'static,
    ) -> AnyElement {
        div()
            .id(id.into())
            .focusable()
            .tab_stop(true)
            .h(px(crate::settings_view::SETTINGS_BUTTON_HEIGHT))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(p::card_border())
            .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(self.text(key))
            .when(disabled, |button| button.opacity(0.5))
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .on_click(cx.surface_listener(move |shell, _, _, cx| action(shell, cx)))
            })
            .into_any_element()
    }

    fn move_cloud_session(
        &mut self,
        tab: TabId,
        task: TaskId,
        to: ExecutionLocation,
        cx: &mut Context<Self>,
    ) {
        let running = self.session_turn_running(tab, task, cx);
        let local_only = self.local_only_agent(tab, cx).is_some();
        let Some(machine) = self.cloud.machines.get_mut(&task) else {
            return;
        };
        match machine.begin_move(to, running, local_only) {
            MoveStart::AlreadyThere => self.cloud.location_menu = None,
            MoveStart::Refused => {}
            MoveStart::Request(revision) => {
                self.cloud_request(revision, CloudOperation::Move { task, location: to })
            }
        }
        cx.notify();
    }

    /// Where a started session runs its next turn, and the move between this
    /// computer and Cloud. The session's files and its agent's conversation
    /// follow when that turn starts.
    pub(super) fn cloud_session_location_control(
        &self,
        tab: TabId,
        task: Option<TaskId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.feature_flag_enabled("cloud_sessions", true) {
            return div().into_any_element();
        }
        let Some(task) = task else {
            return div().into_any_element();
        };
        let Some((machine, location)) = self
            .cloud
            .machines
            .get(&task)
            .and_then(|machine| machine.location.map(|location| (machine, location)))
        else {
            return div().into_any_element();
        };
        let running = self.session_turn_running(tab, task, cx);
        let local_only = self.local_only_agent(tab, cx);
        let (icon_name, label) = match location {
            ExecutionLocation::Cloud => ("cloud", T::CloudLocationCloud),
            ExecutionLocation::Computer | ExecutionLocation::RemoteHost(_) => {
                ("laptop", T::CloudLocationComputer)
            }
        };
        let trigger = div()
            .id(SharedString::from(format!("cloud-location-{task}")))
            .flex()
            .items_center()
            .gap(px(5.0))
            .h(px(26.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .text_size(px(12.0))
            .child(icon(icon_name, 14.0, p::muted()))
            .child(self.text(label))
            .when(running, |b| b.opacity(0.5))
            .when(!running, |b| {
                b.focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .hover(|s| s.bg(p::hover()))
                    .on_click(cx.surface_listener(move |shell, _, _, cx| {
                        shell.cloud.location_menu =
                            (shell.cloud.location_menu != Some(task)).then_some(task);
                        shell.cloud.menu = None;
                        cx.notify();
                    }))
            });
        let mut control = div().relative().flex_none().child(trigger);
        if self.cloud.location_menu != Some(task) || running {
            return control.into_any_element();
        }
        let mut menu = div()
            .id("cloud-location-menu")
            .occlude()
            .absolute()
            .top(px(32.0))
            .right_0()
            .w(px(288.0))
            .p(px(8.0))
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .bg(p::card_bg())
            .border_1()
            .border_color(p::card_border())
            .shadow_lg()
            .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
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
                    .pb(px(4.0))
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .child(self.text(T::CloudWorkIn)),
            );
        for (value, key, row_icon, hint) in [
            (
                ExecutionLocation::Computer,
                T::CloudLocationComputer,
                "laptop",
                None,
            ),
            (
                ExecutionLocation::Cloud,
                T::CloudLocationCloud,
                "cloud",
                Some(crate::cloud_sessions::cloud_option_hint(
                    self.locale(),
                    local_only,
                )),
            ),
        ] {
            let disabled = machine.moving.is_some()
                || value == ExecutionLocation::Cloud && local_only.is_some();
            let trailing = if machine.moving == Some(value) {
                Some(crate::icons::spinner(14.0, p::muted()))
            } else if location == value {
                Some(icon("check", 14.0, p::text()).into_any_element())
            } else {
                None
            };
            menu = menu.child(
                div()
                    .id(SharedString::from(format!(
                        "cloud-location-option-{value:?}"
                    )))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .text_size(px(13.0))
                    .child(icon(row_icon, 16.0, p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(self.text(key))
                            .when_some(hint, |column, hint| {
                                column.child(
                                    div().text_size(px(11.0)).text_color(p::muted()).child(hint),
                                )
                            }),
                    )
                    .when_some(trailing, |row, trailing| row.child(trailing))
                    .when(disabled, |row| row.opacity(0.5))
                    .when(!disabled, |row| {
                        row.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(|s| s.bg(p::hover()))
                            .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                shell.move_cloud_session(tab, task, value, cx)
                            }))
                    }),
            );
        }
        menu = menu.child(
            div()
                .px(px(8.0))
                .pt(px(4.0))
                .text_size(px(11.0))
                .text_color(p::muted())
                .child(self.text(T::CloudMoveHint)),
        );
        if let Some(error) = machine.move_error {
            menu = menu.child(
                div()
                    .px(px(8.0))
                    .pt(px(4.0))
                    .text_size(px(12.0))
                    .text_color(p::deleted())
                    .child(self.text(error)),
            );
        }
        control = control.child(gpui::deferred(menu).with_priority(50));
        control.into_any_element()
    }

    fn choose_cloud_result(
        &mut self,
        task: TaskId,
        choice: CloudResultChoice,
        cx: &mut Context<Self>,
    ) {
        let Some((run, revision)) = self
            .cloud
            .notices
            .get_mut(&task)
            .and_then(|notice| notice.choose(choice))
        else {
            return;
        };
        self.cloud_request(revision, CloudOperation::Resolve { task, run, choice });
        cx.notify();
    }

    /// A cloud turn's result kept aside because the session's files changed
    /// while the turn ran, with the three choices about it; after a merge,
    /// the files it left in conflict.
    pub(super) fn cloud_result_notice(&self, tab: TabId, cx: &mut Context<Self>) -> AnyElement {
        let Some(task) = self.task_id_for_tab(tab) else {
            return div().into_any_element();
        };
        if !self.feature_flag_enabled("cloud_sessions", true) {
            return div().into_any_element();
        }
        let Some(notice) = self.cloud.notices.get(&task) else {
            return div().into_any_element();
        };
        let warning = gpui::rgb(0xf59e0b);
        let card = || {
            div()
                .mb(px(8.0))
                .p(px(12.0))
                .flex()
                .flex_col()
                .rounded(px(6.0))
                .border_1()
                .border_color(gpui::rgba(0xf59e0b66))
                .bg(gpui::rgba(0xf59e0b1a))
                .text_size(px(13.0))
        };
        match notice.view() {
            NoticeView::Hidden => div().into_any_element(),
            NoticeView::Conflicts(paths) => card()
                .gap(px(4.0))
                .child(
                    div().font_weight(gpui::FontWeight::MEDIUM).child(
                        self.text(T::CloudResultConflicts)
                            .replace("{count}", &paths.len().to_string()),
                    ),
                )
                .children(paths.iter().map(|path| {
                    div()
                        .pl(px(20.0))
                        .font_family(p::MONO_FONT)
                        .text_size(px(12.0))
                        .child(format!("• {path}"))
                }))
                .child(div().flex().child(self.cloud_button(
                    "cloud-result-dismiss",
                    T::CloudResultDismiss,
                    false,
                    cx,
                    move |shell, cx| {
                        if let Some(notice) = shell.cloud.notices.get_mut(&task) {
                            notice.dismiss_conflicts();
                        }
                        cx.notify();
                    },
                )))
                .into_any_element(),
            NoticeView::Waiting { busy, error } => {
                let mut choices = div().flex().flex_col().gap(px(6.0));
                for choice in CloudResultChoice::ALL {
                    let (label, hint) = match choice {
                        CloudResultChoice::Merge => (T::CloudResultMerge, T::CloudResultMergeHint),
                        CloudResultChoice::Replace => {
                            (T::CloudResultReplace, T::CloudResultReplaceHint)
                        }
                        CloudResultChoice::Keep => (T::CloudResultKeep, T::CloudResultKeepHint),
                    };
                    let disabled = busy.is_some();
                    choices = choices.child(
                        div()
                            .id(SharedString::from(format!("cloud-result-{choice:?}")))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::card_bg())
                            .when(busy == Some(choice), |row| {
                                row.child(crate::icons::spinner(14.0, p::muted()))
                            })
                            .child(
                                div().flex().flex_col().child(self.text(label)).child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p::muted())
                                        .child(self.text(hint)),
                                ),
                            )
                            .when(disabled, |row| row.opacity(0.5))
                            .when(!disabled, |row| {
                                row.focusable()
                                    .tab_stop(true)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p::hover()))
                                    .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                        shell.choose_cloud_result(task, choice, cx)
                                    }))
                            }),
                    );
                }
                card()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(8.0))
                            .child(icon("cloud-download", 16.0, warning))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child(self.text(T::CloudResultTitle)),
                                    )
                                    .child(
                                        div()
                                            .text_color(p::muted())
                                            .child(self.text(T::CloudResultDescription)),
                                    ),
                            ),
                    )
                    .child(choices)
                    .when_some(error, |card, error| {
                        card.child(div().text_color(p::deleted()).child(self.text(error)))
                    })
                    .into_any_element()
            }
        }
    }

    pub(super) fn cloud_machine_control(
        &self,
        task: Option<TaskId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.feature_flag_enabled("cloud_sessions", true) {
            return div().into_any_element();
        }
        let Some(task) = task else {
            return div().into_any_element();
        };
        let Some(machine) = self.cloud.machines.get(&task).filter(|m| m.cloud()) else {
            return div().into_any_element();
        };
        let mut control = div().relative().flex_none().child(
            div()
                .id(SharedString::from(format!("cloud-machine-{task}")))
                .focusable()
                .tab_stop(true)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(5.0))
                .rounded(px(4.0))
                .border_1()
                .border_color(p::card_border())
                .px(px(8.0))
                .py(px(4.0))
                .text_size(px(12.0))
                .child(icon("cloud", 14.0, p::muted()))
                .child(self.text(T::CloudMachine))
                .when(machine.needs_sign_in(), |b| {
                    b.child(div().size(px(6.0)).rounded_full().bg(gpui::rgb(0xf59e0b)))
                })
                .on_click(
                    cx.surface_listener(move |shell, _, _, cx| shell.toggle_cloud_menu(task, cx)),
                ),
        );
        if self.cloud.menu != Some(task) {
            return control.into_any_element();
        }
        let mut menu = div()
            .id("cloud-machine-menu")
            .occlude()
            .absolute()
            .top(px(32.0))
            .right_0()
            .w(px(320.0))
            .max_h(px(580.0))
            .overflow_y_scroll()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .rounded(px(12.0))
            .bg(p::card_bg())
            .border_1()
            .border_color(p::card_border())
            .shadow_lg()
            .text_size(px(12.0))
            .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
                shell.cloud.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(
                cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        shell.cloud.menu = None;
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .text_color(p::muted())
                    .child(self.text(T::CloudAgentsTitle)),
            );
        for (agent, label) in [("claude", "Claude Code"), ("codex", "Codex")] {
            let status = machine
                .agents
                .as_ref()
                .and_then(|a| a.iter().find(|a| a.agent == agent));
            let flow = status.and_then(|a| a.flow.as_ref());
            let progressing = flow.is_some_and(|f| f.in_progress());
            let signed_in = status.is_some_and(|a| a.signed_in);
            let mut section = div().flex().flex_col().gap(px(6.0));
            let mut heading = div().flex().items_center().justify_between().child(label);
            if progressing {
                heading = heading.child(self.cloud_button(
                    format!("cloud-agent-cancel-{agent}"),
                    T::CancelButtonLabel,
                    false,
                    cx,
                    move |shell, cx| shell.cloud_agent_action(task, agent.into(), "cancel", cx),
                ));
            } else if signed_in {
                heading = heading.child(self.text(T::CloudAgentSignedIn));
            } else {
                heading = heading.child(self.cloud_button(
                    format!("cloud-agent-start-{agent}"),
                    if flow.is_some_and(|f| f.phase == "failed") {
                        T::CloudAgentTryAgain
                    } else {
                        T::CloudAgentSignIn
                    },
                    false,
                    cx,
                    move |shell, cx| shell.cloud_agent_action(task, agent.into(), "start", cx),
                ));
            }
            section = section.child(heading);
            if !signed_in && !progressing && flow.is_none_or(|f| f.phase != "failed") {
                section = section.child(div().text_color(p::muted()).child(self.text(
                    if machine.agents.is_some() {
                        T::CloudAgentNotSignedIn
                    } else {
                        T::CloudAgentUnknown
                    },
                )));
            }
            if let Some(flow) = flow {
                match flow.phase.as_str() {
                    "starting" => section = section.child(self.text(T::CloudAgentStarting)),
                    "verifying" => section = section.child(self.text(T::CloudAgentVerifying)),
                    "failed" => {
                        let error = flow.error.as_deref().unwrap_or("");
                        let error = if error.contains("did not accept that code") {
                            self.text(T::CloudAgentCodeRejected)
                        } else if error.contains("timed out") {
                            self.text(T::CloudAgentTimedOut)
                        } else {
                            error
                        };
                        section =
                            section.child(div().text_color(p::deleted()).child(error.to_owned()));
                    }
                    "waiting" => {
                        if let Some(prompt) = &flow.prompt {
                            let url = prompt.url.clone();
                            section = section.child(self.cloud_button(
                                format!("cloud-agent-page-{agent}"),
                                T::CloudAgentOpenPage,
                                false,
                                cx,
                                move |shell, cx| shell.open_external_url(&url, cx),
                            ));
                            if let Some(code) = &prompt.user_code {
                                let copy = code.clone();
                                section = section.child(self.text(T::CloudAgentEnterCode)).child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(code.clone())
                                        .child(self.cloud_button(
                                            format!("cloud-agent-copy-{agent}"),
                                            T::CloudAgentCopyCode,
                                            false,
                                            cx,
                                            move |_, cx| {
                                                cx.write_to_clipboard(
                                                    gpui::ClipboardItem::new_string(copy.clone()),
                                                )
                                            },
                                        )),
                                );
                            }
                            if prompt.needs_code {
                                if let Some(input) = self.cloud.codes.get(&(task, agent.into())) {
                                    section = section
                                        .child(
                                            input_chrome(input, cx)
                                                .p(px(6.0))
                                                .border_1()
                                                .border_color(p::card_border())
                                                .child(input.clone()),
                                        )
                                        .child(self.cloud_button(
                                            format!("cloud-agent-code-{agent}"),
                                            T::CloudAgentSubmitCode,
                                            input.read(cx).content().trim().is_empty(),
                                            cx,
                                            move |shell, cx| {
                                                shell.cloud_agent_action(
                                                    task,
                                                    agent.into(),
                                                    "code",
                                                    cx,
                                                )
                                            },
                                        ));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            menu = menu.child(section);
        }
        if let Some(error) = &machine.error {
            menu = menu.child(div().text_color(p::deleted()).child(
                crate::cloud_sessions::message_key(error).map_or_else(
                    || self.text(T::CloudErrorConnection).to_string(),
                    |key| self.text(key).into(),
                ),
            ));
        }
        menu = menu.child(self.cloud_button(
            "cloud-screen",
            if machine.opening_screen {
                T::CloudOpeningScreen
            } else {
                T::CloudOpenScreen
            },
            machine.opening_screen,
            cx,
            move |shell, cx| {
                if let Some(machine) = shell.cloud.machines.get_mut(&task) {
                    machine.opening_screen = true;
                    machine.error = None;
                }
                shell.cloud_request(0, CloudOperation::Screen(task));
                cx.notify();
            },
        ));
        control = control.child(gpui::deferred(menu).with_priority(50));
        control.into_any_element()
    }
}

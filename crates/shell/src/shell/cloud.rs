use super::settings::{settings_card, settings_row};
use super::*;
use crate::cloud_sessions::{AccessAction, ExecutionLocation, NoticeView};
use crate::services::{CloudAnswer, CloudOperation, CloudRequest};
use backend_protocol::CloudResultChoice;

mod vm;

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
            let _ = shell.update(cx, |shell, cx| {
                let current = match &operation {
                    CloudOperation::Access(_) => shell.cloud.access.revision == revision,
                    CloudOperation::Vm => {
                        shell.cloud.vm.generation == revision && shell.cloud.vm.polling()
                    }
                    _ => false,
                };
                if current && matches!(operation, CloudOperation::Vm) {
                    shell.refresh_cloud_vm(cx);
                } else if current {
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
        self.cloud
            .session_locations
            .retain(|task, _| tasks.contains(task));
        self.cloud.notices.retain(|task, _| tasks.contains(task));
        let mut refresh_vm = false;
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
                self.cloud.session_locations.entry(task)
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
                refresh_vm |= self.session_location(task) == Some(ExecutionLocation::Cloud);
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
                        if !signed_in || before.3.email != self.cloud.access.status.email {
                            self.cloud.vm.clear();
                            self.cloud.codes.clear();
                            self.cloud.menu = None;
                        }
                        if signed_in
                            && (!before.3.signed_in
                                || before.3.email != self.cloud.access.status.email)
                        {
                            refresh_vm |= self.cloud.session_locations.values().any(|m| m.cloud())
                                || self.settings_state.settings_modal_open
                                    && self.settings_state.settings_section
                                        == crate::settings_view::SettingsSection::CloudLocations;
                        }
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
                        let open = match self.cloud.session_locations.get_mut(&task) {
                            Some(session) => {
                                session.set_location(location);
                                true
                            }
                            None => false,
                        };
                        if open && location == ExecutionLocation::Cloud {
                            refresh_vm = true;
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
                    let Some(session) = self.cloud.session_locations.get_mut(&task) else {
                        continue;
                    };
                    if !session.apply_move(revision, location, result) {
                        continue;
                    }
                    if moved {
                        if self.cloud.location_menu == Some(task) {
                            self.cloud.location_menu = None;
                        }
                        self.record_session_location(task, location);
                        refresh_vm = true;
                        if location != ExecutionLocation::Cloud && self.cloud.menu == Some(task) {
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
                        refresh_vm = true;
                        cx.notify();
                    }
                }
                CloudOperation::Vm
                | CloudOperation::Wake
                | CloudOperation::Sleep(_)
                | CloudOperation::Resize(..)
                | CloudOperation::Reset(_)
                | CloudOperation::Agent { .. } => {
                    let vm = &mut self.cloud.vm;
                    if vm.generation != revision {
                        continue;
                    }
                    vm.pending = false;
                    refresh_vm |= std::mem::take(&mut vm.refresh_after);
                    match answer.result {
                        Ok(CloudAnswer::Vm(view)) if view.signed_in => {
                            let urls = vm.apply(*view);
                            if vm.polling() {
                                self.cloud_poll_later(revision, CloudOperation::Vm, 2500, cx);
                            }
                            for url in urls {
                                self.open_external_url(&url, cx);
                            }
                        }
                        Ok(CloudAnswer::Vm(_)) => {
                            vm.clear();
                            self.cloud.codes.clear();
                            self.cloud_access_action(AccessAction::Refresh, cx);
                        }
                        Err(error) => {
                            vm.open_pages.clear();
                            vm.confirm = None;
                            vm.error = Some(crate::cloud_sessions::localized_key(
                                &error,
                                T::CloudVmRetry,
                            ));
                            refresh_vm |= !matches!(answer.request.operation, CloudOperation::Vm);
                        }
                        _ => continue,
                    }
                    cx.notify();
                }
                CloudOperation::Screen(task) => {
                    let Some(session) = self.cloud.session_locations.get_mut(&task) else {
                        continue;
                    };
                    session.opening_screen = false;
                    match answer.result {
                        Ok(CloudAnswer::Screen(url)) => self.open_external_url(&url, cx),
                        Err(_) => self.cloud.vm.error = Some(T::CloudErrorConnection),
                        _ => {}
                    }
                    cx.notify();
                }
            }
        }
        if refresh_vm {
            self.refresh_cloud_vm(cx);
        }
        self.sync_remote_hosts(cx);
    }

    pub(super) fn refresh_cloud_vm(&mut self, cx: &mut Context<Self>) {
        if !self.cloud.access.enabled() {
            return;
        }
        for agent in ["claude", "codex"] {
            let key = agent.to_string();
            let placeholder = self.text(T::CloudAgentPasteCode);
            if let std::collections::hash_map::Entry::Vacant(entry) = self.cloud.codes.entry(key) {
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
                                shell.cloud_agent_action(agent, "code", cx)
                            });
                        });
                    });
                });
                entry.insert(input);
            }
        }

        self.vm_request(CloudOperation::Vm, cx);
    }

    fn vm_request(&mut self, op: CloudOperation, cx: &mut Context<Self>) {
        let vm = &mut self.cloud.vm;
        if vm.pending {
            vm.refresh_after |= matches!(op, CloudOperation::Vm);
            return;
        }
        if !matches!(op, CloudOperation::Vm) {
            vm.error = None;
            vm.confirm = None;
        }
        vm.pending = true;
        vm.generation += 1;
        let generation = vm.generation;
        self.cloud_request(generation, op);
        cx.notify();
    }

    fn cloud_agent_action(&mut self, agent: &'static str, action: &str, cx: &mut Context<Self>) {
        if self.cloud.vm.pending {
            return;
        }
        let input = self.cloud.codes.get(agent);
        let code = if action == "code" {
            let Some(code) = input
                .map(|i| i.read(cx).content().trim().to_owned())
                .filter(|c| !c.is_empty())
            else {
                return;
            };
            Some(code)
        } else {
            None
        };
        if let Some(input) = input {
            input.update(cx, |input, cx| input.set_content("", cx));
        }
        self.cloud.vm.copied = None;
        if action == "start" {
            self.cloud.vm.open_pages.insert(agent.into());
        } else {
            self.cloud.vm.open_pages.remove(agent);
        }
        self.vm_request(
            CloudOperation::Agent {
                agent: agent.into(),
                action: action.into(),
                code,
            },
            cx,
        );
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
            .flex_none()
            .whitespace_nowrap()
            .h(px(crate::settings_view::SETTINGS_BUTTON_HEIGHT))
            .px(px(10.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(p::card_border())
            .text_size(px(crate::settings_view::SETTINGS_CONTROL_TEXT_SIZE))
            .font_weight(gpui::FontWeight::MEDIUM)
            .when_some(
                match key {
                    T::CloudVmWake => Some("play"),
                    T::CloudAgentCopyCode => Some("copy"),
                    T::CloudAgentOpenPage => Some("external-link"),
                    T::CloudOpenScreen => Some("monitor"),
                    _ => None,
                },
                |button, name| button.gap(px(5.)).child(icon(name, 14., p::muted())),
            )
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

    /// The runtime attaches the guest job id only after the working files have
    /// been sent and the agent has started. No estimated transfer counts.
    fn cloud_startup(&self, task: TaskId, cx: &App) -> Option<AnyElement> {
        use server_contract::CloudVmState;
        if self.session_location(task) != Some(ExecutionLocation::Cloud) {
            return None;
        }
        let run =
            backend_protocol::latest_run(self.sessions.read(cx).task_runs().get(&task)?.runs())?;
        if !matches!(
            run.status,
            backend_protocol::RunStatus::Running | backend_protocol::RunStatus::Pending
        ) || run.executor_job_id.is_some()
        {
            return None;
        }
        let state = self.cloud.vm.view.as_ref()?.state;
        let ready = state == CloudVmState::Ready;
        if !ready
            && !matches!(
                state,
                CloudVmState::Starting | CloudVmState::Sleeping | CloudVmState::None
            )
        {
            return None;
        }
        let elapsed = self.now_millis().saturating_sub(
            run.started_at
                .unwrap_or(run.created_at)
                .timestamp_millis()
                .max(0) as u64,
        ) / 1000;
        let step = |key, complete, active| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_color(p::muted())
                .child(if complete {
                    icon("check", 14., p::emerald()).into_any_element()
                } else if active {
                    crate::icons::spinner(14., p::muted())
                } else {
                    icon("circle", 14., p::quiet_text()).into_any_element()
                })
                .child(self.text(key))
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(5.))
                .p(px(12.))
                .text_size(px(13.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon("cloud", 16., p::muted()))
                        .child(div().flex_1().child(self.text(T::CloudVmSync)))
                        .child(
                            div().text_color(p::muted()).child(
                                self.text(T::CloudVmSeconds)
                                    .replace("{count}", &elapsed.to_string()),
                            ),
                        ),
                )
                .child(step(T::CloudVmBoot, ready, !ready))
                .child(step(T::CloudVmTransfer, false, ready))
                .child(step(T::CloudVmLaunch, false, false))
                .into_any_element(),
        )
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
            NoticeView::Hidden => self
                .cloud_startup(task, cx)
                .unwrap_or_else(|| div().into_any_element()),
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
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .when_some(paths.first().cloned(), |row, path| {
                            row.child(self.cloud_button(
                                "cloud-result-open",
                                T::CloudVmOpenConflicts,
                                false,
                                cx,
                                move |shell, cx| {
                                    shell.open_conversation_file_path(path.clone(), None, cx)
                                },
                            ))
                        })
                        .child(self.cloud_button(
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
                        )),
                )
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
                            .when(busy != Some(choice), |row| {
                                row.child(icon(
                                    match choice {
                                        CloudResultChoice::Merge => "git-merge",
                                        CloudResultChoice::Replace => "arrow-down-up",
                                        CloudResultChoice::Keep => "laptop",
                                    },
                                    16.,
                                    p::muted(),
                                ))
                            })
                            .when(busy == Some(choice), |row| {
                                row.child(crate::icons::spinner(14.0, p::muted()))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(self.text(label))
                                    .child(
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
                                    .flex_1()
                                    .min_w_0()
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
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p::muted())
                            .child(self.text(T::CloudVmPreserve)),
                    )
                    .when_some(error, |card, error| {
                        card.child(div().text_color(p::deleted()).child(self.text(error)))
                    })
                    .into_any_element()
            }
        }
    }
}

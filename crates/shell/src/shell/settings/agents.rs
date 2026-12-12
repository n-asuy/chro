//! Per-agent launch settings and list rows.
use super::*;
use crate::agent_launch_settings::{
    LaunchDraft, LaunchError, LaunchRequest, LaunchResult, LaunchSettings,
};
use crate::settings_view::{
    SETTINGS_BUTTON_HEIGHT, SETTINGS_CONTROL_TEXT_SIZE, SETTINGS_DESCRIPTION_LINE_HEIGHT,
    SETTINGS_DESCRIPTION_SIZE, SETTINGS_META_LINE_HEIGHT, SETTINGS_META_SIZE,
    SETTINGS_ROW_TITLE_LINE_HEIGHT, SETTINGS_ROW_TITLE_SIZE,
};

#[derive(Default)]
pub(in crate::shell) struct AgentLaunchPanel {
    saved: Option<LaunchSettings>,
    loading: bool,
    load_error: bool,
    generation: u64,
    pending_load: Option<u64>,
    pending: HashMap<BaseCodingAgent, (u64, serde_json::Value)>,
    drafts: HashMap<BaseCodingAgent, LaunchDraft>,
    queued: HashMap<BaseCodingAgent, Vec<serde_json::Value>>,
    question_errors: HashMap<BaseCodingAgent, LaunchError>,
    open: HashMap<BaseCodingAgent, bool>,
    inputs: HashMap<BaseCodingAgent, Entity<TextInput>>,
    input_locale: Option<Locale>,
    subscriptions: HashMap<BaseCodingAgent, gpui::Subscription>,
}

impl ChroShell {
    pub(in crate::shell) fn ensure_launch_settings_loaded(&mut self, force: bool) {
        let panel = &mut self.settings_state.agent_launch;
        if panel.loading
            || (!force && (panel.saved.is_some() || panel.load_error))
            || !panel.pending.is_empty()
        {
            return;
        }
        panel.generation += 1;
        panel.loading = true;
        panel.pending_load = Some(panel.generation);
        self.api.request_launch_settings(LaunchRequest {
            generation: panel.generation,
            body: None,
        });
    }

    pub(in crate::shell) fn ensure_launch_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings_state.agent_launch.saved.is_none() {
            return;
        }
        let locale = self.locale();
        let panel = &mut self.settings_state.agent_launch;
        if panel.input_locale != Some(locale) {
            panel.inputs.clear();
            panel.subscriptions.clear();
            panel.input_locale = Some(locale);
        }
        for agent in BaseCodingAgent::ALL {
            if self.settings_state.agent_launch.inputs.contains_key(&agent) {
                continue;
            }
            let saved = self
                .settings_state
                .agent_launch
                .saved
                .as_ref()
                .unwrap()
                .args(agent)
                .to_string();
            let content = self
                .settings_state
                .agent_launch
                .drafts
                .get(&agent)
                .map(|draft| draft.value.clone())
                .unwrap_or_else(|| saved.clone());
            let input = crate::input_chrome::build_text_input(
                cx,
                self.text(T::AgentsLaunchArgsPlaceholder),
            );
            let change_target = cx.entity().downgrade();
            let submit_target = cx.entity().downgrade();
            input.update(cx, |input, cx| {
                input.set_content(content, cx);
                input.set_on_change(move |value, _, cx| {
                    let _ = change_target.update(cx, |shell, _| {
                        if let Some(draft) =
                            shell.settings_state.agent_launch.drafts.get_mut(&agent)
                        {
                            draft.value = value.into();
                        }
                    });
                });
                input.set_on_submit(move |_, window, cx| {
                    let submit_target = submit_target.clone();
                    let window = window.window_handle();
                    cx.defer(move |cx| {
                        let _ = submit_target.update(cx, |shell, cx| {
                            shell.save_launch_args(agent, false, cx);
                            let _ = window.update(cx, |_, window, cx| {
                                shell.settings_state.settings_focus.focus(window, cx)
                            });
                        });
                    });
                });
            });
            let focus = input.read(cx).focus_handle();
            let subscription = cx.on_focus_out(&focus, window, move |shell, _, _, cx| {
                shell.save_launch_args(agent, false, cx);
            });
            let panel = &mut self.settings_state.agent_launch;
            let starts_open = panel
                .saved
                .as_ref()
                .is_some_and(|settings| settings.starts_open(agent));
            panel.open.entry(agent).or_insert(starts_open);
            panel
                .drafts
                .entry(agent)
                .or_insert_with(|| LaunchDraft::new(&saved));
            panel.inputs.insert(agent, input);
            panel.subscriptions.insert(agent, subscription);
        }
    }

    pub(in crate::shell) fn save_launch_args(
        &mut self,
        agent: BaseCodingAgent,
        reset: bool,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_state.agent_launch;
        let Some(saved) = &panel.saved else {
            return;
        };
        let Some(draft) = panel.drafts.get_mut(&agent) else {
            return;
        };
        let next = if reset {
            Some(String::new())
        } else {
            draft.change(saved.args(agent))
        };
        let Some(next) = next else {
            draft.revert(saved.args(agent));
            if let Some(input) = panel.inputs.get(&agent) {
                input.update(cx, |input, cx| input.set_content(draft.value.clone(), cx));
            }
            cx.notify();
            return;
        };
        self.update_launch_settings(
            agent,
            serde_json::json!({"executor":agent, "args":next}),
            cx,
        );
    }

    fn update_launch_settings(
        &mut self,
        agent: BaseCodingAgent,
        body: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_state.agent_launch;
        if let Some((_, in_flight)) = panel.pending.get(&agent) {
            if in_flight == &body && !panel.queued.contains_key(&agent) {
                return;
            }
            let queued = panel.queued.entry(agent).or_default();
            crate::agent_launch_settings::queue_change(queued, body);
            return;
        }
        panel.generation += 1;
        panel.pending_load = None;
        panel.loading = false;
        panel
            .pending
            .insert(agent, (panel.generation, body.clone()));
        self.api.request_launch_settings(LaunchRequest {
            generation: panel.generation,
            body: Some(body),
        });
        cx.notify();
    }

    pub(in crate::shell) fn apply_launch_result(
        &mut self,
        result: LaunchResult,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_state.agent_launch;
        let agent = result.body.as_ref().and_then(|body| {
            serde_json::from_value::<BaseCodingAgent>(body["executor"].clone()).ok()
        });
        let Some(agent) = agent else {
            if panel.pending_load != Some(result.generation) {
                return;
            }
            panel.loading = false;
            panel.pending_load = None;
            match result.result {
                Ok(saved) => {
                    for (agent, input) in &panel.inputs {
                        let old = panel
                            .saved
                            .as_ref()
                            .map(|value| value.args(*agent))
                            .unwrap_or("");
                        if let Some(draft) = panel.drafts.get_mut(agent) {
                            if draft.value.trim() == old && draft.error.is_none() {
                                draft.revert(saved.args(*agent));
                                input.update(cx, |input, cx| {
                                    input.set_content(draft.value.clone(), cx)
                                });
                            }
                        }
                    }
                    panel.saved = Some(saved);
                    panel.load_error = false;
                }
                Err(_) => {
                    panel.saved.get_or_insert_with(LaunchSettings::default);
                    panel.load_error = true;
                }
            }
            cx.notify();
            return;
        };
        if panel
            .pending
            .get(&agent)
            .is_none_or(|(generation, _)| *generation != result.generation)
        {
            return;
        }
        let (_, request) = panel.pending.remove(&agent).unwrap();
        match result.result {
            Ok(saved) => {
                let current = panel.saved.get_or_insert_with(LaunchSettings::default);
                current.apply_agent(agent, saved);
                if let Some(draft) = panel.drafts.get_mut(&agent) {
                    if let Some(sent) = request["args"].as_str() {
                        draft.error = None;
                        if draft.value.trim() == sent
                            || sent.is_empty() && draft.value.trim() == current.args(agent)
                        {
                            draft.revert(current.args(agent));
                            if let Some(input) = panel.inputs.get(&agent) {
                                input.update(cx, |input, cx| {
                                    input.set_content(draft.value.clone(), cx)
                                });
                            }
                        }
                    }
                }
                if request.get("question_tool").is_some() {
                    panel.question_errors.remove(&agent);
                }
            }
            Err(error) => {
                let error = LaunchError::from_body(&error);
                if request.get("args").is_some() {
                    if let Some(draft) = panel.drafts.get_mut(&agent) {
                        draft.error = Some(error);
                    }
                } else {
                    panel.question_errors.insert(agent, error);
                }
            }
        }
        let mut queued = panel.queued.remove(&agent).unwrap_or_default();
        while !queued.is_empty() {
            let next = queued.remove(0);
            let unchanged = panel.saved.as_ref().is_some_and(|saved| {
                next.get("args")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|args| args == saved.args(agent))
                    && next
                        .get("question_tool")
                        .and_then(serde_json::Value::as_bool)
                        .is_none_or(|enabled| Some(enabled) == saved.question_tool(agent))
            });
            if unchanged {
                continue;
            }
            if !queued.is_empty() {
                panel.queued.insert(agent, queued);
            }
            self.update_launch_settings(agent, next, cx);
            break;
        }
        cx.notify();
    }

    fn revert_launch_args(
        &mut self,
        agent: BaseCodingAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.settings_state.agent_launch;
        if let (Some(saved), Some(draft), Some(input)) = (
            &panel.saved,
            panel.drafts.get_mut(&agent),
            panel.inputs.get(&agent),
        ) {
            draft.revert(saved.args(agent));
            input.update(cx, |input, cx| input.set_content(draft.value.clone(), cx));
        }
        self.settings_state.settings_menu_escape_guard = Some(ShellHost::now(cx));
        self.settings_state.settings_focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn launch_agent_row(
        &self,
        status: &backend_protocol::CliStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(agent) = BaseCodingAgent::from_cli_name(&status.name) else {
            return div().into_any_element();
        };
        let panel = &self.settings_state.agent_launch;
        let saved_args = panel
            .saved
            .as_ref()
            .map(|settings| settings.args(agent))
            .unwrap_or("");
        let open = status.found
            && panel.open.get(&agent).copied().unwrap_or_else(|| {
                panel
                    .saved
                    .as_ref()
                    .is_some_and(|settings| settings.starts_open(agent))
            });
        let is_default = self
            .agents
            .read(cx)
            .global_executor_profile()
            .is_some_and(|profile| profile.executor == agent);
        let busy = panel.pending.contains_key(&agent);
        let invalid = panel
            .drafts
            .get(&agent)
            .is_some_and(|draft| draft.error.is_some());
        let mut row = div()
            .py(px(10.0))
            .border_b_1()
            .border_color(p::card_border_alpha(0.3))
            .flex()
            .flex_col()
            .gap(px(10.0));
        let title =
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .size(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(p::card_border_alpha(0.5))
                        .children(agent_logo(Some(&agent.to_string()), 15.0, p::text())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(px(SETTINGS_ROW_TITLE_SIZE))
                                .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::text())
                                .child(self.executor_option_label(agent)),
                        )
                        .child(
                            div()
                                .text_size(px(SETTINGS_META_SIZE))
                                .line_height(px(SETTINGS_META_LINE_HEIGHT))
                                .text_color(p::muted())
                                .font_family(p::MONO_FONT)
                                .overflow_hidden()
                                .line_clamp(1)
                                .text_ellipsis()
                                .child(if status.found {
                                    format!("{} {}", status.name, saved_args).trim().to_string()
                                } else {
                                    status.install_hint.clone()
                                }),
                        ),
                )
                .when(is_default, |row| {
                    row.child(div().h(px(28.0)).flex().items_center().child(
                        Badge::new(self.text(T::AgentsIsDefault)).color(BadgeColor::Neutral),
                    ))
                })
                .child(launch_button(
                    format!("agent-guide-{agent}"),
                    self.text(if status.found {
                        T::AgentsDocs
                    } else {
                        T::AgentsInstallGuide
                    }),
                    false,
                    cx.surface_listener(move |_, _, _, cx| {
                        cx.open_url(crate::onboarding::install_guide_url(agent))
                    }),
                ))
                .when(status.found, |row| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("agent-launch-open-{agent}")))
                            .focusable()
                            .tab_stop(true)
                            .focus_visible(p::focus_ring_style)
                            .size(px(28.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .tooltip_text(
                                cx,
                                self.text(if open {
                                    T::AgentsHideLaunchSettings
                                } else {
                                    T::AgentsShowLaunchSettings
                                }),
                                ui_core::MOTION.tooltip_delay,
                            )
                            .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                shell.settings_state.agent_launch.open.insert(agent, !open);
                                cx.notify();
                            }))
                            .child(icon(
                                if open { "chevron-up" } else { "chevron-down" },
                                13.0,
                                p::muted(),
                            )),
                    )
                });
        row = row.child(title);
        if open {
            let mut fields = div()
                .pl(px(40.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT));
            fields =
                fields
                    .child(
                        div()
                            .text_color(p::muted())
                            .child(self.text(T::AgentsExecutableLabel)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .rounded(px(6.0))
                            .bg(p::card_border_alpha(0.2))
                            .px(px(10.0))
                            .py(px(6.0))
                            .font_family(p::MONO_FONT)
                            .text_size(px(SETTINGS_META_SIZE))
                            .line_height(px(SETTINGS_META_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .line_clamp(1)
                                    .text_ellipsis()
                                    .child(status.path.clone().unwrap_or_default()),
                            )
                            .child(status.version.clone().unwrap_or_else(|| {
                                self.text(T::AgentsCliVersionUnavailable).into()
                            })),
                    );
            if let Some(enabled) = panel
                .saved
                .as_ref()
                .and_then(|saved| saved.question_tool(agent))
            {
                fields = fields.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.0))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p::text())
                                        .child(self.text(T::AgentsQuestionToolLabel)),
                                )
                                .child(
                                    div()
                                        .text_color(p::muted())
                                        .child(self.text(T::AgentsQuestionToolDescription)),
                                ),
                        )
                        .child(crate::settings_view::switch(
                            SharedString::from(format!("agent-question-{agent}")),
                            enabled,
                            busy,
                            cx.surface_listener(move |shell, _, _, cx| {
                                shell.update_launch_settings(
                                    agent,
                                    serde_json::json!({"executor":agent,"question_tool":!enabled}),
                                    cx,
                                )
                            }),
                        )),
                );
            }
            if let Some(error) = panel.question_errors.get(&agent) {
                fields = fields.child(
                    div()
                        .text_color(p::error_text())
                        .child(error.message(self.locale())),
                );
            }
            if let Some(input) = panel.inputs.get(&agent) {
                fields = fields
                    .child(
                        div()
                            .text_color(p::muted())
                            .child(self.text(T::AgentsLaunchArgsLabel)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                crate::input_chrome::text_field(input.clone(), cx)
                                    .when(invalid, |field| field.border_color(p::error_text()))
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(p::MONO_FONT)
                                    .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
                                    .on_key_down(cx.surface_listener(
                                        move |shell, event: &gpui::KeyDownEvent, window, cx| {
                                            if event.keystroke.key == "escape" {
                                                window.prevent_default();
                                                cx.stop_propagation();
                                                shell.revert_launch_args(agent, window, cx);
                                            }
                                        },
                                    )),
                            )
                            .when(!saved_args.is_empty(), |row| {
                                row.child(launch_button(
                                    format!("agent-launch-reset-{agent}"),
                                    self.text(T::AgentsLaunchArgsReset),
                                    busy,
                                    cx.surface_listener(move |shell, _, _, cx| {
                                        if let Some(draft) =
                                            shell.settings_state.agent_launch.drafts.get_mut(&agent)
                                        {
                                            draft.value.clear();
                                        }
                                        if let Some(input) =
                                            shell.settings_state.agent_launch.inputs.get(&agent)
                                        {
                                            input.update(cx, |input, cx| input.set_content("", cx));
                                        }
                                        shell.save_launch_args(agent, true, cx);
                                    }),
                                ))
                            }),
                    );
            }
            if let Some(error) = panel
                .drafts
                .get(&agent)
                .and_then(|draft| draft.error.as_ref())
            {
                fields = fields.child(
                    div()
                        .text_color(p::error_text())
                        .child(error.message(self.locale())),
                );
            }
            fields = fields.child(
                div()
                    .text_color(p::muted())
                    .child(self.text(T::AgentsLaunchArgsHelp)),
            );
            row = row.child(fields);
        }
        row.into_any_element()
    }
}

fn launch_button(
    id: String,
    label: &'static str,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .focusable()
        .tab_stop(!disabled)
        .focus_visible(p::focus_ring_style)
        .h(px(SETTINGS_BUTTON_HEIGHT))
        .px(px(9.0))
        .flex()
        .items_center()
        .rounded(px(6.0))
        .text_size(px(SETTINGS_CONTROL_TEXT_SIZE))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p::muted())
        .when(disabled, |button| button.opacity(0.6))
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()).text_color(p::text()))
                .on_click(on_click)
        })
        .child(label)
        .into_any_element()
}

impl AgentLaunchPanel {
    pub(super) fn load_failed(&self) -> bool {
        self.load_error
    }
}
pub(super) fn refresh_button(
    shell: &ChroShell,
    loading: bool,
    cx: &mut Context<ChroShell>,
) -> AnyElement {
    launch_button(
        "settings-refresh-agent-cli-status".into(),
        shell.text(T::AgentsCliStatusRefresh),
        loading,
        cx.surface_listener(|shell, _, _, cx| {
            shell.api.request_cli_status();
            shell.api.request_agent_models_refresh();
            shell.ensure_launch_settings_loaded(true);
            cx.notify();
        }),
    )
}

impl ChroShell {
    pub(in crate::shell) fn append_launch_agents_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Live, Role};
        let x = bounds.x + 12.0;
        let width = (bounds.width - 24.0).max(1.0);
        let mut y = bounds.y + 12.0;
        tree.add_button(
            parent,
            format!("{key}.agents.reload"),
            self.text(T::AgentsCliStatusRefresh),
            LogicalRect::new(x + width - 110.0, y, 110.0, 28.0),
            "settings.agent.refresh",
            NodeState {
                disabled: self.agents.read(cx).cli_status().is_loading(),
                ..Default::default()
            },
        );
        y += 36.0;
        y += self.append_default_profile_accessibility(
            tree,
            parent,
            key,
            LogicalRect::new(x, y, width, (bounds.y + bounds.height - y).max(0.0)),
            cx,
        );
        let panel = &self.settings_state.agent_launch;
        if self.agents.read(cx).cli_status().status().is_none()
            && self.agents.read(cx).cli_status().is_loading()
        {
            tree.add(
                parent,
                format!("{key}.agents.loading"),
                Role::Status,
                self.text(T::AgentsCliStatusLoading),
                None,
                LogicalRect::new(x, y, width, 28.0),
                NodeState {
                    busy: true,
                    ..Default::default()
                },
                &[],
                None,
            );
            y += 32.0;
        }
        let profile_error = match self.agents.read(cx).profile_update() {
            ExecutorProfileUpdateState::Failed(error) => Some(error.clone()),
            _ => match self.agents.read(cx).catalog() {
                ExecutorCatalogState::Failed(error) => Some(error.clone()),
                _ => None,
            },
        };
        let errors = [
            matches!(
                self.agents.read(cx).cli_status(),
                CliStatusState::Failed { .. }
            )
            .then(|| self.text(T::AgentsCliStatusLoadError).to_string()),
            profile_error,
        ];
        for (index, error) in errors.into_iter().flatten().enumerate() {
            tree.add(
                parent,
                format!("{key}.agents.error.{index}"),
                Role::Alert,
                error,
                None,
                LogicalRect::new(x, y, width, 28.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..Default::default()
                },
                &[],
                None,
            );
            y += 32.0;
        }
        if panel.load_error {
            tree.add(
                parent,
                format!("{key}.agents.launch.error"),
                Role::Alert,
                self.text(T::AgentsLaunchArgsLoadError),
                None,
                LogicalRect::new(x, y, width, 28.0),
                NodeState {
                    live: Some(Live::Assertive),
                    ..Default::default()
                },
                &[],
                None,
            );
            y += 32.0;
        }
        for found in [true, false] {
            if !found
                && !self
                    .agents
                    .read(cx)
                    .cli_status()
                    .status()
                    .is_some_and(|status| {
                        status.agents.iter().any(|agent| {
                            !agent.found && BaseCodingAgent::from_cli_name(&agent.name).is_some()
                        })
                    })
            {
                continue;
            }
            let list = tree.add_container(
                parent,
                format!("{key}.agents.{found}"),
                Role::List,
                self.text(if found {
                    T::AgentsInstalledTitle
                } else {
                    T::AgentsMissingTitle
                }),
                LogicalRect::new(x, y, width, 36.0),
            );
            y += 28.0;
            for agent in BaseCodingAgent::ALL {
                let Some(status) =
                    self.agents
                        .read(cx)
                        .cli_status()
                        .status()
                        .and_then(|status| {
                            status.agents.iter().find(|status| {
                                status.name == agent.cli_name() && status.found == found
                            })
                        })
                else {
                    continue;
                };
                let id = format!("{key}.agents.{}", agent.cli_name());
                let open = found
                    && panel.open.get(&agent).copied().unwrap_or_else(|| {
                        panel
                            .saved
                            .as_ref()
                            .is_some_and(|saved| saved.starts_open(agent))
                    });
                let item = tree.add(
                    list,
                    format!("{id}.item"),
                    Role::ListItem,
                    self.executor_option_label(agent),
                    Some(if found {
                        format!(
                            "{} {}",
                            status.name,
                            panel
                                .saved
                                .as_ref()
                                .map(|saved| saved.args(agent))
                                .unwrap_or("")
                        )
                    } else {
                        status.install_hint.clone()
                    }),
                    LogicalRect::new(x, y, width, 56.0),
                    Default::default(),
                    &[],
                    None,
                );
                if self
                    .agents
                    .read(cx)
                    .global_executor_profile()
                    .is_some_and(|profile| profile.executor == agent)
                {
                    tree.add(
                        item,
                        format!("{id}.default"),
                        Role::Label,
                        self.text(T::AgentsIsDefault),
                        None,
                        LogicalRect::new(x + width - 230.0, y, 120.0, 28.0),
                        Default::default(),
                        &[],
                        None,
                    );
                }
                if found {
                    tree.add_button(
                        item,
                        format!("{id}.disclosure"),
                        self.text(if open {
                            T::AgentsHideLaunchSettings
                        } else {
                            T::AgentsShowLaunchSettings
                        }),
                        LogicalRect::new(x + width - 28.0, y, 28.0, 28.0),
                        format!("settings.launch:{}:open", agent.cli_name()),
                        NodeState {
                            expanded: Some(open),
                            ..Default::default()
                        },
                    );
                }
                tree.add_button(
                    item,
                    format!("{id}.docs"),
                    self.text(if found {
                        T::AgentsDocs
                    } else {
                        T::AgentsInstallGuide
                    }),
                    LogicalRect::new(x + width - 105.0, y, 72.0, 28.0),
                    format!("settings.launch:{}:docs", agent.cli_name()),
                    Default::default(),
                );
                y += 60.0;
                if !open {
                    continue;
                }
                tree.add(
                    item,
                    format!("{id}.executable"),
                    Role::Label,
                    self.text(T::AgentsExecutableLabel),
                    status.path.clone(),
                    LogicalRect::new(x + 40.0, y, width - 40.0, 28.0),
                    Default::default(),
                    &[],
                    None,
                );
                y += 36.0;
                let busy = panel.pending.contains_key(&agent);
                if let Some(enabled) = panel
                    .saved
                    .as_ref()
                    .and_then(|saved| saved.question_tool(agent))
                {
                    tree.add(
                        item,
                        format!("{id}.questions"),
                        Role::Switch,
                        self.text(T::AgentsQuestionToolLabel),
                        None,
                        LogicalRect::new(x + 40.0, y, width - 40.0, 40.0),
                        NodeState {
                            toggled: Some(enabled),
                            disabled: busy,
                            ..Default::default()
                        },
                        &[Action::Click, Action::Focus],
                        Some(format!("settings.launch:{}:questions", agent.cli_name())),
                    );
                    y += 48.0;
                }
                if let Some(input) = panel.inputs.get(&agent) {
                    tree.add_text_input(
                        item,
                        format!("{id}.args"),
                        self.text(T::AgentsLaunchArgsLabel),
                        input.read(cx).content(),
                        false,
                        LogicalRect::new(x + 40.0, y, width - 110.0, 32.0),
                        format!("settings.launch:{}:args", agent.cli_name()),
                        false,
                    );
                }
                if panel
                    .saved
                    .as_ref()
                    .is_some_and(|saved| !saved.args(agent).is_empty())
                {
                    tree.add_button(
                        item,
                        format!("{id}.reset"),
                        self.text(T::AgentsLaunchArgsReset),
                        LogicalRect::new(x + width - 70.0, y, 70.0, 28.0),
                        format!("settings.launch:{}:reset", agent.cli_name()),
                        NodeState {
                            disabled: busy,
                            ..Default::default()
                        },
                    );
                }
                y += 36.0;
                if let Some(error) = panel.question_errors.get(&agent) {
                    tree.add(
                        item,
                        format!("{id}.question-error"),
                        Role::Alert,
                        error.message(self.locale()),
                        None,
                        LogicalRect::new(x + 40.0, y, width - 40.0, 28.0),
                        NodeState {
                            live: Some(Live::Assertive),
                            ..Default::default()
                        },
                        &[],
                        None,
                    );
                    y += 32.0;
                }
                if let Some(error) = panel
                    .drafts
                    .get(&agent)
                    .and_then(|draft| draft.error.as_ref())
                {
                    tree.add(
                        item,
                        format!("{id}.error"),
                        Role::Alert,
                        error.message(self.locale()),
                        None,
                        LogicalRect::new(x + 40.0, y, width - 40.0, 28.0),
                        NodeState {
                            live: Some(Live::Assertive),
                            ..Default::default()
                        },
                        &[],
                        None,
                    );
                    y += 32.0;
                }
                y += 40.0;
            }
        }
    }

    pub(in crate::shell) fn handle_launch_accessibility(
        &mut self,
        control: &str,
        action: accesskit::Action,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((agent, field)) = control
            .strip_prefix("settings.launch:")
            .and_then(|suffix| suffix.split_once(':'))
        else {
            return;
        };
        let Some(agent) = BaseCodingAgent::from_cli_name(agent) else {
            return;
        };
        let click = action == accesskit::Action::Click;
        match field {
            "open" if click => {
                let panel = &mut self.settings_state.agent_launch;
                let open = panel.open.get(&agent).copied().unwrap_or_else(|| {
                    panel
                        .saved
                        .as_ref()
                        .is_some_and(|saved| saved.starts_open(agent))
                });
                panel.open.insert(agent, !open);
            }
            "docs" if click => cx.open_url(crate::onboarding::install_guide_url(agent)),
            "questions"
                if click
                    && !self
                        .settings_state
                        .agent_launch
                        .pending
                        .contains_key(&agent) =>
            {
                if let Some(enabled) = self
                    .settings_state
                    .agent_launch
                    .saved
                    .as_ref()
                    .and_then(|saved| saved.question_tool(agent))
                {
                    self.update_launch_settings(
                        agent,
                        serde_json::json!({"executor":agent,"question_tool":!enabled}),
                        cx,
                    );
                }
            }
            "reset"
                if click
                    && !self
                        .settings_state
                        .agent_launch
                        .pending
                        .contains_key(&agent) =>
            {
                if let Some(draft) = self.settings_state.agent_launch.drafts.get_mut(&agent) {
                    draft.value.clear();
                }
                self.save_launch_args(agent, true, cx);
            }
            "args" => {
                if let Some(input) = self.settings_state.agent_launch.inputs.get(&agent) {
                    if action == accesskit::Action::SetValue {
                        if let Some(value) = value {
                            if let Some(draft) =
                                self.settings_state.agent_launch.drafts.get_mut(&agent)
                            {
                                draft.value = value.clone();
                            }
                            input.update(cx, |input, cx| input.set_content(value, cx));
                        }
                    }
                    input.read(cx).focus_handle().focus(window, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

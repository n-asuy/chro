//! The default agent, model and reasoning level new sessions start with.
use super::*;
use crate::runtime_options::{self, ModelOption};
use crate::settings_view::SettingsMenu;
use backend_protocol::ReasoningEffort;

const CONTROL_PREFIX: &str = "settings.default.";

/// One pick in a default-profile menu. Its control string is the menu
/// option's accessibility control, so pointer and assistive input share one
/// path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum DefaultProfileChoice {
    Agent(BaseCodingAgent),
    /// `None` lets the agent pick its own model.
    Model(Option<String>),
    /// `None` uses the model's own reasoning level.
    Reasoning(Option<ReasoningEffort>),
}

impl DefaultProfileChoice {
    pub(in crate::shell) fn control(&self) -> String {
        match self {
            Self::Agent(agent) => format!("{CONTROL_PREFIX}agent:{}", agent.cli_name()),
            Self::Model(model) => {
                format!("{CONTROL_PREFIX}model:{}", model.as_deref().unwrap_or(""))
            }
            Self::Reasoning(effort) => format!(
                "{CONTROL_PREFIX}reasoning:{}",
                effort.as_ref().map_or("", effort_wire)
            ),
        }
    }

    pub(in crate::shell) fn from_control(control: &str) -> Option<Self> {
        let (field, value) = control.strip_prefix(CONTROL_PREFIX)?.split_once(':')?;
        match field {
            "agent" => BaseCodingAgent::from_cli_name(value).map(Self::Agent),
            "model" => Some(Self::Model((!value.is_empty()).then(|| value.to_owned()))),
            "reasoning" if value.is_empty() => Some(Self::Reasoning(None)),
            "reasoning" => serde_json::from_value(serde_json::Value::String(value.to_owned()))
                .ok()
                .map(|effort| Self::Reasoning(Some(effort))),
            _ => None,
        }
    }
}

fn effort_wire(effort: &ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
        ReasoningEffort::Xhigh => "xhigh",
        ReasoningEffort::Max => "max",
        ReasoningEffort::Ultra => "ultra",
    }
}

/// A menu option: its choice, its label and whether it is the saved value.
struct DefaultOption {
    choice: DefaultProfileChoice,
    label: SharedString,
    selected: bool,
}

/// One row of the default-profile card.
struct DefaultField {
    menu: SettingsMenu,
    title: &'static str,
    control: &'static str,
    value: SharedString,
    options: Vec<DefaultOption>,
}

impl DefaultField {
    fn disabled(&self) -> bool {
        self.options.is_empty()
    }
}

impl ChroShell {
    fn default_profile_editable(&self) -> bool {
        self.global_executor_profile().is_some()
            && !matches!(
                self.executor_profile_update,
                ExecutorProfileUpdateState::Saving
            )
    }

    pub(in crate::shell) fn select_default_profile(
        &mut self,
        choice: DefaultProfileChoice,
        cx: &mut Context<Self>,
    ) {
        self.settings_state.settings_menu_open = None;
        if !self.default_profile_editable() {
            cx.notify();
            return;
        }
        let Some(current) = self.global_executor_profile().cloned() else {
            return;
        };
        let request = match choice {
            DefaultProfileChoice::Agent(executor) => {
                self.select_default_executor(executor, cx);
                return;
            }
            DefaultProfileChoice::Model(model) if model == current.model => None,
            DefaultProfileChoice::Model(model) => Some(runtime_options::default_model_update(
                &current,
                model,
                &self.runtime_models(),
            )),
            DefaultProfileChoice::Reasoning(effort) if effort == current.reasoning_effort => None,
            DefaultProfileChoice::Reasoning(effort) => {
                Some(backend_protocol::UpdateExecutorProfileRequest {
                    reasoning_effort: Some(effort),
                    ..Default::default()
                })
            }
        };
        if let Some(request) = request {
            self.api.request_executor_profile_update(request);
        }
        cx.notify();
    }

    /// Agents the default can be set to: those the server can run, narrowed
    /// to the installed ones (plus the current default) once the CLI scan has
    /// reported.
    fn default_agent_candidates(&self, current: BaseCodingAgent) -> Vec<BaseCodingAgent> {
        let installed = self
            .cli_status
            .status()
            .map(|status| {
                status
                    .agents
                    .iter()
                    .filter(|agent| agent.found)
                    .filter_map(|agent| BaseCodingAgent::from_cli_name(&agent.name))
                    .collect::<Vec<_>>()
            })
            .filter(|found| !found.is_empty());
        self.available_executors()
            .into_iter()
            .filter(|agent| {
                *agent == current || installed.as_ref().is_none_or(|found| found.contains(agent))
            })
            .collect()
    }

    fn default_profile_fields(&self) -> Option<[DefaultField; 3]> {
        let profile = self.global_executor_profile()?;
        let models: Vec<ModelOption> = self
            .runtime_models()
            .into_iter()
            .filter(|model| model.executor == profile.executor)
            .collect();
        let follow_agent: SharedString = self.text(T::AgentsDefaultFollowAgent).into();

        let agent = DefaultField {
            menu: SettingsMenu::DefaultAgent,
            title: self.text(T::AgentsDefaultAgentLabel),
            control: "settings.default.agent-menu",
            value: self.executor_option_label(profile.executor).into(),
            options: self
                .default_agent_candidates(profile.executor)
                .into_iter()
                .map(|agent| DefaultOption {
                    choice: DefaultProfileChoice::Agent(agent),
                    label: self.executor_option_label(agent).into(),
                    selected: agent == profile.executor,
                })
                .collect(),
        };

        let model_value = match &profile.model {
            None => follow_agent.clone(),
            Some(_) => runtime_options::model_label(profile, &models).into(),
        };
        let model = DefaultField {
            menu: SettingsMenu::DefaultModel,
            title: self.text(T::AgentsDefaultModelLabel),
            control: "settings.default.model-menu",
            value: model_value,
            options: if models.is_empty() && profile.model.is_none() {
                Vec::new()
            } else {
                std::iter::once(DefaultOption {
                    choice: DefaultProfileChoice::Model(None),
                    label: follow_agent.clone(),
                    selected: profile.model.is_none(),
                })
                .chain(models.iter().map(|model| {
                    let label = match (&model.description, model.executor) {
                        (Some(provider), BaseCodingAgent::Pi) if !provider.is_empty() => {
                            format!("{} ({provider})", model.label)
                        }
                        _ => model.label.clone(),
                    };
                    DefaultOption {
                        choice: DefaultProfileChoice::Model(Some(model.value.clone())),
                        label: label.into(),
                        selected: profile.model.as_deref() == Some(model.value.as_str()),
                    }
                }))
                .collect()
            },
        };

        let efforts = runtime_options::reasoning_options(profile, &models);
        let reasoning_value: SharedString = if efforts.is_empty() {
            self.text(T::AgentsDefaultReasoningUnsupported).into()
        } else {
            match &profile.reasoning_effort {
                Some(effort) => runtime_options::reasoning_label(Some(effort)).into(),
                None => follow_agent.clone(),
            }
        };
        let reasoning = DefaultField {
            menu: SettingsMenu::DefaultReasoning,
            title: self.text(T::ReasoningLabel),
            control: "settings.default.reasoning-menu",
            value: reasoning_value,
            options: if efforts.is_empty() {
                Vec::new()
            } else {
                std::iter::once(DefaultOption {
                    choice: DefaultProfileChoice::Reasoning(None),
                    label: follow_agent,
                    selected: profile.reasoning_effort.is_none(),
                })
                .chain(efforts.into_iter().map(|effort| DefaultOption {
                    label: runtime_options::reasoning_label(Some(&effort)).into(),
                    selected: profile.reasoning_effort.as_ref() == Some(&effort),
                    choice: DefaultProfileChoice::Reasoning(Some(effort)),
                }))
                .collect()
            },
        };
        Some([agent, model, reasoning])
    }

    pub(super) fn default_profile_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let editable = self.default_profile_editable();
        let mut card = settings_card().flex().flex_col();
        if let Some(fields) = self.default_profile_fields() {
            for (index, field) in fields.into_iter().enumerate() {
                card = card.child(self.default_profile_row(field, index > 0, editable, cx));
            }
        } else {
            card = card.child(
                div()
                    .px(px(20.0))
                    .py(px(16.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(self.text(T::AgentsCliStatusLoading)),
            );
        }
        settings_section(
            self.text(T::AgentsDefaultExecutorTitle),
            Some(self.text(T::AgentsDefaultExecutorDescription)),
        )
        .child(card)
        .into_any_element()
    }

    fn default_profile_row(
        &self,
        field: DefaultField,
        border_top: bool,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.settings_state.settings_menu_open == Some(field.menu);
        let disabled = !editable || field.disabled();
        let menu = field.menu;
        let select = div()
            .id(SharedString::from(field.control))
            .focusable()
            .tab_stop(!disabled)
            .focus_visible(p::focus_ring_style)
            .w(px(220.0))
            .h(px(36.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::canvas())
            .text_size(px(13.0))
            .when(disabled, |select| select.opacity(0.6))
            .when(!disabled, |select| {
                select
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                shell.toggle_settings_menu(menu, cx);
                            }
                        }),
                    )
            })
            .child(div().min_w_0().truncate().child(field.value))
            .when(!disabled, |select| {
                select.child(icon(
                    if open { "chevron-up" } else { "chevron-down" },
                    14.0,
                    p::text(),
                ))
            });
        let options = field.options;
        let title = field.title;
        settings_row(title, None)
            .relative()
            .when(border_top, |row| {
                row.border_t_1().border_color(p::card_border_alpha(0.3))
            })
            .child(self.laid_out_for(vec![field.control.into()], select))
            .children(self.surfaces.render(
                field.control,
                (open && !disabled).then_some(()),
                POPUP_DURATION,
                |()| {
                    gpui::deferred(
                        settings_agent_select_menu(
                            field.control,
                            title,
                            options
                                .into_iter()
                                .map(|option| {
                                    let control = option.choice.control();
                                    let choice = option.choice;
                                    self.laid_out_for(
                                        vec![control.clone()],
                                        settings_agent_select_row(
                                            control,
                                            option.label,
                                            option.selected,
                                            cx.surface_listener(
                                                move |shell, _event, _window, cx| {
                                                    shell.select_default_profile(choice.clone(), cx)
                                                },
                                            ),
                                        ),
                                    )
                                })
                                .collect(),
                        )
                        .popup_motion(PopupSide::Bottom),
                    )
                    .with_priority(50)
                    .into_any_element()
                },
            ))
            .into_any_element()
    }

    /// Accessibility nodes for the default-profile card; returns the height
    /// they took.
    pub(in crate::shell) fn append_default_profile_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        x: f64,
        y: f64,
        width: f64,
    ) -> f64 {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::{Action, Role};
        let Some(fields) = self.default_profile_fields() else {
            return 0.0;
        };
        let editable = self.default_profile_editable();
        let group = tree.add_container(
            parent,
            format!("{key}.agents.default"),
            Role::Group,
            self.text(T::AgentsDefaultExecutorTitle),
            LogicalRect::new(x, y, width, 3.0 * 68.0),
        );
        let mut row_y = y;
        for field in fields {
            let open = self.settings_state.settings_menu_open == Some(field.menu);
            let disabled = !editable || field.disabled();
            tree.add(
                group,
                format!("{key}.{}", field.control),
                Role::ComboBox,
                field.title,
                Some(field.value.to_string()),
                LogicalRect::new(x, row_y, width, 68.0),
                NodeState {
                    expanded: Some(open),
                    disabled,
                    ..NodeState::default()
                },
                &[Action::Click, Action::Focus],
                Some(field.control.to_owned()),
            );
            if open && !disabled {
                let menu = tree.add_container(
                    group,
                    format!("{key}.{}.menu", field.control),
                    Role::Menu,
                    field.title,
                    LogicalRect::new(
                        x + width - 240.0,
                        row_y + 58.0,
                        220.0,
                        36.0 + field.options.len() as f64 * 32.0,
                    ),
                );
                for (index, option) in field.options.into_iter().enumerate() {
                    let control = option.choice.control();
                    tree.add(
                        menu,
                        format!("{key}.{control}"),
                        Role::MenuItem,
                        option.label.to_string(),
                        None,
                        LogicalRect::new(
                            x + width - 236.0,
                            row_y + 94.0 + index as f64 * 32.0,
                            212.0,
                            30.0,
                        ),
                        NodeState {
                            selected: option.selected,
                            ..NodeState::default()
                        },
                        &[Action::Click, Action::Focus],
                        Some(control),
                    );
                }
            }
            row_y += 68.0;
        }
        row_y - y
    }

    pub(in crate::shell) fn handle_default_profile_accessibility(
        &mut self,
        control: &str,
        cx: &mut Context<Self>,
    ) {
        let menu = match control {
            "settings.default.agent-menu" => Some(SettingsMenu::DefaultAgent),
            "settings.default.model-menu" => Some(SettingsMenu::DefaultModel),
            "settings.default.reasoning-menu" => Some(SettingsMenu::DefaultReasoning),
            _ => None,
        };
        if let Some(menu) = menu {
            self.toggle_settings_menu(menu, cx);
        } else if let Some(choice) = DefaultProfileChoice::from_control(control) {
            self.select_default_profile(choice, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_choice_survives_its_control_string() {
        let choices = [
            DefaultProfileChoice::Agent(BaseCodingAgent::Antigravity),
            DefaultProfileChoice::Model(None),
            DefaultProfileChoice::Model(Some("anthropic/claude-sonnet-4:thinking".into())),
            DefaultProfileChoice::Reasoning(None),
            DefaultProfileChoice::Reasoning(Some(ReasoningEffort::Xhigh)),
            DefaultProfileChoice::Reasoning(Some(ReasoningEffort::Ultra)),
        ];
        for choice in choices {
            assert_eq!(
                DefaultProfileChoice::from_control(&choice.control()),
                Some(choice)
            );
        }
    }

    #[test]
    fn the_effort_wire_name_matches_serde() {
        for effort in [
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::Xhigh,
            ReasoningEffort::Max,
            ReasoningEffort::Ultra,
        ] {
            assert_eq!(
                serde_json::to_value(&effort).unwrap(),
                serde_json::Value::String(effort_wire(&effort).into())
            );
        }
    }

    #[test]
    fn menu_toggles_are_not_choices() {
        assert_eq!(
            DefaultProfileChoice::from_control("settings.default.agent-menu"),
            None
        );
    }
}

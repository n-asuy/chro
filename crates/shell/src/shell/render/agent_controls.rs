use super::*;
use crate::agent_status::{self, Attention, SkillState};

pub(super) fn agent_status_separator() -> AnyElement {
    div()
        .h(px(1.0))
        .flex_none()
        .my(px(4.0))
        .bg(p::workspace_bg())
        .into_any_element()
}

fn command_code_block(padding_x: f32) -> gpui::Div {
    let mut background = p::workspace_bg();
    background.a *= 0.4;
    div()
        .rounded(px(4.0))
        .border_1()
        .border_color(p::card_border_alpha(0.6))
        .bg(background)
        .px(px(padding_x))
        .py(px(4.0))
        .font_family(p::MONO_FONT)
        .text_size(px(11.0))
}

fn state_icon(name: &'static str, color: gpui::Rgba) -> AnyElement {
    icon(name, 14.0, color).into_any_element()
}

impl ChroShell {
    fn cli_install_snippet(&self, cx: &mut Context<Self>) -> AnyElement {
        let copied = self
            .cli_install_copied_until
            .is_some_and(|until| until > ShellHost::now(cx));
        command_code_block(6.0)
            .id("copy-chro-cli-install")
            .mt(px(4.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::pressed()))
            .tooltip_text(cx, self.ui_label("Copy command", "コマンドをコピー"), 120)
            .on_click(cx.surface_listener(|shell, _, _, cx| shell.copy_cli_install(cx)))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(agent_status::INSTALL_COMMAND),
            )
            .child(icon(
                if copied { "check" } else { "copy" },
                12.0,
                if copied { p::emerald() } else { p::muted() },
            ))
            .into_any_element()
    }

    pub(in crate::shell) fn cli_registration_control(
        &self,
        native: Option<
            &crate::agent_status::NativeState<crate::cli_registration::CliInstallStatus>,
        >,
        compact: bool,
        show_primary: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(native) = native else {
            return div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .text_size(px(if compact { 11.0 } else { 12.0 }))
                .text_color(p::muted())
                .child(if compact {
                    self.ui_label(
                        "Install the chro CLI to drive tasks from your terminal:",
                        "ターミナルからタスクを操作するには、chro CLI をインストールしてください。",
                    )
                } else {
                    self.text(T::ChroCliNpmHint)
                })
                .child(if compact {
                    self.cli_install_snippet(cx)
                } else {
                    let mut text_color = p::text();
                    text_color.a *= 0.9;
                    command_code_block(8.0)
                        .w_full()
                        .text_color(text_color)
                        .child(agent_status::INSTALL_COMMAND)
                        .into_any_element()
                })
                .into_any_element();
        };
        let Some(status) = native.value.as_ref() else {
            return div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(if compact { 11.0 } else { 12.0 }))
                .text_color(p::muted())
                .child(if native.loading {
                    crate::icons::spinner(14.0, p::muted())
                } else {
                    state_icon("circle-minus", p::muted())
                })
                .child(if native.loading {
                    self.text(T::ChroCliChecking).to_owned()
                } else {
                    native
                        .error
                        .clone()
                        .unwrap_or_else(|| self.text(T::ChroCliStateUnsupported).into())
                })
                .into_any_element();
        };
        let attention = agent_status::attention(status);
        let (glyph, color) = match attention {
            Attention::Ready => ("circle-check", p::emerald()),
            Attention::NeedsPath | Attention::NeedsRepair => ("triangle-alert", p::amber()),
            Attention::Blocked => ("circle-x", p::error_text()),
            Attention::Unsupported => ("circle-minus", p::muted()),
            Attention::NeedsInstall => ("circle-x", p::muted()),
        };
        let mut actions = div().flex().items_center().gap(px(4.0));
        if let Some(label) = attention.primary().filter(|_| show_primary) {
            actions = actions.child(native_button(
                "register-chro-command",
                self.text(label),
                compact,
                native.busy,
                if attention == Attention::NeedsInstall {
                    ui_core::ButtonVariant::Primary
                } else {
                    ui_core::ButtonVariant::Outline
                },
                cx.surface_listener(|shell, _, _, cx| shell.probe_cli_registration(Some(true), cx)),
            ));
        }
        if agent_status::can_remove(status) {
            actions = actions.child(native_button(
                "remove-chro-command",
                self.text(T::ChroCliRemove),
                compact,
                native.busy,
                ui_core::ButtonVariant::Ghost,
                cx.surface_listener(|shell, _, _, cx| {
                    shell.probe_cli_registration(Some(false), cx)
                }),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(px(if compact { 11.0 } else { 12.0 }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(state_icon(glyph, color))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(self.text(attention.label())),
                    )
                    .child(div().flex_1())
                    .child(actions),
            )
            .when_some(status.command_path.clone(), |control, path| {
                control.child(
                    div()
                        .id(if compact {
                            "registered-cli-path-compact"
                        } else {
                            "registered-cli-path"
                        })
                        .truncate()
                        .font_family(p::MONO_FONT)
                        .text_color(p::muted())
                        .tooltip_text(cx, path.clone(), ui_core::MOTION.tooltip_delay)
                        .child(path),
                )
            })
            .when_some(
                native.error.clone().or_else(|| {
                    if status.state == crate::cli_registration::InstallState::Conflict {
                        Some(self.text_with(
                            T::CliConflictDetail,
                            &[("path", status.command_path.as_deref().unwrap_or_default())],
                        ))
                    } else {
                        status.detail.clone()
                    }
                }),
                |control, detail| {
                    control.child(
                        div()
                            .line_height(px(15.0))
                            .text_color(if native.error.is_some() {
                                p::error_text()
                            } else {
                                p::muted()
                            })
                            .child(detail),
                    )
                },
            )
            .into_any_element()
    }

    pub(in crate::shell) fn agent_skill_control(
        &self,
        native: Option<&crate::agent_status::NativeState<crate::agent_status::SkillReport>>,
        compact: bool,
        show_install: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text_size = px(if compact { 11.0 } else { 12.0 });
        let Some(native) = native else {
            return div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .text_size(text_size)
                .text_color(p::muted())
                .child(self.text(T::AgentSkillInstallByHand))
                .child(
                    div()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::hover())
                        .px(px(6.0))
                        .py(px(4.0))
                        .font_family(p::MONO_FONT)
                        .child("chro skill install"),
                )
                .into_any_element();
        };
        if native.value.is_none() && native.loading {
            return div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(text_size)
                .text_color(p::muted())
                .child(crate::icons::spinner(14.0, p::muted()))
                .child(self.text(T::AgentSkillChecking))
                .into_any_element();
        }
        let state = agent_status::skill_state(native.value.as_ref());
        let (glyph, color) = match state {
            SkillState::Installed => ("circle-check", p::emerald()),
            SkillState::Outdated | SkillState::Conflict => ("triangle-alert", p::amber()),
            SkillState::NotInstalled => ("circle-x", p::muted()),
            SkillState::NoAgent | SkillState::Unavailable => ("circle-minus", p::muted()),
        };
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(state_icon(glyph, color))
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::text())
                    .child(self.text(state.label())),
            );
        if let Some(label) = state.primary().filter(|_| show_install) {
            row = row.child(div().flex_1()).child(native_button(
                "install-agent-skill",
                self.text(label),
                compact,
                native.busy,
                if state == SkillState::NotInstalled {
                    ui_core::ButtonVariant::Primary
                } else {
                    ui_core::ButtonVariant::Outline
                },
                cx.surface_listener(|shell, _, _, cx| shell.probe_agent_skill(true, cx)),
            ));
        }
        let mut control = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .text_size(text_size)
            .text_color(p::muted())
            .child(row);
        if let Some(report) = &native.value {
            if state == SkillState::Installed {
                control = control.child(div().truncate().child(report.skill.clone()));
            }
            for target in report
                .targets
                .iter()
                .filter(|target| target.outcome == "conflict")
            {
                let detail = target
                    .detail
                    .as_ref()
                    .map(|detail| format!(": {detail}"))
                    .unwrap_or_default();
                let run = |len, font| gpui::TextRun {
                    len,
                    font,
                    color: p::muted().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let mut runs = vec![run(target.path.len(), p::mono_font())];
                if !detail.is_empty() {
                    runs.push(run(detail.len(), p::ui_font()));
                }
                control = control.child(
                    gpui::StyledText::new(format!("{}{detail}", target.path)).with_runs(runs),
                );
            }
        }
        control
            .when_some(native.error.clone(), |control, error| {
                control.child(div().text_color(p::error_text()).child(error))
            })
            .into_any_element()
    }

    pub(in crate::shell) fn agent_skill_row(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .px(px(8.0))
            .py(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(self.ui_label("Agent skill", "エージェントのスキル")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family(p::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .child(self.ui_label("chro skill", "chro のスキル")),
                    ),
            )
            .child(
                div()
                    .mt(px(2.0))
                    .text_size(px(11.0))
                    .text_color(p::muted())
                    .child(agent_status::SKILL_DESCRIPTION),
            )
            .child(div().mt(px(4.0)).child(self.agent_skill_control(
                Some(&self.agent_skill),
                true,
                true,
                cx,
            )))
            .into_any_element()
    }
}

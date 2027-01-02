//! The session header's schedule chip, for a session an automation runs in.
//! It opens the schedule and the run / pause / edit actions.

use backend_protocol::{Automation, ExecutorProfileId, TaskId};

use super::super::*;
use super::panel::automation_menu_item;
use crate::automations::format::{full_run_time, notify_label, schedule_detail_label};
use crate::automations::intake::{localized, trigger_summary, TriggerKind};
use crate::automations::list::schedule_chip_label;

impl ChroShell {
    /// "Codex · GPT-5.6 Sol · Medium": the agent, then the overrides it carries.
    fn automation_agent_detail(&self, profile: Option<&ExecutorProfileId>, cx: &App) -> String {
        let Some(profile) = profile else {
            return self.text(T::AutomationAgentDefault).to_owned();
        };
        let catalog = self.agents.read(cx).runtime_models();
        let mut parts = vec![self.executor_option_label(profile.executor).to_owned()];
        if profile.model.is_some() {
            parts.push(runtime_options::model_label(profile, &catalog));
        }
        if let Some(effort) = profile.reasoning_effort.as_ref() {
            parts.push(runtime_options::reasoning_label(Some(effort)).to_owned());
        }
        parts.join(" · ")
    }

    /// Renders nothing for an ordinary session.
    pub(in crate::shell) fn automation_schedule_chip(
        &self,
        task: Option<TaskId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some((task, automation)) = task.and_then(|task| {
            self.session_automation(task)
                .map(|automation| (task, automation))
        }) else {
            return div().into_any_element();
        };
        let context = self.automation_context(&automation.timezone);
        let open = self.automations.chip_menu == Some(task);
        let running = automation.enabled || automation.completed;
        let settings = self.automations.store.settings(automation.id);
        let kind = settings
            .and_then(|settings| TriggerKind::of(&settings.trigger))
            .unwrap_or(TriggerKind::Schedule);
        let chip = div()
            .id(SharedString::from(format!("automation-chip-{task}")))
            .flex_none()
            .max_w(px(260.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .rounded(px(7.0))
            .border_1()
            .border_color(p::card_border())
            .bg(if open { p::hover() } else { p::canvas() })
            .cursor_pointer()
            .text_size(px(12.0))
            .text_color(p::text())
            .hover(|style| style.bg(p::hover()))
            .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                shell.automations.chip_menu =
                    (shell.automations.chip_menu != Some(task)).then_some(task);
                cx.notify();
            }))
            .child(if !running {
                icon("pause", 12.0, p::text()).into_any_element()
            } else if kind.is_external() {
                super::trigger_icon(kind, 12.0)
            } else {
                icon("calendar-check", 12.0, p::text()).into_any_element()
            })
            .child(div().min_w_0().ellipsize().child(schedule_chip_label(
                automation,
                settings,
                self.utc_now(),
                &context,
            )))
            .child(icon("chevron-down", 12.0, p::muted()));
        let mut control = div().relative().flex_none().child(chip);
        if open {
            let popover = self.automation_chip_popover(automation, cx);
            control = control.child(deferred(popover).with_priority(50));
        }
        control.into_any_element()
    }

    fn automation_chip_popover(
        &self,
        automation: &Automation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let context = self.automation_context(&automation.timezone);
        let next = match automation.next_run_at {
            Some(next) => full_run_time(next, &context),
            None if automation.completed => self.text(T::AutomationsGroupCompleted).to_owned(),
            None => self.text(T::AutomationPaused).to_owned(),
        };
        let settings = self.automations.store.settings(automation.id);
        let event = settings.and_then(|settings| {
            trigger_summary(&settings.trigger, self.locale()).map(|summary| (summary, settings))
        });
        let locale = self.locale();
        let mut rows: Vec<(&'static str, String, bool)> = match &event {
            // An event's automation waits for the event; its limits matter
            // where a schedule's next run would.
            Some((summary, settings)) => vec![
                (
                    localized(locale, "トリガー", "Trigger"),
                    summary.clone(),
                    false,
                ),
                (
                    localized(locale, "1 回あたりの実行上限", "Limit per run"),
                    match locale {
                        Locale::Ja => format!(
                            "{} 分 · {} ターン",
                            settings.safety.max_minutes, settings.safety.max_turns
                        ),
                        Locale::En => format!(
                            "{} min · {} turns",
                            settings.safety.max_minutes, settings.safety.max_turns
                        ),
                    },
                    false,
                ),
            ],
            None => vec![
                (
                    self.text(T::AutomationFieldRepeat),
                    schedule_detail_label(&automation.schedule, &context),
                    false,
                ),
                (self.text(T::AutomationFieldNext), next, false),
            ],
        };
        rows.extend([
            (
                self.text(T::AutomationFieldAgent),
                self.automation_agent_detail(automation.executor_profile.as_ref(), cx),
                false,
            ),
            (
                self.text(T::AutomationFieldLocation),
                self.text(if automation.use_worktree {
                    T::AutomationLocationWorktree
                } else {
                    T::AutomationLocationCheckout
                })
                .to_owned(),
                false,
            ),
        ]);
        if let Some(command) = &automation.precheck_command {
            rows.push((self.text(T::AutomationFieldCheck), command.clone(), true));
        }
        rows.push((
            self.text(T::AutomationFieldInbox),
            notify_label(&automation.notify, self.locale()),
            false,
        ));
        let details = div()
            .px(px(10.0))
            .pt(px(8.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .children(rows.into_iter().map(|(label, value, mono)| {
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .text_color(p::muted())
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(p::text())
                            .when(mono, |value| {
                                value
                                    .ellipsize()
                                    .font_family(p::MONO_FONT)
                                    .text_size(px(11.5))
                            })
                            .child(value),
                    )
            }));
        let id = automation.id;
        let completed = automation.completed;
        let enabled = automation.enabled;
        let mut menu = div()
            .id("automation-chip-menu")
            .occlude()
            .absolute()
            .top(px(34.0))
            .left_0()
            .w(px(310.0))
            .p(px(5.0))
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::canvas())
            .shadow_lg()
            .text_size(px(12.5))
            .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
                shell.automations.chip_menu = None;
                cx.notify();
            }))
            .on_key_down(
                cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        shell.automations.chip_menu = None;
                        window.prevent_default();
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .child(details)
            .child(div().m(px(4.0)).h(px(1.0)).bg(p::card_border()))
            .child(automation_menu_item(
                "automation-chip-run",
                "play",
                self.text(T::AutomationRunNow),
                !completed,
                false,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.automations.chip_menu = None;
                    shell.run_automation_now(id, cx);
                }),
            ));
        if !completed {
            menu = menu.child(automation_menu_item(
                "automation-chip-pause",
                if enabled { "pause" } else { "play" },
                self.text(if enabled {
                    T::AutomationPause
                } else {
                    T::AutomationResume
                }),
                true,
                false,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.automations.chip_menu = None;
                    shell.set_automation_enabled(id, !enabled, cx);
                }),
            ));
        }
        menu.child(automation_menu_item(
            "automation-chip-edit",
            "pencil",
            self.text(T::AutomationEditEllipsis),
            true,
            false,
            cx.surface_listener(move |shell, _event, window, cx| {
                shell.automations.chip_menu = None;
                shell.open_automation_edit(id, window, cx);
            }),
        ))
        .into_any_element()
    }
}

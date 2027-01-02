//! The Automations tab (`crates/shell/src/shell/automations/panel.rs`):
//! lists scheduled, paused and completed automations from the paired desktop,
//! lets the user trigger a run immediately or pause/resume a schedule, and
//! opens an automation's session on tap.
use crate::screens::sessions::layout::{relative_time, Badge};
use crate::screens::sessions::store::Workspace;
use crate::shell::tabs::covered_bottom_for_window;
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::agent_logo::agent_logo;
use crate::ui::{glyphs, icon, icon_button, tab_header};
use chrono::{DateTime, Local, Utc};
use gpui::{div, prelude::*, px, AnyElement, Context, ElementId, Entity, IntoElement, Window};
use server_contract::{Automation, AutomationOutcome, AutomationSchedule, TaskId};

pub struct AutomationsScreen {
    workspace: Entity<Workspace>,
    refreshing: bool,
}

impl AutomationsScreen {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let automations = workspace.read(cx).automations.clone();
        cx.spawn(async move |_, _| {
            automations.refresh().await;
        })
        .detach();
        Self {
            workspace,
            refreshing: false,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        cx.notify();
        let automations = self.workspace.read(cx).automations.clone();
        cx.spawn(async move |this, cx| {
            automations.refresh().await;
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn section_heading(&self, title: &'static str, count: usize, p: &Palette) -> AnyElement {
        div()
            .pt(px(14.))
            .pb(px(6.))
            .px(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_style(TextStyle::new(13.).weight(600.))
                    .text_color(p.t300)
                    .child(title),
            )
            .child(
                div()
                    .text_style(TextStyle::new(12.5).weight(500.))
                    .text_color(p.t400)
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    fn automation_row(
        &self,
        automation: &Automation,
        now: DateTime<Utc>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_str = automation.id.to_string();
        let target_session: Option<TaskId> = automation
            .last_run
            .as_ref()
            .and_then(|r| r.session_id)
            .or(automation.session_id)
            .or_else(|| automation.session_ids.last().copied());
        let is_running = automation
            .last_run
            .as_ref()
            .is_some_and(|r| r.outcome == AutomationOutcome::Running);
        let badge = if automation.unread {
            let failed = automation
                .last_run
                .as_ref()
                .is_some_and(|r| r.outcome == AutomationOutcome::Failed);
            Some(if failed {
                Badge::Failed
            } else {
                Badge::Completed
            })
        } else {
            None
        };

        let schedule_text = describe_schedule(&automation.schedule);
        let subline = if automation.project_name.trim().is_empty() {
            schedule_text
        } else {
            format!("{} · {schedule_text}", automation.project_name)
        };
        let timing = next_or_last_time(automation, now);
        let automations_model = self.workspace.read(cx).automations.clone();
        let run_auto = automation.clone();
        let toggle_auto = automation.clone();
        let read_id = automation.id;
        let unread = automation.unread;

        div()
            .id(ElementId::Name(format!("automation-{id_str}").into()))
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(p.bg90)
            .border_1()
            .border_color(p.border)
            .when(target_session.is_some(), |card| {
                card.active(|s| s.bg(p.pressed))
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .w(px(22.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(if is_running {
                        fluid_ui::spinner::spinner(p.primary, 16.).into_any_element()
                    } else {
                        glyphs::icon_badge(
                            icon("calendar-check", 17., p.t300).into_any_element(),
                            badge,
                            17.,
                            p,
                            p.bg90,
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_style(TextStyle::new(15.5).weight(if unread {
                                        600.
                                    } else {
                                        500.
                                    }))
                                    .text_color(p.fg)
                                    .child(automation.name.clone()),
                            )
                            .when_some(automation.executor_profile.as_ref(), |row, profile| {
                                row.child(agent_logo(profile.executor, 13., p.t300))
                            }),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(13.))
                            .text_color(p.t300)
                            .child(subline),
                    )
                    .when_some(timing, |col, text| {
                        col.child(
                            div()
                                .text_style(TextStyle::new(12.))
                                .text_color(p.t400)
                                .child(text),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .when(!automation.completed, |actions| {
                        let model = automations_model.clone();
                        let enabled = toggle_auto.enabled;
                        actions.child(
                            div()
                                .id(ElementId::Name(
                                    format!("automation-toggle-{id_str}").into(),
                                ))
                                .size(px(34.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .bg(p.bg)
                                .border_1()
                                .border_color(p.border)
                                .active(|s| s.bg(p.pressed))
                                .child(icon(
                                    if enabled { "pause" } else { "rotate-ccw" },
                                    14.5,
                                    p.t200,
                                ))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let fut = model.set_enabled(&toggle_auto, !enabled);
                                    cx.background_executor().spawn(fut).detach();
                                }),
                        )
                    })
                    .child({
                        let model = automations_model.clone();
                        div()
                            .id(ElementId::Name(format!("automation-run-{id_str}").into()))
                            .size(px(34.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.border)
                            .active(|s| s.bg(p.pressed))
                            .child(icon("play", 14.5, p.primary))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let fut = model.run_now(&run_auto);
                                cx.background_executor().spawn(fut).detach();
                            })
                    }),
            )
            .when_some(target_session, |card, session_id| {
                let workspace = self.workspace.clone();
                let model = automations_model;
                card.on_click(move |_, window, cx| {
                    if unread {
                        let model = model.clone();
                        cx.background_executor()
                            .spawn(async move {
                                model.mark_read(read_id).await;
                            })
                            .detach();
                    }
                    let id = session_id.to_string();
                    workspace.update(cx, |w, cx| w.open_session(&id, window, cx));
                })
            })
            .into_any_element()
    }

    fn empty_state(&self, p: &Palette) -> AnyElement {
        div()
            .flex_1()
            .w_full()
            .px(px(28.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(icon("calendar-check", 32., p.t400))
            .child(
                div()
                    .pt(px(4.))
                    .text_style(TextStyle::new(16.).weight(500.))
                    .text_color(p.fg)
                    .child("No automations yet"),
            )
            .child(
                div()
                    .text_center()
                    .text_style(TextStyle::new(13.5).line_height(1.45))
                    .text_color(p.t300)
                    .child(
                        "Schedule a prompt to run on its own, and its results arrive in the session it runs in.",
                    ),
            )
            .into_any_element()
    }
}

impl Render for AutomationsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let trailing: AnyElement = if self.refreshing {
            div()
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .child(fluid_ui::spinner::spinner(p.t300, 16.))
                .into_any_element()
        } else {
            icon_button(
                "automations-refresh",
                "refresh-cw",
                cx,
                cx.listener(|this, _, _, cx| this.refresh(cx)),
            )
            .into_any_element()
        };

        let (settled, list) = {
            let model = &self.workspace.read(cx).automations;
            (model.is_settled(), model.automations())
        };
        let now = Utc::now();

        let body = if !settled && list.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(fluid_ui::spinner::spinner(p.primary, 22.))
                .into_any_element()
        } else if list.is_empty() {
            self.empty_state(&p)
        } else {
            let scheduled: Vec<_> = list.iter().filter(|a| !a.completed && a.enabled).collect();
            let paused: Vec<_> = list.iter().filter(|a| !a.completed && !a.enabled).collect();
            let completed: Vec<_> = list.iter().filter(|a| a.completed).collect();

            let mut children: Vec<AnyElement> = Vec::new();
            if !scheduled.is_empty() {
                children.push(self.section_heading("Scheduled", scheduled.len(), &p));
                for auto in scheduled {
                    children.push(self.automation_row(auto, now, &p, cx));
                }
            }
            if !paused.is_empty() {
                children.push(self.section_heading("Paused", paused.len(), &p));
                for auto in paused {
                    children.push(self.automation_row(auto, now, &p, cx));
                }
            }
            if !completed.is_empty() {
                children.push(self.section_heading("Completed", completed.len(), &p));
                for auto in completed {
                    children.push(self.automation_row(auto, now, &p, cx));
                }
            }
            div()
                .id("automations-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(12.))
                // The last rows scroll clear of the tab bar.
                .pb(covered_bottom_for_window(window) + px(24.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(children)
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(tab_header("Automations", Some(trailing), cx))
            .child(body)
    }
}

pub fn describe_schedule(schedule: &AutomationSchedule) -> String {
    match schedule {
        AutomationSchedule::Interval { minutes } => {
            if *minutes >= 60 && minutes.is_multiple_of(60) {
                format!("Every {}h", minutes / 60)
            } else {
                format!("Every {minutes}m")
            }
        }
        AutomationSchedule::Daily { time } => format!("Daily · {time}"),
        AutomationSchedule::Weekdays { time } => format!("Weekdays · {time}"),
        AutomationSchedule::Weekly { weekday, time } => {
            const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            let day = DAYS[(*weekday as usize).min(6)];
            format!("{day} · {time}")
        }
        AutomationSchedule::Once { at } => {
            format!(
                "Once · {}",
                at.with_timezone(&Local).format("%b %-d, %H:%M")
            )
        }
        AutomationSchedule::Custom { rrule } => format!("Custom · {rrule}"),
        AutomationSchedule::Other(_) => "Custom schedule".into(),
    }
}

pub fn future_relative_time(target: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (target - now).num_seconds().div_euclid(60);
    if minutes <= 0 {
        return "soon".into();
    }
    if minutes < 60 {
        return format!("in {minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("in {hours}h");
    }
    format!("in {}d", hours / 24)
}

fn next_or_last_time(automation: &Automation, now: DateTime<Utc>) -> Option<String> {
    if automation.enabled && !automation.completed {
        if let Some(next) = automation.next_run_at {
            return Some(format!("Next run {}", future_relative_time(next, now)));
        }
    }
    automation.last_run.as_ref().map(|run| {
        let at = run
            .finished_at
            .or(run.started_at)
            .unwrap_or(run.scheduled_for);
        format!("Last run {} ago", relative_time(at, now)).replace("now ago", "just now")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn formats_schedules_and_future_times_compactly() {
        assert_eq!(
            describe_schedule(&AutomationSchedule::Interval { minutes: 120 }),
            "Every 2h"
        );
        assert_eq!(
            describe_schedule(&AutomationSchedule::Interval { minutes: 45 }),
            "Every 45m"
        );
        assert_eq!(
            describe_schedule(&AutomationSchedule::Daily {
                time: "09:00".into()
            }),
            "Daily · 09:00"
        );
        assert_eq!(
            describe_schedule(&AutomationSchedule::Weekly {
                weekday: 1,
                time: "08:30".into()
            }),
            "Mon · 08:30"
        );
        let now = Utc.with_ymd_and_hms(2026, 12, 13, 0, 0, 0).unwrap();
        let in_two_hours = Utc.with_ymd_and_hms(2026, 12, 13, 2, 15, 0).unwrap();
        assert_eq!(future_relative_time(in_two_hours, now), "in 2h");
    }
}

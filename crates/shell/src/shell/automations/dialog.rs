//! The create/edit dialog every entry point opens: the automations tab, the
//! header chip, a row's menu and the composer's "+" menu. The form's state is
//! an [`AutomationDraft`]; its text fields write into the draft as they
//! change, so switching repeat kinds keeps what was typed.

use backend_protocol::{
    Automation, AutomationId, AutomationNotify, BaseCodingAgent, ExecutorProfileId, ProjectId,
    TaskId,
};

use super::super::*;
use crate::automations::draft::{
    create_request_from_draft, draft_from_automation, new_automation_draft, new_automation_project,
    update_request_from_draft, validate_draft, AutomationDraft, DraftError, DraftSeed, Repeat,
    MIN_INTERVAL_MINUTES,
};
use crate::automations::format::{notify_label, schedule_kind_label, weekday_name};
use crate::automations::timezones::timezones;

const DIALOG_WIDTH: f32 = 500.0;
/// The weekday menu starts on Monday.
const WEEKDAYS: [u8; 7] = [1, 2, 3, 4, 5, 6, 0];

/// What a new automation starts from, by where it was asked for.
#[derive(Clone, Debug, Default)]
pub(in crate::shell) struct AutomationSeed {
    pub(in crate::shell) prompt: String,
    pub(in crate::shell) project_id: Option<ProjectId>,
    /// Continue this session (the composer's "+" → 自動実行にする…).
    pub(in crate::shell) session_id: Option<TaskId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogMenu {
    Repeat,
    Weekday,
    Timezone,
    Project,
    Notify,
    Agent,
    Model,
    Effort,
}

pub(in crate::shell) struct AutomationDialog {
    generation: u64,
    /// The automation being edited; `None` creates one.
    editing: Option<Automation>,
    draft: AutomationDraft,
    details_open: bool,
    /// Errors show once the user has tried to save.
    attempted: bool,
    saving: bool,
    menu: Option<DialogMenu>,
    prompt: Entity<PromptInput>,
    interval: Entity<TextInput>,
    time: Entity<TextInput>,
    date: Entity<TextInput>,
    rrule: Entity<TextInput>,
    precheck: Entity<TextInput>,
}

/// Which draft field a text input writes.
#[derive(Clone, Copy)]
enum DraftField {
    Interval,
    Time,
    Date,
    Rrule,
    Precheck,
}

impl DraftField {
    fn write(self, draft: &mut AutomationDraft, value: &str) {
        let target = match self {
            Self::Interval => &mut draft.interval_minutes,
            Self::Time => &mut draft.time,
            Self::Date => &mut draft.once_date,
            Self::Rrule => &mut draft.rrule,
            Self::Precheck => &mut draft.precheck_command,
        };
        *target = value.to_owned();
    }
}

impl ChroShell {
    pub(in crate::shell) fn open_automation_create(
        &mut self,
        seed: Option<AutomationSeed>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seed = seed.unwrap_or_default();
        let mut draft_seed = DraftSeed::new(
            new_automation_project(seed.project_id, self.sessions.read(cx).backend_projects()),
            self.clock.environment().timezone,
        );
        draft_seed.prompt = seed.prompt;
        draft_seed.session_id = seed.session_id;
        let draft = new_automation_draft(draft_seed, self.utc_now());
        self.show_automation_dialog(None, draft, false, window, cx);
    }

    /// Composer "+" → 自動実行にする…: repeat this session's first request,
    /// continuing this session.
    pub(in crate::shell) fn make_automation_from_session(
        &mut self,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self
            .task_id_for_tab(tab_id)
            .and_then(|task| self.sessions.read(cx).display_task(task))
        else {
            return;
        };
        let prompt = crate::automations::session_prompt::first_user_prompt(
            &self.projected_conversation_entries(tab_id, cx),
        )
        .or_else(|| task.description.clone())
        .unwrap_or_default();
        self.open_automation_create(
            Some(AutomationSeed {
                prompt,
                project_id: Some(task.project_id),
                session_id: Some(task.id),
            }),
            window,
            cx,
        );
    }

    pub(in crate::shell) fn open_automation_edit(
        &mut self,
        id: AutomationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(automation) = self.automations.store.automation(id).cloned() else {
            return;
        };
        let draft = draft_from_automation(&automation, self.utc_now());
        self.show_automation_dialog(Some(automation), draft, true, window, cx);
    }

    fn show_automation_dialog(
        &mut self,
        editing: Option<Automation>,
        mut draft: AutomationDraft,
        details_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.automations.row_menu = None;
        self.automations.chip_menu = None;
        self.composer_tools_menu = None;
        if self.automation_project_is_scratch(draft.project_id, cx) {
            draft.use_worktree = false;
        }
        let shell = cx.weak_entity();
        let prompt = PromptInput::build(cx, self.text(T::AutomationPromptPlaceholder));
        {
            let change = shell.clone();
            let submit = shell.clone();
            let content = draft.prompt.clone();
            prompt.update(cx, |input, cx| {
                input.set_element_id("automation-prompt", cx);
                input.set_min_height(70.0, cx);
                input.set_max_height(220.0, cx);
                input.set_submit_on_control_enter(true, cx);
                input.set_content(content, cx);
                input.set_on_change(move |value, _window, cx| {
                    let value = value.to_owned();
                    let _ = change.update(cx, |shell, cx| {
                        if let Some(dialog) = shell.automations.dialog.as_mut() {
                            dialog.draft.prompt = value;
                        }
                        cx.notify();
                    });
                });
                input.set_on_submit(move |_value, _window, cx| {
                    let _ = submit.update(cx, |shell, cx| shell.submit_automation_dialog(cx));
                });
            });
        }
        let field = |cx: &mut Context<Self>, field: DraftField, value: &str, placeholder: &str| {
            let input = crate::input_chrome::build_text_input(cx, placeholder.to_owned());
            let change = shell.clone();
            let value = value.to_owned();
            input.update(cx, |input, cx| {
                input.set_content(value, cx);
                input.set_on_change(move |value, _window, cx| {
                    let value = value.to_owned();
                    let _ = change.update(cx, |shell, cx| {
                        if let Some(dialog) = shell.automations.dialog.as_mut() {
                            field.write(&mut dialog.draft, &value);
                        }
                        cx.notify();
                    });
                });
            });
            input
        };
        let interval = field(cx, DraftField::Interval, &draft.interval_minutes, "");
        let time = field(cx, DraftField::Time, &draft.time, "09:00");
        let date = field(cx, DraftField::Date, &draft.once_date, "YYYY-MM-DD");
        let rrule = field(
            cx,
            DraftField::Rrule,
            &draft.rrule,
            "FREQ=WEEKLY;BYDAY=MO,WE;BYHOUR=9;BYMINUTE=0",
        );
        let precheck = field(cx, DraftField::Precheck, &draft.precheck_command, "");
        window.focus(&prompt.read(cx).focus_handle(), cx);
        self.automations.dialog_generation = self.automations.dialog_generation.wrapping_add(1);
        self.automations.dialog = Some(AutomationDialog {
            generation: self.automations.dialog_generation,
            editing,
            draft,
            details_open,
            attempted: false,
            saving: false,
            menu: None,
            prompt,
            interval,
            time,
            date,
            rrule,
            precheck,
        });
        if let Some(dialog) = &self.automations.dialog {
            let zone = dialog.draft.timezone.clone();
            self.request_zone_names([zone], cx);
        }
        cx.notify();
    }

    fn close_automation_dialog(&mut self, cx: &mut Context<Self>) {
        self.automations.dialog = None;
        cx.notify();
    }

    /// Scratch chats have no repository, so there is no worktree to choose.
    fn automation_project_is_scratch(&self, project: Option<ProjectId>, cx: &App) -> bool {
        project.is_some_and(|id| {
            self.sessions
                .read(cx)
                .backend_projects()
                .iter()
                .any(|project| project.id == id && project.is_general)
        })
    }

    fn update_automation_draft(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut AutomationDraft),
    ) {
        if let Some(dialog) = self.automations.dialog.as_mut() {
            change(&mut dialog.draft);
            dialog.menu = None;
            let zone = dialog.draft.timezone.clone();
            self.request_zone_names([zone], cx);
        }
        let scratch =
            self.automations.dialog.as_ref().is_some_and(|dialog| {
                self.automation_project_is_scratch(dialog.draft.project_id, cx)
            });
        if let Some(dialog) = self.automations.dialog.as_mut().filter(|_| scratch) {
            dialog.draft.use_worktree = false;
        }
        cx.notify();
    }

    fn submit_automation_dialog(&mut self, cx: &mut Context<Self>) {
        let now = self.utc_now();
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.attempted = true;
        dialog.menu = None;
        if !validate_draft(&dialog.draft, now).is_empty() {
            // The fields at fault may be folded away.
            if dialog.draft.project_id.is_none() {
                dialog.details_open = true;
            }
            cx.notify();
            return;
        }
        enum Save {
            Create(backend_protocol::CreateAutomationRequest),
            Update(AutomationId, backend_protocol::UpdateAutomationRequest),
        }
        let save = match &dialog.editing {
            Some(original) => match update_request_from_draft(&dialog.draft, original, now) {
                Some(patch) if patch.is_empty() => None,
                Some(patch) => Some(Save::Update(original.id, patch)),
                None => return,
            },
            None => match create_request_from_draft(&dialog.draft, now) {
                Some(request) => Some(Save::Create(request)),
                None => return,
            },
        };
        let Some(save) = save else {
            self.close_automation_dialog(cx);
            return;
        };
        dialog.saving = true;
        let generation = dialog.generation;
        cx.notify();
        self.automation_request(
            move |client| async move {
                match save {
                    Save::Create(request) => client.create_automation(&request).await.map(drop),
                    Save::Update(id, patch) => client.update_automation(id, &patch).await.map(drop),
                }
            },
            move |shell, result, cx| {
                let own = shell
                    .automations
                    .dialog
                    .as_ref()
                    .is_some_and(|dialog| dialog.generation == generation);
                match result {
                    Ok(()) if own => shell.close_automation_dialog(cx),
                    Ok(()) => {}
                    Err(error) => {
                        tracing::warn!(target: "automations", %error, "save failed");
                        if let Some(dialog) = shell.automations.dialog.as_mut().filter(|_| own) {
                            dialog.saving = false;
                        }
                        shell.show_toast(shell.text(T::AutomationSaveFailed).into(), true, cx);
                    }
                }
            },
            cx,
        );
    }

    fn toggle_automation_menu(&mut self, menu: DialogMenu, cx: &mut Context<Self>) {
        if let Some(dialog) = self.automations.dialog.as_mut() {
            dialog.menu = (dialog.menu != Some(menu)).then_some(menu);
        }
        cx.notify();
    }

    pub(in crate::shell) fn automation_dialog(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(dialog) = self.automations.dialog.as_ref() else {
            return div().into_any_element();
        };
        let draft = &dialog.draft;
        let errors = if dialog.attempted {
            validate_draft(draft, self.utc_now())
        } else {
            Vec::new()
        };
        let editing = dialog.editing.is_some();
        let mut schedule_lines = vec![dialog_line(self.text(T::AutomationFieldRepeat), None)
            .child(
                self.choice_menu(
                    DialogMenu::Repeat,
                    schedule_kind_label(draft.repeat.kind(), self.locale()).to_owned(),
                    Repeat::CHOICES
                        .iter()
                        .map(|repeat| {
                            (
                                schedule_kind_label(repeat.kind(), self.locale()).to_owned(),
                                *repeat == draft.repeat,
                            )
                        })
                        .collect(),
                    None,
                    false,
                    |shell, index, cx| {
                        let repeat = Repeat::CHOICES[index].clone();
                        shell.update_automation_draft(cx, |draft| draft.repeat = repeat);
                    },
                    cx,
                ),
            )
            .into_any_element()];
        schedule_lines.extend(self.schedule_fields(dialog, cx));
        let schedule_group = dialog_group(schedule_lines);

        let details_toggle = div()
            .id("automation-details")
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(2.0))
            .pt(px(4.0))
            .pb(px(8.0))
            .cursor_pointer()
            .text_size(px(12.5))
            .text_color(p::quiet_text())
            .hover(|style| style.text_color(p::text()))
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                if let Some(dialog) = shell.automations.dialog.as_mut() {
                    dialog.details_open = !dialog.details_open;
                    dialog.menu = None;
                }
                cx.notify();
            }))
            .child(self.text(T::AutomationDetails))
            .child(icon(
                if dialog.details_open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                12.0,
                p::quiet_text(),
            ));

        let mut body = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(12.0))
                    .text_size(px(15.0))
                    .line_height(px(24.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.text(if editing {
                        T::AutomationDialogEditTitle
                    } else {
                        T::AutomationDialogCreateTitle
                    })),
            )
            .child(
                input_chrome(&dialog.prompt, cx)
                    .mb(px(10.0))
                    .w_full()
                    .px(px(11.0))
                    .py(px(9.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .text_size(px(13.0))
                    .child(dialog.prompt.clone()),
            )
            .child(schedule_group.mb(px(8.0)))
            .child(div().flex().child(details_toggle));

        if dialog.details_open {
            body = body
                .child(self.location_group(dialog, cx).mb(px(8.0)))
                .child(self.delivery_group(dialog, cx).mb(px(8.0)))
                .child(self.agent_group(dialog, cx).mb(px(8.0)));
        }
        if !errors.is_empty() {
            let count = MIN_INTERVAL_MINUTES.to_string();
            body = body.child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .text_size(px(12.0))
                    .text_color(p::error_text())
                    .children(errors.into_iter().map(|error| {
                        div().child(self.text_with(error_key(error), &[("count", &count)]))
                    })),
            );
        }
        let saving = dialog.saving;
        body = body.child(
            div()
                .mt(px(10.0))
                .flex()
                .justify_end()
                .gap(px(8.0))
                .child(
                    div()
                        .id("automation-cancel")
                        .h(px(28.0))
                        .px(px(11.0))
                        .flex()
                        .items_center()
                        .rounded(px(7.0))
                        .bg(p::hover())
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .hover(|style| style.bg(p::pressed()))
                        .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                            shell.close_automation_dialog(cx)
                        }))
                        .child(self.text(T::AutomationCancel)),
                )
                .child(
                    div()
                        .id("automation-save")
                        .h(px(28.0))
                        .px(px(11.0))
                        .flex()
                        .items_center()
                        .rounded(px(7.0))
                        .border_1()
                        .border_color(p::blue())
                        .bg(p::blue())
                        .text_color(p::primary_foreground())
                        .text_size(px(12.5))
                        .when(saving, |button| button.opacity(0.6))
                        .when(!saving, |button| {
                            button
                                .cursor_pointer()
                                .hover(|style| style.opacity(0.9))
                                .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                                    shell.submit_automation_dialog(cx)
                                }))
                        })
                        .child(self.text(if editing {
                            T::AutomationSave
                        } else {
                            T::AutomationCreate
                        })),
                ),
        );

        div()
            .id("automation-dialog-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .backdrop_motion(p::backdrop())
            .on_click(
                cx.surface_listener(|shell, _event, _window, cx| shell.close_automation_dialog(cx)),
            )
            .child(
                div()
                    .id("automation-dialog")
                    .w(px(DIALOG_WIDTH))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .px(px(18.0))
                    .pt(px(16.0))
                    .pb(px(14.0))
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::canvas())
                    .shadow_xl()
                    .text_size(px(13.0))
                    .text_color(p::text())
                    .on_click(|_event, _window, cx| cx.stop_propagation())
                    .on_key_down(
                        cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                            let keystroke = &event.keystroke;
                            let submit = keystroke.key == "enter"
                                && (keystroke.modifiers.platform || keystroke.modifiers.control);
                            if submit {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.submit_automation_dialog(cx);
                            } else if keystroke.key == "escape" {
                                window.prevent_default();
                                cx.stop_propagation();
                                let menu_open = shell
                                    .automations
                                    .dialog
                                    .as_ref()
                                    .is_some_and(|dialog| dialog.menu.is_some());
                                if menu_open {
                                    if let Some(dialog) = shell.automations.dialog.as_mut() {
                                        dialog.menu = None;
                                    }
                                    cx.notify();
                                } else {
                                    shell.close_automation_dialog(cx);
                                }
                            }
                        }),
                    )
                    .child(body)
                    .dialog_content_motion(),
            )
            .into_any_element()
    }

    /// The fields of the selected repeat kind, each keeping its own value.
    fn schedule_fields(
        &self,
        dialog: &AutomationDialog,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let draft = &dialog.draft;
        let time_line = |shell: &Self, cx: &mut Context<Self>| {
            dialog_line(shell.text(T::AutomationFieldTime), None)
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_color(p::icon_fg())
                        .child(inline_field(&dialog.time, 52.0, cx))
                        .child(shell.timezone_menu(dialog, cx)),
                )
                .into_any_element()
        };
        match &draft.repeat {
            Repeat::Interval => vec![dialog_line(self.text(T::AutomationFieldInterval), None)
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_color(p::icon_fg())
                        .child(inline_field(&dialog.interval, 56.0, cx))
                        .child(self.text(T::AutomationMinutesUnit)),
                )
                .into_any_element()],
            Repeat::Daily | Repeat::Weekdays => vec![time_line(self, cx)],
            Repeat::Weekly => vec![
                dialog_line(self.text(T::AutomationFieldWeekday), None)
                    .child(
                        self.choice_menu(
                            DialogMenu::Weekday,
                            weekday_name(draft.weekday, self.locale()).to_owned(),
                            WEEKDAYS
                                .iter()
                                .map(|day| {
                                    (
                                        weekday_name(*day, self.locale()).to_owned(),
                                        *day == draft.weekday,
                                    )
                                })
                                .collect(),
                            None,
                            false,
                            |shell, index, cx| {
                                let weekday = WEEKDAYS[index];
                                shell.update_automation_draft(cx, |draft| draft.weekday = weekday);
                            },
                            cx,
                        ),
                    )
                    .into_any_element(),
                time_line(self, cx),
            ],
            Repeat::Once => vec![
                dialog_line(self.text(T::AutomationFieldDate), None)
                    .child(div().ml_auto().text_color(p::icon_fg()).child(inline_field(
                        &dialog.date,
                        96.0,
                        cx,
                    )))
                    .into_any_element(),
                time_line(self, cx),
            ],
            Repeat::Custom => vec![
                div()
                    .px(px(12.0))
                    .py(px(9.0))
                    .child(self.text(T::AutomationFieldRrule))
                    .child(mono_field(&dialog.rrule, cx))
                    .into_any_element(),
                dialog_line(self.text(T::AutomationFieldTime), None)
                    .child(div().ml_auto().child(self.timezone_menu(dialog, cx)))
                    .into_any_element(),
            ],
            // A schedule from a newer server: shown, kept, not editable here.
            Repeat::Unknown(_) => Vec::new(),
        }
    }

    fn timezone_menu(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> AnyElement {
        let current = dialog.draft.timezone.clone();
        let zones = timezones(&current);
        let options = zones
            .iter()
            .map(|zone| {
                let label = if *zone == current {
                    self.automation_context(zone).zone_label()
                } else {
                    (*zone).to_owned()
                };
                (label, *zone == current)
            })
            .collect();
        self.choice_menu(
            DialogMenu::Timezone,
            self.automation_context(&current).zone_label(),
            options,
            None,
            false,
            move |shell, index, cx| {
                let zone = timezones(&current)[index].to_owned();
                shell.update_automation_draft(cx, |draft| draft.timezone = zone);
            },
            cx,
        )
    }

    fn location_group(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Div {
        let draft = &dialog.draft;
        let mut projects: Vec<_> = self.sessions.read(cx).backend_projects().iter().collect();
        projects.sort_by(|a, b| {
            a.is_general
                .cmp(&b.is_general)
                .then_with(|| a.name.cmp(&b.name))
        });
        let project_label = |project: &backend_protocol::Project| {
            if project.is_general {
                self.text(T::ChatsSection).to_owned()
            } else {
                project.name.clone()
            }
        };
        let current = draft
            .project_id
            .and_then(|id| projects.iter().find(|project| project.id == id))
            .map(|project| project_label(project))
            .unwrap_or_default();
        let ids: Vec<ProjectId> = projects.iter().map(|project| project.id).collect();
        let scratch = self.automation_project_is_scratch(draft.project_id, cx);
        let use_worktree = draft.use_worktree;
        let new_session = draft.new_session_each_run;
        dialog_group(vec![
            dialog_line(self.text(T::AutomationFieldProject), None)
                .child(
                    self.choice_menu(
                        DialogMenu::Project,
                        current,
                        projects
                            .iter()
                            .map(|project| {
                                (project_label(project), Some(project.id) == draft.project_id)
                            })
                            .collect(),
                        Some("folder"),
                        // An automation continuing a session stays in its project.
                        draft.session_id.is_some(),
                        move |shell, index, cx| {
                            let project = ids[index];
                            shell.update_automation_draft(cx, |draft| {
                                draft.project_id = Some(project)
                            });
                        },
                        cx,
                    ),
                )
                .into_any_element(),
            dialog_line(
                self.text(T::AutomationUseWorktree),
                Some(self.text(T::AutomationUseWorktreeHelp)),
            )
            .child(div().ml_auto().child(crate::settings_view::switch(
                "automation-use-worktree",
                use_worktree,
                scratch,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.update_automation_draft(cx, |draft| draft.use_worktree = !use_worktree);
                }),
            )))
            .into_any_element(),
            dialog_line(
                self.text(T::AutomationNewSessionEachRun),
                Some(self.text(T::AutomationNewSessionEachRunHelp)),
            )
            .child(div().ml_auto().child(crate::settings_view::switch(
                "automation-new-session",
                new_session,
                false,
                cx.surface_listener(move |shell, _event, _window, cx| {
                    shell.update_automation_draft(cx, |draft| {
                        draft.new_session_each_run = !new_session
                    });
                }),
            )))
            .into_any_element(),
        ])
    }

    fn delivery_group(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Div {
        let draft = &dialog.draft;
        dialog_group(vec![
            dialog_line(self.text(T::AutomationFieldNotify), None)
                .child(
                    self.choice_menu(
                        DialogMenu::Notify,
                        notify_label(&draft.notify, self.locale()),
                        AutomationNotify::OPTIONS
                            .iter()
                            .map(|notify| {
                                (notify_label(notify, self.locale()), *notify == draft.notify)
                            })
                            .collect(),
                        None,
                        false,
                        |shell, index, cx| {
                            let notify = AutomationNotify::OPTIONS[index].clone();
                            shell.update_automation_draft(cx, |draft| draft.notify = notify);
                        },
                        cx,
                    ),
                )
                .into_any_element(),
            div()
                .px(px(12.0))
                .py(px(9.0))
                .child(self.text(T::AutomationFieldPrecheck))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p::muted())
                        .child(self.text(T::AutomationPrecheckHelp)),
                )
                .child(mono_field(&dialog.precheck, cx))
                .into_any_element(),
        ])
    }

    /// Agent, model and effort, from the same catalogs as the composer's
    /// picker. "Default" keeps the profile unset, so the automation follows
    /// the app's default agent as it changes.
    fn agent_group(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Div {
        let profile = dialog.draft.executor_profile.clone();
        let default_name = self.text(T::AutomationDefaultValue).to_owned();
        let mut agents = self.agents.read(cx).available_executors();
        if agents.is_empty() {
            agents = BaseCodingAgent::ALL.to_vec();
        }
        let app_default = self
            .agents
            .read(cx)
            .global_executor_profile()
            .map(|profile| profile.executor);
        let default_label = match app_default {
            Some(agent) => self.text_with(
                T::AutomationDefaultWithValue,
                &[("value", self.executor_option_label(agent))],
            ),
            None => default_name.clone(),
        };
        let mut agent_options = vec![(default_label.clone(), profile.is_none())];
        agent_options.extend(agents.iter().map(|agent| {
            (
                self.executor_option_label(*agent).to_owned(),
                profile.as_ref().is_some_and(|p| p.executor == *agent),
            )
        }));
        let agent_current = profile
            .as_ref()
            .map(|p| self.executor_option_label(p.executor).to_owned())
            .unwrap_or(default_label);
        let agent_ids = agents.clone();

        let catalog = self.agents.read(cx).runtime_models();
        let models: Vec<runtime_options::ModelOption> = profile
            .as_ref()
            .map(|p| {
                catalog
                    .iter()
                    .filter(|model| model.executor == p.executor)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut model_options = vec![(
            default_name.clone(),
            profile.as_ref().is_none_or(|p| p.model.is_none()),
        )];
        model_options.extend(models.iter().map(|model| {
            (
                model.label.clone(),
                profile
                    .as_ref()
                    .is_some_and(|p| p.model.as_deref() == Some(model.value.as_str())),
            )
        }));
        let model_current = profile
            .as_ref()
            .filter(|p| p.model.is_some())
            .map(|p| runtime_options::model_label(p, &catalog))
            .unwrap_or_else(|| default_name.clone());
        let model_values: Vec<String> = models.iter().map(|model| model.value.clone()).collect();

        let efforts = profile
            .as_ref()
            .map(|p| runtime_options::reasoning_options(p, &catalog))
            .unwrap_or_default();
        let mut effort_options = vec![(
            default_name.clone(),
            profile
                .as_ref()
                .is_none_or(|p| p.reasoning_effort.is_none()),
        )];
        effort_options.extend(efforts.iter().map(|effort| {
            (
                runtime_options::reasoning_label(Some(effort)).to_owned(),
                profile
                    .as_ref()
                    .is_some_and(|p| p.reasoning_effort.as_ref() == Some(effort)),
            )
        }));
        let effort_current = profile
            .as_ref()
            .and_then(|p| p.reasoning_effort.as_ref())
            .map(|effort| runtime_options::reasoning_label(Some(effort)).to_owned())
            .unwrap_or_else(|| default_name.clone());

        let mut lines = vec![dialog_line(self.text(T::AutomationFieldAgent), None)
            .child(self.choice_menu(
                DialogMenu::Agent,
                agent_current,
                agent_options,
                None,
                false,
                move |shell, index, cx| {
                    let profile = index.checked_sub(1).map(|agent| ExecutorProfileId {
                        executor: agent_ids[agent],
                        variant: None,
                        model: None,
                        reasoning_effort: None,
                        speed: None,
                    });
                    shell.update_automation_draft(cx, |draft| draft.executor_profile = profile);
                },
                cx,
            ))
            .into_any_element()];
        lines.push(
            dialog_line(self.text(T::AutomationFieldModel), None)
                .child(self.choice_menu(
                    DialogMenu::Model,
                    model_current,
                    model_options,
                    None,
                    profile.is_none() || models.is_empty(),
                    move |shell, index, cx| {
                        let model = index
                            .checked_sub(1)
                            .map(|model| model_values[model].clone());
                        let catalog = shell.agents.read(cx).runtime_models();
                        shell.update_automation_draft(cx, |draft| {
                            if let Some(profile) = draft.executor_profile.as_mut() {
                                profile.model = model;
                                retain_supported_overrides(profile, &catalog);
                            }
                        });
                    },
                    cx,
                ))
                .into_any_element(),
        );
        if !efforts.is_empty() || profile.is_none() {
            let effort_values = efforts.clone();
            lines.push(
                dialog_line(self.text(T::AutomationFieldEffort), None)
                    .child(self.choice_menu(
                        DialogMenu::Effort,
                        effort_current,
                        effort_options,
                        None,
                        profile.is_none(),
                        move |shell, index, cx| {
                            let effort = index
                                .checked_sub(1)
                                .map(|effort| effort_values[effort].clone());
                            shell.update_automation_draft(cx, |draft| {
                                if let Some(profile) = draft.executor_profile.as_mut() {
                                    profile.reasoning_effort = effort;
                                }
                            });
                        },
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        dialog_group(lines)
    }

    /// A trigger showing the current choice, and its menu when open.
    #[allow(clippy::too_many_arguments)]
    fn choice_menu(
        &self,
        menu: DialogMenu,
        current: String,
        options: Vec<(String, bool)>,
        leading_icon: Option<&'static str>,
        disabled: bool,
        on_select: impl Fn(&mut Self, usize, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self
            .automations
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.menu == Some(menu));
        let color = if disabled { p::muted() } else { p::icon_fg() };
        let trigger = div()
            .id(SharedString::from(format!("automation-choice-{menu:?}")))
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(4.0))
            .rounded(px(4.0))
            .text_color(color)
            .when_some(leading_icon, |trigger, name| {
                trigger.child(icon(name, 12.0, color))
            })
            .child(div().min_w_0().ellipsize().child(current))
            .child(icon("chevron-down", 12.0, color))
            .when(!disabled, |trigger| {
                trigger
                    .cursor_pointer()
                    .hover(|style| style.text_color(p::text()))
                    .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                        shell.toggle_automation_menu(menu, cx)
                    }))
            });
        let mut anchor = div().ml_auto().min_w_0().relative().child(trigger);
        if open && !disabled {
            let items = options
                .into_iter()
                .enumerate()
                .map(|(index, (label, selected))| {
                    let on_select = on_select.clone();
                    div()
                        .id(SharedString::from(format!(
                            "automation-choice-{menu:?}-{index}"
                        )))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(16.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(p::text())
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                            on_select(shell, index, cx)
                        }))
                        .child(div().min_w_0().ellipsize().child(label))
                        .when(selected, |item| item.child(icon("check", 14.0, p::text())))
                });
            let list = div()
                .id(SharedString::from(format!(
                    "automation-choice-menu-{menu:?}"
                )))
                .occlude()
                .absolute()
                .top(px(22.0))
                .right_0()
                .min_w(px(180.0))
                .max_h(px(280.0))
                .overflow_y_scroll()
                .p(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .shadow_md()
                .on_mouse_down_out(cx.surface_listener(|shell, _event, _window, cx| {
                    if let Some(dialog) = shell.automations.dialog.as_mut() {
                        dialog.menu = None;
                    }
                    cx.notify();
                }))
                .children(items);
            // Deferred so the menu paints above the dialog's later rows and
            // is not clipped by the dialog bounds.
            anchor = anchor.child(deferred(list).with_priority(50));
        }
        anchor.into_any_element()
    }
}

/// Keep a reasoning effort and speed the newly picked model still takes.
fn retain_supported_overrides(
    profile: &mut ExecutorProfileId,
    catalog: &[runtime_options::ModelOption],
) {
    if profile.model.is_none() {
        return;
    }
    let efforts = runtime_options::reasoning_options(profile, catalog);
    if profile
        .reasoning_effort
        .as_ref()
        .is_some_and(|effort| !efforts.contains(effort))
    {
        profile.reasoning_effort = None;
    }
    let speeds = runtime_options::speed_options(profile, catalog);
    if profile.speed.is_some_and(|speed| !speeds.contains(&speed)) {
        profile.speed = None;
    }
}

fn error_key(error: DraftError) -> T {
    match error {
        DraftError::PromptRequired => T::AutomationErrorPrompt,
        DraftError::ProjectRequired => T::AutomationErrorProject,
        DraftError::IntervalTooShort => T::AutomationErrorInterval,
        DraftError::TimeInvalid => T::AutomationErrorTime,
        DraftError::OnceInPast => T::AutomationErrorOnceInPast,
        DraftError::RruleInvalid => T::AutomationErrorRrule,
    }
}

/// A bordered block of form lines, divided by hairlines.
fn dialog_group(lines: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .border_1()
        .border_color(p::card_border())
        .children(lines.into_iter().enumerate().map(|(index, line)| {
            div()
                .when(index > 0, |line| {
                    line.border_t_1().border_color(p::card_border_alpha(0.6))
                })
                .child(line)
        }))
}

/// A form line: its label (and help) on the left, its control on the right.
fn dialog_line(label: &'static str, help: Option<&'static str>) -> Div {
    div()
        .min_h(px(38.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(9.0))
        .text_size(px(13.0))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(label)
                .when_some(help, |column, help| {
                    column.child(div().text_size(px(11.5)).text_color(p::muted()).child(help))
                }),
        )
}

/// A short right-aligned value field inside a line (time, minutes, date).
fn inline_field(input: &Entity<TextInput>, width: f32, cx: &App) -> AnyElement {
    input_chrome(input, cx)
        .w(px(width))
        .rounded(px(4.0))
        .px(px(2.0))
        .child(input.clone())
        .into_any_element()
}

/// A full-width monospaced field below a line's label (RRULE, precheck).
fn mono_field(input: &Entity<TextInput>, cx: &App) -> AnyElement {
    input_chrome(input, cx)
        .mt(px(6.0))
        .w_full()
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(p::card_border())
        .font_family(p::MONO_FONT)
        .text_size(px(11.5))
        .child(input.clone())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use crate::shell::test_host::{open_fixture_project, open_window};

    /// With a repository open, a new automation from the Automations tab
    /// still starts in chats, so it creates no worktree per run.
    #[gpui::test]
    fn a_new_automation_starts_in_chats_with_a_repository_open(cx: &mut gpui::TestAppContext) {
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let repository = open_fixture_project(&shell, cx);
        let chats = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let chats: backend_protocol::Project = serde_json::from_value(serde_json::json!({
                    "id": "00000000-0000-4000-8000-000000000002",
                    "slug": null,
                    "name": "General",
                    "git_repo_path": "/chats",
                    "setup_script": null,
                    "dev_script": null,
                    "cleanup_script": null,
                    "copy_files": null,
                    "created_at": "2026-12-01T00:00:00Z",
                    "updated_at": "2026-12-01T00:00:00Z",
                    "is_general": true,
                    "is_current_general": true,
                }))
                .expect("a project");
                let id = chats.id;
                shell
                    .sessions
                    .update(cx, |sessions, cx| sessions.upsert_project(chats, cx));
                assert_eq!(
                    shell
                        .workspace
                        .active_project()
                        .and_then(|project| project.server_project_id),
                    Some(repository)
                );
                shell.open_automation_create(None, window, cx);
                id
            })
        });
        cx.update(|_, cx| {
            let dialog = shell
                .read(cx)
                .automations
                .dialog
                .as_ref()
                .expect("the dialog");
            assert_eq!(dialog.draft.project_id, Some(chats));
            assert!(!dialog.draft.use_worktree);
        });
    }
}

//! The create/edit dialog every entry point opens: the automations tab, the
//! header chip, a row's menu and the composer's "+" menu. Its trigger is a
//! schedule or an external event (Slack, Linear, GitHub, a signed webhook);
//! an event's prompt may name the event's fields, and its runs get limits
//! and always wait for approval before writing outside. A Slack trigger picks
//! a connected workspace by name (or connects one from here); a webhook gets
//! a signing secret of its own, saved to the keychain with the automation.
//! The form's state is an [`AutomationDraft`]; its text fields write into
//! the draft as they change, so switching repeat or trigger kinds keeps what
//! was typed.

use super::super::settings::plugins::{plugin_tile, trusted};
use crate::automations::intake::plugin_webhook_path;
use server_contract::plugins::{PluginKind, PluginView};
use std::collections::HashMap;

use backend_protocol::{
    Automation, AutomationId, AutomationNotify, AutomationSettings, AutomationTrigger,
    BaseCodingAgent, ExecutorProfileId, ProjectId, TaskId,
};

use super::super::issues::{outline_button, AccountKind};
use super::super::*;
use super::trigger_icon::{lock_icon, trigger_icon};
use crate::automations::draft::{
    create_request_from_draft, draft_from_automation, new_automation_draft, new_automation_project,
    patch_is_empty, update_request_from_draft, validate_draft, AutomationDraft, DraftError,
    DraftSeed, GithubEventChoice, Repeat, MIN_INTERVAL_MINUTES,
};
use crate::automations::format::{notify_label, schedule_kind_label, weekday_name};
use crate::automations::intake::{
    github_event_label, insert_variable, localized, webhook_path, TriggerKind,
};
use crate::automations::store::slack_workspace_name;
use crate::automations::timezones::timezones;

const DIALOG_WIDTH: f32 = 540.0;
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
    GithubEvent,
    SlackWorkspace,
    Connectors,
    PluginEvent,
}

pub(in crate::shell) struct AutomationDialog {
    generation: u64,
    plugin_generation: u64,
    plugins: Vec<PluginView>,
    plugins_failed: bool,
    /// The automation being edited and its settings; `None` creates one.
    editing: Option<(Automation, AutomationSettings)>,
    draft: AutomationDraft,
    details_open: bool,
    /// Errors show once the user has tried to save.
    attempted: bool,
    saving: bool,
    menu: Option<DialogMenu>,
    prompt: Entity<PromptInput>,
    inputs: HashMap<DraftField, Entity<TextInput>>,
}

fn available_connector(view: &PluginView) -> bool {
    trusted(view)
        && view.enabled
        && view.missing.is_empty()
        && view
            .manifest
            .as_ref()
            .is_some_and(|m| m.kind == PluginKind::Connector && m.connector.is_some())
}

impl AutomationDialog {
    fn connector(&self) -> Option<&PluginView> {
        let selected = self.draft.trigger.plugin.as_ref()?;
        self.plugins.iter().find(|p| p.plugin == selected.plugin)
    }

    fn input(&self, field: DraftField) -> &Entity<TextInput> {
        &self.inputs[&field]
    }
}

/// Which draft field a text input writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum DraftField {
    Interval,
    Time,
    Date,
    Rrule,
    Precheck,
    SlackChannel,
    SlackMention,
    AllowedSenders,
    LinearTeam,
    LinearAssignee,
    LinearLabel,
    GithubRepository,
    GithubLabel,
    WebhookSecret,
    WebhookPointer,
    MaxMinutes,
    MaxTurns,
}

impl DraftField {
    const ALL: [Self; 17] = [
        Self::Interval,
        Self::Time,
        Self::Date,
        Self::Rrule,
        Self::Precheck,
        Self::SlackChannel,
        Self::SlackMention,
        Self::AllowedSenders,
        Self::LinearTeam,
        Self::LinearAssignee,
        Self::LinearLabel,
        Self::GithubRepository,
        Self::GithubLabel,
        Self::WebhookSecret,
        Self::WebhookPointer,
        Self::MaxMinutes,
        Self::MaxTurns,
    ];

    /// Applies `f` to the draft field this input edits, so reading and
    /// writing name each field once. Typing a webhook secret makes it the
    /// secret to save.
    fn with<R>(self, draft: &mut AutomationDraft, f: impl FnOnce(&mut String) -> R) -> R {
        let trigger = &mut draft.trigger;
        f(match self {
            Self::Interval => &mut draft.interval_minutes,
            Self::Time => &mut draft.time,
            Self::Date => &mut draft.once_date,
            Self::Rrule => &mut draft.rrule,
            Self::Precheck => &mut draft.precheck_command,
            Self::SlackChannel => &mut trigger.slack_channel,
            Self::SlackMention => &mut trigger.slack_mention,
            Self::AllowedSenders => &mut trigger.allowed_senders,
            Self::LinearTeam => &mut trigger.linear_team,
            Self::LinearAssignee => &mut trigger.linear_assignee,
            Self::LinearLabel => &mut trigger.linear_label,
            Self::GithubRepository => &mut trigger.github_repository,
            Self::GithubLabel => &mut trigger.github_label,
            Self::WebhookSecret => trigger.webhook_secret.get_or_insert_with(String::new),
            Self::WebhookPointer => &mut trigger.webhook_pointer,
            Self::MaxMinutes => &mut trigger.max_minutes,
            Self::MaxTurns => &mut trigger.max_turns,
        })
    }

    fn write(self, draft: &mut AutomationDraft, value: &str) {
        self.with(draft, |field| *field = value.to_owned());
    }

    /// What the input starts with. A saved secret is never known here, so
    /// its field starts empty without taking the place of the saved one.
    fn initial(self, draft: &mut AutomationDraft) -> String {
        match self {
            Self::WebhookSecret => draft.trigger.webhook_secret.clone().unwrap_or_default(),
            _ => self.with(draft, |value| value.clone()),
        }
    }

    /// What an empty field shows: an example of what goes in it.
    fn placeholder(self, locale: Locale) -> &'static str {
        match self {
            Self::Interval | Self::Precheck | Self::MaxMinutes | Self::MaxTurns => "",
            Self::Time => "09:00",
            Self::Date => "YYYY-MM-DD",
            Self::Rrule => "FREQ=WEEKLY;BYDAY=MO,WE;BYHOUR=9;BYMINUTE=0",
            Self::SlackChannel => "#eng-requests",
            Self::SlackMention => localized(locale, "空欄ですべての投稿", "Empty: all posts"),
            Self::AllowedSenders => "U0123ABCD, U0456EFGH",
            Self::LinearTeam => "ENG",
            Self::LinearAssignee => localized(locale, "担当者の ID", "Assignee ID"),
            Self::LinearLabel => localized(locale, "すべて", "Any"),
            Self::GithubRepository => "owner/repo",
            Self::GithubLabel => "ready-for-agent",
            Self::WebhookSecret => localized(
                locale,
                "送信元のシークレットを貼り付け",
                "Paste the sender’s secret",
            ),
            Self::WebhookPointer => {
                localized(locale, "空欄でペイロード全体", "Empty: whole payload")
            }
        }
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
        let store = &self.automations.store;
        let Some(automation) = store.automation(id).cloned() else {
            return;
        };
        let settings = store.settings(id).cloned().unwrap_or_default();
        let draft = draft_from_automation(&automation, &settings, self.utc_now());
        self.show_automation_dialog(Some((automation, settings)), draft, true, window, cx);
    }

    fn show_automation_dialog(
        &mut self,
        editing: Option<(Automation, AutomationSettings)>,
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
        let locale = self.locale();
        let field = |cx: &mut Context<Self>, field: DraftField, draft: &mut AutomationDraft| {
            let input =
                crate::input_chrome::build_text_input(cx, field.placeholder(locale).to_owned());
            let change = shell.clone();
            let value = field.initial(draft);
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
        let inputs = DraftField::ALL
            .into_iter()
            .map(|kind| (kind, field(cx, kind, &mut draft)))
            .collect();
        window.focus(&prompt.read(cx).focus_handle(), cx);
        self.automations.dialog_generation = self.automations.dialog_generation.wrapping_add(1);
        self.automations.dialog = Some(AutomationDialog {
            generation: self.automations.dialog_generation,
            plugin_generation: 0,
            plugins: vec![],
            plugins_failed: false,
            editing,
            draft,
            details_open,
            attempted: false,
            saving: false,
            menu: None,
            prompt,
            inputs,
        });
        if let Some(dialog) = &self.automations.dialog {
            let zone = dialog.draft.timezone.clone();
            self.request_zone_names([zone], cx);
        }
        // The connected workspaces the Slack trigger offers, and the saved
        // keys a webhook's secret is masked from.
        self.refresh_automation_plugins(cx);
        self.refresh_automation_connectors(cx);
        cx.notify();
    }

    fn refresh_automation_plugins(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        dialog.plugin_generation = dialog.plugin_generation.wrapping_add(1);
        let plugin_generation = dialog.plugin_generation;
        dialog.plugins.clear();
        dialog.plugins_failed = false;
        let Some(project) = dialog.draft.project_id else {
            return;
        };
        let generation = dialog.generation;
        let Some(backend) = self.backend() else {
            return;
        };
        cx.spawn(async move |shell, cx| {
            let result = backend.plugins(project).await;
            let _ = shell.update(cx, |shell, cx| {
                let Some(dialog) = shell.automations.dialog.as_mut().filter(|d| {
                    d.generation == generation
                        && d.plugin_generation == plugin_generation
                        && d.draft.project_id == Some(project)
                }) else {
                    return;
                };
                match result {
                    Ok(list) => {
                        dialog.plugins = list
                            .plugins
                            .into_iter()
                            .filter(available_connector)
                            .collect()
                    }
                    Err(_) => dialog.plugins_failed = true,
                }
                cx.notify();
            });
        })
        .detach();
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
        let automations = &mut self.automations;
        let Some(dialog) = automations.dialog.as_mut() else {
            return;
        };
        if dialog.saving {
            return;
        }
        dialog.attempted = true;
        dialog.menu = None;
        // A Slack trigger left as it opened takes the workspace it shows.
        let trigger = &mut dialog.draft.trigger;
        if trigger.kind == Some(TriggerKind::Slack) && trigger.slack_workspace.trim().is_empty() {
            if let Some(first) = automations.connectors.slack().first() {
                trigger.slack_workspace = first.workspace.clone();
            }
        }
        if !validate_draft(&dialog.draft, now).is_empty() {
            // The fields at fault may be folded away.
            if dialog.draft.project_id.is_none() {
                dialog.details_open = true;
            }
            cx.notify();
            return;
        }
        enum Save {
            Create(
                backend_protocol::ConfiguredAutomation<backend_protocol::CreateAutomationRequest>,
            ),
            Update(AutomationId, backend_protocol::AutomationPatch),
        }
        let save = match &dialog.editing {
            Some((original, settings)) => {
                match update_request_from_draft(&dialog.draft, original, settings, now) {
                    Some(patch) if patch_is_empty(&patch) => None,
                    Some(patch) => Some(Save::Update(original.id, patch)),
                    None => return,
                }
            }
            None => match create_request_from_draft(&dialog.draft, now) {
                Some(request) => Some(Save::Create(request)),
                None => return,
            },
        };
        // A new or changed webhook secret goes to the keychain first, so the
        // automation never names a key that is not there.
        let key = dialog.draft.trigger.webhook_key_to_save();
        if save.is_none() && key.is_none() {
            self.close_automation_dialog(cx);
            return;
        }
        dialog.saving = true;
        let generation = dialog.generation;
        cx.notify();
        self.automation_request(
            move |client| async move {
                use crate::automations::client;
                if let Some(key) = key {
                    client::save_webhook_key(client.clone(), key).await?;
                }
                match save {
                    Some(Save::Create(request)) => client::create(client, request).await,
                    Some(Save::Update(id, patch)) => client::update(client, id, patch).await,
                    None => Ok(()),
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
                // The webhook's secret now reads as saved.
                shell.refresh_automation_connectors(cx);
            },
            cx,
        );
    }

    /// Settings › 接続's Slack dialog, opened above this one; the workspace
    /// it connects becomes this trigger's.
    fn connect_slack_for_automation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        dialog.menu = None;
        let generation = dialog.generation;
        self.open_account_dialog_for(AccountKind::Slack, Some(generation), window, cx);
    }

    /// The workspace the Slack dialog connected for the automation dialog of
    /// `generation`, if that one is still open.
    pub(in crate::shell) fn pick_automation_slack_workspace(
        &mut self,
        generation: u64,
        workspace: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self
            .automations
            .dialog
            .as_mut()
            .filter(|dialog| dialog.generation == generation)
        {
            dialog.draft.trigger.slack_workspace = workspace;
        }
        cx.notify();
    }

    /// Change the webhook's secret: `regenerate` puts a fresh random one in
    /// the field, else the field empties for the sender's to be pasted.
    fn change_automation_webhook_secret(
        &mut self,
        regenerate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        let trigger = &mut dialog.draft.trigger;
        if regenerate {
            trigger.regenerate_webhook_secret();
        } else {
            trigger.change_webhook_secret(String::new());
        }
        let secret = trigger.webhook_secret.clone().unwrap_or_default();
        let input = dialog.input(DraftField::WebhookSecret).clone();
        input.update(cx, |input, cx| input.set_content(secret, cx));
        if !regenerate {
            window.focus(&input.read(cx).focus_handle(), cx);
        }
        cx.notify();
    }

    /// Back to the secret the edited automation's key already has.
    fn keep_automation_webhook_secret(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        if let Some(AutomationTrigger::Webhook { key_id, .. }) = dialog
            .editing
            .as_ref()
            .map(|(_, settings)| &settings.trigger)
        {
            dialog.draft.trigger.webhook_key_id = key_id.clone();
            dialog.draft.trigger.webhook_secret = None;
        }
        cx.notify();
    }

    fn copy_automation_webhook_secret(&mut self, cx: &mut Context<Self>) {
        let Some(secret) = self
            .automations
            .dialog
            .as_ref()
            .and_then(|dialog| dialog.draft.trigger.webhook_secret.as_deref())
            .map(str::trim)
            .filter(|secret| !secret.is_empty())
        else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(secret.to_owned()));
        let copied = localized(
            self.locale(),
            "署名シークレットをコピーしました",
            "Copied the signing secret",
        );
        self.show_toast(copied.into(), false, cx);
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
        let external = draft.trigger.is_external();
        let trigger_group = if external {
            self.event_fields(dialog, cx)
        } else {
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
                        |shell, index, _window, cx| {
                            let repeat = Repeat::CHOICES[index].clone();
                            shell.update_automation_draft(cx, |draft| draft.repeat = repeat);
                        },
                        cx,
                    ),
                )
                .into_any_element()];
            schedule_lines.extend(self.schedule_fields(dialog, cx));
            schedule_lines
        };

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
                    .mb(px(10.0))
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
                div()
                    .mb(px(6.0))
                    .px(px(2.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(localized(self.locale(), "トリガー", "Trigger")),
            )
            .child(self.trigger_segments(dialog, cx))
            .child(
                input_chrome(&dialog.prompt, cx)
                    .mt(px(10.0))
                    .mb(px(if external { 6.0 } else { 10.0 }))
                    .w_full()
                    .px(px(11.0))
                    .py(px(9.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(p::card_border())
                    .text_size(px(13.0))
                    .child(dialog.prompt.clone()),
            );
        if let Some(kind) = draft.trigger.kind.filter(|kind| kind.is_external()) {
            let variables = if kind == TriggerKind::Plugin {
                dialog
                    .connector()
                    .and_then(|p| p.manifest.as_ref()?.connector.as_ref())
                    .map(|c| {
                        c.webhook
                            .vars
                            .keys()
                            .map(|name| format!("{{{{{name}}}}}"))
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                kind.variables()
                    .iter()
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>()
            };
            if !variables.is_empty() {
                body = body.child(self.variable_chips(variables, cx));
            }
        }
        if dialog.plugins_failed {
            body = body.child(div().text_color(p::error_text()).text_size(px(12.)).child(
                localized(
                    self.locale(),
                    "プラグインを取得できませんでした",
                    "Could not load plugins",
                ),
            ));
        }
        if !trigger_group.is_empty() {
            body = body.child(dialog_group(trigger_group).mb(px(8.0)));
        }
        if external {
            body = body.child(self.safety_group(dialog, cx).mb(px(8.0)));
        }
        body = body.child(div().flex().child(details_toggle));

        if dialog.details_open {
            body = body.child(self.location_group(dialog, cx).mb(px(8.0)));
            if !external {
                body = body.child(self.delivery_group(dialog, cx).mb(px(8.0)));
            }
            body = body.child(self.agent_group(dialog, cx).mb(px(8.0)));
        }
        if !errors.is_empty() {
            body = body.child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .text_size(px(12.0))
                    .text_color(p::error_text())
                    .children(
                        errors
                            .into_iter()
                            .map(|error| div().child(self.draft_error_text(error))),
                    ),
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
            // Connecting Slack from here opens its dialog above this one.
            .children(self.account_dialog_over_automation(cx))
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
                        .child(inline_field(dialog.input(DraftField::Time), 52.0, cx))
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
                        .child(inline_field(dialog.input(DraftField::Interval), 56.0, cx))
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
                            |shell, index, _window, cx| {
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
                        dialog.input(DraftField::Date),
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
                    .child(mono_field(dialog.input(DraftField::Rrule), cx))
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
            move |shell, index, _window, cx| {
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
        let external = draft.trigger.is_external();
        let mut lines = vec![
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
                        move |shell, index, _window, cx| {
                            let project = ids[index];
                            shell.update_automation_draft(cx, |draft| {
                                if draft.project_id != Some(project) {
                                    draft.trigger.plugin = None;
                                    if draft.trigger.kind == Some(TriggerKind::Plugin) {
                                        draft.trigger.kind = Some(TriggerKind::Schedule);
                                    }
                                }
                                draft.project_id = Some(project)
                            });
                            shell.refresh_automation_plugins(cx);
                        },
                        cx,
                    ),
                )
                .into_any_element(),
            dialog_line(
                self.text(T::AutomationUseWorktree),
                Some(if external {
                    localized(
                        self.locale(),
                        "起票ごとに 1 つ作り、終わったら片付ける",
                        "One per request, cleaned up afterwards",
                    )
                } else {
                    self.text(T::AutomationUseWorktreeHelp)
                }),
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
        ];
        // Each request an event brings runs in a session of its own.
        if !external {
            lines.push(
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
            );
        }
        dialog_group(lines)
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
                        |shell, index, _window, cx| {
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
                .child(mono_field(dialog.input(DraftField::Precheck), cx))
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
                move |shell, index, _window, cx| {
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
                    move |shell, index, _window, cx| {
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
                        move |shell, index, _window, cx| {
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

    /// Why the draft cannot be saved yet, one line per problem.
    fn draft_error_text(&self, error: DraftError) -> String {
        let locale = self.locale();
        let key = match error {
            DraftError::PromptRequired => T::AutomationErrorPrompt,
            DraftError::ProjectRequired => T::AutomationErrorProject,
            DraftError::IntervalTooShort => T::AutomationErrorInterval,
            DraftError::TimeInvalid => T::AutomationErrorTime,
            DraftError::OnceInPast => T::AutomationErrorOnceInPast,
            DraftError::RruleInvalid => T::AutomationErrorRrule,
            DraftError::TriggerIncomplete => {
                return localized(
                    locale,
                    "トリガーの条件を入力してください。",
                    "Fill in the trigger’s conditions.",
                )
                .to_owned()
            }
            DraftError::LimitInvalid => {
                return localized(
                    locale,
                    "1 回の実行上限は 1 以上の整数で入力してください。",
                    "Enter whole numbers of 1 or more for the limits per run.",
                )
                .to_owned()
            }
            DraftError::SecretInvalid => {
                return localized(
                    locale,
                    "署名シークレットは空白を含まない 8 文字以上で入力してください。",
                    "Enter a signing secret of 8 or more characters without spaces.",
                )
                .to_owned()
            }
        };
        self.text_with(key, &[("count", &MIN_INTERVAL_MINUTES.to_string())])
    }

    fn select_plugin(&mut self, plugin: String, window: &mut Window, cx: &mut Context<Self>) {
        self.update_automation_draft(cx, |draft| {
            draft.trigger.kind = Some(TriggerKind::Plugin);
            if draft
                .trigger
                .plugin
                .as_ref()
                .is_none_or(|old| old.plugin != plugin)
            {
                draft.trigger.plugin = Some(server_contract::PluginTrigger {
                    plugin,
                    event: None,
                });
            }
        });
        if let Some(dialog) = &self.automations.dialog {
            window.focus(&dialog.prompt.read(cx).focus_handle(), cx);
        }
    }

    fn trigger_segments(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Div {
        let draft = &dialog.draft;
        let locale = self.locale();
        let selected = draft.trigger.kind == Some(TriggerKind::Plugin);
        let mut bar = div()
            .debug_selector(|| "automation-trigger".into())
            .flex()
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(p::pressed())
            .children(TriggerKind::CHOICES.into_iter().map(|kind| {
                let selected = draft.trigger.kind == Some(kind);
                div()
                    .id(SharedString::from(format!("automation-trigger-{kind:?}")))
                    .debug_selector(move || format!("automation-trigger-{kind:?}"))
                    .flex_grow(1.0)
                    .px(px(6.))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
                    .text_color(if selected { p::text() } else { p::icon_fg() })
                    .when(selected, |segment| segment.bg(p::card_bg()).shadow_sm())
                    .when(!selected, |segment| {
                        segment
                            .cursor_pointer()
                            .hover(|style| style.text_color(p::text()))
                            .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                                shell.update_automation_draft(cx, |draft| {
                                    draft.trigger.kind = Some(kind);
                                });
                                // The prompt keeps the keyboard: what it may
                                // name changes with the trigger.
                                if let Some(dialog) = shell.automations.dialog.as_ref() {
                                    window.focus(&dialog.prompt.read(cx).focus_handle(), cx);
                                }
                            }))
                    })
                    .child(trigger_icon(kind, 13.0))
                    .child(div().whitespace_nowrap().child(kind.label(locale)))
            }));
        if let [plugin] = dialog.plugins.as_slice() {
            let id = plugin.plugin.clone();
            let name = &plugin.manifest.as_ref().expect("available connector").name;
            bar = bar.child(
                div()
                    .id("automation-plugin")
                    .debug_selector(|| "automation-plugin".into())
                    .flex_grow(1.0)
                    .min_w_0()
                    .h(px(28.))
                    .px(px(6.))
                    .rounded(px(6.))
                    .flex()
                    .justify_center()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(p::card_bg()).shadow_sm())
                    .on_click(cx.surface_listener(move |shell, _, window, cx| {
                        shell.select_plugin(id.clone(), window, cx)
                    }))
                    .child(plugin_tile(name, 13.))
                    .child(
                        div()
                            .min_w_0()
                            .ellipsize()
                            .child(name.split_whitespace().next().unwrap_or(name).to_owned()),
                    ),
            );
        } else if !dialog.plugins.is_empty() {
            let ids = dialog
                .plugins
                .iter()
                .map(|p| p.plugin.clone())
                .collect::<Vec<_>>();
            let options = dialog
                .plugins
                .iter()
                .map(|p| {
                    (
                        format!(
                            "{} · {}",
                            p.manifest.as_ref().expect("available connector").name,
                            p.plugin
                        ),
                        selected && dialog.connector().is_some_and(|v| v.plugin == p.plugin),
                    )
                })
                .collect();
            bar = bar.child(
                div()
                    .flex_grow(1.0)
                    .flex()
                    .items_center()
                    .px(px(6.))
                    .rounded(px(6.))
                    .text_size(px(12.))
                    .when(selected, |el| el.bg(p::card_bg()).shadow_sm())
                    .child(self.choice_menu(
                        DialogMenu::Connectors,
                        localized(locale, "その他", "More").into(),
                        options,
                        None,
                        false,
                        move |shell, i, window, cx| shell.select_plugin(ids[i].clone(), window, cx),
                        cx,
                    )),
            );
        }
        bar
    }

    /// The event fields a prompt may name; a click puts one at the caret.
    fn variable_chips(&self, variables: Vec<String>, cx: &mut Context<Self>) -> Div {
        div()
            .mb(px(10.0))
            .px(px(2.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(localized(self.locale(), "変数", "Variables")),
            )
            .children(variables.into_iter().map(|variable| {
                let label = variable.clone();
                div()
                    .id(SharedString::from(format!(
                        "automation-variable-{variable}"
                    )))
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(p::primary_alpha(0.1))
                    .font_family(p::MONO_FONT)
                    .text_size(px(11.5))
                    .text_color(p::blue())
                    .cursor_pointer()
                    .hover(|style| style.bg(p::primary_alpha(0.18)))
                    .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                        shell.insert_automation_variable(&variable, window, cx)
                    }))
                    .child(label)
            }))
    }

    fn insert_automation_variable(
        &mut self,
        variable: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.automations.dialog.as_mut() else {
            return;
        };
        let prompt = dialog.prompt.clone();
        let (text, caret) = {
            let input = prompt.read(cx);
            insert_variable(input.content(), input.selected_byte_range(), variable)
        };
        dialog.draft.prompt = text.clone();
        prompt.update(cx, |input, cx| {
            input.set_content_with_cursor_as_edit(text, caret, cx)
        });
        window.focus(&prompt.read(cx).focus_handle(), cx);
        cx.notify();
    }

    /// The Slack trigger's workspace: a menu of the connected ones by name
    /// (the first until one is chosen) ending in connecting another, or,
    /// with none connected, a button that connects one.
    fn slack_workspace_line(
        &self,
        dialog: &AutomationDialog,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let locale = self.locale();
        let t = |ja: &'static str, en: &'static str| localized(locale, ja, en);
        let connectors = &self.automations.connectors;
        let connected = connectors.slack();
        let line = dialog_line(
            t("ワークスペース", "Workspace"),
            Some(t(
                "メンションを受け取る Slack ワークスペース",
                "The Slack workspace that hears the mention",
            )),
        );
        let chosen = dialog.draft.trigger.slack_workspace.trim();
        if connected.is_empty() {
            let status = match (connectors.loaded(), chosen.is_empty()) {
                (false, _) => t("確認中…", "Checking…").to_owned(),
                (true, true) => t("未接続", "Not connected").to_owned(),
                // An automation for a workspace disconnected since.
                (true, false) => format!("{chosen} · {}", t("未接続", "not connected")),
            };
            return line
                .child(
                    div()
                        .ml_auto()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .debug_selector(|| "automation-slack-not-connected".into())
                                .text_size(px(12.5))
                                .text_color(p::muted())
                                .child(status),
                        )
                        .when(connectors.loaded(), |line| {
                            line.child(outline_button(
                                "automation-slack-connect",
                                Some("plus"),
                                t("Slack を接続…", "Connect Slack…"),
                                None,
                                cx.surface_listener(|shell, _event, window, cx| {
                                    shell.connect_slack_for_automation(window, cx)
                                }),
                            ))
                        }),
                )
                .into_any_element();
        }
        let current = if chosen.is_empty() {
            connected.first().map(|first| first.workspace.as_str())
        } else {
            Some(chosen)
        };
        let label = match current.and_then(|id| connectors.slack_connection(id)) {
            Some(connection) => slack_workspace_name(connection).to_owned(),
            None => format!(
                "{} · {}",
                current.unwrap_or_default(),
                t("未接続", "not connected")
            ),
        };
        let mut options: Vec<(String, bool)> = connected
            .iter()
            .map(|connection| {
                (
                    slack_workspace_name(connection).to_owned(),
                    Some(connection.workspace.as_str()) == current,
                )
            })
            .collect();
        options.push((
            t(
                "+ 別のワークスペースを接続…",
                "+ Connect another workspace…",
            )
            .to_owned(),
            false,
        ));
        let workspaces: Vec<String> = connected
            .iter()
            .map(|connection| connection.workspace.clone())
            .collect();
        line.child(self.choice_menu(
            DialogMenu::SlackWorkspace,
            label,
            options,
            None,
            false,
            move |shell, index, window, cx| match workspaces.get(index).cloned() {
                Some(workspace) => shell.update_automation_draft(cx, |draft| {
                    draft.trigger.slack_workspace = workspace;
                }),
                None => shell.connect_slack_for_automation(window, cx),
            },
            cx,
        ))
        .into_any_element()
    }

    /// The webhook's signing secret. A new one shows in the field to copy
    /// into the sender (or is replaced by the sender's own, pasted); a saved
    /// one shows masked, to change or regenerate.
    fn webhook_secret_line(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale();
        let t = |ja: &'static str, en: &'static str| localized(locale, ja, en);
        let trigger = &dialog.draft.trigger;
        let label = t("署名シークレット", "Signing secret");
        let change = |cx: &mut Context<Self>| {
            outline_button(
                "automation-webhook-secret-change",
                Some("pencil"),
                t("変更", "Change"),
                None,
                cx.surface_listener(|shell, _event, window, cx| {
                    shell.change_automation_webhook_secret(false, window, cx)
                }),
            )
        };
        let regenerate = |cx: &mut Context<Self>| {
            outline_button(
                "automation-webhook-secret-regenerate",
                Some("refresh-cw"),
                t("再生成", "Regenerate"),
                None,
                cx.surface_listener(|shell, _event, window, cx| {
                    shell.change_automation_webhook_secret(true, window, cx)
                }),
            )
        };
        if trigger.webhook_secret.is_none() {
            let saved = self
                .automations
                .connectors
                .webhook_key(&trigger.webhook_key_id)
                .map(|key| key.masked_secret.clone());
            let status = match (saved, self.automations.connectors.loaded()) {
                (Some(masked), _) => format!("{} ({masked})", t("設定済み", "Set")),
                (None, true) => t("未設定", "Not set").to_owned(),
                (None, false) => t("確認中…", "Checking…").to_owned(),
            };
            return dialog_line(
                label,
                Some(t("キーチェーンに保存済み", "Saved in the keychain")),
            )
            .child(
                div()
                    .ml_auto()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .debug_selector(|| "automation-webhook-secret-saved".into())
                            .mr(px(2.0))
                            .font_family(p::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(p::icon_fg())
                            .child(status),
                    )
                    .child(change(cx))
                    .child(regenerate(cx)),
            )
            .into_any_element();
        }
        let edited_saved = matches!(
            dialog
                .editing
                .as_ref()
                .map(|(_, settings)| &settings.trigger),
            Some(AutomationTrigger::Webhook { .. })
        );
        let input = dialog.input(DraftField::WebhookSecret);
        div()
            .px(px(12.0))
            .py(px(9.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(label)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p::muted())
                            .child(t(
                                "送信元（GitHub・Sentry など）の Webhook 設定に貼り付けます。送信元が発行したシークレットを貼り付けても構いません。",
                                "Paste it into the sender’s webhook settings (GitHub, Sentry, …), or paste the secret the sender issued here.",
                            )),
                    ),
            )
            // The whole secret fits on its own row: `whsec_` and 48 digits.
            .child(
                input_chrome(input, cx)
                    .debug_selector(|| "automation-webhook-secret".into())
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::input())
                    .font_family(p::MONO_FONT)
                    .text_size(px(11.5))
                    .child(input.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.0))
                    .child(outline_button(
                        "automation-webhook-secret-copy",
                        Some("copy"),
                        t("コピー", "Copy"),
                        None,
                        cx.surface_listener(|shell, _event, _window, cx| {
                            shell.copy_automation_webhook_secret(cx)
                        }),
                    ))
                    .child(regenerate(cx))
                    .when(edited_saved, |row| {
                        row.child(outline_button(
                            "automation-webhook-secret-keep",
                            None,
                            t("取り消す", "Undo"),
                            None,
                            cx.surface_listener(|shell, _event, _window, cx| {
                                shell.keep_automation_webhook_secret(cx)
                            }),
                        ))
                    }),
            )
            .into_any_element()
    }

    fn plugin_fields(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = |ja, en| localized(self.locale(), ja, en);
        let Some(selected) = dialog.draft.trigger.plugin.as_ref() else {
            return vec![];
        };
        let Some(view) = dialog.connector() else {
            return vec![dialog_line(
                t("コネクタ", "Connector"),
                Some(t(
                    "利用できません。プラグイン設定を確認してください",
                    "Unavailable. Check plugin settings.",
                )),
            )
            .child(div().ml_auto().child(selected.plugin.clone()))
            .into_any_element()];
        };
        let manifest = view.manifest.as_ref().expect("available connector");
        let hook = &manifest.connector.as_ref().expect("webhook").webhook;
        let mask = view
            .secret_masks
            .get(&hook.signature.secret)
            .cloned()
            .unwrap_or_default();
        let id = dialog.editing.as_ref().map(|(a, _)| a.id);
        let path = plugin_webhook_path(id);
        let all = t("すべてのイベント", "All events");
        let choices = std::iter::once(None)
            .chain(hook.accept.iter().cloned().map(Some))
            .collect::<Vec<_>>();
        let options = choices
            .iter()
            .map(|e| (e.as_deref().unwrap_or(all).to_owned(), *e == selected.event))
            .collect();
        vec![
            dialog_line(t("コネクタ", "Connector"), None)
                .child(
                    div()
                        .ml_auto()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(plugin_tile(&manifest.name, 13.))
                        .child(div().min_w_0().ellipsize().child(format!(
                            "{} · {} {}",
                            manifest.name, view.plugin, manifest.version
                        ))),
                )
                .into_any_element(),
            dialog_line(
                t("受信 URL", "Endpoint"),
                id.is_none()
                    .then(|| t("作成時に ID が確定します", "ID assigned on create")),
            )
            .child(
                div()
                    .ml_auto()
                    .max_w(px(364.))
                    .min_w_0()
                    .font_family(p::MONO_FONT)
                    .text_size(px(11.))
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::input())
                    .child(path.clone()),
            )
            .when(id.is_some(), |line| {
                line.child(
                    div()
                        .id("plugin-path-copy")
                        .cursor_pointer()
                        .on_click(cx.surface_listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
                        }))
                        .child(icon("copy", 13., p::icon_fg())),
                )
            })
            .into_any_element(),
            dialog_line(
                t("署名の検証", "Signature"),
                Some(t(
                    "鍵は 設定 › プラグイン で管理",
                    "Keys live in Settings › Plugins",
                )),
            )
            .child(
                div()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(lock_icon(13., p::muted()))
                    .child(format!("{} · {mask}", hook.signature.scheme.to_uppercase())),
            )
            .into_any_element(),
            dialog_line(t("イベント", "Event"), None)
                .child(self.choice_menu(
                    DialogMenu::PluginEvent,
                    selected.event.as_deref().unwrap_or(all).to_owned(),
                    options,
                    None,
                    false,
                    move |shell, i, _, cx| {
                        shell.update_automation_draft(cx, |d| {
                            if let Some(p) = &mut d.trigger.plugin {
                                p.event = choices[i].clone()
                            }
                        })
                    },
                    cx,
                ))
                .into_any_element(),
        ]
    }

    /// The conditions of the chosen external trigger.
    fn event_fields(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let locale = self.locale();
        let t = |ja: &'static str, en: &'static str| localized(locale, ja, en);
        let field = |label: &'static str,
                     help: Option<&'static str>,
                     input: DraftField,
                     width: f32,
                     cx: &mut Context<Self>| {
            dialog_line(label, help)
                .child(div().ml_auto().text_color(p::text()).child(bordered_field(
                    dialog.input(input),
                    width,
                    cx,
                )))
                .into_any_element()
        };
        let trigger = &dialog.draft.trigger;
        match trigger.kind {
            Some(TriggerKind::Slack) => vec![
                self.slack_workspace_line(dialog, cx),
                field(
                    t("チャンネル", "Channel"),
                    None,
                    DraftField::SlackChannel,
                    200.0,
                    cx,
                ),
                field(
                    t("メンション", "Mention"),
                    Some(t(
                        "指定したメンションを含む投稿で実行",
                        "Runs on posts that include this mention",
                    )),
                    DraftField::SlackMention,
                    200.0,
                    cx,
                ),
                field(
                    t("許可する送信者", "Allowed senders"),
                    Some(t(
                        "未登録の送信者からの実行は承認待ちになります",
                        "Runs from other senders require approval",
                    )),
                    DraftField::AllowedSenders,
                    200.0,
                    cx,
                ),
            ],
            Some(TriggerKind::Linear) => vec![
                field(t("チーム", "Team"), None, DraftField::LinearTeam, 200.0, cx),
                field(
                    t("担当者", "Assignee"),
                    Some(t(
                        "指定した担当者に割り当てられたときに実行",
                        "Runs when assigned to this user",
                    )),
                    DraftField::LinearAssignee,
                    200.0,
                    cx,
                ),
                field(
                    t("ラベル", "Label"),
                    Some(t(
                        "任意（指定したラベルの課題のみ対象）",
                        "Optional: only issues with this label",
                    )),
                    DraftField::LinearLabel,
                    200.0,
                    cx,
                ),
            ],
            Some(TriggerKind::Github) => {
                let event = trigger.github_event;
                let event_label = |choice: GithubEventChoice| {
                    github_event_label(
                        &match choice {
                            GithubEventChoice::PrCheckFailed => {
                                backend_protocol::GithubAutomationEvent::PrCheckFailed
                            }
                            GithubEventChoice::LabelAdded => {
                                backend_protocol::GithubAutomationEvent::LabelAdded {
                                    label: String::new(),
                                }
                            }
                        },
                        locale,
                    )
                };
                let mut lines = vec![
                    field(
                        t("リポジトリ", "Repository"),
                        None,
                        DraftField::GithubRepository,
                        200.0,
                        cx,
                    ),
                    dialog_line(t("イベント", "Event"), None)
                        .child(
                            self.choice_menu(
                                DialogMenu::GithubEvent,
                                event_label(event),
                                GithubEventChoice::CHOICES
                                    .iter()
                                    .map(|choice| (event_label(*choice), *choice == event))
                                    .collect(),
                                None,
                                false,
                                |shell, index, _window, cx| {
                                    let choice = GithubEventChoice::CHOICES[index];
                                    shell.update_automation_draft(cx, |draft| {
                                        draft.trigger.github_event = choice;
                                    });
                                },
                                cx,
                            ),
                        )
                        .into_any_element(),
                ];
                if event == GithubEventChoice::LabelAdded {
                    lines.push(field(
                        t("ラベル", "Label"),
                        None,
                        DraftField::GithubLabel,
                        200.0,
                        cx,
                    ));
                }
                lines
            }
            Some(TriggerKind::Plugin) => self.plugin_fields(dialog, cx),
            Some(TriggerKind::Webhook) => {
                let id = dialog.editing.as_ref().map(|(automation, _)| automation.id);
                let path = webhook_path(id);
                vec![
                    dialog_line(
                        t("Webhook パス", "Webhook path"),
                        id.is_none()
                            .then(|| t("作成時に ID が確定します", "The ID is assigned on create")),
                    )
                    // The path takes only the room the label leaves, and
                    // shortens rather than wrapping the label.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .bg(p::input())
                                    .font_family(p::MONO_FONT)
                                    .text_size(px(11.5))
                                    .ellipsize()
                                    .child(path),
                            )
                            .when_some(id, |line, id| {
                                line.child(
                                    div()
                                        .id("automation-webhook-copy")
                                        .flex_none()
                                        .p(px(3.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(
                                            move |shell, _event, _window, cx| {
                                                shell.copy_automation_webhook_path(id, cx)
                                            },
                                        ))
                                        .child(icon("copy", 13.0, p::icon_fg())),
                                )
                            }),
                    )
                    .into_any_element(),
                    self.webhook_secret_line(dialog, cx),
                    field(
                        t("JSON ポインタ", "JSON pointer"),
                        Some(t(
                            "抽出対象パス（空欄でペイロード全体）",
                            "Path to extract (empty for the whole payload)",
                        )),
                        DraftField::WebhookPointer,
                        160.0,
                        cx,
                    ),
                ]
            }
            // A schedule has its own fields; a trigger from a newer server is
            // kept as it is and has none to edit here.
            Some(TriggerKind::Schedule) | None => Vec::new(),
        }
    }

    /// The limits every run an event starts gets, and the approval it always
    /// waits for before writing outside.
    fn safety_group(&self, dialog: &AutomationDialog, cx: &mut Context<Self>) -> Div {
        let locale = self.locale();
        let t = |ja: &'static str, en: &'static str| localized(locale, ja, en);
        dialog_group(vec![
            dialog_line(
                t("1 回の実行上限", "Limit per run"),
                Some(t(
                    "上限に達すると停止して受信箱に通知します",
                    "Stops and notifies the inbox when reached",
                )),
            )
            .child(
                div()
                    .ml_auto()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_color(p::icon_fg())
                    .child(bordered_field(
                        dialog.input(DraftField::MaxMinutes),
                        40.0,
                        cx,
                    ))
                    .child(t("分", "min"))
                    .child(div().w(px(6.0)))
                    .child(bordered_field(dialog.input(DraftField::MaxTurns), 40.0, cx))
                    .child(t("ターン", "turns")),
            )
            .into_any_element(),
            dialog_line(
                t(
                    "外部への書き込み時に承認を必須にする",
                    "Require approval for external writes",
                ),
                Some(if dialog.draft.trigger.kind == Some(TriggerKind::Plugin) {
                    t(
                        "push・PR 作成・外部サービスへの書き込み",
                        "push, opening PRs, writes to external services",
                    )
                } else {
                    t(
                        "push・PR 作成・Slack 返信",
                        "push, opening PRs, Slack replies",
                    )
                }),
            )
            .child(
                div()
                    .ml_auto()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(lock_icon(12.0, p::muted()))
                    .child(t("常にオン", "Always on"))
                    .child(div().w(px(6.0)))
                    .child(crate::settings_view::switch(
                        "automation-external-write-approval",
                        true,
                        true,
                        |_event, _window, _cx| {},
                    )),
            )
            .into_any_element(),
        ])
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
        on_select: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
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
            .debug_selector(move || format!("automation-choice-{menu:?}"))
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
                        .debug_selector(move || format!("automation-choice-{menu:?}-{index}"))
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
                        .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                            on_select(shell, index, window, cx)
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

/// A small boxed number field (the per-run limits).
fn bordered_field(input: &Entity<TextInput>, width: f32, cx: &App) -> AnyElement {
    input_chrome(input, cx)
        .w(px(width))
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::input())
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

    /// Choosing an event shows its conditions and limits, and a variable
    /// chip puts its field into the prompt at the caret.
    #[gpui::test]
    fn an_event_trigger_offers_its_variables_and_limits(cx: &mut gpui::TestAppContext) {
        use crate::automations::intake::TriggerKind;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_automation_create(None, window, cx);
                shell.update_automation_draft(cx, |draft| {
                    draft.prompt = "対応して".into();
                    draft.trigger.kind = Some(TriggerKind::Slack);
                });
                let prompt = shell.automations.dialog.as_ref().unwrap().prompt.clone();
                prompt.update(cx, |input, cx| input.set_content("対応して", cx));
            })
        });
        cx.run_until_parked();
        for selector in [
            "automation-trigger-Slack",
            "automation-trigger-Webhook",
            "automation-trigger",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.insert_automation_variable("{{message}}", window, cx)
            })
        });
        cx.update(|_, cx| {
            let dialog = shell.read(cx).automations.dialog.as_ref().unwrap();
            assert_eq!(dialog.draft.prompt, "対応して{{message}}");
            assert_eq!(dialog.prompt.read(cx).content(), "対応して{{message}}");
            assert!(dialog.draft.trigger.is_external());
        });
        // Every kind lays out without a schedule's fields getting in.
        for kind in TriggerKind::CHOICES {
            cx.update(|_, cx| {
                shell.update(cx, |shell, cx| {
                    shell.update_automation_draft(cx, |draft| draft.trigger.kind = Some(kind))
                })
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("automation-trigger").is_some(), "{kind:?}");
        }
    }

    #[gpui::test]
    fn enabled_connectors_share_the_last_segment_and_offer_manifest_events(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window) = open_window(clock, Default::default(), cx);
        let project = open_fixture_project(&shell, &mut window);
        let mut view:super::PluginView=serde_json::from_value(serde_json::json!({
            "plugin":"repo.alerts","sha256":"a".repeat(64),"approved_sha256":"a".repeat(64),
            "trusted":true,"enabled":false,"settings":{},"secret_masks":{"key":"****"},"missing":[],
            "manifest":{"schema":1,"id":"alerts","name":"Alerts","kind":"connector","version":"1.0.0","chro":">=0.1.0",
            "connector":{"webhook":{"event":"/type","accept":["open"],"vars":{"ticket.title":"/title"},
            "signature":{"scheme":"hmac-sha256","header":"X-Signature","prefix":"","secret":"key"}}}}
        })).unwrap();
        assert!(!super::available_connector(&view));
        view.enabled = true;
        assert!(super::available_connector(&view));
        window.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_automation_create(
                    Some(super::AutomationSeed {
                        project_id: Some(project),
                        ..Default::default()
                    }),
                    window,
                    cx,
                );
                shell.automations.dialog.as_mut().unwrap().plugins = vec![view.clone()];
                shell.select_plugin(view.plugin.clone(), window, cx);
            })
        });
        window.run_until_parked();
        assert!(window.debug_bounds("automation-plugin").is_some());
        assert!(window
            .debug_bounds("automation-choice-PluginEvent")
            .is_some());
        window.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                view.plugin = "repo.other".into();
                shell
                    .automations
                    .dialog
                    .as_mut()
                    .unwrap()
                    .plugins
                    .push(view);
                cx.notify();
            })
        });
        window.run_until_parked();
        assert!(window
            .debug_bounds("automation-choice-Connectors")
            .is_some());
        assert!(window.debug_bounds("automation-plugin").is_none());
    }

    fn connection(
        workspace: &str,
        name: Option<&str>,
    ) -> backend_protocol::AutomationSlackConnection {
        backend_protocol::AutomationSlackConnection {
            workspace: workspace.into(),
            workspace_name: name.map(str::to_owned),
            has_bot_token: true,
            last_received_at: None,
        }
    }

    /// A Slack trigger offers the connected workspaces by name, takes the
    /// first until one is chosen, and connecting another from its menu
    /// opens the Slack dialog above, whose workspace it then takes.
    #[gpui::test]
    fn a_slack_trigger_picks_a_connected_workspace_by_name(cx: &mut gpui::TestAppContext) {
        use crate::automations::intake::TriggerKind;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.automations.connectors.apply(
                    Ok(vec![
                        connection("T04DEMO001", Some("Demo")),
                        connection("T1", Some("Acme")),
                    ]),
                    Ok(Vec::new()),
                );
                shell.open_automation_create(None, window, cx);
                shell.update_automation_draft(cx, |draft| {
                    draft.prompt = "対応して".into();
                    draft.trigger.kind = Some(TriggerKind::Slack);
                    draft.trigger.slack_channel = "eng-requests".into();
                });
                shell.toggle_automation_menu(super::DialogMenu::SlackWorkspace, cx);
            })
        });
        cx.run_until_parked();
        for selector in [
            "automation-choice-SlackWorkspace",
            "automation-choice-SlackWorkspace-0",
            "automation-choice-SlackWorkspace-1",
            // + 別のワークスペースを接続…
            "automation-choice-SlackWorkspace-2",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        assert!(cx.debug_bounds("automation-saved-SlackWorkspace").is_none());
        assert!(cx.debug_bounds("automation-slack-not-connected").is_none());
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.submit_automation_dialog(cx);
                let dialog = shell.automations.dialog.as_ref().unwrap();
                assert_eq!(
                    dialog.draft.trigger.slack_workspace, "T1",
                    "the first by name, Acme"
                );
            })
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                if let Some(dialog) = shell.automations.dialog.as_mut() {
                    dialog.saving = false;
                }
                shell.connect_slack_for_automation(window, cx);
            })
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("slack-app-create").is_some(),
            "the Slack dialog draws above the automation dialog"
        );
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let picks_for = shell.automations.dialog.as_ref().map(|d| d.generation);
                shell.slack_connected(connection("T2NEW", Some("Newco")), picks_for, cx);
                let dialog = shell.automations.dialog.as_ref().expect("still open");
                assert_eq!(dialog.draft.trigger.slack_workspace, "T2NEW");
            })
        });
    }

    /// With no workspace connected there is no ID to type: the line says so
    /// and offers to connect one.
    #[gpui::test]
    fn with_no_workspace_the_slack_trigger_offers_to_connect(cx: &mut gpui::TestAppContext) {
        use crate::automations::intake::TriggerKind;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell
                    .automations
                    .connectors
                    .apply(Ok(Vec::new()), Ok(Vec::new()));
                shell.open_automation_create(None, window, cx);
                shell.update_automation_draft(cx, |draft| {
                    draft.trigger.kind = Some(TriggerKind::Slack);
                });
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("automation-slack-not-connected").is_some());
        assert!(cx.debug_bounds("automation-slack-connect").is_some());
        assert!(cx
            .debug_bounds("automation-choice-SlackWorkspace")
            .is_none());
    }

    /// A new webhook shows its generated secret with copy and regenerate,
    /// and the create saves the secret to the keychain before the
    /// automation.
    #[gpui::test]
    fn a_new_webhook_saves_its_generated_secret_first(cx: &mut gpui::TestAppContext) {
        use crate::automations::intake::TriggerKind;
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = crate::shell::test_host::open_window_holding_requests(
            clock.clone(),
            "/automation-webhook-keys",
            cx,
        );
        let cx = &mut window_cx;
        // The startup feed brings the backend up before anything is asked.
        let settle = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..10 {
                let tick = std::time::Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.run_until_parked();
            }
        };
        settle(cx);
        let project = open_fixture_project(&shell, cx);
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_automation_create(None, window, cx);
                shell.update_automation_draft(cx, |draft| {
                    draft.prompt = "{{payload.title}} を調べて".into();
                    draft.trigger.kind = Some(TriggerKind::Webhook);
                    draft.project_id = Some(project);
                });
            })
        });
        settle(cx);
        assert_eq!(host.held_requests(), ["/rpc/automation-webhook-keys"]);
        host.answer_held_request(200, serde_json::json!([]));
        settle(cx);
        for selector in [
            "automation-webhook-secret",
            "automation-webhook-secret-copy",
            "automation-webhook-secret-regenerate",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        assert!(cx.debug_bounds("automation-saved-id-sentry").is_none());
        let first = cx.update(|_, cx| {
            let dialog = shell.read(cx).automations.dialog.as_ref().unwrap();
            let secret = dialog.draft.trigger.webhook_secret.clone().unwrap();
            assert!(secret.starts_with("whsec_"));
            assert_eq!(
                dialog
                    .input(super::DraftField::WebhookSecret)
                    .read(cx)
                    .content(),
                secret
            );
            secret
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.change_automation_webhook_secret(true, window, cx);
                shell.copy_automation_webhook_secret(cx);
            })
        });
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let dialog = shell.automations.dialog.as_ref().unwrap();
                let secret = dialog.draft.trigger.webhook_secret.clone().unwrap();
                assert_ne!(secret, first, "regenerated");
                assert_eq!(copied.as_deref(), Some(secret.as_str()));
                assert!(dialog.draft.trigger.webhook_key_id.starts_with("hook-"));
                shell.submit_automation_dialog(cx);
                assert!(shell.automations.dialog.as_ref().unwrap().saving);
            })
        });
        settle(cx);
        assert_eq!(
            host.held_requests(),
            ["/rpc/automation-webhook-keys"],
            "the secret is saved before the automation is created"
        );
        host.answer_held_request(204, serde_json::Value::Null);
        settle(cx);
        cx.update(|_, cx| {
            let dialog = shell.read(cx).automations.dialog.as_ref();
            assert!(
                dialog.is_some_and(|dialog| !dialog.saving),
                "the create ran next (and this host refuses it)"
            );
        });
    }

    /// Editing a webhook shows its saved secret masked; changing it opens
    /// the field, and undo goes back to the saved one.
    #[gpui::test]
    fn an_edited_webhook_shows_its_saved_secret_masked(cx: &mut gpui::TestAppContext) {
        use crate::automations::list::tests::{automation, id};
        use backend_protocol::{AutomationList, AutomationWebhookKey};
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let mut list = crate::automations::store::configured(AutomationList {
            automations: vec![automation()],
            quiet_session_ids: Vec::new(),
            session_runs: Vec::new(),
        });
        list.automations[0].settings.trigger = backend_protocol::AutomationTrigger::Webhook {
            key_id: "hook-3f9a".into(),
            payload_pointer: String::new(),
        };
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.automations.store.apply(list);
                shell.automations.connectors.apply(
                    Ok(Vec::new()),
                    Ok(vec![AutomationWebhookKey {
                        key_id: "hook-3f9a".into(),
                        masked_secret: "****3f9a".into(),
                        last_received_at: None,
                    }]),
                );
                shell.open_automation_edit(id(1), window, cx);
            })
        });
        cx.run_until_parked();
        for selector in [
            "automation-webhook-secret-saved",
            "automation-webhook-secret-change",
            "automation-webhook-secret-regenerate",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector} is drawn");
        }
        assert!(cx.debug_bounds("automation-webhook-secret").is_none());
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.change_automation_webhook_secret(false, window, cx);
                let dialog = shell.automations.dialog.as_ref().unwrap();
                assert_eq!(dialog.draft.trigger.webhook_secret.as_deref(), Some(""));
                assert_eq!(dialog.draft.trigger.webhook_key_id, "hook-3f9a");
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("automation-webhook-secret").is_some());
        assert!(cx.debug_bounds("automation-webhook-secret-keep").is_some());
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.keep_automation_webhook_secret(cx);
                let dialog = shell.automations.dialog.as_ref().unwrap();
                assert_eq!(dialog.draft.trigger.webhook_secret, None);
                assert!(dialog.draft.trigger.webhook_key_to_save().is_none());
            })
        });
    }
}

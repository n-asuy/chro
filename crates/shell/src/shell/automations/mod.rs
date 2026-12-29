//! Automations in the shell: the automations tab, the create/edit dialog
//! (a schedule or an external event as the trigger), the session header's
//! schedule chip, the conversation's run dividers and origin lines, holding
//! and releasing a sender's request, and the rules that keep quiet runs out
//! of the inbox.
//!
//! The list is the server's word: it is fetched once, again whenever a
//! session's run starts or ends, and after every change made here. So are
//! the Slack workspaces and webhook signing keys event triggers name: they
//! are fetched when Settings › Connections or the dialog first needs them,
//! and again after every change.

mod chip;
mod conversation;
mod dialog;
mod panel;
mod trigger_icon;

pub(super) use conversation::{AutomationTimelineRow, AutomationTimelineRows};
pub(super) use dialog::AutomationDialog;
pub(in crate::shell) use trigger_icon::{lock_icon, trigger_icon};

use std::collections::{HashMap, HashSet};

use crate::services::backend::Backend;
use backend_protocol::{
    Automation, AutomationId, AutomationRun, AutomationRunId, TaskId, UpdateAutomationRequest,
};

use super::*;
use crate::automations::format::FormatContext;
use crate::automations::read::automations_to_mark_read;
use crate::automations::store::{
    AutomationsState, Connector, ConnectorCredentials, QuietCheck, REFRESH_DEBOUNCE,
    SETTLE_ATTEMPTS, SETTLE_RETRY,
};
use crate::automations::timeline::session_timeline_runs;
use crate::task_notifications::TaskNotification;

/// What to tell the user once a session's ended run is known to be worth it.
#[derive(Clone)]
pub(super) enum Tell {
    Notification(TaskNotification),
    /// The edge capsule's completion flash.
    Flash,
}

struct PendingTell {
    task: TaskId,
    tell: Tell,
    attempt: u32,
}

#[derive(Default)]
pub(super) struct AutomationsUi {
    pub(super) store: AutomationsState,
    pub(super) dialog: Option<AutomationDialog>,
    /// The row whose action menu is open, and where it opened.
    pub(super) row_menu: Option<(AutomationId, Point<Pixels>)>,
    /// The session whose header chip popover is open.
    pub(super) chip_menu: Option<TaskId>,
    /// The automation the delete confirmation asks about.
    pub(super) deleting: Option<Automation>,
    /// Runs of each automation, newest first, as the detail route sends them.
    runs: HashMap<AutomationId, Vec<AutomationRun>>,
    runs_loading: HashSet<AutomationId>,
    /// Zone names the host clock gave, by zone and locale; `None` while
    /// asked, or when the host has none.
    zone_names: HashMap<(String, Locale), Option<String>>,
    /// Loads asked for while one was in flight: they run once more after it,
    /// so an older answer never replaces a newer one.
    runs_reload: HashSet<AutomationId>,
    /// Runs seen while running: they stay unfolded when they turn out quiet.
    pub(super) watched: HashSet<AutomationRunId>,
    /// Folded run rows the reader opened, by block key.
    pub(super) unfolded: HashSet<String>,
    /// Bumps whenever what the conversation shows of runs changes.
    pub(super) revision: u64,
    refresh_debounce: u64,
    pending_tells: Vec<PendingTell>,
    settle_scheduled: bool,
    /// Bumps with every dialog opened, so a save answers only its own.
    pub(super) dialog_generation: u64,
    /// The tab's rows and scroll position, derived again only when the
    /// list's revision moves. Rendering derives on a miss, hence the cell.
    tab_list: RefCell<Option<panel::AutomationTabList>>,
    /// Saved Slack workspaces and webhook signing keys.
    pub(super) connectors: ConnectorCredentials,
    /// A draw asked for the first fetch, which is about to start.
    connectors_scheduled: Cell<bool>,
}

/// How long a read mark the server refused waits before it is sent again.
const READ_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

impl ChroShell {
    pub(super) fn automation_context(&self, timezone: &str) -> FormatContext {
        let locale = self.locale();
        FormatContext::new(locale, timezone).with_zone_name(
            self.automations
                .zone_names
                .get(&(timezone.to_owned(), locale))
                .cloned()
                .flatten(),
        )
    }

    /// Asks the host clock for the names of `zones` in the current locale
    /// that are not known yet; a zone reads as its id until its name comes.
    pub(super) fn request_zone_names(
        &mut self,
        zones: impl IntoIterator<Item = String>,
        cx: &mut Context<Self>,
    ) {
        let locale = self.locale();
        for zone in zones {
            let key = (zone, locale);
            if self.automations.zone_names.contains_key(&key) {
                continue;
            }
            self.automations.zone_names.insert(key.clone(), None);
            let name = self
                .clock
                .timezone_name(key.0.clone(), locale.language_tag().to_owned());
            cx.spawn(async move |shell, cx| {
                let Ok(Some(name)) = name.await else {
                    return;
                };
                let _ = shell.update(cx, |shell, cx| {
                    shell.automations.zone_names.insert(key, Some(name));
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn session_automation(&self, task: TaskId) -> Option<&Automation> {
        self.automations.store.for_session(task)
    }

    /// Fetch the list now; a fetch in flight runs once more after it.
    pub(super) fn refresh_automations(&mut self, cx: &mut Context<Self>) {
        if self.automations.store.refresh_gate().begin() {
            self.fetch_automations(cx);
        }
    }

    fn fetch_automations(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            // Retried once the server is ready (`observe_automation_tasks`).
            self.automations.store.refresh_gate().finish();
            return;
        };
        let request = crate::automations::client::list(backend);
        cx.spawn(async move |shell, cx| {
            let result = request.await.map_err(|error| format!("{error:#}"));
            let _ = shell.update(cx, |shell, cx| {
                match result {
                    Ok(list) => {
                        shell.automations.store.apply(list);
                        let zones = shell
                            .automations
                            .store
                            .automations()
                            .iter()
                            .map(|automation| automation.timezone.clone())
                            .collect::<Vec<_>>();
                        shell.request_zone_names(zones, cx);
                    }
                    Err(error) => {
                        tracing::warn!(target: "automations", %error, "list failed");
                        shell.automations.store.fail(error);
                    }
                }
                let again = shell.automations.store.refresh_gate().finish();
                // A fetch asked for meanwhile is still to come: a run that
                // ended after this one started is judged by that answer.
                shell.after_automations_refresh(!again, cx);
                if again {
                    shell.fetch_automations(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Called with every task feed: refetch when a run started or ended
    /// somewhere, debounced so a run's start and end share one fetch.
    pub(super) fn observe_automation_tasks(&mut self, cx: &mut Context<Self>) {
        if self.backend().is_none() {
            return;
        }
        // Read marks change with every feed (this window's and others').
        self.hand_reads_to_server(cx);
        let first = !self.automations.store.loaded();
        if !self
            .automations
            .store
            .runs_changed(self.sessions.read(cx).backend_tasks())
            && !first
        {
            return;
        }
        if first {
            self.refresh_automations(cx);
            return;
        }
        self.automations.refresh_debounce = self.automations.refresh_debounce.wrapping_add(1);
        let generation = self.automations.refresh_debounce;
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(REFRESH_DEBOUNCE).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.automations.refresh_debounce == generation {
                    shell.refresh_automations(cx);
                }
            });
        })
        .detach();
    }

    fn after_automations_refresh(&mut self, settle: bool, cx: &mut Context<Self>) {
        self.hand_reads_to_server(cx);
        // A run started or ended: the open conversations' runs changed too.
        let loaded: Vec<AutomationId> = self.automations.runs.keys().copied().collect();
        for id in loaded {
            if self.automations.store.automation(id).is_some() {
                self.load_automation_runs(id, cx);
            } else {
                self.automations.runs.remove(&id);
            }
        }
        self.ensure_open_session_timelines(cx);
        self.automations.revision = self.automations.revision.wrapping_add(1);
        self.conversation_views.invalidate_row_projections();
        if settle {
            self.settle_pending_tells(cx);
        }
    }

    /// Mark read the unread automations whose reports the user has seen.
    /// Each set of runs is sent once.
    fn hand_reads_to_server(&mut self, cx: &mut Context<Self>) {
        let marks = automations_to_mark_read(
            self.automations.store.automations(),
            self.automations.store.session_runs(),
            |session| {
                crate::session_read_state::last_viewed_at(
                    &self.draft_ui_state,
                    &session.to_string(),
                )
                .and_then(|viewed| chrono::DateTime::parse_from_rfc3339(viewed).ok())
                .map(|viewed| viewed.with_timezone(&chrono::Utc))
            },
        );
        for mark in marks {
            if !self.automations.store.begin_read(&mark.key) {
                continue;
            }
            let key = mark.key.clone();
            self.automation_request(
                move |client| async move {
                    client
                        .mark_automation_read(mark.automation_id)
                        .await
                        .map(drop)
                },
                move |_shell, result, cx| {
                    if let Err(error) = result {
                        tracing::warn!(target: "automations", %error, "mark read failed");
                        cx.spawn(async move |shell, cx| {
                            cx.background_executor().timer(READ_RETRY).await;
                            let _ = shell.update(cx, |shell, _cx| {
                                shell.automations.store.forget_read(&key);
                            });
                        })
                        .detach();
                    }
                },
                cx,
            );
        }
    }

    /// Run one request against the server, then refetch the list either way.
    fn automation_request<R, F>(
        &mut self,
        request: impl FnOnce(Backend) -> F + 'static,
        done: impl FnOnce(&mut Self, Result<R, String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) where
        R: 'static,
        F: std::future::Future<Output = anyhow::Result<R>> + 'static,
    {
        let Some(backend) = self.backend() else {
            done(self, Err("server not ready".into()), cx);
            return;
        };
        let task = request(backend);
        cx.spawn(async move |shell, cx| {
            let result = task.await.map_err(|error| format!("{error:#}"));
            let _ = shell.update(cx, |shell, cx| {
                done(shell, result, cx);
                shell.refresh_automations(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn report_automation_failure(&mut self, error: &str, cx: &mut Context<Self>) {
        tracing::warn!(target: "automations", %error, "action failed");
        self.show_toast(self.text(T::AutomationActionFailed).into(), true, cx);
    }

    pub(super) fn run_automation_now(&mut self, id: AutomationId, cx: &mut Context<Self>) {
        let Some(name) = self
            .automations
            .store
            .automation(id)
            .map(|a| a.name.clone())
        else {
            return;
        };
        self.automation_request(
            move |client| async move { client.run_automation(id).await },
            move |shell, result, cx| match result {
                Ok(_) => {
                    let title = shell.text_with(T::AutomationRunStarted, &[("name", &name)]);
                    shell.show_toast(title, false, cx);
                }
                Err(error) => shell.report_automation_failure(&error, cx),
            },
            cx,
        );
    }

    pub(super) fn set_automation_enabled(
        &mut self,
        id: AutomationId,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let patch = backend_protocol::AutomationPatch {
            changes: UpdateAutomationRequest {
                enabled: Some(enabled),
                ..Default::default()
            },
            trigger: None,
            safety: None,
        };
        self.automation_request(
            move |client| crate::automations::client::update(client, id, patch),
            |shell, result, cx| {
                if let Err(error) = result {
                    shell.report_automation_failure(&error, cx);
                }
            },
            cx,
        );
    }

    /// Admit or turn down the request an automation holds for the owner's
    /// approval: its last run, while that run is held.
    pub(super) fn decide_automation_access(
        &mut self,
        id: AutomationId,
        approve: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.pending_automation_access(id) else {
            return;
        };
        self.automation_request(
            move |client| crate::automations::client::decide_access(client, id, run, approve),
            move |shell, result, cx| match result {
                Ok(run) => {
                    shell.automations.store.record_runs(vec![run]);
                }
                Err(error) => shell.report_automation_failure(&error, cx),
            },
            cx,
        );
    }

    /// The run of `id` held for the owner's approval, if its last run is.
    pub(super) fn pending_automation_access(&self, id: AutomationId) -> Option<AutomationRunId> {
        let run = self.automations.store.automation(id)?.last_run.as_ref()?;
        self.automations
            .store
            .origin(run.id)
            .is_some_and(|origin| origin.status == backend_protocol::IntakeStatus::AccessPending)
            .then_some(run.id)
    }

    pub(super) fn delete_automation(&mut self, id: AutomationId, cx: &mut Context<Self>) {
        self.automation_request(
            move |client| async move { client.delete_automation(id).await },
            |shell, result, cx| {
                if let Err(error) = result {
                    shell.report_automation_failure(&error, cx);
                }
            },
            cx,
        );
    }

    /// Opens the automations tab in the current layout, like Home.
    pub(super) fn open_automations(&mut self, cx: &mut Context<Self>) {
        self.workspace
            .layout
            .open_tab(TabKind::Automations, OpenTabOptions::default());
        if !self.automations.store.loaded() {
            self.refresh_automations(cx);
        }
        self.persist_workspace_ui();
        cx.notify();
    }

    pub(super) fn automations_tab_focused(&self) -> bool {
        self.workspace
            .layout
            .active_tab()
            .is_some_and(|tab| matches!(tab.kind, TabKind::Automations))
    }

    /// The runs of the session's automation that belong in its conversation,
    /// oldest first. `None` until they are loaded (the conversation then
    /// waits, so it is laid out once with its dividers) or when the session
    /// has no automation.
    pub(super) fn session_timeline(
        &self,
        task: TaskId,
    ) -> Option<(&Automation, Vec<AutomationRun>)> {
        let automation = self.session_automation(task)?;
        let runs = self.automations.runs.get(&automation.id)?;
        Some((automation, session_timeline_runs(automation, runs, task)))
    }

    /// Whether the conversation should wait for its automation's runs.
    pub(super) fn session_timeline_loading(&self, task: TaskId) -> bool {
        self.session_automation(task).is_some_and(|automation| {
            self.automations.store.run_for_session(task).is_some()
                && !self.automations.runs.contains_key(&automation.id)
        })
    }

    /// Load the runs of every open session tab's automation.
    pub(super) fn ensure_open_session_timelines(&mut self, cx: &mut Context<Self>) {
        let tasks: Vec<TaskId> = self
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
            .collect();
        for task in tasks {
            self.ensure_session_timeline(task, cx);
            // A run seen running in an open conversation stays where it is
            // when it turns out quiet, so nothing folds away under the reader.
            let running: Vec<AutomationRunId> = self
                .session_timeline(task)
                .map(|(_, runs)| {
                    runs.iter()
                        .filter(|run| run.outcome == backend_protocol::AutomationOutcome::Running)
                        .map(|run| run.id)
                        .collect()
                })
                .unwrap_or_default();
            self.automations.watched.extend(running);
        }
    }

    /// Start loading a session's automation runs if they are not loaded yet.
    pub(super) fn ensure_session_timeline(&mut self, task: TaskId, cx: &mut Context<Self>) {
        let Some(id) = self
            .session_automation(task)
            .map(|automation| automation.id)
        else {
            return;
        };
        if !self.automations.runs.contains_key(&id) && !self.automations.runs_loading.contains(&id)
        {
            self.load_automation_runs(id, cx);
        }
    }

    fn load_automation_runs(&mut self, id: AutomationId, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        if !self.automations.runs_loading.insert(id) {
            self.automations.runs_reload.insert(id);
            return;
        }
        let request = crate::automations::client::detail(backend, id);
        cx.spawn(async move |shell, cx| {
            let result = request.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.automations.runs_loading.remove(&id);
                match result {
                    Ok(detail) => {
                        let runs = shell.automations.store.record_runs(detail.runs);
                        shell.automations.runs.insert(id, runs);
                    }
                    failure => {
                        tracing::warn!(target: "automations", ?failure, "runs failed to load");
                        // Shown without dividers rather than not at all.
                        shell.automations.runs.entry(id).or_default();
                    }
                }
                if shell.automations.runs_reload.remove(&id) {
                    shell.load_automation_runs(id, cx);
                } else {
                    // Runs that were running when the conversation was open
                    // keep their place once they settle.
                    shell.ensure_open_session_timelines(cx);
                }
                shell.automations.revision = shell.automations.revision.wrapping_add(1);
                shell.conversation_views.invalidate_row_projections();
                cx.notify();
            });
        })
        .detach();
    }

    /// Tell the user that a session's run ended, unless it was an
    /// automation's run that stays out of the inbox. An ordinary session is
    /// told at once; for an automation's it takes asking the server how the
    /// run came out.
    pub(super) fn tell_unless_quiet(&mut self, task: TaskId, tell: Tell, cx: &mut Context<Self>) {
        if self.automations.store.tells_at_once() {
            self.deliver_tell(tell, task, cx);
            return;
        }
        self.automations.pending_tells.push(PendingTell {
            task,
            tell,
            attempt: 0,
        });
        self.refresh_automations(cx);
    }

    fn settle_pending_tells(&mut self, cx: &mut Context<Self>) {
        let pending = std::mem::take(&mut self.automations.pending_tells);
        for mut entry in pending {
            entry.attempt += 1;
            match self
                .automations
                .store
                .quiet_check(entry.task, entry.attempt)
            {
                QuietCheck::Tell => self.deliver_tell(entry.tell, entry.task, cx),
                QuietCheck::Quiet => {}
                QuietCheck::Wait => self.automations.pending_tells.push(entry),
            }
        }
        if self.automations.pending_tells.is_empty() || self.automations.settle_scheduled {
            return;
        }
        debug_assert!(self
            .automations
            .pending_tells
            .iter()
            .all(|entry| entry.attempt < SETTLE_ATTEMPTS));
        self.automations.settle_scheduled = true;
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(SETTLE_RETRY).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.automations.settle_scheduled = false;
                shell.refresh_automations(cx);
            });
        })
        .detach();
    }

    fn deliver_tell(&mut self, tell: Tell, task: TaskId, cx: &mut Context<Self>) {
        match tell {
            Tell::Notification(notification) => self.deliver_task_notification(notification, cx),
            Tell::Flash => {
                self.edge.flash(task);
                cx.notify();
            }
        }
    }
}

// -- Connector credentials ----------------------------------------------------

impl ChroShell {
    /// Fetch the saved workspaces and keys once, the first time a surface
    /// showing them draws.
    pub(super) fn ensure_automation_connectors(&self, cx: &mut Context<Self>) {
        if self.automations.connectors.loaded()
            || self.automations.connectors_scheduled.replace(true)
        {
            return;
        }
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, cx| shell.refresh_automation_connectors(cx));
        });
    }

    /// Fetch both lists now; a fetch in flight runs once more after it.
    pub(super) fn refresh_automation_connectors(&mut self, cx: &mut Context<Self>) {
        if self.automations.connectors.refresh_gate().begin() {
            self.fetch_automation_connectors(cx);
        }
    }

    fn fetch_automation_connectors(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            // The next draw asks again.
            self.automations.connectors.refresh_gate().finish();
            self.automations.connectors_scheduled.set(false);
            return;
        };
        let slack = crate::automations::client::slack_connections(backend.clone());
        let keys = crate::automations::client::webhook_keys(backend);
        cx.spawn(async move |shell, cx| {
            let (slack, keys) = futures::join!(slack, keys);
            let reason = |error: anyhow::Error| {
                let error = format!("{error:#}");
                tracing::warn!(target: "automations", %error, "connector list failed");
                error
            };
            let (slack, keys) = (slack.map_err(reason), keys.map_err(reason));
            let _ = shell.update(cx, |shell, cx| {
                shell.automations.connectors.apply(slack, keys);
                if shell.automations.connectors.refresh_gate().finish() {
                    shell.fetch_automation_connectors(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget a saved workspace or key, then fetch both lists again.
    pub(super) fn remove_automation_connector(
        &mut self,
        connector: Connector,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend() else {
            return;
        };
        if !self.automations.connectors.begin_removal(connector.clone()) {
            return;
        }
        cx.notify();
        let request = crate::automations::client::delete_connector(backend, connector.clone());
        cx.spawn(async move |shell, cx| {
            let result = request.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.automations.connectors.finish_removal(&connector);
                if let Err(error) = result {
                    shell.report_automation_failure(&format!("{error:#}"), cx);
                }
                shell.refresh_automation_connectors(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

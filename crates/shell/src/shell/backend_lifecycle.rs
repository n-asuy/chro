//! What quitting and updating do to running sessions, as the window shows
//! it: the confirmation ⌘Q opens while sessions run, and the quiet notice at
//! the foot of the sidebar while an update waits for running sessions to
//! finish (with its "Restart Now" confirmation). The words stay the user's:
//! no addresses, process IDs or names of internal processes.

use super::settings::{
    app_version, backend_button, checkbox_mark, resident_control, ControlStyle, QuitConfirm,
    ResidentDialog,
};
use super::*;
use crate::backend_control::{
    drain_notice, elapsed_label, plan_quit, QuitBehavior, QuitPlan, QuitScope, RunningSession,
};
use ui_core::host::{Lifecycle, Platform};

/// Rows the quit confirmation names before it counts the rest.
const QUIT_ROWS: usize = 6;
const QUIT_DIALOG_TOP: f32 = 150.0;
/// Wide enough for the sheet's three buttons on one row.
const QUIT_DIALOG_WIDTH: f32 = 480.0;
const POPOVER_WIDTH: f32 = 330.0;

/// Sends ⌘Q (and ⌥⌘Q) to the window it was pressed in before the host's
/// quit binding sees it, so the window can ask first or decide what the quit
/// ends. A window that leaves the quit to the host lets the key through.
pub(super) fn intercept_quit_keys(cx: &mut App) {
    cx.intercept_keystrokes(|event, window, cx| {
        if host::platform() != Platform::Mac {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if !keystroke.key.eq_ignore_ascii_case("q")
            || !modifiers.platform
            || modifiers.control
            || modifiers.shift
            || modifiers.function
        {
            return;
        }
        let Some(Some(shell)) = window.root::<ChroShell>() else {
            return;
        };
        let handled = shell.update(cx, |shell, cx| {
            shell.request_quit(modifiers.alt, window, cx)
        });
        if handled {
            cx.stop_propagation();
        }
    })
    .detach();
}

impl ChroShell {
    /// The sessions running now, longest running first: what the quit
    /// sheet and the menu bar list.
    pub fn running_sessions(&self, cx: &App) -> Vec<RunningSession> {
        let now = self.utc_now();
        let mut sessions = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| task.archived_at.is_none() && self.session_activity(task, cx).is_busy())
            .map(|task| RunningSession {
                task_id: task.id.to_string(),
                title: if task.title.is_empty() {
                    self.text(T::SessionUnresolved).to_owned()
                } else {
                    task.title.clone()
                },
                elapsed_seconds: u64::try_from((now - task.updated_at).num_seconds()).unwrap_or(0),
            })
            .collect::<Vec<_>>();
        sessions.sort_by_key(|session| std::cmp::Reverse(session.elapsed_seconds));
        sessions
    }

    /// ⌘Q (⌥⌘Q with `stop_all`): `true` when the window handled it, by
    /// asking or by quitting with the scope the preferences give.
    pub(super) fn request_quit(
        &mut self,
        stop_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.resident.quit_confirm.is_some() {
            return true;
        }
        let running = self.running_sessions(cx);
        let preferences = host::ShellHost::backend(cx).preferences();
        match plan_quit(
            &preferences,
            self.resident.resident(),
            running.len(),
            stop_all,
        ) {
            QuitPlan::Default => false,
            QuitPlan::Quit(scope) => {
                self.quit_resident(scope, cx);
                true
            }
            QuitPlan::Confirm => {
                self.resident.quit_confirm = Some(QuitConfirm {
                    sessions: running,
                    dont_ask: false,
                });
                self.focus_resident_overlay(window, cx);
                cx.notify();
                true
            }
        }
    }

    /// Tells the hook what the quit ends, then asks the host to quit.
    pub(super) fn quit_resident(&mut self, scope: QuitScope, cx: &mut Context<Self>) {
        self.resident.quit_confirm = None;
        let prepare = host::ShellHost::backend(cx).prepare_quit(scope);
        cx.spawn(async move |shell, cx| {
            if let Err(error) = prepare.await {
                tracing::warn!(%error, "backend quit preparation failed");
            }
            let Ok(quit) = shell.update(cx, |shell, _cx| shell.host.lifecycle(Lifecycle::Quit))
            else {
                return;
            };
            if let Err(error) = quit.await {
                tracing::warn!(%error, "quit request failed");
            }
        })
        .detach();
        cx.notify();
    }

    /// Starts a new chat in this window, as ⌘N does: the menu bar's New
    /// Chat.
    pub fn start_new_chat(&mut self, cx: &mut Context<Self>) {
        self.open_general_chat(cx);
    }

    /// Quit from the confirmation's default button: the UI only. "Don't ask
    /// again" first makes continuing in the background the quit behavior.
    fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.resident.quit_confirm.take() else {
            return;
        };
        if confirm.dont_ask {
            self.resident.preferences.quit_behavior = QuitBehavior::KeepRunning;
            let save =
                host::ShellHost::backend(cx).set_preferences(self.resident.preferences.clone());
            cx.spawn(async move |shell, cx| {
                if let Err(error) = save.await {
                    tracing::warn!(%error, "quit behavior not saved");
                }
                let _ = shell.update(cx, |shell, cx| shell.quit_resident(QuitScope::Ui, cx));
            })
            .detach();
        } else {
            self.quit_resident(QuitScope::Ui, cx);
        }
    }

    /// The quit and update controls; `false` when `control` is not one.
    pub(super) fn handle_resident_lifecycle_control(
        &mut self,
        control: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match control {
            "backend.quit:quit" => self.confirm_quit(cx),
            "backend.quit:stop-all" => self.quit_resident(QuitScope::UiAndBackend, cx),
            "backend.quit:cancel" => {
                self.resident.quit_confirm = None;
                cx.notify();
            }
            "backend.quit:dont-ask" => {
                if let Some(confirm) = self.resident.quit_confirm.as_mut() {
                    confirm.dont_ask = !confirm.dont_ask;
                    cx.notify();
                }
            }
            "backend.drain:restart-now" => {
                self.resident.restart_confirm = true;
                self.focus_resident_overlay(window, cx);
                cx.notify();
            }
            "backend.drain:details" => {
                self.open_settings(cx);
                self.set_settings_section(crate::settings_view::SettingsSection::Developer, cx);
            }
            "backend.restart:confirm" => self.restart_resident_backend_now(cx),
            "backend.restart:cancel" => {
                self.resident.restart_confirm = false;
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    // -- Quit confirmation --------------------------------------------------

    pub(super) fn resident_quit_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(confirm) = self.resident.quit_confirm.as_ref() else {
            return div().into_any_element();
        };
        let count = confirm.sessions.len();
        let title = if count == 1 {
            self.text(T::BackendQuitConfirmTitleOne).to_owned()
        } else {
            self.text_with(
                T::BackendQuitConfirmTitleMany,
                &[("count", &count.to_string())],
            )
        };
        let description = match self
            .resident
            .status()
            .and_then(|status| status.remote_host())
        {
            Some(host) => self.text_with(T::BackendQuitConfirmDescriptionRemote, &[("host", host)]),
            None => self.text(T::BackendQuitConfirmDescription).to_owned(),
        };
        let locale = self.locale();
        let rows = confirm
            .sessions
            .iter()
            .take(QUIT_ROWS)
            .map(|session| {
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .text_size(px(12.5))
                    .line_height(px(19.0))
                    .child(crate::icons::spinner(14.0, p::blue()))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(p::text())
                            .child(session.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(p::quiet_text())
                            .child(elapsed_label(session.elapsed_seconds, locale)),
                    )
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let more = count.saturating_sub(QUIT_ROWS);
        let body = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(12.0))
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(p::card_border())
                    .children(rows)
                    .when(more > 0, |list| {
                        list.child(
                            div()
                                .py(px(7.0))
                                .text_size(px(12.0))
                                .text_color(p::quiet_text())
                                .child(self.text_with(
                                    T::BackendQuitMore,
                                    &[("count", &more.to_string())],
                                )),
                        )
                    }),
            )
            .child(
                self.laid_out_for(
                    vec!["backend.quit:dont-ask".into()],
                    div()
                        .id("backend-quit-dont-ask")
                        .mb(px(16.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(p::tree_text())
                        .on_click(resident_control!(cx, "backend.quit:dont-ask"))
                        .child(checkbox_mark(confirm.dont_ask))
                        .child(self.text(T::BackendQuitDontAsk)),
                ),
            )
            .into_any_element();
        let actions = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(self.laid_out_for(
                vec!["backend.quit:stop-all".into()],
                backend_button(
                    "backend-quit-stop-all",
                    self.text(T::BackendQuitStopAll),
                    None,
                    ControlStyle::Danger,
                    true,
                    resident_control!(cx, "backend.quit:stop-all"),
                ),
            ))
            .child(div().flex_1())
            .child(self.laid_out_for(
                vec!["backend.quit:cancel".into()],
                backend_button(
                    "backend-quit-cancel",
                    self.text(T::CancelButtonLabel),
                    None,
                    ControlStyle::Outline,
                    true,
                    resident_control!(cx, "backend.quit:cancel"),
                ),
            ))
            .child(
                self.laid_out_for(
                    vec!["backend.quit:quit".into()],
                    backend_button(
                        "backend-quit-confirm",
                        self.text(T::BackendQuit),
                        None,
                        ControlStyle::Primary,
                        true,
                        resident_control!(cx, "backend.quit:quit"),
                    )
                    // Return runs this button.
                    .child(div().text_size(px(12.0)).opacity(0.75).child("↩")),
                ),
            )
            .into_any_element();
        self.resident_dialog(
            ResidentDialog {
                id: "backend-quit",
                top: QUIT_DIALOG_TOP,
                width: QUIT_DIALOG_WIDTH,
                title: title.into(),
                description: description.into(),
                cancel: "backend.quit:cancel",
                confirm: "backend.quit:quit",
            },
            Some(body),
            actions,
            cx,
        )
    }

    // -- Update wait --------------------------------------------------------

    /// The foot of the sidebar while the backend drains before a restart.
    pub(super) fn resident_drain_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = drain_notice(self.resident.status()?, &app_version())?;
        let count = notice.running.to_string();
        let text = match (&notice.target_version, notice.running) {
            (Some(version), 1) => self.text_with(T::BackendDrainUpdateOne, &[("version", version)]),
            (Some(version), _) => self.text_with(
                T::BackendDrainUpdateMany,
                &[("version", version), ("count", &count)],
            ),
            (None, 1) => self.text(T::BackendDrainRestartOne).to_owned(),
            (None, _) => self.text_with(T::BackendDrainRestartMany, &[("count", &count)]),
        };
        let link = |id: &'static str, control: &'static str, label: &'static str, quiet: bool| {
            self.laid_out_for(
                vec![control.into()],
                div()
                    .id(id)
                    .focusable()
                    .tab_stop(true)
                    .focus_visible(p::focus_ring_style)
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .when(quiet, |link| link.text_color(p::muted()))
                    .when(!quiet, |link| {
                        link.text_color(p::blue())
                            .font_weight(gpui::FontWeight::MEDIUM)
                    })
                    .hover(|style| style.opacity(0.8))
                    .on_click(resident_control!(cx, control))
                    .child(label),
            )
        };
        let mark = div()
            .flex_none()
            .mt(px(1.0))
            .size(px(15.0))
            .rounded_full()
            .border_1()
            .border_color(p::blue())
            .flex()
            .items_center()
            .justify_center()
            .child(icon("arrow-up", 10.0, p::blue()));
        Some(
            div()
                .flex_none()
                .relative()
                .px(px(SIDEBAR_INSET_X + 2.0))
                .pt(px(8.0))
                .pb(px(10.0))
                .child(
                    div()
                        .id("backend-drain-notice")
                        .flex()
                        .items_start()
                        .gap(px(9.0))
                        .px(px(10.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::surface_secondary())
                        .text_size(px(12.0))
                        .line_height(px(18.5))
                        .text_color(p::tree_text())
                        .child(mark)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(text)
                                .child(
                                    div()
                                        .mt(px(6.0))
                                        .flex()
                                        .gap(px(12.0))
                                        .child(link(
                                            "backend-drain-restart-now",
                                            "backend.drain:restart-now",
                                            self.text(T::BackendRestartNow),
                                            false,
                                        ))
                                        .child(link(
                                            "backend-drain-details",
                                            "backend.drain:details",
                                            self.text(T::BackendDetails),
                                            true,
                                        )),
                                ),
                        ),
                )
                .when(self.resident.restart_confirm, |foot| {
                    foot.child(
                        div()
                            .absolute()
                            .left(px(SIDEBAR_INSET_X + 2.0))
                            .top(px(0.0))
                            .child(
                                gpui::deferred(
                                    anchored()
                                        .anchor(gpui::Anchor::BottomLeft)
                                        .snap_to_window_with_margin(px(8.0))
                                        .child(self.resident_restart_popover(notice.running, cx)),
                                )
                                .with_priority(60),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    fn resident_restart_popover(&self, running: u32, cx: &mut Context<Self>) -> AnyElement {
        let title = if running == 1 {
            self.text(T::BackendRestartNowTitleOne).to_owned()
        } else {
            self.text_with(
                T::BackendRestartNowTitleMany,
                &[("count", &running.to_string())],
            )
        };
        let focus = self.resident.focus.clone();
        div()
            .id("backend-restart-popover")
            .when_some(focus, |popover, focus| popover.track_focus(&focus))
            .occlude()
            .w(px(POPOVER_WIDTH))
            .p(px(14.0))
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow(p::popover_shadows())
            .on_mouse_down_out(
                cx.surface_listener(|shell, _event: &MouseDownEvent, window, cx| {
                    shell.handle_resident_lifecycle_control("backend.restart:cancel", window, cx);
                }),
            )
            .on_key_down(
                cx.surface_listener(|shell, event: &KeyDownEvent, window, cx| {
                    let control = match event.keystroke.key.as_str() {
                        "escape" => "backend.restart:cancel",
                        "enter" => "backend.restart:confirm",
                        _ => return,
                    };
                    cx.stop_propagation();
                    shell.handle_resident_lifecycle_control(control, window, cx);
                }),
            )
            .child(
                div()
                    .mb(px(6.0))
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p::text())
                    .child(title),
            )
            .child(
                div()
                    .mb(px(12.0))
                    .text_size(px(12.0))
                    .line_height(px(20.0))
                    .text_color(p::muted())
                    .child(self.text(T::BackendRestartNowDescription)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(self.laid_out_for(
                        vec!["backend.restart:cancel".into()],
                        backend_button(
                            "backend-restart-cancel",
                            self.text(T::CancelButtonLabel),
                            None,
                            ControlStyle::Outline,
                            true,
                            resident_control!(cx, "backend.restart:cancel"),
                        ),
                    ))
                    .child(self.laid_out_for(
                        vec!["backend.restart:confirm".into()],
                        backend_button(
                            "backend-restart-confirm",
                            self.text(T::BackendStopAndRestart),
                            None,
                            ControlStyle::DangerFill,
                            !self.resident.busy,
                            resident_control!(cx, "backend.restart:confirm"),
                        ),
                    )),
            )
            .into_any_element()
    }

    // -- Accessibility ------------------------------------------------------

    /// The quit confirmation, the stop confirmation and the restart
    /// confirmation, while open.
    pub(super) fn append_resident_overlays_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        root: accesskit::NodeId,
        width: f64,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};
        use accesskit::Role;

        let dialog = |tree: &mut crate::accessibility::SnapshotBuilder,
                      key: &str,
                      title: String,
                      top: f64,
                      dialog_width: f32,
                      buttons: &[(&str, String, &str)]| {
            let dialog_width = f64::from(dialog_width);
            let left = ((width - dialog_width) / 2.0).max(0.0);
            let dialog = tree.add_modal_container(
                root,
                key.to_owned(),
                Role::AlertDialog,
                title,
                LogicalRect::new(left, top, dialog_width, 260.0),
            );
            for (index, (suffix, label, control)) in buttons.iter().enumerate() {
                tree.add_button(
                    dialog,
                    format!("{key}.{suffix}"),
                    label.clone(),
                    LogicalRect::new(left + 20.0 + index as f64 * 120.0, top + 220.0, 110.0, 28.0),
                    *control,
                    NodeState::default(),
                );
            }
        };
        if self.resident.quit_confirm.is_some() {
            dialog(
                tree,
                "overlay.backend-quit",
                self.text(T::BackendQuit).to_owned(),
                f64::from(QUIT_DIALOG_TOP),
                QUIT_DIALOG_WIDTH,
                &[
                    (
                        "stop-all",
                        self.text(T::BackendQuitStopAll).to_owned(),
                        "backend.quit:stop-all",
                    ),
                    (
                        "dont-ask",
                        self.text(T::BackendQuitDontAsk).to_owned(),
                        "backend.quit:dont-ask",
                    ),
                    (
                        "cancel",
                        self.text(T::CancelButtonLabel).to_owned(),
                        "backend.quit:cancel",
                    ),
                    (
                        "quit",
                        self.text(T::BackendQuit).to_owned(),
                        "backend.quit:quit",
                    ),
                ],
            );
            tree.set_focus("overlay.backend-quit.quit");
        }
        if self.resident.stop_confirm {
            dialog(
                tree,
                "overlay.backend-stop",
                self.text(T::BackendStopTitle).to_owned(),
                200.0,
                super::settings::DIALOG_WIDTH,
                &[
                    (
                        "cancel",
                        self.text(T::CancelButtonLabel).to_owned(),
                        "backend.stop:cancel",
                    ),
                    (
                        "confirm",
                        self.text(T::BackendStop).to_owned(),
                        "backend.stop:confirm",
                    ),
                ],
            );
            tree.set_focus("overlay.backend-stop.cancel");
        }
        if self.resident.restart_confirm {
            dialog(
                tree,
                "overlay.backend-restart",
                self.text(T::BackendRestartNow).to_owned(),
                300.0,
                POPOVER_WIDTH,
                &[
                    (
                        "cancel",
                        self.text(T::CancelButtonLabel).to_owned(),
                        "backend.restart:cancel",
                    ),
                    (
                        "confirm",
                        self.text(T::BackendStopAndRestart).to_owned(),
                        "backend.restart:confirm",
                    ),
                ],
            );
            tree.set_focus("overlay.backend-restart.cancel");
        }
        if self.resident_drain_visible() {
            tree.add_button(
                root,
                "sidebar.backend-drain.restart-now",
                self.text(T::BackendRestartNow),
                LogicalRect::new(16.0, 600.0, 80.0, 20.0),
                "backend.drain:restart-now",
                NodeState::default(),
            );
            tree.add_button(
                root,
                "sidebar.backend-drain.details",
                self.text(T::BackendDetails),
                LogicalRect::new(110.0, 600.0, 40.0, 20.0),
                "backend.drain:details",
                NodeState::default(),
            );
        }
    }

    /// The update notice is at the foot of the sidebar.
    pub(super) fn resident_drain_visible(&self) -> bool {
        self.resident
            .status()
            .is_some_and(|status| drain_notice(status, &app_version()).is_some())
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::backend_control::{BackendHost, BackendPhase, InMemoryBackend, PreviewScenario};
    use crate::shell::host::{ManualClock, ShellHost};
    use crate::shell::session::optimistic_new_task_row;
    use crate::shell::test_host::open_window;

    fn window(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<ChroShell>,
        gpui::VisualTestContext,
        Rc<ManualClock>,
    ) {
        let clock = Rc::new(ManualClock::new());
        let (shell, window_cx) = open_window(clock.clone(), Default::default(), cx);
        (shell, window_cx, clock)
    }

    /// Installs `backend` as the host's hook and lets the window read it.
    fn attach(
        shell: &gpui::Entity<ChroShell>,
        backend: Rc<InMemoryBackend>,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            ShellHost::install_backend(cx, backend);
            shell.update(cx, |shell, cx| shell.refresh_resident_backend(cx));
        });
        cx.run_until_parked();
    }

    fn preview(scenario: PreviewScenario, clock: &Rc<ManualClock>) -> Rc<InMemoryBackend> {
        Rc::new(InMemoryBackend::preview(
            scenario,
            clock.clone(),
            env!("CARGO_PKG_VERSION"),
        ))
    }

    /// Lists `titles` as running sessions, started `minutes` ago.
    fn run_sessions(
        shell: &gpui::Entity<ChroShell>,
        titles: &[(&str, i64)],
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let now = shell.utc_now();
                let project = backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(1));
                let tasks = titles
                    .iter()
                    .enumerate()
                    .map(|(index, (title, minutes))| {
                        let mut task = optimistic_new_task_row(
                            TabId(uuid::Uuid::from_u128(100 + index as u128)),
                            project,
                            (*title).to_owned(),
                            now - chrono::Duration::minutes(*minutes),
                        );
                        task.status = backend_protocol::TaskStatus::InProgress;
                        task
                    })
                    .collect::<Vec<_>>();
                shell
                    .sessions
                    .update(cx, |sessions, cx| sessions.list_tasks(tasks, cx));
            })
        });
        cx.run_until_parked();
    }

    fn request_quit(
        shell: &gpui::Entity<ChroShell>,
        stop_all: bool,
        cx: &mut gpui::VisualTestContext,
    ) -> bool {
        let handled = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.request_quit(stop_all, window, cx))
        });
        cx.run_until_parked();
        handled
    }

    fn control(shell: &gpui::Entity<ChroShell>, name: &str, cx: &mut gpui::VisualTestContext) {
        let handled = cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.handle_resident_backend_control(name, window, cx)
            })
        });
        assert!(handled, "{name} is a backend control");
        cx.run_until_parked();
    }

    fn status(
        shell: &gpui::Entity<ChroShell>,
        cx: &mut gpui::VisualTestContext,
    ) -> Option<crate::backend_control::BackendStatus> {
        cx.update(|_, cx| shell.read(cx).resident.status().cloned())
    }

    #[gpui::test]
    fn quit_is_left_to_the_host_without_a_resident_backend(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, _clock) = window(cx);
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.refresh_resident_backend(cx)));
        cx.run_until_parked();
        run_sessions(&shell, &[("Long task", 14)], &mut cx);
        assert_eq!(status(&shell, &mut cx), None);
        assert!(!request_quit(&shell, false, &mut cx));
        assert!(!request_quit(&shell, true, &mut cx));
        assert!(cx.update(|_, cx| shell.read(cx).resident.quit_confirm.is_none()));
    }

    #[gpui::test]
    fn quit_asks_while_sessions_run_and_remembers_dont_ask(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        let backend = preview(PreviewScenario::Resident, &clock);
        attach(&shell, backend.clone(), &mut cx);

        // Nothing runs: the UI closes without asking, leaving the backend.
        assert!(request_quit(&shell, false, &mut cx));
        assert_eq!(backend.prepared_quit(), Some(QuitScope::Ui));

        run_sessions(
            &shell,
            &[
                ("drain E2E", 6),
                ("parent_watch", 14),
                ("attach record", 11),
            ],
            &mut cx,
        );
        assert!(request_quit(&shell, false, &mut cx));
        let confirm = cx
            .update(|_, cx| shell.read(cx).resident.quit_confirm.clone())
            .expect("the confirmation opens");
        let titles = confirm
            .sessions
            .iter()
            .map(|session| (session.title.as_str(), session.elapsed_seconds / 60))
            .collect::<Vec<_>>();
        assert_eq!(
            titles,
            [
                ("parent_watch", 14),
                ("attach record", 11),
                ("drain E2E", 6)
            ]
        );
        // A second ⌘Q while it is open does nothing more.
        assert!(request_quit(&shell, false, &mut cx));

        control(&shell, "backend.quit:cancel", &mut cx);
        assert!(cx.update(|_, cx| shell.read(cx).resident.quit_confirm.is_none()));

        assert!(request_quit(&shell, false, &mut cx));
        control(&shell, "backend.quit:dont-ask", &mut cx);
        control(&shell, "backend.quit:quit", &mut cx);
        assert_eq!(
            backend.preferences().quit_behavior,
            QuitBehavior::KeepRunning
        );
        assert_eq!(backend.prepared_quit(), Some(QuitScope::Ui));

        // Asked not to, ⌘Q now quits the UI at once.
        assert!(request_quit(&shell, false, &mut cx));
        assert!(cx.update(|_, cx| shell.read(cx).resident.quit_confirm.is_none()));
    }

    #[gpui::test]
    fn stopping_everything_quits_without_asking(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        let backend = preview(PreviewScenario::Resident, &clock);
        attach(&shell, backend.clone(), &mut cx);
        run_sessions(&shell, &[("Long task", 14)], &mut cx);

        assert!(request_quit(&shell, true, &mut cx));
        assert_eq!(backend.prepared_quit(), Some(QuitScope::UiAndBackend));

        assert!(request_quit(&shell, false, &mut cx));
        control(&shell, "backend.quit:stop-all", &mut cx);
        assert_eq!(backend.prepared_quit(), Some(QuitScope::UiAndBackend));

        control(&shell, "settings.background-quit:stop-all", &mut cx);
        assert_eq!(backend.preferences().quit_behavior, QuitBehavior::StopAll);
        assert!(request_quit(&shell, false, &mut cx));
        assert!(cx.update(|_, cx| shell.read(cx).resident.quit_confirm.is_none()));
        assert_eq!(backend.prepared_quit(), Some(QuitScope::UiAndBackend));
    }

    #[gpui::test]
    fn the_stop_confirmation_names_and_interrupts_the_running_turns(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        attach(&shell, preview(PreviewScenario::Resident, &clock), &mut cx);
        control(&shell, "settings.local-runtime:stop", &mut cx);
        assert!(cx.update(|_, cx| shell.read(cx).resident.stop_confirm));
        control(&shell, "backend.stop:cancel", &mut cx);
        assert_eq!(
            status(&shell, &mut cx).map(|status| status.phase()),
            Some(BackendPhase::Running)
        );

        control(&shell, "settings.local-runtime:stop", &mut cx);
        control(&shell, "backend.stop:confirm", &mut cx);
        let stopped = status(&shell, &mut cx).expect("still attached");
        assert_eq!(
            (stopped.phase(), stopped.running_turns),
            (BackendPhase::Stopped, 0)
        );

        // Start brings it back.
        control(&shell, "settings.local-runtime:restart", &mut cx);
        assert_eq!(
            status(&shell, &mut cx).map(|status| status.phase()),
            Some(BackendPhase::Running)
        );
    }

    #[gpui::test]
    fn the_update_wait_shows_until_restart_now_moves_the_backend(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        attach(
            &shell,
            preview(PreviewScenario::AfterUpdate, &clock),
            &mut cx,
        );
        assert!(cx.update(|_, cx| shell.read(cx).resident_drain_visible()));

        control(&shell, "backend.drain:restart-now", &mut cx);
        assert!(cx.update(|_, cx| shell.read(cx).resident.restart_confirm));
        control(&shell, "backend.restart:cancel", &mut cx);
        assert!(cx.update(|_, cx| !shell.read(cx).resident.restart_confirm));
        assert!(cx.update(|_, cx| shell.read(cx).resident_drain_visible()));

        control(&shell, "backend.drain:restart-now", &mut cx);
        control(&shell, "backend.restart:confirm", &mut cx);
        let status = status(&shell, &mut cx).expect("still attached");
        assert_eq!(status.version, env!("CARGO_PKG_VERSION"));
        assert!(cx.update(|_, cx| !shell.read(cx).resident_drain_visible()));
    }

    #[gpui::test]
    fn restart_drains_while_turns_run(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        attach(&shell, preview(PreviewScenario::Resident, &clock), &mut cx);
        assert!(cx.update(|_, cx| !shell.read(cx).resident_drain_visible()));
        control(&shell, "settings.local-runtime:restart", &mut cx);
        assert_eq!(
            status(&shell, &mut cx).map(|status| status.phase()),
            Some(BackendPhase::Draining)
        );
        assert!(cx.update(|_, cx| shell.read(cx).resident_drain_visible()));
    }

    fn open_section(
        shell: &gpui::Entity<ChroShell>,
        section: crate::settings_view::SettingsSection,
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_settings(cx);
                shell.set_settings_section(section, cx);
            })
        });
        cx.run_until_parked();
    }

    fn assert_laid_out(
        shell: &gpui::Entity<ChroShell>,
        controls: &[&str],
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.update(|window, cx| {
            let snapshot = shell.read(cx).accessibility_snapshot(window, cx);
            for control in controls {
                assert!(snapshot.bounds_of_control(control).is_some(), "{control}");
            }
            assert!(snapshot
                .bounds_of_control("settings.section:backend")
                .is_none());
        });
    }

    #[gpui::test]
    fn general_holds_the_background_and_startup_choices(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        let backend = preview(PreviewScenario::Resident, &clock);
        attach(&shell, backend.clone(), &mut cx);
        open_section(
            &shell,
            crate::settings_view::SettingsSection::General,
            &mut cx,
        );
        let mut controls = vec![
            "settings.section:general",
            "settings.section:cloud-locations",
            "settings.section:connections",
            "settings.section:developer",
            "settings.background:show-in-menu-bar",
            "settings.background:start-at-login",
            "settings.background:quit-menu",
        ];
        if crate::shell::host::platform() == Platform::Mac {
            controls.push("settings.background:prevent-sleep");
        }
        assert_laid_out(&shell, &controls, &mut cx);

        let defaults = backend.preferences();
        assert!(defaults.show_in_menu_bar && defaults.prevent_sleep);
        assert_eq!(defaults.quit_behavior, QuitBehavior::AskWhileRunning);
        control(&shell, "settings.background:show-in-menu-bar", &mut cx);
        control(&shell, "settings.background:prevent-sleep", &mut cx);
        control(&shell, "settings.background:start-at-login", &mut cx);
        let saved = backend.preferences();
        assert!(!saved.show_in_menu_bar && !saved.prevent_sleep && saved.start_at_login);

        // The quit menu opens with its three choices and closes on a pick.
        control(&shell, "settings.background:quit-menu", &mut cx);
        assert_laid_out(
            &shell,
            &[
                "settings.background-quit:ask",
                "settings.background-quit:keep-running",
                "settings.background-quit:stop-all",
            ],
            &mut cx,
        );
        control(&shell, "settings.background-quit:keep-running", &mut cx);
        assert_eq!(
            backend.preferences().quit_behavior,
            QuitBehavior::KeepRunning
        );
        assert!(cx.update(|_, cx| shell.read(cx).settings_state.settings_menu_open.is_none()));
    }

    #[gpui::test]
    fn cloud_locations_switches_where_sessions_run(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        attach(&shell, preview(PreviewScenario::Resident, &clock), &mut cx);
        open_section(
            &shell,
            crate::settings_view::SettingsSection::CloudLocations,
            &mut cx,
        );
        assert_laid_out(&shell, &["settings.run-location:menu"], &mut cx);

        // Choosing the remote host opens the check, then a switch to it.
        control(&shell, "settings.run-location:menu", &mut cx);
        control(&shell, "settings.run-location:remote", &mut cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let form = shell.resident.remote.as_ref().expect("the form opens");
                let (host, token) = (form.host.clone(), form.token.clone());
                host.update(cx, |input, cx| input.set_content("http://spark:4310", cx));
                token.update(cx, |input, cx| input.set_content("secret", cx));
                shell.check_remote_host_now(cx);
            })
        });
        cx.run_until_parked();
        assert_laid_out(
            &shell,
            &[
                "settings.run-location-route:tailscale",
                "settings.run-location-route:ssh-tunnel",
                "settings.run-location:switch",
                "settings.run-location:cancel",
            ],
            &mut cx,
        );
        control(&shell, "settings.run-location:switch", &mut cx);
        let attached = status(&shell, &mut cx).expect("still attached");
        assert_eq!(attached.remote_host(), Some("spark"));

        // And back to this computer.
        control(&shell, "settings.run-location:this-mac", &mut cx);
        control(&shell, "settings.run-location:switch", &mut cx);
        let attached = status(&shell, &mut cx).expect("still attached");
        assert!(attached.is_local());
    }

    #[gpui::test]
    fn developer_lays_out_the_local_runtime_controls(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        attach(&shell, preview(PreviewScenario::Resident, &clock), &mut cx);
        open_section(
            &shell,
            crate::settings_view::SettingsSection::Developer,
            &mut cx,
        );
        assert_laid_out(
            &shell,
            &[
                "settings.local-runtime:reveal-logs",
                "settings.local-runtime:restart",
                "settings.local-runtime:stop",
            ],
            &mut cx,
        );
    }

    #[gpui::test]
    fn previews_run_only_while_the_host_installed_no_hook(cx: &mut gpui::TestAppContext) {
        let (shell, mut cx, clock) = window(cx);
        control(&shell, "settings.local-runtime-preview:resident", &mut cx);
        assert_eq!(
            cx.update(|_, cx| ShellHost::backend_preview(cx)),
            Some(PreviewScenario::Resident)
        );
        assert!(status(&shell, &mut cx).is_some());
        control(&shell, "settings.local-runtime-preview:off", &mut cx);
        assert!(status(&shell, &mut cx).is_none());

        attach(&shell, preview(PreviewScenario::Resident, &clock), &mut cx);
        control(
            &shell,
            "settings.local-runtime-preview:after-update",
            &mut cx,
        );
        assert_eq!(cx.update(|_, cx| ShellHost::backend_preview(cx)), None);
        assert!(cx.update(|_, cx| ShellHost::backend_installed(cx)));
    }
}

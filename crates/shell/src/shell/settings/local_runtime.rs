//! Settings › 開発用 › ローカルランタイム: the status of the process that runs
//! sessions (phase, version, running turns, clients), its log, and the
//! controls that restart or stop it. Addresses, process IDs and database
//! locks stay in server.log.
//!
//! The same page offers the background display preview: fixed data for the
//! runtime card, the quit confirmation and the update wait while no
//! resident runtime is attached.

use super::resident::{
    action_error_line, app_version, backend_button, resident_control, ControlStyle, ResidentLoad,
    BODY_SIZE,
};
use super::*;
use crate::backend_control::{
    version_label, version_relation, BackendPhase, BackendStatus, PreviewScenario, VersionRelation,
};
use crate::shell::host::ShellHost;

const LABEL_WIDTH: f32 = 260.0;

const RESTART: &str = "settings.local-runtime:restart";
const STOP: &str = "settings.local-runtime:stop";
const REVEAL_LOGS: &str = "settings.local-runtime:reveal-logs";
const LOG_TAIL: &str = "settings.local-runtime:log-tail";
const PREVIEW_OFF: &str = "settings.local-runtime-preview:off";
const PREVIEW_RESIDENT: &str = "settings.local-runtime-preview:resident";
const PREVIEW_AFTER_UPDATE: &str = "settings.local-runtime-preview:after-update";

/// The tones of a status badge.
#[derive(Clone, Copy)]
enum BadgeTone {
    Success,
    Warning,
    Quiet,
}

fn warning_alpha() -> gpui::Rgba {
    let mut color = p::warning();
    color.a = 0.12;
    color
}

fn status_badge(label: &str, tone: BadgeTone) -> Div {
    let (fill, text) = match tone {
        BadgeTone::Success => (
            p::success_alpha(if p::is_dark() { 0.14 } else { 0.10 }),
            p::added(),
        ),
        BadgeTone::Warning => (warning_alpha(), p::warning()),
        BadgeTone::Quiet => (p::workspace_bg(), p::muted()),
    };
    div()
        .flex_none()
        .h(px(20.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(10.0))
        .bg(fill)
        .text_size(px(11.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(text)
        .when(!matches!(tone, BadgeTone::Quiet), |badge| {
            badge.child(div().size(px(6.0)).rounded_full().bg(text))
        })
        .child(label.to_owned())
}

/// One label/value row of the runtime card, ruled above.
fn runtime_row(label: Option<&'static str>, value: impl IntoElement, first: bool) -> Div {
    div()
        .w_full()
        .min_h(px(52.0))
        .px(px(SETTINGS_ROW_PADDING_X))
        .py(px(10.0))
        .flex()
        .items_center()
        .when(!first, |row| {
            row.border_t_1().border_color(p::card_border_alpha(0.3))
        })
        .text_size(px(SETTINGS_ROW_TITLE_SIZE))
        .line_height(px(SETTINGS_ROW_TITLE_LINE_HEIGHT))
        .child(
            div()
                .flex_none()
                .w(px(LABEL_WIDTH))
                .text_color(p::muted())
                .children(label),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .text_color(p::text())
                .child(value),
        )
}

impl ChroShell {
    fn reveal_resident_logs(&mut self, cx: &mut Context<Self>) {
        self.run_resident_operation(|backend| backend.reveal_logs(), |_, (), _| {}, cx);
    }

    fn toggle_resident_log_tail(&mut self, cx: &mut Context<Self>) {
        if self.resident.log_tail.take().is_some() {
            cx.notify();
            return;
        }
        self.run_resident_operation(
            |backend| backend.logs(),
            |shell, logs, cx| {
                shell.resident.log_tail = Some(logs.lines);
                cx.notify();
            },
            cx,
        );
    }

    /// The runtime card's controls; `false` when `control` is not one.
    pub(super) fn handle_local_runtime_control(
        &mut self,
        control: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match control {
            RESTART => self.restart_resident_backend(cx),
            STOP => self.open_resident_stop_confirm(window, cx),
            REVEAL_LOGS => self.reveal_resident_logs(cx),
            LOG_TAIL => self.toggle_resident_log_tail(cx),
            PREVIEW_OFF => self.set_backend_preview(None, cx),
            PREVIEW_RESIDENT => self.set_backend_preview(Some(PreviewScenario::Resident), cx),
            PREVIEW_AFTER_UPDATE => {
                self.set_backend_preview(Some(PreviewScenario::AfterUpdate), cx)
            }
            _ => return false,
        }
        true
    }

    /// Settings › 開発用: the runtime card, then the preview while the host
    /// installed no runtime hook.
    pub(in crate::shell) fn local_runtime_content(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SETTINGS_SECTION_GAP))
            .child(self.runtime_card(cx))
            .child(self.background_preview_content(cx))
            .into_any_element()
    }

    fn runtime_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let remote_host = self
            .resident
            .status()
            .and_then(|status| status.remote_host().map(str::to_owned));
        let (title, description) = match &remote_host {
            None => (
                self.text(T::LocalRuntimeTitle),
                self.text(T::LocalRuntimeDescription).to_owned(),
            ),
            Some(host) => (
                self.text(T::RemoteRuntimeTitle),
                self.text_with(T::RemoteRuntimeDescription, &[("host", host)]),
            ),
        };
        let rows: Vec<AnyElement> = match &self.resident.load {
            ResidentLoad::NotLoaded | ResidentLoad::Loading => vec![runtime_row(
                Some(self.text(T::BackendStatusLabel)),
                div()
                    .text_color(p::caption_text())
                    .child(self.text(T::LoadingMessage)),
                true,
            )
            .into_any_element()],
            ResidentLoad::Failed(error) => vec![runtime_row(
                Some(self.text(T::BackendStatusLabel)),
                div()
                    .text_color(p::error_text())
                    .child(self.text_with(T::BackendLoadFailed, &[("error", error)])),
                true,
            )
            .into_any_element()],
            ResidentLoad::Ready(None) => vec![
                runtime_row(
                    Some(self.text(T::BackendStatusLabel)),
                    status_badge(self.text(T::BackendStatusNotAttached), BadgeTone::Quiet),
                    true,
                )
                .into_any_element(),
                div()
                    .w_full()
                    .px(px(SETTINGS_ROW_PADDING_X))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(p::card_border_alpha(0.3))
                    .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                    .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                    .text_color(p::muted())
                    .child(self.text(T::BackendNotAttachedDescription))
                    .into_any_element(),
            ],
            ResidentLoad::Ready(Some(status)) => self.runtime_rows(status, cx),
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .px(px(2.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(SETTINGS_SECTION_TITLE_SIZE))
                            .line_height(px(SETTINGS_SECTION_TITLE_LINE_HEIGHT))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(SETTINGS_DESCRIPTION_SIZE))
                            .line_height(px(SETTINGS_DESCRIPTION_LINE_HEIGHT))
                            .text_color(p::muted())
                            .child(description),
                    ),
            )
            .child(settings_card().w_full().flex().flex_col().children(rows))
            .when_some(self.resident.log_tail.clone(), |card, lines| {
                card.child(
                    div()
                        .id("local-runtime-log-tail")
                        .max_h(px(180.0))
                        .overflow_y_scroll()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(p::surface_secondary())
                        .font_family(p::MONO_FONT)
                        .text_size(px(11.0))
                        .line_height(px(17.0))
                        .text_color(p::tree_text())
                        .children(lines.into_iter().map(|line| div().child(line))),
                )
            })
            .children(self.resident.action_error.clone().map(action_error_line))
            .into_any_element()
    }

    fn runtime_rows(&self, status: &BackendStatus, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let phase = status.phase();
        let badge = match phase {
            BackendPhase::Running => {
                status_badge(self.text(T::BackendStatusRunning), BadgeTone::Success)
            }
            BackendPhase::Draining => {
                status_badge(self.text(T::BackendStatusDraining), BadgeTone::Warning)
            }
            BackendPhase::Stopped => {
                status_badge(self.text(T::BackendStatusStopped), BadgeTone::Quiet)
            }
            BackendPhase::Other => status_badge(&status.status, BadgeTone::Quiet),
        };
        let incompatible =
            version_relation(status, &app_version()) == VersionRelation::Incompatible;
        let state = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(badge)
            .when(!status.version.is_empty(), |state| {
                state.child(
                    div()
                        .font_family(p::MONO_FONT)
                        .text_size(px(SETTINGS_META_SIZE + 0.5))
                        .text_color(p::muted())
                        .child(version_label(&status.version)),
                )
            })
            .when(incompatible, |state| {
                state.child(status_badge(
                    self.text(T::BackendVersionIncompatible),
                    BadgeTone::Warning,
                ))
            });
        let count = status.connected_clients.to_string();
        let clients = if status.clients.is_empty() {
            self.text_with(T::BackendClientsCount, &[("count", &count)])
        } else {
            self.text_with(
                T::BackendClientsNamed,
                &[("count", &count), ("names", &status.clients.join(" · "))],
            )
        };
        let mut rows = vec![
            runtime_row(Some(self.text(T::BackendStatusLabel)), state, true).into_any_element(),
            runtime_row(
                Some(self.text(T::BackendRunningTurnsLabel)),
                status.running_turns.to_string(),
                false,
            )
            .into_any_element(),
            runtime_row(Some(self.text(T::BackendClientsLabel)), clients, false).into_any_element(),
        ];
        if !status.log_path.is_empty() {
            let (control, label) = if status.is_local() {
                (REVEAL_LOGS, self.text(T::BackendShowServerLog))
            } else if self.resident.log_tail.is_some() {
                (LOG_TAIL, self.text(T::BackendHideLogTail))
            } else {
                (LOG_TAIL, self.text(T::BackendShowLogTail))
            };
            rows.push(
                runtime_row(
                    Some(self.text(T::BackendLogsLabel)),
                    self.laid_out_for(
                        vec![control.into()],
                        backend_button(
                            "local-runtime-logs",
                            label,
                            Some("file-text"),
                            ControlStyle::Outline,
                            !self.resident.busy,
                            resident_control!(cx, control),
                        ),
                    ),
                    false,
                )
                .into_any_element(),
            );
        }
        rows.push(self.runtime_actions(status, cx));
        rows
    }

    fn runtime_actions(&self, status: &BackendStatus, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.resident.busy;
        let stopped = status.phase() == BackendPhase::Stopped;
        let draining = status.phase() == BackendPhase::Draining;
        runtime_row(
            None,
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_size(px(BODY_SIZE))
                        .text_color(p::caption_text())
                        .when(status.is_local() && !stopped, |hint| {
                            hint.child(self.text(T::BackendRestartHint))
                        }),
                )
                .child(self.laid_out_for(
                    vec![RESTART.into()],
                    backend_button(
                        "local-runtime-restart",
                        self.text(if stopped {
                            T::BackendStart
                        } else {
                            T::BackendRestart
                        }),
                        Some(if stopped { "play" } else { "refresh-cw" }),
                        ControlStyle::Outline,
                        !busy && !draining,
                        resident_control!(cx, RESTART),
                    ),
                ))
                .child(self.laid_out_for(
                    vec![STOP.into()],
                    backend_button(
                        "local-runtime-stop",
                        self.text(T::BackendStop),
                        Some("square"),
                        ControlStyle::Danger,
                        !busy && !stopped,
                        resident_control!(cx, STOP),
                    ),
                )),
            false,
        )
        .into_any_element()
    }

    /// Run the in-memory hook on fixed data while no resident runtime is
    /// attached.
    fn background_preview_content(&self, cx: &mut Context<Self>) -> AnyElement {
        if ShellHost::backend_installed(cx) {
            return div().into_any_element();
        }
        let current = ShellHost::backend_preview(cx);
        let options = [
            (None, PREVIEW_OFF, T::BackendPreviewOff),
            (
                Some(PreviewScenario::Resident),
                PREVIEW_RESIDENT,
                T::BackendPreviewResident,
            ),
            (
                Some(PreviewScenario::AfterUpdate),
                PREVIEW_AFTER_UPDATE,
                T::BackendPreviewAfterUpdate,
            ),
        ];
        settings_section(
            self.text(T::BackendPreviewTitle),
            Some(self.text(T::BackendPreviewDescription)),
        )
        .child(
            div().px(px(2.0)).flex().child(
                div()
                    .flex()
                    .p(px(2.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::surface_secondary())
                    .children(options.into_iter().enumerate().map(
                        |(index, (scenario, control, label))| {
                            let on = current == scenario;
                            self.laid_out_for(
                                vec![control.into()],
                                div()
                                    .id(("background-preview", index))
                                    .focusable()
                                    .tab_stop(true)
                                    .focus_visible(p::focus_ring_style)
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .text_size(px(12.0))
                                    .cursor_pointer()
                                    .when(on, |segment| {
                                        segment
                                            .bg(p::card_bg())
                                            .text_color(p::text())
                                            .shadow(p::raised_shadows())
                                    })
                                    .when(!on, |segment| segment.text_color(p::muted()))
                                    .on_click(resident_control!(cx, control))
                                    .child(self.text(label)),
                            )
                        },
                    )),
            ),
        )
        .into_any_element()
    }

    // -- Accessibility ------------------------------------------------------

    pub(in crate::shell) fn append_local_runtime_accessibility(
        &self,
        tree: &mut crate::accessibility::SnapshotBuilder,
        parent: accesskit::NodeId,
        key: &str,
        bounds: crate::accessibility::LogicalRect,
        cx: &App,
    ) {
        use crate::accessibility::{LogicalRect, NodeState};

        let x = bounds.x;
        let y = bounds.y;
        let width = bounds.width.max(1.0);
        if let Some(status) = self.resident.status() {
            let stopped = status.phase() == BackendPhase::Stopped;
            let logs = if status.is_local() {
                (REVEAL_LOGS, T::BackendShowServerLog)
            } else {
                (LOG_TAIL, T::BackendShowLogTail)
            };
            tree.add_button(
                parent,
                format!("{key}.local-runtime.logs"),
                self.text(logs.1),
                LogicalRect::new(x + LABEL_WIDTH as f64, y + 160.0, 150.0, 28.0),
                logs.0,
                NodeState::default(),
            );
            tree.add_button(
                parent,
                format!("{key}.local-runtime.restart"),
                self.text(if stopped {
                    T::BackendStart
                } else {
                    T::BackendRestart
                }),
                LogicalRect::new(x + width - 260.0, y + 212.0, 140.0, 28.0),
                RESTART,
                NodeState {
                    disabled: self.resident.busy || status.phase() == BackendPhase::Draining,
                    ..NodeState::default()
                },
            );
            tree.add_button(
                parent,
                format!("{key}.local-runtime.stop"),
                self.text(T::BackendStop),
                LogicalRect::new(x + width - 110.0, y + 212.0, 100.0, 28.0),
                STOP,
                NodeState {
                    disabled: self.resident.busy || stopped,
                    ..NodeState::default()
                },
            );
        }
        if !ShellHost::backend_installed(cx) {
            let current = ShellHost::backend_preview(cx);
            for (index, (scenario, control, label)) in [
                (None, PREVIEW_OFF, T::BackendPreviewOff),
                (
                    Some(PreviewScenario::Resident),
                    PREVIEW_RESIDENT,
                    T::BackendPreviewResident,
                ),
                (
                    Some(PreviewScenario::AfterUpdate),
                    PREVIEW_AFTER_UPDATE,
                    T::BackendPreviewAfterUpdate,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                tree.add_radio_button(
                    parent,
                    format!("{key}.local-runtime.preview.{index}"),
                    self.text(label),
                    LogicalRect::new(x + index as f64 * 120.0, y + 300.0, 112.0, 26.0),
                    control,
                    current == scenario,
                    false,
                );
            }
        }
    }
}

use super::*;
use crate::cloud_sessions::VmConfirm;
use server_contract::{
    CloudVmSessionActivity as Activity, CloudVmSize as Size, CloudVmState as State, CloudVmView,
};

fn row() -> gpui::Div {
    div().flex().items_center().gap(px(8.)).flex_none()
}
fn column() -> gpui::Div {
    div().flex().flex_col().flex_none().gap(px(6.))
}
fn section() -> gpui::Div {
    column()
        .py(px(10.))
        .border_t_1()
        .border_color(p::card_border())
}
fn heading(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}
fn note(text: impl Into<SharedString>) -> gpui::Div {
    div().text_color(p::muted()).child(text.into())
}
fn success_text() -> gpui::Rgba {
    if p::is_dark() {
        p::emerald()
    } else {
        gpui::rgb(0x047857)
    }
}
fn size_name(size: Size) -> T {
    match size {
        Size::Small => T::CloudVmSmall,
        Size::Medium => T::CloudVmMedium,
        Size::Large => T::CloudVmLarge,
    }
}
fn spec(size: Size) -> String {
    format!("{} vCPU · {} GB", size.vcpus(), size.memory_gib())
}
fn state_name(state: State) -> T {
    match state {
        State::Ready => T::CloudVmReady,
        State::Sleeping => T::CloudVmSleeping,
        State::Starting => T::CloudVmStarting,
        State::Resizing => T::CloudVmResizing,
        State::Stopping | State::Destroying => T::CloudVmStopping,
        State::None => T::CloudVmNone,
        State::Failed | State::Unknown => T::CloudVmFailed,
    }
}
fn block_reason(reason: &str) -> T {
    match reason {
        "A Cloud result is waiting for a decision" => T::CloudVmBlockedResult,
        "A Cloud turn is running" => T::CloudVmBlockedTurn,
        "An agent sign-in is in progress" => T::CloudVmBlockedLogin,
        "Could not verify agent sign-ins" => T::CloudVmBlockedUnknown,
        _ => T::CloudVmBlocked,
    }
}
fn usage_fraction(used: u64, limit: u64) -> f32 {
    if limit == 0 {
        0.
    } else {
        used.min(limit) as f32 / limit as f32
    }
}

impl ChroShell {
    pub(in crate::shell) fn cloud_machine_control(
        &self,
        tab: TabId,
        task: TaskId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.session_location(task) != Some(ExecutionLocation::Cloud) {
            return div().into_any_element();
        }
        let vm = &self.cloud.vm;
        let agent = match self
            .chosen_profile_for_tab(tab, cx)
            .map(|profile| profile.executor)
        {
            Some(BaseCodingAgent::ClaudeCode) => "claude",
            Some(BaseCodingAgent::Codex) => "codex",
            _ => "",
        };
        let spinning = vm
            .view
            .as_ref()
            .is_some_and(|v| matches!(v.state, State::Starting | State::Resizing));
        let open = self.cloud.menu == Some(task);
        let trigger = row()
            .id(SharedString::from(format!("cloud-machine-{task}")))
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .h(px(28.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(p::card_border())
            .text_size(px(12.))
            .hover(|s| s.bg(p::hover()))
            .when(open, |b| b.bg(p::hover()))
            .child(icon("cloud", 14., p::muted()))
            .child(self.text(T::CloudMachine))
            .when(spinning, |b| {
                b.child(crate::icons::spinner(12., p::muted()))
            })
            .when(vm.needs_sign_in(agent), |b| {
                b.child(div().size(px(6.)).rounded_full().bg(gpui::rgb(0xf59e0b)))
            })
            .on_click(cx.surface_listener(move |shell, _, window, cx| {
                shell.cloud.location_menu = None;
                shell.cloud.vm.confirm = None;
                shell.cloud.menu = (!open).then_some(task);
                if !open {
                    shell.cloud.menu_height =
                        (f32::from(window.viewport_size().height) - 130.).clamp(180., 780.);
                    shell.refresh_cloud_vm(cx);
                }
                cx.notify();
            }));
        let control = div().relative().flex_none().child(trigger);
        if !open {
            return control.into_any_element();
        }
        let menu = div()
            .id("cloud-machine-menu")
            .occlude()
            .absolute()
            .top(px(32.))
            .right_0()
            .w(px(384.))
            .max_h(px(self.cloud.menu_height))
            .overflow_y_scroll()
            .rounded(px(12.))
            .bg(p::card_bg())
            .border_1()
            .border_color(p::card_border())
            .shadow_lg()
            .on_mouse_down_out(cx.surface_listener(|shell, _, _, cx| {
                shell.cloud.menu = None;
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.surface_listener(|shell, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    shell.cloud.menu = None;
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(self.cloud_vm_panel(Some(task), cx));
        control
            .child(gpui::deferred(menu).with_priority(50))
            .into_any_element()
    }

    pub(in crate::shell) fn cloud_vm_panel(
        &self,
        task: Option<TaskId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vm = &self.cloud.vm;
        let settings = task.is_none();
        let mut panel = column()
            .gap_0()
            .w_full()
            .px(px(16.))
            .py(px(4.))
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(p::text());
        if let Some(error) = vm.error.or(self.cloud.access.error) {
            panel = panel.child(
                row()
                    .py(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_color(p::error_text())
                            .child(self.text(error)),
                    )
                    .child(self.cloud_button(
                        "cloud-vm-refresh",
                        T::CloudAgentTryAgain,
                        vm.pending,
                        cx,
                        |shell, cx| {
                            shell.cloud.vm.error = None;
                            shell.refresh_cloud_vm(cx);
                        },
                    )),
            );
        }
        if let Some(view) = &vm.view {
            if let Some(confirm @ (VmConfirm::Sleep | VmConfirm::Reset { .. })) = vm.confirm {
                return panel
                    .child(self.vm_confirmation(view, confirm, cx))
                    .into_any_element();
            }
            let state = view.state;
            let tint = match state {
                State::Ready => success_text(),
                State::Failed => p::error_text(),
                _ => p::muted(),
            };
            let status = row()
                .text_color(tint)
                .when(
                    matches!(
                        state,
                        State::Starting | State::Resizing | State::Stopping | State::Destroying
                    ),
                    |r| r.child(crate::icons::spinner(12., tint)),
                )
                .child(self.text(state_name(state)));
            let title = row()
                .child(icon("cloud", 16., p::text()))
                .child(heading(if settings { "Cloud VM" } else { "Cloud" }).text_size(px(14.)))
                .when(!settings, |r| r.child(div().flex_1()))
                .child(status);
            let idle = self
                .text(T::CloudVmIdleTimeout)
                .replace("{minutes}", &view.idle_timeout_minutes.to_string());
            let summary = if settings {
                self.text(T::CloudVmSharedCount)
                    .replace("{count}", &view.sessions.len().to_string())
            } else {
                format!("{} · {}", self.text(size_name(view.size)), spec(view.size))
            };
            let header = column()
                .flex_1()
                .min_w_0()
                .child(title)
                .child(note(format!("{summary} · {idle}")));
            panel = panel.child(
                row()
                    .py(px(10.))
                    .justify_between()
                    .child(header)
                    .when(settings, |r| r.child(self.vm_power(view, cx))),
            );
            let usage = self.vm_usage(view, settings);
            let sizes = self.vm_sizes(view, settings, cx);
            if settings {
                panel = panel.child(sizes).child(usage);
            } else {
                panel = panel
                    .child(
                        section()
                            .child(self.vm_sessions(view, T::CloudVmSessions))
                            .child(note(self.text(T::CloudVmAll))),
                    )
                    .child(usage)
                    .child(sizes);
            }
            panel = panel.child(self.vm_agents(settings, cx));
            let reset = self.cloud_button(
                "vm-reset-confirm",
                T::CloudVmResetMenu,
                vm.pending || !view.can_reset,
                cx,
                |shell, cx| {
                    shell.cloud.vm.confirm = Some(VmConfirm::Reset {
                        acknowledged: false,
                    });
                    cx.notify();
                },
            );
            let actions = row()
                .justify_between()
                .child(if settings {
                    note(self.text(T::CloudVmErase)).flex_1().into_any_element()
                } else {
                    self.vm_power(view, cx)
                })
                .child(div().text_color(p::error_text()).child(reset));
            let mut footer = section().child(actions);
            if let Some(reason) = view.block_reason.as_deref() {
                footer = footer.child(note(self.text(block_reason(reason))));
            }
            for session in view
                .sessions
                .iter()
                .filter(|s| s.activity == Activity::WaitingResult)
            {
                let id = session.task_id;
                let title = session.title.clone();
                footer = footer.child(
                    row()
                        .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                        .child(
                            div()
                                .id(SharedString::from(format!("vm-review-{id}")))
                                .focusable()
                                .tab_stop(true)
                                .cursor_pointer()
                                .text_color(p::blue())
                                .child(self.text(T::CloudVmReview))
                                .on_click(cx.surface_listener(move |shell, _, window, cx| {
                                    shell.cloud.menu = None;
                                    if shell.settings_state.settings_modal_open {
                                        shell.close_settings(window, cx);
                                    }
                                    shell.open_session(id, title.clone(), cx);
                                    let rev = shell.cloud.notices.entry(id).or_default().refresh();
                                    shell.cloud_request(rev, CloudOperation::WaitingResult(id));
                                    cx.notify();
                                })),
                        ),
                );
            }
            if let Some(task) = task.filter(|_| state == State::Ready) {
                let opening = self
                    .cloud
                    .session_locations
                    .get(&task)
                    .is_some_and(|m| m.opening_screen);
                footer = footer.child(row().child(self.cloud_button(
                    "cloud-screen",
                    if opening {
                        T::CloudOpeningScreen
                    } else {
                        T::CloudOpenScreen
                    },
                    opening,
                    cx,
                    move |shell, cx| {
                        if let Some(m) = shell.cloud.session_locations.get_mut(&task) {
                            m.opening_screen = true;
                        }
                        shell.cloud_request(0, CloudOperation::Screen(task));
                        cx.notify();
                    },
                )));
            }
            panel = panel.child(footer);
        } else if vm.pending {
            panel = panel.child(
                row()
                    .py(px(14.))
                    .child(crate::icons::spinner(14., p::muted()))
                    .child(self.text(T::CloudVmLoading)),
            );
        }
        if settings {
            let access = &self.cloud.access;
            panel = panel.child(
                section().child(
                    row()
                        .justify_between()
                        .child(
                            note(access.status.email.clone().unwrap_or_default())
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(self.cloud_button(
                            "cloud-sign-out",
                            T::CloudSignOut,
                            access.busy() || vm.pending,
                            cx,
                            |shell, cx| shell.cloud_access_action(AccessAction::Logout, cx),
                        )),
                ),
            );
        }
        panel.into_any_element()
    }

    fn vm_power(&self, view: &CloudVmView, cx: &mut Context<Self>) -> AnyElement {
        let wake = matches!(view.state, State::Sleeping | State::None | State::Failed);
        self.cloud_button(
            "vm-power",
            if wake {
                T::CloudVmWake
            } else {
                T::CloudVmSleepNow
            },
            self.cloud.vm.pending || (!wake && !view.can_sleep),
            cx,
            move |shell, cx| {
                if wake {
                    shell.vm_request(CloudOperation::Wake, cx);
                } else {
                    shell.cloud.vm.confirm = Some(VmConfirm::Sleep);
                    cx.notify();
                }
            },
        )
    }

    fn vm_sessions(&self, view: &CloudVmView, key: T) -> gpui::Div {
        column()
            .child(
                row()
                    .justify_between()
                    .child(heading(self.text(key)))
                    .child(note(view.sessions.len().to_string())),
            )
            .children(view.sessions.iter().map(|s| {
                let label = match s.activity {
                    Activity::Running => T::CloudVmRunning,
                    Activity::Idle => T::CloudVmIdle,
                    Activity::WaitingResult => T::CloudVmWaiting,
                };
                row()
                    .min_h(px(20.))
                    .child(if s.activity == Activity::Running {
                        crate::icons::spinner(12., p::muted())
                    } else {
                        div()
                            .mx(px(3.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(p::quiet_text())
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{} / {}", s.project_name, s.title)),
                    )
                    .child(note(self.text(label)).flex_none())
            }))
    }

    fn vm_usage(&self, view: &CloudVmView, settings: bool) -> gpui::Div {
        let u = &view.monthly_usage;
        let meter = |key, used: u64, limit: u64| {
            let hours = format!(
                "{:.1} / {} {}",
                used as f64 / 3600.,
                limit as f64 / 3600.,
                self.text(T::CloudVmHours)
            );
            column()
                .gap(px(4.))
                .child(
                    row()
                        .justify_between()
                        .child(self.text(key))
                        .child(note(hours)),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.))
                        .rounded_full()
                        .bg(p::pressed())
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(usage_fraction(used, limit)))
                                .rounded_full()
                                .bg(p::blue()),
                        ),
                )
        };
        section()
            .child(heading(self.text(T::CloudVmUsage)))
            .when(settings, |s| s.child(note(self.text(T::CloudVmUsageHint))))
            .child(meter(T::CloudVmTotal, u.used_seconds, u.limit_seconds))
            .child(meter(
                T::CloudVmIncluded,
                u.large_used_seconds,
                u.large_limit_seconds,
            ))
    }

    fn vm_sizes(&self, view: &CloudVmView, settings: bool, cx: &mut Context<Self>) -> gpui::Div {
        let vm = &self.cloud.vm;
        let running = view
            .sessions
            .iter()
            .any(|s| s.activity == Activity::Running);
        let revision = view.revision;
        let confirm = match vm.confirm {
            Some(VmConfirm::Resize(size)) => Some(size),
            _ => None,
        };
        let mut segments = row().gap(px(2.)).rounded(px(8.)).p(px(2.)).bg(p::hover());
        for size in [Size::Small, Size::Medium, Size::Large] {
            let selected = size == view.size;
            let enabled = !vm.pending
                && !selected
                && matches!(view.state, State::Ready | State::Sleeping | State::Failed);
            let ask = running || view.state == State::Ready;
            segments = segments.child(
                column()
                    .id(SharedString::from(format!("vm-size-{}", size.as_str())))
                    .gap_0()
                    .flex_1()
                    .items_center()
                    .py(px(4.))
                    .rounded(px(6.))
                    .when(selected, |s| s.bg(p::card_bg()).shadow_sm())
                    .when(confirm.or(view.desired_size) == Some(size), |s| {
                        s.border_1().border_color(p::blue())
                    })
                    .child(heading(self.text(size_name(size))))
                    .child(note(spec(size)).text_size(px(11.)))
                    .when(enabled, |s| {
                        s.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .hover(|s| s.bg(p::pressed()))
                            .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                if ask {
                                    shell.cloud.vm.confirm = Some(VmConfirm::Resize(size));
                                    cx.notify();
                                } else {
                                    shell.vm_request(CloudOperation::Resize(size, revision), cx);
                                }
                            }))
                    }),
            );
        }
        let mut body = section()
            .child(heading(self.text(T::CloudVmSize)))
            .when(settings, |s| s.child(note(self.text(T::CloudVmSizeHint))))
            .child(segments);
        if let Some(size) = confirm {
            body = body.child(
                column()
                    .pl(px(10.))
                    .border_l_2()
                    .border_color(p::blue())
                    .child(
                        self.text(if running {
                            T::CloudVmResizeLater
                        } else {
                            T::CloudVmResizeNow
                        })
                        .replace("{size}", self.text(size_name(size))),
                    )
                    .child(
                        row()
                            .child(self.cloud_button(
                                "vm-switch",
                                if running {
                                    T::CloudVmAfter
                                } else {
                                    T::CloudVmSwitch
                                },
                                vm.pending,
                                cx,
                                move |shell, cx| {
                                    shell.vm_request(CloudOperation::Resize(size, revision), cx)
                                },
                            ))
                            .child(self.vm_cancel(cx)),
                    ),
            );
        } else if let Some(size) = view.desired_size.filter(|size| *size != view.size) {
            let current = view.size;
            body = body
                .child(note(
                    self.text(T::CloudVmQueued)
                        .replace("{size}", self.text(size_name(size))),
                ))
                .when(view.state != State::Resizing, |b| {
                    b.child(row().child(self.cloud_button(
                        "vm-unqueue",
                        T::CloudVmUnqueue,
                        vm.pending,
                        cx,
                        move |shell, cx| {
                            shell.vm_request(CloudOperation::Resize(current, revision), cx)
                        },
                    )))
                });
        }
        body
    }

    fn vm_cancel(&self, cx: &mut Context<Self>) -> AnyElement {
        self.cloud_button("vm-cancel", T::CancelButtonLabel, false, cx, |shell, cx| {
            shell.cloud.vm.confirm = None;
            cx.notify();
        })
    }

    fn vm_confirmation(
        &self,
        view: &CloudVmView,
        confirm: VmConfirm,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let reset = matches!(confirm, VmConfirm::Reset { .. });
        let acknowledged = matches!(confirm, VmConfirm::Reset { acknowledged: true });
        let disabled = self.cloud.vm.pending
            || if reset {
                !view.can_reset || !acknowledged
            } else {
                !view.can_sleep
            };
        let rev = view.revision;
        let mut body = column()
            .gap(px(10.))
            .py(px(12.))
            .child(
                heading(self.text(if reset {
                    T::CloudVmResetTitle
                } else {
                    T::CloudVmSleepTitle
                }))
                .text_size(px(14.)),
            )
            .child(note(self.text(if reset {
                T::CloudVmResetBody
            } else {
                T::CloudVmSleepBody
            })))
            .child(self.vm_sessions(view, T::CloudVmAffected));
        if reset {
            body = body
                .child(
                    row()
                        .child(icon("check", 14., success_text()))
                        .child(self.text(T::CloudVmCollected)),
                )
                .child(
                    row()
                        .child(icon("check", 14., success_text()))
                        .child(self.text(T::CloudVmKept)),
                )
                .child(
                    row()
                        .id("vm-ack")
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .items_start()
                        .child(
                            div()
                                .flex_none()
                                .size(px(16.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p::muted())
                                .when(acknowledged, |b| {
                                    b.bg(p::blue())
                                        .child(icon("check", 14., gpui::rgb(0xffffff)))
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .child(self.text(T::CloudVmAck)),
                        )
                        .on_click(cx.surface_listener(move |shell, _, _, cx| {
                            shell.cloud.vm.confirm = Some(VmConfirm::Reset {
                                acknowledged: !acknowledged,
                            });
                            cx.notify();
                        })),
                );
        }
        body.child(
            row().justify_end().child(self.vm_cancel(cx)).child(
                row()
                    .id("vm-confirm")
                    .rounded(px(6.))
                    .px(px(12.))
                    .h(px(crate::settings_view::SETTINGS_BUTTON_HEIGHT))
                    .bg(if reset {
                        gpui::rgb(0xc9353a)
                    } else {
                        p::send_bg()
                    })
                    .text_color(if reset {
                        gpui::rgb(0xffffff)
                    } else {
                        p::send_mark()
                    })
                    .child(self.text(if reset {
                        T::CloudVmReset
                    } else {
                        T::CloudVmSleep
                    }))
                    .when(disabled, |b| b.opacity(0.45))
                    .when(!disabled, |b| {
                        b.focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .on_click(cx.surface_listener(move |shell, _, _, cx| {
                                shell.vm_request(
                                    if reset {
                                        CloudOperation::Reset(rev)
                                    } else {
                                        CloudOperation::Sleep(rev)
                                    },
                                    cx,
                                );
                            }))
                    }),
            ),
        )
    }

    fn vm_agents(&self, settings: bool, cx: &mut Context<Self>) -> gpui::Div {
        let vm = &self.cloud.vm;
        let mut body = section()
            .child(
                row()
                    .justify_between()
                    .child(heading(self.text(T::CloudAgentsTitle)))
                    .when(!settings, |r| r.child(note(self.text(T::CloudVmShared)))),
            )
            .when(settings, |s| s.child(note(self.text(T::CloudVmAgentsHint))));
        for (agent, label, logo) in [
            ("claude", "Claude Code", "CLAUDE_CODE"),
            ("codex", "Codex", "CODEX"),
        ] {
            let mut line = row()
                .min_h(px(26.))
                .children(crate::icons::agent_logo(Some(logo), 16., p::text()))
                .child(div().flex_1().child(label));
            let Some(status) = vm.agents.iter().flatten().find(|a| a.agent == agent) else {
                body = body.child(line.child(note(self.text(T::CloudAgentUnknown))));
                continue;
            };
            let flow = status.flow.as_ref();
            if flow.is_some_and(|f| f.in_progress()) {
                line = line.child(self.cloud_button(
                    format!("cloud-agent-cancel-{agent}"),
                    T::CancelButtonLabel,
                    vm.pending,
                    cx,
                    move |shell, cx| shell.cloud_agent_action(agent, "cancel", cx),
                ));
            } else if status.signed_in {
                line = line.child(
                    row()
                        .text_color(success_text())
                        .child(icon("check", 14., success_text()))
                        .child(self.text(T::CloudAgentSignedIn)),
                );
            } else {
                line =
                    line.child(note(self.text(T::CloudAgentNotSignedIn)))
                        .child(self.cloud_button(
                            format!("cloud-agent-start-{agent}"),
                            if flow.is_some_and(|f| f.phase == "failed") {
                                T::CloudAgentTryAgain
                            } else {
                                T::CloudAgentSignIn
                            },
                            vm.pending,
                            cx,
                            move |shell, cx| shell.cloud_agent_action(agent, "start", cx),
                        ));
            }
            body = body.child(line);
            if let Some(flow) = flow {
                match flow.phase.as_str() {
                    "starting" | "verifying" => {
                        body =
                            body.child(row().child(crate::icons::spinner(12., p::muted())).child(
                                self.text(if flow.phase == "starting" {
                                    T::CloudAgentStarting
                                } else {
                                    T::CloudAgentVerifying
                                }),
                            ))
                    }
                    "failed" => {
                        let error = flow.error.as_deref().unwrap_or_default();
                        let key = if error.contains("did not accept that code") {
                            T::CloudAgentCodeRejected
                        } else if error.contains("timed out") {
                            T::CloudAgentTimedOut
                        } else {
                            T::CloudErrorFailed
                        };
                        body = body.child(div().text_color(p::error_text()).child(self.text(key)));
                    }
                    "waiting" => {
                        if let Some(prompt) = &flow.prompt {
                            let mut content =
                                column().pl(px(10.)).border_l_2().border_color(p::blue());
                            if let Some(code) = &prompt.user_code {
                                let copy = code.clone();
                                content = content
                                    .child(note(self.text(T::CloudAgentEnterCode)))
                                    .child(
                                        row()
                                            .child(
                                                heading(code.clone())
                                                    .font_family(p::MONO_FONT)
                                                    .text_size(px(17.)),
                                            )
                                            .child(self.cloud_button(
                                                format!("cloud-agent-copy-{agent}"),
                                                if vm.copied.as_ref() == Some(code) {
                                                    T::CloudLinkCopied
                                                } else {
                                                    T::CloudAgentCopyCode
                                                },
                                                false,
                                                cx,
                                                move |shell, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui::ClipboardItem::new_string(
                                                            copy.clone(),
                                                        ),
                                                    );
                                                    shell.cloud.vm.copied = Some(copy.clone());
                                                    cx.notify();
                                                },
                                            )),
                                    );
                            }
                            let url = prompt.url.clone();
                            content = content.child(row().child(self.cloud_button(
                                format!("cloud-agent-page-{agent}"),
                                T::CloudAgentOpenPage,
                                false,
                                cx,
                                move |shell, cx| shell.open_external_url(&url, cx),
                            )));
                            if prompt.needs_code {
                                if let Some(input) = self.cloud.codes.get(agent) {
                                    content = content
                                        .child(
                                            input_chrome(input, cx)
                                                .p(px(6.))
                                                .border_1()
                                                .border_color(p::card_border())
                                                .child(input.clone()),
                                        )
                                        .child(row().child(self.cloud_button(
                                            format!("cloud-agent-code-{agent}"),
                                            T::CloudAgentSubmitCode,
                                            vm.pending
                                                || input.read(cx).content().trim().is_empty(),
                                            cx,
                                            move |shell, cx| {
                                                shell.cloud_agent_action(agent, "code", cx)
                                            },
                                        )));
                                }
                            }
                            body = body.child(content);
                        }
                    }
                    _ => {}
                }
            }
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn opening_locations_reads_one_vm_without_waking_it(cx: &mut gpui::TestAppContext) {
        use crate::shell::{host::ManualClock, test_host::open_window};
        use std::rc::Rc;
        let (shell, mut cx) = open_window(Rc::new(ManualClock::new()), Default::default(), cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.cloud.access.status.signed_in = true;
                shell.cloud.access.configured = Some(true);
                shell.api.take_cloud_requests();
                shell.open_remote_host_settings(cx);
                shell.refresh_cloud_vm(cx);
                assert!(matches!(
                    shell.api.take_cloud_requests().as_slice(),
                    [CloudRequest {
                        operation: CloudOperation::Vm,
                        ..
                    }]
                ));
                assert_eq!(shell.cloud.codes.len(), 2);
                assert!(shell.cloud.vm.pending);
                assert!(shell.cloud.vm.refresh_after);
            })
        });
    }

    #[test]
    fn usage_stays_inside_the_meter() {
        assert_eq!(usage_fraction(1, 0), 0.);
        assert_eq!(usage_fraction(7200, 36000), 0.2);
        assert_eq!(usage_fraction(400000, 360000), 1.);
    }
    #[test]
    fn blockers_are_localized_and_unknown_reasons_are_safe() {
        assert_eq!(
            block_reason("A Cloud result is waiting for a decision"),
            T::CloudVmBlockedResult
        );
        assert_eq!(
            block_reason("A Cloud turn is running"),
            T::CloudVmBlockedTurn
        );
        assert_eq!(
            block_reason("An agent sign-in is in progress"),
            T::CloudVmBlockedLogin
        );
        assert_eq!(block_reason("future"), T::CloudVmBlocked);
    }
}

//! Screen viewing permission belongs to this app process. Never persist it,
//! include it in a pairing offer, or let a phone turn it on.
use super::*;
use backend_protocol::MobileDevice;
use ui_core::host::{Dialog, HostError};

const DURATION: Duration = Duration::from_secs(15 * 60);
const MAX_GAP_MS: i64 = 5_000;

struct Share {
    device: MobileDevice,
    until: String,
    viewing: bool,
    // All windows can stop this task. Dropping it also cancels an unsubmitted frame.
    _task: Task<()>,
}

struct Sharing(Option<Share>);
impl gpui::Global for Sharing {}

fn current(cx: &App) -> Option<&Share> {
    cx.try_global::<Sharing>()?.0.as_ref()
}

pub(super) fn sharing_screen(cx: &App) -> bool {
    current(cx).is_some()
}

fn stop(cx: &mut App) {
    cx.set_global(Sharing(None));
    cx.refresh_windows();
}

struct Consent {
    deadline: Tick,
    end_ms: i64,
    last_ms: i64,
}

impl Consent {
    fn new(now: Tick, wall: i64) -> Self {
        Self {
            deadline: now.saturating_add(DURATION),
            end_ms: wall.saturating_add(DURATION.as_millis() as i64),
            last_ms: wall,
        }
    }

    // Also fail closed on resume, a clock reversal or a stalled capture.
    fn valid(&mut self, now: Tick, wall: i64) -> bool {
        let gap = wall.saturating_sub(self.last_ms);
        self.last_ms = wall;
        now < self.deadline && wall < self.end_ms && (0..MAX_GAP_MS).contains(&gap)
    }
}

impl ChroShell {
    pub(super) fn stop_sharing_with(device: Uuid, cx: &mut App) {
        if current(cx).is_some_and(|s| s.device.id == device) {
            stop(cx);
        }
    }

    pub(super) fn screen_share_control(
        &self,
        device: &MobileDevice,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self
            .host
            .capabilities()
            .contains(&ui_core::host::Capability::ScreenCapture)
        {
            return None;
        }
        let target = device.clone();
        let active = current(cx);
        let sharing = active.is_some_and(|share| share.device.id == device.id);
        let disabled = self.settings_state.mobile_panel.revoking || (active.is_some() && !sharing);
        let label = if sharing {
            T::MobileScreenStop
        } else {
            T::MobileScreenAllow
        };
        Some(super::mobile::mobile_button(
            format!("mobile-share-{index}"),
            self.text(label),
            disabled,
            cx.surface_listener(move |shell, _, _, cx| {
                if sharing {
                    Self::stop_sharing_with(target.id, cx);
                } else {
                    shell.confirm_screen_share(target.clone(), cx);
                }
            }),
        ))
    }

    fn confirm_screen_share(&self, device: MobileDevice, cx: &mut Context<Self>) {
        let answer = self.host.dialog(Dialog {
            title: self.text_with(T::MobileScreenTitle, &[("name", &device.name)]),
            message: self.text(T::MobileScreenWarning).into(),
            buttons: vec![
                self.text(T::MobileRevokeCancel).into(),
                self.text(T::MobileScreenAllow).into(),
            ],
        });
        cx.spawn(async move |shell, cx| {
            if matches!(answer.await, Ok(Some(1))) {
                let _ = shell.update(cx, |shell, cx| shell.share_screen(device, cx));
            }
        })
        .detach();
    }

    fn share_screen(&mut self, device: MobileDevice, cx: &mut Context<Self>) {
        if current(cx).is_some()
            || !self
                .settings_state
                .mobile_panel
                .devices
                .iter()
                .any(|d| d.id == device.id)
        {
            return;
        }
        let Some(backend) = self.backend() else {
            return;
        };
        let capture = match self.host.begin_screen_preview() {
            Ok(source) => source,
            Err(error) => {
                let key = if matches!(error, HostError::Denied) {
                    T::MobileScreenPermission
                } else {
                    T::MobileScreenError
                };
                self.show_toast(self.text(key).into(), true, cx);
                return;
            }
        };
        self.settings_state.mobile_panel.drop_offer();
        let clock = self.clock.clone();
        let mut consent = Consent::new(clock.monotonic(), clock.unix_millis());
        let until = (self.local_now() + chrono::Duration::minutes(15))
            .format("%H:%M")
            .to_string();
        let id = device.id;
        let task = cx.spawn(async move |shell, cx| {
            let mut viewing = false;
            let mut live_until = clock.monotonic();
            let mut valid = || consent.valid(clock.monotonic(), clock.unix_millis());
            let failed = loop {
                cx.background_executor()
                    .timer(Duration::from_millis(if viewing { 120 } else { 350 }))
                    .await;
                if !valid()
                    || !shell
                        .update(cx, |shell, _| !shell.window_closed && shell.backend_ready())
                        .unwrap_or(false)
                {
                    break false;
                }
                let Ok(request) = backend.screen_request(id).await else {
                    break true;
                };
                if !valid() {
                    break false;
                }
                let now = clock.monotonic();
                if request.is_some() {
                    live_until = now.saturating_add(Duration::from_secs(1));
                }
                if viewing != (now < live_until) {
                    viewing = now < live_until;
                    cx.update(|cx| {
                        if let Some(active) = cx.global_mut::<Sharing>().0.as_mut() {
                            active.viewing = viewing;
                            cx.refresh_windows();
                        }
                    });
                }
                if let Some(request) = request {
                    let Ok(bytes) = capture().await else {
                        break true;
                    };
                    if !valid() {
                        break false;
                    }
                    if backend.send_screen_frame(id, request, bytes).await.is_err() {
                        break true;
                    }
                }
            };
            cx.update(stop);
            if failed {
                let _ = shell.update(cx, |shell, cx| {
                    shell.show_toast(shell.text(T::MobileScreenError).into(), true, cx);
                });
            }
        });
        cx.set_global(Sharing(Some(Share {
            device,
            until,
            viewing: false,
            _task: task,
        })));
        cx.refresh_windows();
    }

    pub(in crate::shell) fn screen_share_banner(&self, cx: &App) -> Option<AnyElement> {
        let share = current(cx)?;
        let label = self.text_with(
            if share.viewing {
                T::MobileScreenLive
            } else {
                T::MobileScreenReady
            },
            &[("name", &share.device.name), ("time", &share.until)],
        );
        Some(
            div()
                .absolute()
                .top(px(44.))
                .left_0()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    div()
                        .occlude()
                        .flex()
                        .items_center()
                        .max_w_full()
                        .gap(px(10.))
                        .py(px(5.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(p::canvas())
                        .border_1()
                        .border_color(p::blue())
                        .text_size(px(13.))
                        .text_color(p::text())
                        .child(div().min_w_0().truncate().child(label))
                        .child(super::mobile::mobile_button(
                            "mobile-stop-sharing",
                            self.text(T::MobileScreenStop),
                            false,
                            |_, _, cx| stop(cx),
                        )),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_share_requires_uninterrupted_time_on_both_clocks() {
        let fresh = || Consent::new(Tick(1), 1000);
        assert!(fresh().valid(Tick(2), 1400));
        assert!(!fresh().valid(Tick(2), 999));
        assert!(!fresh().valid(Tick(2), 6000));
        assert!(!fresh().valid(Tick(1).saturating_add(DURATION), 1100));
        let mut grant = fresh();
        grant.last_ms = grant.end_ms - 100;
        assert!(!grant.valid(Tick(2), grant.end_ms));
    }
}

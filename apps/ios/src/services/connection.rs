//! What the screens show of the link to the active desktop. The link reports
//! every attempt; a person sees a gap only once it lasts: a drop shorter than
//! [`BLIP`] is not shown, and only [`GRACE`] without an answer reads as a
//! desktop that cannot be reached. The link keeps trying throughout.
use super::pairing::HostConnection;
use super::Client;
use gpui::{AppLifecyclePhase, Context, Subscription, Task};
use mobile_link::client::LinkState;
use std::time::{Duration, Instant};

/// A gap this short is not shown, nor what a launch waits for.
pub const BLIP: Duration = Duration::from_millis(300);
/// How long the desktop may stay silent before it is called unreachable.
pub const GRACE: Duration = Duration::from_secs(5);

/// Time without a connection.
#[derive(Clone, Copy, Debug)]
struct Gap {
    since: Instant,
    /// The first [`BLIP`] of it still shows as connected.
    masked: bool,
}

/// The latest attempt to connect, for the details of an unreachable desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attempt {
    pub at: Instant,
    /// Why the last attempt that ended failed.
    pub error: Option<String>,
}

/// The link's state over time. Every method takes the current time.
#[derive(Clone, Debug)]
pub struct ConnectionStatus {
    link: HostConnection,
    gap: Option<Gap>,
    was_connected: bool,
    launched: Option<Instant>,
    attempt: Option<Attempt>,
    details_open: bool,
}

impl ConnectionStatus {
    /// A link that starts connecting now.
    pub fn new(now: Instant) -> Self {
        Self {
            link: HostConnection::Connecting,
            gap: Some(Gap {
                since: now,
                masked: false,
            }),
            was_connected: false,
            launched: None,
            attempt: None,
            details_open: false,
        }
    }

    /// The app was launched just now.
    pub fn launch(&mut self, now: Instant) {
        self.launched = Some(now);
    }

    /// The link's state changed; `failure` is why its last attempt failed.
    pub fn observe(&mut self, state: &LinkState, failure: Option<String>, now: Instant) {
        self.link = HostConnection::from_state(state);
        match state {
            LinkState::Connected => {
                self.was_connected = true;
                self.attempt = None;
            }
            LinkState::Connecting { .. } => {
                let error = self.attempt.take().and_then(|attempt| attempt.error);
                self.attempt = Some(Attempt { at: now, error });
            }
            LinkState::Waiting { .. } => {
                self.attempt = Some(Attempt {
                    at: now,
                    error: Some(failure.unwrap_or_else(|| "Connection closed".to_owned())),
                });
            }
            _ => {}
        }
        if self.link != HostConnection::Connecting {
            self.gap = None;
            self.details_open = false;
        } else if self.gap.is_none() {
            self.gap = Some(Gap {
                since: now,
                masked: true,
            });
        }
    }

    /// Try again: the desktop gets another [`GRACE`] to answer.
    pub fn retry(&mut self, now: Instant) {
        self.restart(now, false);
    }

    /// The app is back on screen: time spent away was not spent waiting.
    pub fn resume(&mut self, now: Instant) {
        self.restart(now, self.was_connected);
    }

    fn restart(&mut self, now: Instant, masked: bool) {
        if let Some(gap) = &mut self.gap {
            *gap = Gap { since: now, masked };
            self.details_open = false;
        }
    }

    pub fn toggle_details(&mut self) {
        self.details_open = !self.details_open;
    }

    pub fn shown(&self, now: Instant) -> HostConnection {
        let Some(gap) = &self.gap else {
            return self.link;
        };
        let elapsed = now.saturating_duration_since(gap.since);
        if elapsed >= GRACE {
            HostConnection::Unreachable
        } else if gap.masked && elapsed < BLIP {
            HostConnection::Connected
        } else {
            HostConnection::Connecting
        }
    }

    /// The first moment after a launch, when only the app's mark shows.
    pub fn is_launching(&self, now: Instant) -> bool {
        self.launched
            .is_some_and(|at| now.saturating_duration_since(at) < BLIP)
    }

    /// The latest attempt, while the details are open.
    pub fn details(&self) -> Option<&Attempt> {
        self.attempt.as_ref().filter(|_| self.details_open)
    }

    /// When what is shown changes next without the link changing.
    fn next_change(&self, now: Instant) -> Option<Duration> {
        let gap = self.gap.iter().flat_map(|gap| {
            let masked = gap.masked.then_some(gap.since + BLIP);
            masked.into_iter().chain([gap.since + GRACE])
        });
        self.launched
            .map(|at| at + BLIP)
            .into_iter()
            .chain(gap)
            .filter(|at| *at > now)
            .min()
            .map(|at| at.duration_since(now))
    }
}

/// What a screen draws of the connection.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Shown {
    connection: HostConnection,
    launching: bool,
    details: Option<Attempt>,
}

impl Shown {
    fn of(status: &ConnectionStatus, now: Instant) -> Self {
        Self {
            connection: status.shown(now),
            launching: status.is_launching(now),
            details: status.details().cloned(),
        }
    }
}

/// The active desktop's connection, told to its observers when what it shows changes.
pub struct Connection {
    client: Client,
    status: ConnectionStatus,
    shown: Shown,
    /// Wakes when time alone changes what is shown.
    wake: Option<Task<()>>,
    _watch: Task<()>,
    _lifecycle: Subscription,
}

impl Connection {
    pub fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let now = cx.background_executor().now();
        let mut status = ConnectionStatus::new(now);
        let link = client.link().clone();
        let mut states = link.states();
        let state = states.borrow_and_update().clone();
        status.observe(&state, link.last_connect_failure(), now);
        let watch = cx.spawn(async move |this, cx| {
            while states.changed().await.is_ok() {
                let state = states.borrow_and_update().clone();
                let failure = link.last_connect_failure();
                let seen = this.update(cx, |this, cx| {
                    this.change(cx, |status, now| status.observe(&state, failure, now))
                });
                if seen.is_err() {
                    return;
                }
            }
        });
        let this = cx.weak_entity();
        let lifecycle = cx.on_app_lifecycle(move |phase, cx| {
            if phase == AppLifecyclePhase::Foreground {
                this.update(cx, |this, cx| this.resume(cx)).ok();
            }
        });
        let shown = Shown::of(&status, now);
        let mut connection = Self {
            client,
            status,
            shown,
            wake: None,
            _watch: watch,
            _lifecycle: lifecycle,
        };
        connection.refresh(cx);
        connection
    }

    pub fn shown(&self) -> HostConnection {
        self.shown.connection
    }

    /// Whether what the screens hold is live and a message can be sent.
    pub fn is_connected(&self) -> bool {
        self.shown.connection == HostConnection::Connected
    }

    pub fn is_launching(&self) -> bool {
        self.shown.launching
    }

    pub fn details(&self) -> Option<&Attempt> {
        self.shown.details.as_ref()
    }

    /// The app was launched just now: its mark shows first.
    pub fn launch(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |status, now| status.launch(now));
    }

    /// Tries now instead of after the wait, keeping the screens as they are.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        self.client.link().connection_may_have_changed();
        self.change(cx, |status, now| status.retry(now));
    }

    fn resume(&mut self, cx: &mut Context<Self>) {
        self.client.link().connection_may_have_changed();
        self.change(cx, |status, now| status.resume(now));
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |status, _| status.toggle_details());
    }

    fn change(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ConnectionStatus, Instant),
    ) {
        change(&mut self.status, cx.background_executor().now());
        self.refresh(cx);
    }

    /// Tells the observers what changed by now, and wakes for what time changes next.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let shown = Shown::of(&self.status, now);
        if shown != self.shown {
            self.shown = shown;
            cx.notify();
        }
        self.wake = self.status.next_change(now).map(|delay| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                this.update(cx, |this, cx| this.refresh(cx)).ok();
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext, Entity, TestAppContext};
    use mobile_link::client::testing::{FakeDesk, Push};

    const MS: Duration = Duration::from_millis(1);

    fn trying(attempt: u32) -> LinkState {
        LinkState::Connecting { attempt }
    }

    fn waiting(failures: u32) -> LinkState {
        LinkState::Waiting {
            failures,
            delay: Duration::from_secs(1),
        }
    }

    fn connected(now: Instant) -> ConnectionStatus {
        let mut status = ConnectionStatus::new(now);
        status.observe(&LinkState::Connected, None, now);
        status
    }

    #[test]
    fn a_launch_shows_the_mark_then_connecting_then_unreachable_after_the_grace() {
        let start = Instant::now();
        let mut status = ConnectionStatus::new(start);
        status.launch(start);
        status.observe(&trying(1), None, start);
        assert!(status.is_launching(start + BLIP - MS));
        assert!(!status.is_launching(start + BLIP));
        assert_eq!(status.shown(start), HostConnection::Connecting);
        // Failures in between do not extend the grace.
        status.observe(&waiting(1), Some("refused".into()), start + BLIP);
        status.observe(&trying(2), None, start + BLIP * 2);
        assert_eq!(status.shown(start + GRACE - MS), HostConnection::Connecting);
        assert_eq!(status.shown(start + GRACE), HostConnection::Unreachable);
    }

    #[test]
    fn a_drop_shows_only_once_it_outlasts_a_blip() {
        let start = Instant::now();
        let mut status = connected(start);
        let drop = start + GRACE * 10;
        status.observe(&waiting(1), None, drop);
        assert_eq!(status.shown(drop + BLIP - MS), HostConnection::Connected);
        assert_eq!(status.shown(drop + BLIP), HostConnection::Connecting);
        assert_eq!(status.shown(drop + GRACE), HostConnection::Unreachable);
        status.observe(&LinkState::Connected, None, drop + GRACE * 2);
        assert_eq!(status.shown(drop + GRACE * 9), HostConnection::Connected);
        assert_eq!(status.next_change(drop + GRACE * 9), None);
    }

    #[test]
    fn details_open_on_request_and_close_once_connected() {
        let start = Instant::now();
        let mut status = ConnectionStatus::new(start);
        status.observe(&waiting(1), Some("Connection refused".into()), start);
        assert_eq!(status.details(), None);
        status.toggle_details();
        // The next attempt keeps the reason the last one failed.
        status.observe(&trying(2), None, start + BLIP);
        assert_eq!(
            status.details(),
            Some(&Attempt {
                at: start + BLIP,
                error: Some("Connection refused".into())
            })
        );
        status.toggle_details();
        assert_eq!(status.details(), None);
        status.toggle_details();
        status.observe(&LinkState::Connected, None, start + GRACE);
        status.observe(&waiting(1), None, start + GRACE * 2);
        assert_eq!(status.details(), None, "the next gap starts closed");
    }

    #[test]
    fn trying_again_and_coming_back_to_the_app_restart_the_grace() {
        let start = Instant::now();
        let mut status = connected(start);
        status.observe(&waiting(1), None, start);
        let later = start + GRACE * 100;
        assert_eq!(status.shown(later), HostConnection::Unreachable);
        status.retry(later);
        assert_eq!(status.shown(later), HostConnection::Connecting);
        assert_eq!(status.shown(later + GRACE), HostConnection::Unreachable);

        let back = later + GRACE * 100;
        status.resume(back);
        assert_eq!(status.shown(back), HostConnection::Connected);
        assert_eq!(status.shown(back + BLIP), HostConnection::Connecting);
        assert_eq!(status.shown(back + GRACE), HostConnection::Unreachable);

        let mut never_connected = ConnectionStatus::new(start);
        never_connected.resume(later);
        assert_eq!(never_connected.shown(later), HostConnection::Connecting);
    }

    #[test]
    fn a_refusal_is_shown_at_once_and_stays() {
        let start = Instant::now();
        for (state, shown) in [
            (LinkState::AuthFailed, HostConnection::AuthFailed),
            (LinkState::Incompatible, HostConnection::Incompatible),
        ] {
            let mut status = connected(start);
            status.observe(&waiting(1), None, start);
            status.observe(&state, None, start + GRACE * 2);
            assert_eq!(status.shown(start + GRACE * 2), shown);
            status.retry(start + GRACE * 3);
            assert_eq!(status.shown(start + GRACE * 9), shown);
        }
    }

    /// Waits for the link's own runtime; the shown state follows the test's clock.
    fn until(
        connection: &Entity<Connection>,
        cx: &mut TestAppContext,
        what: &str,
        met: impl Fn(&Connection) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if connection.read_with(cx, |c, _| met(c)) {
                return;
            }
            assert!(Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn the_shown_state_follows_the_clock_and_returns_by_itself(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link.clone(), runtime.handle().clone());
        let connection = cx.new(|cx| Connection::new(client, cx));
        until(&connection, cx, "connected", Connection::is_connected);

        // The desk goes away and leaves every attempt unanswered.
        desk.hang_next(1000);
        desk.push(Push::Close(1001));
        until(&connection, cx, "dropped", |c| c.status.gap.is_some());
        let shown = |cx: &mut TestAppContext| connection.read_with(cx, |c, _| c.shown());
        assert_eq!(shown(cx), HostConnection::Connected);
        cx.executor().advance_clock(BLIP);
        cx.run_until_parked();
        assert_eq!(shown(cx), HostConnection::Connecting);
        cx.executor().advance_clock(GRACE);
        cx.run_until_parked();
        assert_eq!(shown(cx), HostConnection::Unreachable);

        connection.update(cx, |c, cx| c.retry(cx));
        assert_eq!(shown(cx), HostConnection::Connecting);
        link.stop();
    }
}

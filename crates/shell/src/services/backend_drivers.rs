//! The drivers that project the backend into one window's service bridge:
//! the session list (with everything it follows) and the app events. They
//! run while the backend is ready on the service executor. A driver that
//! ends starts again shortly after. Native hosts use a dedicated worker;
//! deterministic UI schedulers keep execution on their controlled test loop.

use std::rc::Rc;
use std::time::Duration;

use futures::future::{select, Either, LocalBoxFuture};

use super::backend::Backend;
use super::{rt, SharedApiState};

/// What drivers ask the host for besides the backend.
#[derive(Clone)]
pub(crate) struct DriverHost {
    pub(crate) media: Rc<dyn ui_core::host::Media>,
    pub(crate) interaction: Rc<dyn ui_core::host::Interaction>,
}

impl DriverHost {
    pub(crate) fn of(host: &Rc<dyn ui_core::host::Host>) -> Self {
        Self {
            media: host.clone(),
            interaction: host.clone(),
        }
    }
}

/// How long a driver that ended waits before it starts again.
const RESTART_DELAY: Duration = Duration::from_millis(100);

type Driver = (&'static str, Rc<dyn Fn() -> LocalBoxFuture<'static, ()>>);

/// Starts the window's drivers against the backend behind `host`.
/// Aborting the returned task stops feeds and command dispatch. The UI-state
/// writer retains failed edits and stops after its final owner leaves and
/// every queued revision has been acknowledged.
pub(crate) fn follow(host: Rc<dyn ui_core::host::Host>, api: SharedApiState) -> rt::JoinHandle<()> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        super::background::follow(host, api)
    }
    #[cfg(target_arch = "wasm32")]
    {
        follow_local(Backend::new(host.clone()), DriverHost::of(&host), api)
    }
}

pub(super) fn follow_local(
    backend: Backend,
    driver_host: DriverHost,
    api: SharedApiState,
) -> rt::JoinHandle<()> {
    let session_list = {
        let (backend, api) = (backend.clone(), api.clone());
        Rc::new(move || -> LocalBoxFuture<'static, ()> {
            Box::pin(super::session_driver::drive_session_list(
                backend.clone(),
                driver_host.clone(),
                api.clone(),
            ))
        })
    };
    let app_events = Rc::new(move || -> LocalBoxFuture<'static, ()> {
        Box::pin(super::app_event_driver::drive_app_events(
            backend.clone(),
            api.clone(),
        ))
    });
    supervise([("session-list", session_list), ("app-event", app_events)])
}

fn supervise(drivers: [Driver; 2]) -> rt::JoinHandle<()> {
    rt::spawn(rt::run_scoped(async move {
        let [(first_name, first), (second_name, second)] = drivers;
        let mut first_task = rt::spawn(first());
        let mut second_task = rt::spawn(second());
        loop {
            match select(&mut first_task, &mut second_task).await {
                Either::Left((result, _)) => {
                    report(first_name, result);
                    rt::time::sleep(RESTART_DELAY).await;
                    first_task = rt::spawn(first());
                }
                Either::Right((result, _)) => {
                    report(second_name, result);
                    rt::time::sleep(RESTART_DELAY).await;
                    second_task = rt::spawn(second());
                }
            }
        }
    }))
}

fn report(driver: &str, result: Result<(), rt::JoinError>) {
    if let Err(error) = result {
        if !error.is_cancelled() {
            tracing::warn!(target: "backend", driver, %error, "backend driver failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::services::rt::testing::TestRuntime;

    fn counting(
        starts: &Rc<Cell<u32>>,
        finishes: bool,
    ) -> Rc<dyn Fn() -> LocalBoxFuture<'static, ()>> {
        let starts = starts.clone();
        Rc::new(move || {
            starts.set(starts.get() + 1);
            if finishes {
                Box::pin(async {})
            } else {
                Box::pin(futures::future::pending())
            }
        })
    }

    #[test]
    fn an_ended_driver_starts_again_after_the_delay_and_abort_stops_all() {
        let mut runtime = TestRuntime::new();
        let ending = Rc::new(Cell::new(0));
        let running = Rc::new(Cell::new(0));
        let supervisor = supervise([
            ("ending", counting(&ending, true)),
            ("running", counting(&running, false)),
        ]);
        runtime.settle();
        assert_eq!((ending.get(), running.get()), (1, 1));
        runtime.advance(RESTART_DELAY / 2);
        assert_eq!(ending.get(), 1, "the restart waits for the delay");
        runtime.advance(RESTART_DELAY);
        assert_eq!((ending.get(), running.get()), (2, 1));
        supervisor.abort();
        runtime.advance(RESTART_DELAY * 4);
        assert_eq!(
            (ending.get(), running.get()),
            (2, 1),
            "aborted drivers stay stopped"
        );
    }
}

//! The UI-state writer owns retries independently of the window's followers.

use std::time::Duration;

use futures::FutureExt as _;

use super::{backend::Backend, rt, SharedApiState};

pub(super) struct WriterLease(SharedApiState);

impl Drop for WriterLease {
    fn drop(&mut self) {
        self.0.inner.lock().unwrap().ui.writer_owners -= 1;
        self.0.ui_flush_notify.notify_one();
    }
}

pub(super) fn start(client: Backend, api: SharedApiState) -> WriterLease {
    let should_start = {
        let mut inner = api.inner.lock().unwrap();
        inner.ui.writer_owners += 1;
        !std::mem::replace(&mut inner.ui.writer_running, true)
    };
    if should_start {
        rt::spawn_detached(drive(client, api.clone()));
    }
    WriterLease(api)
}

async fn drive(client: Backend, api: SharedApiState) {
    let mut flush = rt::time::interval(Duration::from_millis(500));
    let mut refresh = rt::time::interval(Duration::from_secs(2));
    flush.set_missed_tick_behavior(rt::time::MissedTickBehavior::Delay);
    refresh.set_missed_tick_behavior(rt::time::MissedTickBehavior::Delay);
    loop {
        {
            let mut inner = api.inner.lock().unwrap();
            if inner.ui.writer_owners == 0 && inner.ui.pending_ui_writes.is_empty() {
                inner.ui.writer_running = false;
                return;
            }
        }
        futures::select! {
            () = api.ui_flush_notify.notified().fuse() => {},
            _ = flush.tick().fuse() => {},
            _ = refresh.tick().fuse() => {
                let owned = api.inner.lock().unwrap().ui.writer_owners > 0;
                if owned {
                    super::session_driver::refresh_ui_state(&client, &api).await;
                }
            },
        }
        flush_pending(&client, &api).await;
    }
}

pub(super) async fn flush_pending(client: &Backend, api: &SharedApiState) {
    let (revision, patch) = api.take_ui_write_batch();
    if patch.is_empty() {
        api.ui_state_flushed(revision, Ok(()));
        return;
    }
    match client.write_ui_state(&patch).await {
        Ok(written) => {
            let needs_read = !api.accept_ui_state_write(&written);
            api.commit_ui_writes(revision, &patch);
            api.ui_state_flushed(revision, Ok(()));
            if needs_read {
                super::session_driver::refresh_ui_state(client, api).await;
            }
        }
        Err(error) => {
            let error = format!("{error:#}");
            tracing::warn!(target: "backend", %error, revision, "UI-state persistence failed; retaining edits for retry");
            api.requeue_ui_writes(patch);
            api.ui_state_flushed(revision, Err(error));
        }
    }
}

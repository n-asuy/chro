//! What a domain model shares between the link's runtime and the screens:
//! state behind a lock that announces each change, and the rule about saves
//! whose answer never came.
use crate::api::ApiError;
use server_contract::operator::ErrorCode;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

/// State that both tokio tasks and GPUI views read. Every `update` bumps a
/// version that `changes()` receivers wake on; the lock is never held across
/// an await.
pub struct Observed<S> {
    shared: Arc<Shared<S>>,
}

struct Shared<S> {
    state: Mutex<S>,
    version: watch::Sender<u64>,
}

impl<S> Clone for Observed<S> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
        }
    }
}

impl<S> Observed<S> {
    pub fn new(state: S) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                version: watch::Sender::new(0),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, S> {
        // A panic while holding the lock leaves plain data behind; keep using it.
        self.shared
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn read<R>(&self, read: impl FnOnce(&S) -> R) -> R {
        read(&self.lock())
    }

    pub fn update<R>(&self, change: impl FnOnce(&mut S) -> R) -> R {
        let result = change(&mut self.lock());
        self.shared.version.send_modify(|version| *version += 1);
        result
    }

    /// Wakes after each `update`. Awaiting it needs no tokio timer, so a GPUI
    /// task may await it directly.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.shared.version.subscribe()
    }
}

impl<S: Clone> Observed<S> {
    pub fn snapshot(&self) -> S {
        self.read(S::clone)
    }
}

/// Re-renders `view` whenever `changes` reports an update, for as long as the view lives.
pub fn notify_on_change<V: 'static>(mut changes: watch::Receiver<u64>, cx: &mut gpui::Context<V>) {
    cx.spawn(async move |this, cx| {
        while changes.changed().await.is_ok() {
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// A call that may have reached the desktop and taken effect although its
/// answer never came back (a deadline, a dropped connection). What happened
/// is decided by reading the value again.
pub fn outcome_unknown(error: &ApiError) -> bool {
    error.is(ErrorCode::Timeout) || error.is(ErrorCode::Unreachable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn updates_wake_every_receiver_and_reads_see_them() {
        let observed = Observed::new(1);
        let mut changes = observed.changes();
        observed.update(|n| *n += 1);
        changes.changed().await.unwrap();
        assert_eq!(observed.snapshot(), 2);
        assert!(outcome_unknown(&ApiError::new(ErrorCode::Timeout, "late")));
        assert!(!outcome_unknown(&ApiError::new(
            ErrorCode::InvalidRequest,
            "no"
        )));
    }
}

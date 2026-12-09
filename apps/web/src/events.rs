//! The host view's event stream: one subscriber at a time, fed by the
//! runtime's browser listeners and by the transport's session-ended signal.
//!
//! A subscription's first event is the backend's status, as on every host:
//! the server that served this page is the backend, so it is ready.

use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll};

use futures::Stream;
use futures::channel::mpsc;
use ui_core::host::{BACKEND_READY, HostError, HostEvent, HostStream, SESSION_ENDED_ROUTE};

type Sender = mpsc::UnboundedSender<Result<HostEvent, HostError>>;

#[derive(Default)]
pub(crate) struct EventHub {
    subscriber: RefCell<Option<(u64, Sender)>>,
    next_subscriber: Cell<u64>,
    session_ended: Cell<bool>,
}

impl EventHub {
    pub(crate) fn publish(&self, event: HostEvent) {
        if let Some((_, sender)) = &*self.subscriber.borrow() {
            let _ = sender.unbounded_send(Ok(event));
        }
    }

    /// Records that the browser session ended (a backend request or socket
    /// upgrade answered 401) and tells the subscriber once; the session
    /// cannot be renewed from inside the page.
    /// A subscriber that attaches later learns it on attaching.
    pub(crate) fn end_session(&self) {
        if !self.session_ended.replace(true) {
            self.publish(HostEvent::Route(SESSION_ENDED_ROUTE.into()));
        }
    }

    #[cfg(test)]
    pub(crate) fn session_ended(&self) -> bool {
        self.session_ended.get()
    }

    /// The single subscription, or a stream that reports `InvalidInput` once
    /// and ends when another subscription is live. `keep` lives as long as the
    /// subscription (the runtime's browser listeners).
    pub(crate) fn subscribe<K: Unpin + 'static>(
        self: &Rc<Self>,
        keep: impl FnOnce() -> K,
    ) -> HostStream<HostEvent> {
        if self.subscriber.borrow().is_some() {
            let (sender, receiver) = mpsc::unbounded();
            let _ = sender.unbounded_send(Err(HostError::InvalidInput(
                "this host view already has an event subscriber".into(),
            )));
            return Box::pin(receiver);
        }
        let id = self.next_subscriber.get();
        self.next_subscriber.set(id + 1);
        let (sender, receiver) = mpsc::unbounded();
        let _ = sender.unbounded_send(Ok(HostEvent::BackendStatus {
            phase: BACKEND_READY.into(),
            message: None,
        }));
        if self.session_ended.get() {
            let _ = sender.unbounded_send(Ok(HostEvent::Route(SESSION_ENDED_ROUTE.into())));
        }
        *self.subscriber.borrow_mut() = Some((id, sender));
        Box::pin(Subscription {
            receiver,
            hub: Rc::downgrade(self),
            id,
            _keep: keep(),
        })
    }
}

struct Subscription<K> {
    receiver: mpsc::UnboundedReceiver<Result<HostEvent, HostError>>,
    hub: Weak<EventHub>,
    id: u64,
    _keep: K,
}

impl<K: Unpin> Stream for Subscription<K> {
    type Item = Result<HostEvent, HostError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.get_mut().receiver).poll_next(cx)
    }
}

impl<K> Drop for Subscription<K> {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            let mut subscriber = hub.subscriber.borrow_mut();
            if subscriber.as_ref().is_some_and(|(id, _)| *id == self.id) {
                *subscriber = None;
            }
        }
    }
}

//! The transport of a window's host view: shared UI calls it on the UI
//! thread, and it runs each operation on one desktop I/O thread, where the
//! loopback client and its sockets live, against whatever backend the
//! process supervisor reports as ready at that moment.
//!
//! Results come back through channels, so shared UI never touches the I/O
//! runtime. Dropping a returned future or stream cancels its operation or
//! subscription on the I/O thread.

use std::rc::Rc;

use futures::channel::{mpsc, oneshot};
use futures::future::{select, Either, LocalBoxFuture};
use futures::{SinkExt as _, StreamExt as _};
use ui_core::host::{
    FeedFrame, Handle, HostError, HostFuture, HostStream, Request, Response, Transport,
};

use backend_client::transport::HttpTransport;

type Job = Box<
    dyn FnOnce(Option<Rc<HttpTransport>>, Rc<HttpTransport>) -> LocalBoxFuture<'static, ()> + Send,
>;

/// The UI-thread side of the I/O thread.
pub(crate) struct ForegroundTransport {
    jobs: tokio::sync::mpsc::UnboundedSender<Job>,
}

impl ForegroundTransport {
    /// Starts the I/O thread. `base_url` reports the ready backend's origin,
    /// `None` while the backend is not ready.
    pub(crate) fn start(base_url: impl Fn() -> Option<String> + Send + 'static) -> Self {
        let (jobs, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Job>();
        std::thread::Builder::new()
            .name("chro-host-transport".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        tracing::error!(%error, "failed to build the host transport runtime");
                        return;
                    }
                };
                tokio::task::LocalSet::new().block_on(&runtime, async move {
                    // Feedback goes to a fixed endpoint and carries no
                    // backend credentials, so it needs no ready backend.
                    let unbound = Rc::new(HttpTransport::new(String::new()));
                    let mut current: Option<(String, Rc<HttpTransport>)> = None;
                    while let Some(job) = receiver.recv().await {
                        let backend = match base_url() {
                            Some(url) => {
                                if current.as_ref().is_none_or(|(bound, transport)| {
                                    *bound != url || !transport.matches_current_auth(&url)
                                }) {
                                    current = Some((url.clone(), Rc::new(HttpTransport::new(url))));
                                }
                                current.as_ref().map(|(_, transport)| transport.clone())
                            }
                            None => {
                                current = None;
                                None
                            }
                        };
                        tokio::task::spawn_local(job(backend, unbound.clone()));
                    }
                });
            })
            .expect("spawn the host transport thread");
        Self { jobs }
    }

    /// Runs `work` on the I/O thread; its output crosses back on a channel.
    /// The work stops when the caller drops the returned future.
    pub(super) fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(
                Option<Rc<HttpTransport>>,
                Rc<HttpTransport>,
            ) -> LocalBoxFuture<'static, Result<T, HostError>>
            + Send
            + 'static,
    ) -> HostFuture<T> {
        let (sender, receiver) = oneshot::channel();
        let job: Job = Box::new(move |backend, unbound| {
            Box::pin(async move {
                let mut sender = sender;
                let work = work(backend, unbound);
                let cancelled = sender.cancellation();
                if let Either::Left((result, _)) = select(work, cancelled).await {
                    let _ = sender.send(result);
                }
            })
        });
        if self.jobs.send(job).is_err() {
            return Box::pin(futures::future::ready(Err(HostError::Disconnected)));
        }
        Box::pin(async move { receiver.await.unwrap_or(Err(HostError::Cancelled)) })
    }
}

fn ready_backend(backend: Option<Rc<HttpTransport>>) -> Result<Rc<HttpTransport>, HostError> {
    backend.ok_or(HostError::Disconnected)
}

/// A stream whose items arrive from the I/O thread.
struct Relay {
    frames: mpsc::Receiver<Result<FeedFrame, HostError>>,
    cancel: Option<oneshot::Sender<()>>,
}

impl Transport for ForegroundTransport {
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.run(move |backend, _| {
            Box::pin(async move { ready_backend(backend)?.request(request).await })
        })
    }

    fn subscribe(&self, path_and_query: String) -> HostFuture<HostStream<FeedFrame>> {
        let relay = self.run(move |backend, _| {
            Box::pin(async move {
                let frames = ready_backend(backend)?.subscribe(path_and_query).await?;
                Ok(relay(frames))
            })
        });
        Box::pin(async move { Ok(relay.await?.into_stream()) })
    }

    fn send(&self, subscription: Handle, frame: FeedFrame) -> HostFuture<()> {
        self.run(move |backend, _| {
            Box::pin(async move { ready_backend(backend)?.send(subscription, frame).await })
        })
    }

    fn connect(&self, path_and_query: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        let relay = self.run(move |backend, _| {
            Box::pin(async move {
                let (handle, frames) = ready_backend(backend)?.connect(path_and_query).await?;
                Ok((handle, relay(frames)))
            })
        });
        Box::pin(async move {
            let (handle, relay) = relay.await?;
            Ok((handle, relay.into_stream()))
        })
    }

    fn asset(&self, path_and_query: String) -> HostFuture<Response> {
        self.run(move |backend, _| {
            Box::pin(async move { ready_backend(backend)?.asset(path_and_query).await })
        })
    }

    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response> {
        self.run(move |_, unbound| Box::pin(async move { unbound.submit_feedback(payload).await }))
    }
}

/// Pumps `frames` on the I/O thread into a channel the UI thread reads.
/// The pump stops when either end goes away, which closes the socket.
fn relay(mut frames: HostStream<FeedFrame>) -> Relay {
    let (mut sender, receiver) = mpsc::channel(4);
    let (cancel, cancelled) = oneshot::channel();
    tokio::task::spawn_local(async move {
        let pump = async move {
            while let Some(frame) = frames.next().await {
                if sender.send(frame).await.is_err() {
                    break;
                }
            }
        };
        let _ = select(Box::pin(pump), cancelled).await;
    });
    Relay {
        frames: receiver,
        cancel: Some(cancel),
    }
}

impl futures::Stream for Relay {
    type Item = Result<FeedFrame, HostError>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.frames).poll_next(cx)
    }
}
impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}
impl Relay {
    fn into_stream(self) -> HostStream<FeedFrame> {
        Box::pin(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[tokio::test]
    async fn a_slow_consumer_bounds_the_frame_relay() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let read = Rc::new(Cell::new(0));
                let count = read.clone();
                let frames = futures::stream::iter(
                    (0..100).map(|index| Ok(FeedFrame::Text(index.to_string()))),
                )
                .inspect(move |_| count.set(count.get() + 1));
                let output = relay(Box::pin(frames));
                tokio::task::yield_now().await;
                assert!(
                    read.get() <= 6,
                    "queued frames must have a fixed memory bound"
                );
                drop(output);
            })
            .await;
    }
}

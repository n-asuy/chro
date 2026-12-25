//! Native service drivers run on their own executor. The foreground side
//! forwards host operations only; parsing, reducers and ready UI snapshots
//! stay on the worker. Both stream relays have fixed capacity.

use std::rc::Rc;
use std::time::Instant;

use futures::channel::{mpsc, oneshot};
use futures::executor::{LocalPool, LocalSpawner};
use futures::future::{select, Either, LocalBoxFuture};
use futures::{task::LocalSpawnExt as _, SinkExt as _, StreamExt as _, TryStreamExt as _};
use ui_core::host::*;

use super::{backend_drivers::DriverHost, rt, SharedApiState};

const RELAY_CAPACITY: usize = 4;
type Job = Box<dyn FnOnce(Rc<dyn Host>) -> LocalBoxFuture<'static, ()> + Send>;

#[derive(Clone)]
struct Proxy(mpsc::Sender<Job>);

impl Proxy {
    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(Rc<dyn Host>) -> HostFuture<T> + Send + 'static,
    ) -> HostFuture<T> {
        let (mut reply, response) = oneshot::channel();
        let mut jobs = self.0.clone();
        let job: Job = Box::new(move |host| {
            Box::pin(async move {
                if let Either::Left((result, _)) = select(work(host), reply.cancellation()).await {
                    let _ = reply.send(result);
                }
            })
        });
        Box::pin(async move {
            jobs.send(job).await.map_err(|_| HostError::Disconnected)?;
            response.await.unwrap_or(Err(HostError::Cancelled))
        })
    }
}

/// Pumps raw frames without interpreting them. Dropping the worker-side
/// receiver cancels an idle foreground socket as well as a busy one.
struct Relay<T> {
    frames: mpsc::Receiver<Result<T, HostError>>,
    cancel: Option<oneshot::Sender<()>>,
}
impl<T: Unpin> futures::Stream for Relay<T> {
    type Item = Result<T, HostError>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::pin::Pin::new(&mut self.frames).poll_next(cx)
    }
}
impl<T> Drop for Relay<T> {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
    }
}
fn relay<T: Send + Unpin + 'static>(mut frames: HostStream<T>) -> Relay<T> {
    let (mut sender, receiver) = mpsc::channel(RELAY_CAPACITY);
    let (cancel, cancelled) = oneshot::channel();
    rt::spawn_detached(async move {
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

impl Transport for Proxy {
    fn request(&self, request: Request) -> HostFuture<Response> {
        self.run(move |host| host.request(request))
    }
    fn subscribe(&self, path: String) -> HostFuture<HostStream<FeedFrame>> {
        let result =
            self.run(move |host| Box::pin(async move { Ok(relay(host.subscribe(path).await?)) }));
        Box::pin(async move { Ok(Box::pin(result.await?) as HostStream<FeedFrame>) })
    }
    fn send(&self, handle: Handle, frame: FeedFrame) -> HostFuture<()> {
        self.run(move |host| host.send(handle, frame))
    }
    fn connect(&self, path: String) -> HostFuture<(Handle, HostStream<FeedFrame>)> {
        let result = self.run(move |host| {
            Box::pin(async move {
                let (handle, frames) = host.connect(path).await?;
                Ok((handle, relay(frames)))
            })
        });
        Box::pin(async move {
            let (handle, frames) = result.await?;
            Ok((handle, Box::pin(frames) as HostStream<FeedFrame>))
        })
    }
    fn asset(&self, path: String) -> HostFuture<Response> {
        self.run(move |host| host.asset(path))
    }
    fn submit_feedback(&self, payload: serde_json::Value) -> HostFuture<Response> {
        self.run(move |host| host.submit_feedback(payload))
    }
}

impl Interaction for Proxy {
    fn read_clipboard(&self) -> HostFuture<Clipboard> {
        self.run(|host| host.read_clipboard())
    }
    fn write_clipboard(&self, clipboard: Clipboard) -> HostFuture<()> {
        self.run(move |host| host.write_clipboard(clipboard))
    }
    fn pick(&self, request: PickRequest) -> HostFuture<Option<Vec<PickedFile>>> {
        self.run(move |host| host.pick(request))
    }
    fn file(&self, operation: FileOperation) -> HostFuture<FileResult> {
        self.run(move |host| host.file(operation))
    }
    fn save_download(&self, blob: Blob) -> HostFuture<()> {
        self.run(move |host| host.save_download(blob))
    }
    fn dialog(&self, dialog: Dialog) -> HostFuture<Option<usize>> {
        self.run(move |host| host.dialog(dialog))
    }
    fn open_external(&self, target: ExternalTarget) -> HostFuture<()> {
        self.run(move |host| host.open_external(target))
    }
    fn grant_paths(&self, paths: Vec<String>) -> HostFuture<Vec<FileEntry>> {
        self.run(move |host| host.grant_paths(paths))
    }
}

impl Media for Proxy {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        self.run(|host| host.font_resources())
    }
    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob> {
        self.run(move |host| host.video_thumbnail(source))
    }
    fn voice(&self, command: VoiceCommand) -> HostFuture<()> {
        self.run(move |host| host.voice(command))
    }
    fn voice_events(&self) -> HostStream<VoiceEvent> {
        let result = self.run(|host| Box::pin(async move { Ok(relay(host.voice_events())) }));
        Box::pin(futures::stream::once(result).try_flatten())
    }
    fn screens(&self) -> HostFuture<Vec<Screen>> {
        self.run(|host| host.screens())
    }
    fn capture_screen(&self, region: Option<ScreenRegion>) -> HostFuture<Blob> {
        self.run(move |host| host.capture_screen(region))
    }
}

struct WorkerClock {
    proxy: Proxy,
    origin: Instant,
    tick: Tick,
    environment: Environment,
}
impl Clock for WorkerClock {
    fn monotonic(&self) -> Tick {
        self.tick.saturating_add(self.origin.elapsed())
    }
    fn unix_millis(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        // The UI clock can stand still during a capture while the worker
        // keeps time. Translate the remaining delay when the UI takes the
        // job, so time in the queue counts towards the deadline too.
        let (tick, origin) = (self.tick, self.origin);
        self.proxy.run(move |host| {
            let worker_now = tick.saturating_add(origin.elapsed());
            let remaining = deadline.saturating_duration_since(worker_now);
            host.sleep_until(host.monotonic().saturating_add(remaining))
        })
    }
    fn environment(&self) -> Environment {
        self.environment.clone()
    }
    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        self.proxy.run(move |host| host.timezone_name(iana, locale))
    }
}
struct PoolSpawner(LocalSpawner);
impl rt::Spawner for PoolSpawner {
    fn spawn_local(&self, future: LocalBoxFuture<'static, ()>) {
        self.0
            .spawn_local(future)
            .expect("service executor is alive");
    }
}

pub(super) fn follow(host: Rc<dyn Host>, api: SharedApiState) -> rt::JoinHandle<()> {
    if rt::is_deterministic() {
        return super::backend_drivers::follow_local(
            super::backend::Backend::new(host.clone()),
            DriverHost::of(&host),
            api,
        );
    }
    let (jobs, mut requests) = mpsc::channel::<Job>(32);
    let proxy = Proxy(jobs);
    let environment = host.environment();
    let tick = host.monotonic();
    let origin = Instant::now();
    // Detached from the window driver's scope: a closing window's writer
    // retains access to its transport until its last revision lands.
    rt::spawn_detached(async move {
        while let Some(job) = requests.next().await {
            rt::spawn_detached(job(host.clone()));
        }
    });
    let clock_proxy = proxy.clone();
    let (cancel, finished) = launch_worker(
        move || {
            Rc::new(WorkerClock {
                proxy: clock_proxy,
                tick,
                origin,
                environment,
            })
        },
        move || {
            let proxy = Rc::new(proxy);
            let backend = super::backend::Backend::new(proxy.clone());
            let driver_host = DriverHost {
                media: proxy.clone(),
                interaction: proxy,
            };
            super::backend_drivers::follow_local(backend, driver_host, api)
        },
    );
    rt::spawn(async move {
        struct CancelOnDrop(Option<oneshot::Sender<()>>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                if let Some(cancel) = self.0.take() {
                    let _ = cancel.send(());
                }
            }
        }
        let _cancel = CancelOnDrop(Some(cancel));
        let _ = finished.await;
    })
}

fn launch_worker(
    clock: impl FnOnce() -> Rc<dyn Clock> + Send + 'static,
    start: impl FnOnce() -> rt::JoinHandle<()> + Send + 'static,
) -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
    let (cancel, cancelled) = oneshot::channel::<()>();
    let (done, finished) = oneshot::channel();
    std::thread::Builder::new()
        .name("chro-shell-services".into())
        .spawn(move || {
            let mut pool = LocalPool::new();
            let _runtime = rt::install(rt::DriverRuntime::new(
                Rc::new(PoolSpawner(pool.spawner())),
                clock(),
            ));
            let mut drivers = start();
            pool.run_until(async {
                if let Either::Left((_, pending)) = select(cancelled, &mut drivers).await {
                    pending.abort();
                    let _ = pending.await;
                }
            });
            // Scoped followers have stopped. Keep retryable writes alive until
            // the independent writer releases its last acknowledged revision.
            pool.run();
            let _ = done.send(());
        })
        .expect("spawn shell services worker");
    (cancel, finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_timer_uses_remaining_time_when_the_host_clock_stands_still() {
        use std::time::Duration;

        let mut runtime = rt::testing::TestRuntime::new();
        let host = Rc::new(crate::shell::test_host::TestHost::new(
            runtime.clock.clone(),
        ));
        let (jobs, mut requests) = mpsc::channel::<Job>(1);
        let worker = WorkerClock {
            proxy: Proxy(jobs),
            origin: Instant::now() - Duration::from_secs(120),
            tick: host.monotonic(),
            environment: host.environment(),
        };
        rt::spawn(async move {
            let job = requests.next().await.unwrap();
            job(host).await;
        });
        let delay = Duration::from_secs(2);
        let timer = rt::spawn(worker.sleep_until(worker.monotonic().saturating_add(delay)));
        runtime.settle();
        assert!(!timer.is_finished());
        runtime.advance(delay);
        assert!(
            timer.is_finished(),
            "worker uptime must not extend the sleep"
        );
        runtime.pool.run_until(timer).unwrap().unwrap();
    }

    #[test]
    fn conversation_projection_finishes_while_the_ui_executor_is_not_polled() {
        let ui_thread = std::thread::current().id();
        let (api, mut feeds) = SharedApiState::new();
        let worker_api = api.clone();
        let task_id = backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(801));
        let run_id = backend_protocol::RunId::from_uuid(uuid::Uuid::from_u128(802));
        let (sender, receiver) = rt::sync::mpsc::unbounded_channel();
        sender.send(backend_protocol::StreamEvent::Snapshot(backend_protocol::PatchDocument::with_root(
            serde_json::json!({"entries": [{"type": "NORMALIZED_ENTRY", "content": {"type": {"type": "assistant_message"}, "content": "projected on worker", "timestamp": "2026-12-11T00:00:00Z"}}]}),
        ))).unwrap();
        sender
            .send(backend_protocol::StreamEvent::Finished)
            .unwrap();
        let (result, received) = oneshot::channel();
        let (_cancel, finished) = launch_worker(
            || Rc::new(rt::testing::SteppedClock::default()),
            move || {
                rt::spawn(async move {
                    super::super::conversation_driver::consume_run_log_stream(
                        receiver,
                        worker_api,
                        task_id,
                        run_id,
                        chrono::DateTime::UNIX_EPOCH,
                    )
                    .await;
                    let _ = result.send(std::thread::current().id());
                })
            },
        );
        let projection_thread = futures::executor::block_on(received).unwrap();
        assert_ne!(ui_thread, projection_thread);
        futures::executor::block_on(finished).unwrap();
        assert!(!feeds.take().unwrap().conversation_entries[&task_id].is_empty());
    }

    #[test]
    fn raw_frame_relay_is_bounded_and_dropping_it_cancels_an_idle_source() {
        use std::cell::Cell;
        let mut runtime = rt::testing::TestRuntime::new();
        let read = Rc::new(Cell::new(0));
        let count = read.clone();
        let frames = futures::stream::iter((0..100).map(|_| Ok(FeedFrame::Text("frame".into()))))
            .inspect(move |_| count.set(count.get() + 1));
        let output = relay(Box::pin(frames));
        runtime.settle();
        assert!(read.get() <= RELAY_CAPACITY + 2);
        drop(output);
        runtime.settle();

        struct Pending(Rc<Cell<bool>>);
        impl futures::Stream for Pending {
            type Item = Result<FeedFrame, HostError>;
            fn poll_next(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
            ) -> std::task::Poll<Option<Self::Item>> {
                std::task::Poll::Pending
            }
        }
        impl Drop for Pending {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let closed = Rc::new(Cell::new(false));
        let output = relay(Box::pin(Pending(closed.clone())));
        runtime.settle();
        drop(output);
        runtime.settle();
        assert!(closed.get());
    }
}

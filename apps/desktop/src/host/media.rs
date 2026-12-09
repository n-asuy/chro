//! Desktop media: the image font set, video poster frames, on-device
//! dictation and screen capture, behind `ui_core::host::Media`.
//!
//! Voice runs on the process's shared speech engine. Engine events carry
//! their owner; this adapter maps them to the caller's generation, so a
//! late event of an earlier gesture never reaches a newer one.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::channel::{mpsc, oneshot};
use shell::voice_reason;
use speech_to_text::{Dictation, DictationStart, ModelState};
use ui_core::host::{
    Blob, HostError, HostFuture, HostStream, Media, Screen, ScreenRegion, SpeechModel,
    VoiceCommand, VoiceEvent,
};

/// Poster frames rendered at once; each spawns a platform thumbnailer.
const VIDEO_THUMBNAIL_SLOTS: usize = 4;

type Subscribers = Arc<Mutex<Vec<mpsc::UnboundedSender<Result<VoiceEvent, HostError>>>>>;

type VoiceWork = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// The process's media adapter; every window shares it.
pub(crate) struct DesktopMedia {
    engine: Arc<Dictation>,
    /// Voice operations run in order: each is polled once before the next
    /// is accepted, so a stop never overtakes the start it ends.
    voice_queue: tokio::sync::mpsc::UnboundedSender<VoiceWork>,
    subscribers: Subscribers,
    /// The caller's generation of each live voice owner.
    generations: Arc<Mutex<HashMap<String, u64>>>,
    thumbnails: Arc<async_lock::Semaphore>,
    capture: super::capture::ScreenCapture,
}

fn ready<T: 'static>(result: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(futures::future::ready(result))
}

/// Runs blocking work on its own thread and answers on a channel.
fn off_thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
) -> HostFuture<T> {
    let (sender, receiver) = oneshot::channel();
    if let Err(error) = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _ = sender.send(work());
        })
    {
        return ready(Err(HostError::Io(error.to_string())));
    }
    Box::pin(async move { receiver.await.unwrap_or(Err(HostError::Cancelled)) })
}

fn speech_model(state: &ModelState) -> SpeechModel {
    match state {
        ModelState::Absent => SpeechModel::Absent,
        ModelState::Downloading { received_bytes } => SpeechModel::Downloading {
            received_bytes: *received_bytes,
        },
        ModelState::Failed { reason } => SpeechModel::Failed(reason.clone()),
        ModelState::Installed => SpeechModel::Installed,
    }
}

fn status_event(status: &speech_to_text::DictationStatus) -> VoiceEvent {
    VoiceEvent::Status {
        supported: status.supported,
        model: speech_model(&status.model),
        total_bytes: status.total_bytes,
        languages: status
            .languages
            .iter()
            .map(|code| {
                (
                    (*code).to_owned(),
                    speech_to_text::languages::name(code)
                        .unwrap_or(code)
                        .to_owned(),
                )
            })
            .collect(),
    }
}

/// The `Blocked` reason, or `None` when the start succeeded.
fn start_outcome(start: &DictationStart) -> Option<String> {
    match start {
        DictationStart::Started => None,
        DictationStart::ModelMissing => Some(voice_reason::MODEL_MISSING.into()),
        DictationStart::Busy => Some(voice_reason::BUSY.into()),
        DictationStart::Blocked { privacy } => Some(
            match privacy {
                speech_to_text::privacy::Privacy::Microphone => voice_reason::MICROPHONE,
                speech_to_text::privacy::Privacy::ScreenRecording => voice_reason::SCREEN_RECORDING,
            }
            .into(),
        ),
        DictationStart::Unavailable { reason } => Some(reason.clone()),
        DictationStart::Cancelled => Some(voice_reason::CANCELLED.into()),
    }
}

impl DesktopMedia {
    /// The adapter over `engine`. Engine events are forwarded from the
    /// process's I/O runtime for as long as the process runs.
    pub(crate) fn new(engine: Arc<Dictation>) -> Self {
        let subscribers: Subscribers = Arc::default();
        let generations: Arc<Mutex<HashMap<String, u64>>> = Arc::default();
        let mut events = engine.subscribe();
        let forward_subscribers = subscribers.clone();
        let forward_generations = generations.clone();
        let forwarded = crate::external_io::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let generation = |owner: &str| {
                    forward_generations
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .get(owner)
                        .copied()
                };
                let event = match event {
                    speech_to_text::Event::Status(status) => Some(status_event(&status)),
                    speech_to_text::Event::Level {
                        owner,
                        levels,
                        interval_ms,
                    } => generation(&owner).map(|generation| VoiceEvent::Level {
                        owner,
                        generation,
                        levels,
                        interval_ms,
                    }),
                    speech_to_text::Event::Partial { owner, pieces } => {
                        generation(&owner).map(|generation| VoiceEvent::Partial {
                            owner,
                            generation,
                            pieces,
                        })
                    }
                    // Finals are answered by the stop that asked for them.
                    speech_to_text::Event::Final { .. } => None,
                };
                if let Some(event) = event {
                    publish(&forward_subscribers, event);
                }
            }
        });
        if let Err(error) = forwarded {
            tracing::error!(%error, "voice events cannot be forwarded");
        }
        let (voice_queue, mut queued) = tokio::sync::mpsc::unbounded_channel::<VoiceWork>();
        let ordered = crate::external_io::spawn(async move {
            while let Some(work) = queued.recv().await {
                // A pending permission prompt or recognition stays running;
                // only its first poll gates the next operation.
                drop(spawn_polled(work).await);
            }
        });
        if let Err(error) = ordered {
            tracing::error!(%error, "voice operations cannot run");
        }
        Self {
            engine,
            voice_queue,
            subscribers,
            generations,
            thumbnails: Arc::new(async_lock::Semaphore::new(VIDEO_THUMBNAIL_SLOTS)),
            capture: super::capture::ScreenCapture::default(),
        }
    }

    /// Windows that captures leave out: the edge and capture overlays.
    #[cfg(target_os = "macos")]
    pub(crate) fn capture(&self) -> &super::capture::ScreenCapture {
        &self.capture
    }
}

fn publish(subscribers: &Subscribers, event: VoiceEvent) {
    subscribers
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .retain(|subscriber| subscriber.unbounded_send(Ok(event.clone())).is_ok());
}

/// Runs `future` on the I/O runtime and returns once it has been polled
/// the first time; the rest of it keeps running.
async fn spawn_polled(
    future: impl std::future::Future<Output = ()> + Send + 'static,
) -> tokio::task::JoinHandle<()> {
    let (polled, ready) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let mut future = Box::pin(future);
        let first =
            futures::future::poll_fn(|cx| std::task::Poll::Ready(future.as_mut().poll(cx))).await;
        let _ = polled.send(());
        if first.is_pending() {
            future.await;
        }
    });
    let _ = ready.await;
    task
}

impl Media for DesktopMedia {
    fn font_resources(&self) -> HostFuture<Vec<Blob>> {
        off_thread("chro-font-resources", || {
            let mut fonts = usvg::fontdb::Database::new();
            fonts.load_system_fonts();
            let mut files: Vec<PathBuf> = fonts
                .faces()
                .filter_map(|face| match &face.source {
                    usvg::fontdb::Source::File(path) => Some(path.clone()),
                    _ => None,
                })
                .collect();
            files.sort();
            files.dedup();
            Ok(files
                .into_iter()
                .filter_map(|path| {
                    let bytes = std::fs::read(&path).ok()?;
                    Some(Blob {
                        name: path.file_name()?.to_string_lossy().into_owned(),
                        mime: "font/sfnt".into(),
                        bytes,
                    })
                })
                .collect())
        })
    }

    fn video_thumbnail(&self, source: Blob) -> HostFuture<Blob> {
        let slots = self.thumbnails.clone();
        Box::pin(async move {
            let _slot = slots.acquire_arc().await;
            off_thread("chro-video-thumbnail", move || {
                super::video_thumbnail::render_gallery_video_thumbnail_blocking(
                    &source.name,
                    &source.bytes,
                )
                .map(|bytes| Blob {
                    name: "thumbnail.png".into(),
                    mime: "image/png".into(),
                    bytes,
                })
                .map_err(HostError::Io)
            })
            .await
        })
    }

    fn voice(&self, command: VoiceCommand) -> HostFuture<()> {
        if !speech_to_text::SUPPORTED {
            return ready(Err(HostError::Unsupported));
        }
        let queue = self.voice_queue.clone();
        let on_io = move |work: VoiceWork| -> HostFuture<()> {
            ready(
                queue
                    .send(work)
                    .map_err(|_| HostError::Io("voice operations stopped".into())),
            )
        };
        let engine = self.engine.clone();
        let subscribers = self.subscribers.clone();
        let generations = self.generations.clone();
        match command {
            VoiceCommand::Start {
                owner,
                generation,
                language,
                live,
            } => {
                generations
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .insert(owner.clone(), generation);
                on_io(Box::pin(async move {
                    let event = match engine.start(&owner, language, live).await {
                        Ok(start) => match start_outcome(&start) {
                            None => VoiceEvent::Started { owner, generation },
                            Some(reason) => VoiceEvent::Blocked {
                                owner,
                                generation,
                                reason,
                            },
                        },
                        Err(error) => VoiceEvent::Blocked {
                            owner,
                            generation,
                            reason: format!("{error:#}"),
                        },
                    };
                    publish(&subscribers, event);
                }))
            }
            VoiceCommand::Stop { owner } => on_io(Box::pin(async move {
                let transcript = engine.stop(&owner).await;
                let generation = generations
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&owner);
                let Some(generation) = generation else {
                    return;
                };
                let (pieces, error) = match transcript {
                    Ok(transcript) => (transcript.pieces, transcript.error),
                    Err(error) => (Vec::new(), Some(format!("{error:#}"))),
                };
                publish(
                    &subscribers,
                    VoiceEvent::Final {
                        owner: owner.clone(),
                        generation,
                        pieces,
                        error,
                    },
                );
                publish(&subscribers, VoiceEvent::Stopped { owner, generation });
            })),
            VoiceCommand::Cancel { owner } => on_io(Box::pin(async move {
                let generation = generations
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .remove(&owner);
                let _ = engine.cancel(&owner).await;
                if let Some(generation) = generation {
                    publish(&subscribers, VoiceEvent::Stopped { owner, generation });
                }
            })),
            // The download spawns onto the runtime it is started from.
            VoiceCommand::DownloadModel => on_io(Box::pin(async move {
                engine.download_model();
            })),
            VoiceCommand::CancelDownload => on_io(Box::pin(async move {
                engine.cancel_download();
            })),
            VoiceCommand::RemoveModel => on_io(Box::pin(async move {
                if let Err(error) = engine.remove_model().await {
                    tracing::warn!(%error, "removing the speech model failed");
                }
            })),
            VoiceCommand::OpenMicrophoneSettings => ready(
                speech_to_text::privacy::open_settings(
                    speech_to_text::privacy::Privacy::Microphone,
                )
                .map_err(|error| HostError::Io(format!("{error:#}"))),
            ),
            VoiceCommand::ProbeStatus => {
                publish(&subscribers, status_event(&engine.status()));
                ready(Ok(()))
            }
        }
    }

    fn voice_events(&self) -> HostStream<VoiceEvent> {
        let (sender, receiver) = mpsc::unbounded();
        self.subscribers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(sender);
        Box::pin(receiver)
    }

    fn screens(&self) -> HostFuture<Vec<Screen>> {
        ready(self.capture.screens())
    }

    fn capture_screen(&self, region: Option<ScreenRegion>) -> HostFuture<Blob> {
        self.capture.capture(region)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[tokio::test]
    async fn a_pending_start_is_polled_before_the_next_operation() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let first = order.clone();
        let (finish, pending) = tokio::sync::oneshot::channel::<()>();
        let task = spawn_polled(async move {
            first.lock().unwrap().push("start");
            let _ = pending.await;
        })
        .await;
        order.lock().unwrap().push("stop");
        assert_eq!(*order.lock().unwrap(), ["start", "stop"]);
        let _ = finish.send(());
        task.await.unwrap();
    }

    /// A model download asked from a thread without a Tokio runtime (the UI
    /// thread) runs on the I/O runtime and reports its end as a status.
    #[test]
    fn a_download_asked_off_the_runtime_runs_and_reports_its_end() {
        use futures::StreamExt as _;
        let path = std::env::temp_dir().join(format!("chro-media-voice-{}", uuid::Uuid::new_v4()));
        // `.invalid` never resolves, so the download fails without network.
        let packs = native_packs::Config::new(
            "https://packs.invalid/",
            &speech_to_text::model::engine_directory(&path),
            "0.0.0",
            "test-target",
            include_str!("../../../../crates/native-packs/tests/fixtures/public.pub"),
        )
        .unwrap();
        let engine = Arc::new(speech_to_text::Dictation::new(
            &path,
            std::env::current_exe().unwrap(),
            packs,
        ));
        let media = DesktopMedia::new(engine);
        if !speech_to_text::SUPPORTED {
            return;
        }
        let mut events = media.voice_events();
        assert!(tokio::runtime::Handle::try_current().is_err());
        futures::executor::block_on(media.voice(VoiceCommand::DownloadModel)).unwrap();
        let reason = futures::executor::block_on(async {
            loop {
                match events.next().await {
                    Some(Ok(VoiceEvent::Status {
                        model: SpeechModel::Failed(reason),
                        ..
                    })) => break reason,
                    Some(_) => {}
                    None => panic!("voice events ended"),
                }
            }
        });
        assert!(reason.contains("engine"), "{reason}");
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn a_gesture_reaches_the_engine_and_a_cancelled_owner_is_not_answered() {
        use futures::StreamExt as _;
        let path = std::env::temp_dir().join(format!("chro-media-voice-{}", uuid::Uuid::new_v4()));
        let engine = Arc::new(speech_to_text::Dictation::new(
            &path,
            std::env::current_exe().unwrap(),
            crate::updater::native_pack_config(&speech_to_text::model::engine_directory(&path))
                .unwrap(),
        ));
        let media = DesktopMedia::new(engine);
        if !speech_to_text::SUPPORTED {
            let unsupported = futures::executor::block_on(media.voice(VoiceCommand::ProbeStatus));
            assert_eq!(unsupported, Err(HostError::Unsupported));
            return;
        }
        let mut events = media.voice_events();
        let start = |owner: &str, generation| VoiceCommand::Start {
            owner: owner.into(),
            generation,
            language: None,
            live: true,
        };
        futures::executor::block_on(media.voice(start("edge:1", 1))).unwrap();
        futures::executor::block_on(media.voice(VoiceCommand::Cancel {
            owner: "edge:1".into(),
        }))
        .unwrap();
        futures::executor::block_on(media.voice(start("edge:2", 2))).unwrap();
        let answer = futures::executor::block_on(async {
            loop {
                match events.next().await {
                    Some(Ok(VoiceEvent::Blocked { owner, reason, .. })) if owner == "edge:2" => {
                        break reason;
                    }
                    Some(Ok(
                        VoiceEvent::Blocked { owner, .. } | VoiceEvent::Started { owner, .. },
                    )) if owner == "edge:1" => {
                        // The cancelled gesture may have been answered first.
                    }
                    Some(_) => {}
                    None => panic!("voice events ended"),
                }
            }
        });
        assert_eq!(answer, ::shell::voice_reason::MODEL_MISSING);
    }
}

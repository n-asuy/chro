//! Process-wide dictation ownership and observable lifecycle.
use crate::{
    audio_input::{audio_source, AudioSource},
    capture,
    events::{OwnerEvent, SessionEvent},
    languages,
    model::Model,
    observation::{Observation, SessionSnapshot, SessionStatus},
    privacy::{first_missing, Privacy},
    remote::RemoteSpeech,
    session::{OnWords, Recording, Transcript},
    worker::Speech,
    RemoteProbe, RemoteSttConfig, ENGINE_PACK, SUPPORTED,
};
use anyhow::Context as _;
use native_packs::Kind;
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, Mutex as AsyncMutex};

/// The model's state.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ModelState {
    Absent,
    Downloading {
        received_bytes: u64,
    },
    /// The last download failed; `reason` is shown as is.
    Failed {
        reason: String,
    },
    Installed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStatus {
    /// Whether this machine can dictate at all.
    pub supported: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
    pub model: ModelState,
    pub total_bytes: u64,
    /// Codes of the languages the settings offer.
    pub languages: Vec<&'static str>,
    pub session: SessionSnapshot,
}

/// How a start went.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum DictationStart {
    Started,
    /// The model is not on this machine yet.
    ModelMissing,
    /// Another gesture already owns the microphone; it is left untouched.
    Busy,
    /// A permission is off; the renderer offers its System Settings pane.
    Blocked {
        privacy: Privacy,
    },
    /// `reason` is shown as is.
    Unavailable {
        reason: String,
    },
    /// Ended before listening began.
    Cancelled,
}

impl DictationStart {
    /// Event equivalent of the result. The owned event stream emits this once;
    /// adapters should not also forward this result when using that stream.
    pub fn session_event(&self) -> Option<SessionEvent> {
        match self {
            Self::Started => Some(SessionEvent::Listening),
            Self::ModelMissing => Some(SessionEvent::ModelMissing),
            Self::Busy | Self::Blocked { .. } => Some(SessionEvent::Blocked),
            Self::Unavailable { reason } => Some(SessionEvent::Unavailable(reason.clone())),
            Self::Cancelled => None,
        }
    }
}

enum Download {
    Idle,
    Running {
        received: u64,
        cancel: Option<oneshot::Sender<()>>,
    },
    Failed(String),
}

pub struct Dictation {
    model: Model,
    speech: Arc<Speech>,
    remote: Mutex<Option<Arc<RemoteSpeech>>>,
    /// Source of the signed speech engine the worker admits. It downloads
    /// with the model, into the same speech-models area.
    packs: native_packs::Manager,
    download: Mutex<Download>,
    recording: AsyncMutex<Option<Recording>>,
    /// The window that is recording, or about to, and which of its starts:
    /// an end during the permission dialog cancels the start it belongs to.
    claim: Mutex<Option<Claim>>,
    starts: AtomicU64,
    events: broadcast::Sender<Event>,
    observation: Observation,
    session_events: broadcast::Sender<OwnerEvent>,
}

#[derive(Debug, Clone, PartialEq)]
struct Claim {
    owner: String,
    start: u64,
}

impl Dictation {
    /// `packs` is the application's compiled trust for its native packs.
    pub fn new(
        user_data: &Path,
        executable: std::path::PathBuf,
        packs: native_packs::Config,
    ) -> Self {
        let model = Model::dictation(user_data);
        let speech = Arc::new(Speech::new(
            executable,
            model.dir().into(),
            packs.directory().into(),
        ));
        Self {
            model,
            speech,
            remote: Mutex::default(),
            packs: native_packs::Manager::new(packs),
            download: Mutex::new(Download::Idle),
            recording: AsyncMutex::new(None),
            claim: Mutex::new(None),
            starts: AtomicU64::new(0),
            events: broadcast::channel(256).0,
            observation: Observation::default(),
            session_events: broadcast::channel(256).0,
        }
    }

    /// Whether a window for which `is_one` holds is recording, or about to.
    pub fn listening_in(&self, is_one: impl Fn(&str) -> bool) -> bool {
        self.claim()
            .as_ref()
            .is_some_and(|claim| is_one(&claim.owner))
    }

    fn claim(&self) -> std::sync::MutexGuard<'_, Option<Claim>> {
        self.claim.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Take the microphone for a window; `None` while another one has it.
    fn take(&self, owner: &str) -> Option<Claim> {
        let mut slot = self.claim();
        if slot.is_some() {
            return None;
        }
        let claim = Claim {
            owner: owner.into(),
            start: self.starts.fetch_add(1, Ordering::SeqCst),
        };
        *slot = Some(claim.clone());
        self.observation.begin(owner, claim.start);
        Some(claim)
    }

    fn holds(&self, claim: &Claim) -> bool {
        self.claim().as_ref() == Some(claim)
    }

    /// Give the microphone back, if this start still has it.
    fn release(&self, claim: &Claim) {
        let mut slot = self.claim();
        if slot.as_ref() == Some(claim) {
            *slot = None;
        }
    }

    /// Give the microphone back, if this window has it.
    #[cfg(test)]
    fn release_owner(&self, owner: &str) -> bool {
        let mut slot = self.claim();
        let held = slot.as_ref().is_some_and(|claim| claim.owner == owner);
        if held {
            *slot = None;
        }
        held
    }

    pub async fn probe_remote(config: &RemoteSttConfig) -> anyhow::Result<RemoteProbe> {
        RemoteSpeech::new(config.clone())?.probe().await
    }

    pub fn set_remote(&self, config: Option<RemoteSttConfig>) -> anyhow::Result<()> {
        let next = config.map(RemoteSpeech::new).transpose()?.map(Arc::new);
        *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = next;
        self.emit_status();
        Ok(())
    }

    fn remote(&self) -> Option<Arc<RemoteSpeech>> {
        self.remote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn remote_config(&self) -> Option<RemoteSttConfig> {
        self.remote().map(|remote| remote.config.clone())
    }

    pub fn is_remote(&self) -> bool {
        self.remote().is_some()
    }

    pub fn local_model_state(&self) -> ModelState {
        self.model_state()
    }

    fn model_state(&self) -> ModelState {
        match &*self.download.lock().unwrap_or_else(|err| err.into_inner()) {
            Download::Running { received, .. } => ModelState::Downloading {
                received_bytes: *received,
            },
            _ if self.installed() => ModelState::Installed,
            Download::Failed(reason) => ModelState::Failed {
                reason: reason.clone(),
            },
            Download::Idle => ModelState::Absent,
        }
    }

    pub fn status(&self) -> DictationStatus {
        let remote = self.remote();
        DictationStatus {
            supported: if remote.is_some() {
                cfg!(target_os = "macos") || audio_source() != AudioSource::Microphone
            } else {
                SUPPORTED
            },
            model: if remote.is_some() {
                ModelState::Installed
            } else {
                self.local_model_state()
            },
            remote_url: remote.map(|r| r.redact(&r.config.url)),
            total_bytes: self.total_bytes(),
            languages: languages::codes(),
            session: self.session_status(),
        }
    }

    /// Latest lifecycle, normalized meter level, and joined partial text.
    pub fn session_status(&self) -> SessionSnapshot {
        self.observation.snapshot()
    }

    /// Coalescing subscription suitable for forwarding to a GPUI entity.
    /// Read the initial value with `borrow_and_update()`, then await `changed()`.
    pub fn subscribe_session(&self) -> tokio::sync::watch::Receiver<SessionSnapshot> {
        self.observation.subscribe()
    }

    fn set_download(&self, next: Download) {
        *self.download.lock().unwrap_or_else(|err| err.into_inner()) = next;
    }

    fn report_received(&self, bytes: u64) {
        if let Download::Running { received, .. } =
            &mut *self.download.lock().unwrap_or_else(|err| err.into_inner())
        {
            *received = bytes;
        }
    }
}

/// Events carry their owner so clients never route words to a newly focused editor.
#[derive(Clone, Debug)]
pub enum Event {
    Status(DictationStatus),
    Level {
        owner: String,
        levels: Vec<f32>,
        interval_ms: f64,
    },
    Partial {
        owner: String,
        pieces: Vec<String>,
    },
    Final {
        owner: String,
        transcript: Transcript,
    },
}

impl Dictation {
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Subscribe before start; filter owner and generation, and continuously
    /// drain this stream on Tokio before forwarding to the UI's event channel.
    pub fn subscribe_events(&self) -> broadcast::Receiver<OwnerEvent> {
        self.session_events.subscribe()
    }

    fn emit_session(&self, owner: &str, generation: u64, event: SessionEvent) {
        let _ = self.session_events.send(OwnerEvent {
            owner: owner.into(),
            generation,
            event,
        });
    }

    pub fn model_directory(&self) -> &Path {
        self.model.dir()
    }

    /// Model files and the signed engine, both under their signed sizes. The
    /// worker verifies the engine's contents and signature before loading it.
    fn installed(&self) -> bool {
        self.model.installed() && self.packs.present(ENGINE_PACK, Kind::SpeechEngine)
    }

    /// The engine's size is known once its signed inventory is cached; the
    /// first download learns it within its first request.
    fn engine_bytes(&self) -> u64 {
        self.packs
            .cached_bytes(ENGINE_PACK, Kind::SpeechEngine)
            .unwrap_or(0)
    }

    fn total_bytes(&self) -> u64 {
        self.model.total_bytes() + self.engine_bytes()
    }

    fn received_bytes(&self) -> u64 {
        let engine = if self.packs.present(ENGINE_PACK, Kind::SpeechEngine) {
            self.engine_bytes()
        } else {
            0
        };
        self.model.received_bytes() + engine
    }

    /// One download for dictation: the signed engine first (small, and the
    /// model is of no use without it), then the model files.
    async fn download_all(&self, mut on_received: impl FnMut(u64)) -> anyhow::Result<()> {
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            // Lost to another install at the same moment is fine: it is set.
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let mut engine = 0;
        self.packs
            .acquire_with_progress(ENGINE_PACK, Kind::SpeechEngine, |bytes| {
                engine = bytes;
                on_received(bytes);
            })
            .await
            .context("the dictation engine could not be downloaded")?;
        // Preserve every engine still referenced by another app inventory.
        if let Err(error) = self.packs.prune_unreferenced() {
            tracing::warn!("[dictation] unreferenced engines were not removed: {error:#}");
        }
        self.model
            .download(|received| on_received(engine + received))
            .await
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
    fn emit_status(&self) {
        self.emit(Event::Status(self.status()));
    }

    /// Begin/resume the pinned, checksum-verified download. No automatic download.
    pub fn download_model(self: &Arc<Self>) {
        let (cancel, cancelled) = oneshot::channel();
        {
            let mut download = self.download.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*download, Download::Running { .. }) || !SUPPORTED {
                return;
            }
            *download = Download::Running {
                received: self.received_bytes(),
                cancel: Some(cancel),
            };
        }
        self.emit_status();
        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut reported = Instant::now();
            let progress = |received| {
                this.report_received(received);
                if reported.elapsed() >= Duration::from_millis(200) {
                    reported = Instant::now();
                    this.emit_status();
                }
            };
            let next = tokio::select! {
                done = this.download_all(progress) => match done {
                    Ok(()) => Download::Idle,
                    Err(error) => Download::Failed(format!("{error:#}")),
                },
                _ = cancelled => Download::Idle,
            };
            this.set_download(next);
            this.emit_status();
        });
    }

    pub fn cancel_download(&self) {
        if let Download::Running { cancel, .. } =
            &mut *self.download.lock().unwrap_or_else(|e| e.into_inner())
        {
            if let Some(cancel) = cancel.take() {
                let _ = cancel.send(());
            }
        }
    }

    pub async fn remove_model(&self) -> anyhow::Result<()> {
        let _recording = self.recording.lock().await;
        anyhow::ensure!(
            !self.listening_in(|_| true),
            "End dictation before removing the model."
        );
        anyhow::ensure!(
            !matches!(self.model_state(), ModelState::Downloading { .. }),
            "The model is being downloaded."
        );
        self.speech.stop().await;
        self.model.remove()?;
        self.packs.remove_reference()?;
        self.set_download(Download::Idle);
        self.emit_status();
        Ok(())
    }

    /// Claim the microphone, request undecided permission, and begin capture.
    /// `owner` must be stable for the entire gesture, independent of focus.
    pub async fn start(
        &self,
        owner: &str,
        language: Option<String>,
        live: bool,
    ) -> anyhow::Result<DictationStart> {
        let Some(claim) = self.take(owner) else {
            self.emit_session(
                owner,
                self.starts.fetch_add(1, Ordering::SeqCst),
                SessionEvent::Blocked,
            );
            return Ok(DictationStart::Busy);
        };
        let remote = self.remote();
        let outcome = if remote.is_none() && !SUPPORTED {
            Ok(DictationStart::Unavailable {
                reason: "Dictation needs a Mac with Apple silicon.".into(),
            })
        } else if remote.is_none() && !self.installed() {
            Ok(DictationStart::ModelMissing)
        } else {
            self.begin(&claim, language, live, remote).await
        };
        if !matches!(outcome, Ok(DictationStart::Started)) {
            self.observation.update(owner, claim.start, |state| {
                let error = match &outcome {
                    Ok(DictationStart::Cancelled) => None,
                    Ok(DictationStart::ModelMissing) => {
                        Some("Download the dictation model first.".into())
                    }
                    Ok(DictationStart::Busy) => Some("Another gesture owns the microphone.".into()),
                    Ok(DictationStart::Blocked { privacy }) => {
                        Some(format!("{privacy:?} permission is required."))
                    }
                    Ok(DictationStart::Unavailable { reason }) => Some(reason.clone()),
                    Err(error) => Some(format!("{error:#}")),
                    Ok(DictationStart::Started) => unreachable!(),
                };
                state.status = if error.is_some() {
                    SessionStatus::Error
                } else {
                    SessionStatus::Idle
                };
                state.level = 0.0;
                state.error = error;
                let event = match &outcome {
                    Ok(outcome) => outcome.session_event(),
                    Err(error) => Some(SessionEvent::Failed(format!("{error:#}"))),
                };
                if let Some(event) = event {
                    self.emit_session(owner, claim.start, event);
                }
            });
            self.release(&claim);
        }
        outcome
    }

    async fn begin(
        &self,
        claim: &Claim,
        language: Option<String>,
        live: bool,
        remote: Option<Arc<RemoteSpeech>>,
    ) -> anyhow::Result<DictationStart> {
        let source = audio_source();
        if source == AudioSource::Microphone {
            if let Some(privacy) = first_missing(&[Privacy::Microphone]).await {
                return Ok(DictationStart::Blocked { privacy });
            }
        }
        let mut slot = self.recording.lock().await;
        if !self.holds(claim) {
            return Ok(DictationStart::Cancelled);
        }
        let events = self.events.clone();
        let owner = claim.owner.clone();
        let observation = self.observation.clone();
        let session_events = self.session_events.clone();
        let generation = claim.start;
        let on_words = live.then(|| -> OnWords {
            Box::new(move |pieces| {
                observation.partial(&owner, generation, &pieces, |text| {
                    let _ = session_events.send(OwnerEvent {
                        owner: owner.clone(),
                        generation,
                        event: SessionEvent::Partial(text.into()),
                    });
                    let _ = events.send(Event::Partial {
                        owner: owner.clone(),
                        pieces: pieces.clone(),
                    });
                });
            })
        });
        let (recording, feed) = if let Some(remote) = remote {
            Recording::start_remote(remote, language, on_words)
        } else {
            let expected = languages::expected(language.as_deref(), &languages::preferred())
                .into_iter()
                .map(str::to_owned)
                .collect();
            Recording::start(Arc::clone(&self.speech), expected, on_words)
        };
        let events = self.events.clone();
        let owner = claim.owner.clone();
        let observation = self.observation.clone();
        let session_events = self.session_events.clone();
        let on_levels = Arc::new(move |levels: Vec<f32>| {
            observation.capture_levels(&owner, generation, &levels, |levels| {
                let _ = session_events.send(OwnerEvent {
                    owner: owner.clone(),
                    generation,
                    event: SessionEvent::Levels(levels.to_vec()),
                });
                let _ = events.send(Event::Level {
                    owner: owner.clone(),
                    levels: levels.to_vec(),
                    interval_ms: domain_rules::voice_level::FRAME_SECONDS * 1000.0,
                });
            });
        });
        match capture::listen(source, feed, on_levels).await {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => {
                recording.discard();
                return Ok(DictationStart::Unavailable { reason });
            }
            Err(error) => {
                recording.discard();
                return Err(error);
            }
        }
        *slot = Some(recording);
        self.observation.update(&claim.owner, claim.start, |state| {
            state.status = SessionStatus::Listening;
            self.emit_session(&claim.owner, claim.start, SessionEvent::Listening);
        });
        let speech = Arc::clone(&self.speech);
        tokio::spawn(async move {
            speech.warm_up().await;
            while let Some(wait) = speech.stop_when_idle().await {
                tokio::time::sleep(wait).await;
            }
        });
        Ok(DictationStart::Started)
    }

    /// Stop capture and await the final reading. A foreign owner gets no text.
    /// Cancellation during recognition suppresses both the result and final event.
    pub async fn stop(&self, owner: &str) -> anyhow::Result<Transcript> {
        let Some((claim, recording)) = self.end(owner, true).await? else {
            return Ok(Transcript::default());
        };
        let Some(recording) = recording else {
            // A released short hold may finish while permission is pending.
            // It still needs a terminal event; the delayed start stays cancelled.
            self.emit_session(owner, claim.start, SessionEvent::Stopped(String::new()));
            return Ok(Transcript::default());
        };
        let transcript = recording.finish().await;
        let completed = self.observation.complete(
            owner,
            claim.start,
            crate::transcript::join_pieces(&transcript.pieces),
            transcript.error.clone(),
        );
        self.release(&claim);
        if !completed {
            return Ok(Transcript::default());
        }
        self.emit_session(owner, claim.start, SessionEvent::from(&transcript));
        self.emit(Event::Final {
            owner: owner.into(),
            transcript: transcript.clone(),
        });
        Ok(transcript)
    }

    /// Stop and return final joined text, retaining readable text on partial
    /// recognition failure. Inspect `session_status().error` for that failure.
    /// Foreign, cancelled, or already stopped sessions return an empty string.
    pub async fn stop_text(&self, owner: &str) -> anyhow::Result<String> {
        Ok(crate::transcript::join_pieces(
            &self.stop(owner).await?.pieces,
        ))
    }

    /// End even a pending permission request or final reading and discard words.
    pub async fn cancel(&self, owner: &str) -> anyhow::Result<()> {
        if let Some((_, Some(recording))) = self.end(owner, false).await? {
            recording.discard();
        }
        // Clear a completed error without cancelling a newer claim, even if a
        // caller reused its owner. Taking a new claim uses this same lock.
        let claim = self.claim();
        if claim.is_none() {
            self.observation.cancel(owner);
        }
        Ok(())
    }

    async fn end(
        &self,
        owner: &str,
        finalize: bool,
    ) -> anyhow::Result<Option<(Claim, Option<Recording>)>> {
        let mut slot = self.recording.lock().await;
        let Some(claim) = self
            .claim()
            .as_ref()
            .filter(|claim| claim.owner == owner)
            .cloned()
        else {
            return Ok(None);
        };
        if finalize && slot.is_none() && self.session_status().status == SessionStatus::Finalizing {
            return Ok(None);
        }
        let recording = slot.take();
        if finalize && recording.is_some() {
            self.observation.update(owner, claim.start, |state| {
                state.status = SessionStatus::Finalizing;
                state.level = 0.0;
            });
        }
        if recording.is_some() {
            if let Err(error) = capture::hang_up().await {
                if let Some(recording) = recording {
                    recording.discard();
                }
                self.observation.update(owner, claim.start, |state| {
                    state.status = SessionStatus::Error;
                    state.level = 0.0;
                    state.error = Some(format!("{error:#}"));
                    self.emit_session(
                        owner,
                        claim.start,
                        SessionEvent::Failed(format!("{error:#}")),
                    );
                });
                self.release(&claim);
                return Err(error);
            }
        }
        if !finalize || recording.is_none() {
            self.observation.cancel(owner);
            self.release(&claim);
        }
        Ok(Some((claim, recording)))
    }
}

include!("controller_tests.rs");

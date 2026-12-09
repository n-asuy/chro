//! Dictation into a composer: one microphone, one recording, owned by the
//! composer it was started from (the desktop's dictation-store.ts; the
//! SwiftUI app's `Dictation` in ChroDomain and `ChroMobile/Sources/Dictation`).
//!
//! # API
//!
//! - [`Dictation::shared`] is the app's one controller, an `Entity` to
//!   observe. Screens read [`Dictation::phase`], [`Dictation::live_text`]
//!   (the words heard so far), [`Dictation::levels`] (the waveform),
//!   [`Dictation::notice`] and, for Settings, [`Dictation::languages`],
//!   [`Dictation::language`], [`Dictation::status`].
//! - A composer names itself with a target string. [`Dictation::toggle`]
//!   starts listening for it or finishes the running dictation;
//!   [`Dictation::finish`] stops and hands the words to the `deliver`
//!   callback given at the start; [`Dictation::cancel`] drops them;
//!   [`Dictation::settle`] finishes that composer's dictation before it sends.
//!   [`Dictation::composer_appeared`] and [`Dictation::composer_left`] keep a
//!   recording tied to its composer being on screen.
//! - Permissions are asked by the engine when listening starts; one that is
//!   off comes back as [`DictationNotice::Blocked`], and the composer offers
//!   [`open_settings`].
//! - Settings: [`Dictation::choose`] (kept on this phone under
//!   [`LANGUAGE_KEY`]), [`Dictation::download_model`],
//!   [`Dictation::cancel_download`], [`language::options`] with
//!   [`language_name`].
//!
//! Every method that waits returns a `Task`; dropping it does not stop the
//! work it started (`detach` it or await it).
//!
//! On iOS the engine is [`system::SystemSpeechEngine`] (`SFSpeechRecognizer`
//! fed by `AVAudioEngine`). The SwiftUI app's iOS 26 `SpeechAnalyzer` is a
//! Swift-only API, so the phone reads on the device where the recognizer has
//! the language's model and through Apple's speech service otherwise; no
//! model is ever downloaded by the app. Elsewhere there is no engine and
//! [`Dictation::is_supported`] is false.

pub mod engine;
pub mod language;
pub mod meter;
#[cfg(target_os = "ios")]
pub mod system;
pub mod text;
pub mod transcript;

pub use engine::{
    DictationPermission, NoSpeechEngine, SpeechEnding, SpeechEngine, SpeechEvent,
    SpeechLanguageStatus, SpeechModel, SpeechRecognitionPlace, SpeechStart,
};

use crate::store::Defaults;
use futures::channel::{mpsc, oneshot};
use futures::future::{FutureExt, Shared};
use futures::StreamExt;
use gpui::{App, AppContext, AsyncApp, Context, Entity, Global, Task, WeakEntity};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::SystemTime;

/// Where the language chosen in Settings is kept, on this phone only.
pub const LANGUAGE_KEY: &str = "chro:dictation-language";
/// Levels the waveform keeps, newest last.
pub const LEVEL_HISTORY: usize = 160;

#[derive(Clone, Debug, PartialEq)]
pub enum DictationPhase {
    Idle,
    /// Asked the engine to listen (it may be showing a permission alert).
    Starting {
        target: String,
    },
    Recording {
        target: String,
        started_at: SystemTime,
        place: SpeechRecognitionPlace,
    },
    /// Stopped listening; the last words are being read.
    Finishing {
        target: String,
        started_at: SystemTime,
    },
}

impl DictationPhase {
    /// The composer the dictation belongs to.
    pub fn target(&self) -> Option<&str> {
        match self {
            Self::Idle => None,
            Self::Starting { target }
            | Self::Recording { target, .. }
            | Self::Finishing { target, .. } => Some(target),
        }
    }

    pub fn is_finishing(&self) -> bool {
        matches!(self, Self::Finishing { .. })
    }

    pub fn is_recording(&self) -> bool {
        matches!(self, Self::Recording { .. })
    }

    /// When listening started, while recording or reading the last words.
    pub fn started_at(&self) -> Option<SystemTime> {
        match self {
            Self::Recording { started_at, .. } | Self::Finishing { started_at, .. } => {
                Some(*started_at)
            }
            Self::Idle | Self::Starting { .. } => None,
        }
    }
}

/// What a composer's microphone has to say, shown in that composer.
#[derive(Clone, Debug, PartialEq)]
pub enum DictationNotice {
    /// The language's model has to be downloaded first.
    Model,
    Blocked(DictationPermission),
    /// Nothing was said, or only silence and noise were heard.
    Silent,
    Failed(String),
    /// None of the phone's languages is one the recognizer reads.
    NoLanguage,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DictationNoticeState {
    pub target: String,
    pub notice: DictationNotice,
}

/// Puts the words of a finished dictation into the composer it belongs to.
pub type Deliver = Box<dyn FnOnce(String, &mut App)>;

/// The phone's dictation: which composer it belongs to, what is heard, and
/// what stands in the way.
pub struct Dictation {
    phase: DictationPhase,
    notice: Option<DictationNoticeState>,
    live_text: String,
    levels: Vec<f32>,
    languages: Option<Vec<String>>,
    status: Option<SpeechLanguageStatus>,
    chosen_language: Option<String>,

    engine: Rc<dyn SpeechEngine>,
    defaults: Arc<dyn Defaults>,
    preferred_languages: Rc<dyn Fn() -> Vec<String>>,
    now: Rc<dyn Fn() -> SystemTime>,
    deliver: Option<Deliver>,
    /// Counts recordings, so a late event of an earlier one is ignored.
    recording: u64,
    heard_speech: bool,
    events: Option<Task<()>>,
    finishing: Option<Shared<Task<bool>>>,
    interruption: Option<Shared<Task<bool>>>,
    downloading: Option<Task<()>>,
    loading: Option<Shared<Task<()>>>,
    composers: HashMap<String, usize>,
}

struct SharedDictation(Entity<Dictation>);

impl Global for SharedDictation {}

impl Dictation {
    pub fn new(
        engine: Rc<dyn SpeechEngine>,
        defaults: Arc<dyn Defaults>,
        preferred_languages: Rc<dyn Fn() -> Vec<String>>,
        now: Rc<dyn Fn() -> SystemTime>,
    ) -> Self {
        Self {
            phase: DictationPhase::Idle,
            notice: None,
            live_text: String::new(),
            levels: vec![0.; LEVEL_HISTORY],
            languages: None,
            status: None,
            chosen_language: defaults.string(LANGUAGE_KEY),
            engine,
            defaults,
            preferred_languages,
            now,
            deliver: None,
            recording: 0,
            heard_speech: false,
            events: None,
            finishing: None,
            interruption: None,
            downloading: None,
            loading: None,
            composers: HashMap::new(),
        }
    }

    /// The app's dictation, made on first use: the phone's recognizer and
    /// microphone (or the launch options' audio file), its preferred
    /// languages, and the choice kept in its defaults.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(shared) = cx.try_global::<SharedDictation>() {
            return shared.0.clone();
        }
        let entity = cx.new(|_| Self::platform(&crate::launch::LaunchOptions::current()));
        cx.set_global(SharedDictation(entity.clone()));
        entity
    }

    #[cfg(target_os = "ios")]
    fn platform(options: &crate::launch::LaunchOptions) -> Self {
        let engine = system::SystemSpeechEngine::new(system::SystemSpeechOptions {
            input_file: options.audio_input.clone(),
            denied_permission: options.denied_dictation_permission,
            server_only: options.recognizes_on_server,
        });
        Self::new(
            Rc::new(engine),
            Arc::new(crate::store::UserDefaults),
            Rc::new(system::preferred_languages),
            Rc::new(SystemTime::now),
        )
    }

    #[cfg(not(target_os = "ios"))]
    fn platform(_: &crate::launch::LaunchOptions) -> Self {
        Self::new(
            Rc::new(NoSpeechEngine),
            Arc::new(crate::store::MemoryDefaults::default()),
            Rc::new(Vec::new),
            Rc::new(SystemTime::now),
        )
    }

    pub fn phase(&self) -> &DictationPhase {
        &self.phase
    }

    pub fn notice(&self) -> Option<&DictationNoticeState> {
        self.notice.as_ref()
    }

    /// The words heard so far while recording; empty until speech is heard.
    pub fn live_text(&self) -> &str {
        &self.live_text
    }

    /// Recent levels (0...1) for the waveform, newest last.
    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// The languages the recognizer reads; `None` until loaded.
    pub fn languages(&self) -> Option<&[String]> {
        self.languages.as_deref()
    }

    /// How the language to listen for can be dictated; `None` until loaded.
    pub fn status(&self) -> Option<&SpeechLanguageStatus> {
        self.status.as_ref()
    }

    /// The language chosen in Settings; `None` is automatic.
    pub fn chosen_language(&self) -> Option<&str> {
        self.chosen_language.as_deref()
    }

    /// Whether this phone can dictate (known once loaded).
    pub fn is_supported(&self) -> bool {
        self.languages.as_ref().is_some_and(|l| !l.is_empty())
    }

    /// The language a dictation listens for now.
    pub fn language(&self) -> Option<String> {
        let languages = self.languages.as_ref()?;
        language::resolve(
            self.chosen_language.as_deref(),
            &(self.preferred_languages)(),
            languages,
        )
    }

    /// The language automatic picks, whatever is chosen.
    pub fn automatic_language(&self) -> Option<String> {
        let languages = self.languages.as_ref()?;
        language::resolve(None, &(self.preferred_languages)(), languages)
    }

    /// Reads the languages and the status of the one to listen for.
    pub fn load(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if let Some(loading) = &self.loading {
            let loading = loading.clone();
            return cx.spawn(async move |_, _| loading.await);
        }
        let engine = self.engine.clone();
        let task = cx
            .spawn(async move |this, cx| {
                let missing = this
                    .read_with(cx, |this, _| this.languages.is_none())
                    .unwrap_or(false);
                if missing {
                    let languages = engine.supported_languages().await;
                    let _ = this.update(cx, |this, cx| {
                        this.languages = Some(languages);
                        cx.notify();
                    });
                }
                refresh_status(&this, cx).await;
                let _ = this.update(cx, |this, _| this.loading = None);
            })
            .shared();
        self.loading = Some(task.clone());
        cx.spawn(async move |_, _| task.await)
    }

    /// Chooses the language to listen for; `None` is automatic.
    pub fn choose(&mut self, language: Option<String>, cx: &mut Context<Self>) {
        self.defaults.set_string(LANGUAGE_KEY, language.as_deref());
        self.chosen_language = language;
        self.downloading = None;
        cx.notify();
        cx.spawn(async move |this, cx| refresh_status(&this, cx).await)
            .detach();
    }

    /// Downloads the model of the language to listen for. The task ends with
    /// the download, or when it is cancelled.
    pub fn download_model(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(language) = self.language() else {
            return Task::ready(());
        };
        if self.status.as_ref().is_some_and(|s| !s.is_downloadable) {
            return Task::ready(());
        }
        if let Some(status) = &mut self.status {
            status.model = SpeechModel::Downloading(0.);
        }
        cx.notify();
        let (progress, mut steps) = mpsc::unbounded();
        let download = self.engine.download(&language, progress).fuse();
        let (done, ended) = oneshot::channel::<()>();
        self.downloading = Some(cx.spawn(async move |this, cx| {
            let apply = |step: SpeechModel, cx: &mut AsyncApp| {
                let _ = this.update(cx, |this, cx| {
                    if this.language().as_deref() == Some(language.as_str()) {
                        if let Some(status) = &mut this.status {
                            status.model = step;
                        }
                        cx.notify();
                    }
                });
            };
            futures::pin_mut!(download);
            let model = loop {
                futures::select_biased! {
                    step = steps.next() => if let Some(step) = step { apply(step, cx) },
                    model = download => break model,
                }
            };
            while let Ok(step) = steps.try_recv() {
                apply(step, cx);
            }
            apply(model, cx);
            let _ = this.update(cx, |this, _| this.downloading = None);
            let _ = done.send(());
        }));
        cx.spawn(async move |_, _| {
            let _ = ended.await;
        })
    }

    pub fn cancel_download(&mut self, cx: &mut Context<Self>) {
        self.downloading = None;
        cx.spawn(async move |this, cx| refresh_status(&this, cx).await)
            .detach();
    }

    // Composers

    /// A composer is on screen; `composer_left` when it goes.
    pub fn composer_appeared(&mut self, target: &str) {
        *self.composers.entry(target.to_owned()).or_default() += 1;
    }

    /// A composer went off screen. Its recording ends and the words still go
    /// into its draft, unless it came straight back (a re-mount).
    pub fn composer_left(&mut self, target: &str, cx: &mut Context<Self>) -> Task<()> {
        match self.composers.get_mut(target) {
            Some(count) if *count > 1 => *count -= 1,
            _ => {
                self.composers.remove(target);
            }
        }
        let target = target.to_owned();
        cx.spawn(async move |this, cx| {
            let ending = this.update(cx, |this, cx| {
                if this.composers.contains_key(&target) || this.phase.target() != Some(&target) {
                    return None;
                }
                Some(if matches!(this.phase, DictationPhase::Starting { .. }) {
                    this.cancel(cx)
                } else {
                    let finish = this.finish(cx);
                    cx.spawn(async move |_, _| {
                        finish.await;
                    })
                })
            });
            if let Ok(Some(ending)) = ending {
                ending.await;
            }
        })
    }

    pub fn dismiss_notice(&mut self, target: &str, cx: &mut Context<Self>) {
        if self.notice.as_ref().is_some_and(|n| n.target == target) {
            self.notice = None;
            cx.notify();
        }
    }

    // Recording

    /// The microphone button: start in this composer, or finish the dictation
    /// that is running (wherever it was started).
    pub fn toggle(&mut self, target: &str, deliver: Deliver, cx: &mut Context<Self>) -> Task<()> {
        if self.phase == DictationPhase::Idle {
            self.start(target.to_owned(), deliver, cx)
        } else {
            let finish = self.finish(cx);
            cx.spawn(async move |_, _| {
                finish.await;
            })
        }
    }

    /// Before a composer sends: finish its dictation so the message has what
    /// was said. False when it should not be sent (the words could not be read).
    pub fn settle(&mut self, target: &str, cx: &mut Context<Self>) -> Task<bool> {
        if self.phase.target() != Some(target) {
            return Task::ready(true);
        }
        self.finish(cx)
    }

    /// Stops and puts what was said into the composer. False when that failed.
    pub fn finish(&mut self, cx: &mut Context<Self>) -> Task<bool> {
        if let Some(finishing) = &self.finishing {
            let finishing = finishing.clone();
            return cx.spawn(async move |_, _| finishing.await);
        }
        match self.phase.clone() {
            DictationPhase::Idle => Task::ready(true),
            DictationPhase::Starting { .. } => {
                let cancel = self.cancel(cx);
                cx.spawn(async move |_, _| {
                    cancel.await;
                    true
                })
            }
            DictationPhase::Finishing { .. } => Task::ready(false),
            DictationPhase::Recording {
                target, started_at, ..
            } => {
                let reading = DictationPhase::Finishing { target, started_at };
                self.phase = reading.clone();
                cx.notify();
                let ending = self.engine.finish();
                let task = cx
                    .spawn(async move |this, cx| {
                        let ending = ending.await;
                        let read = this.update(cx, |this, cx| {
                            this.finishing = None;
                            // Cancelled while it was being read.
                            if this.phase != reading {
                                return None;
                            }
                            let DictationPhase::Finishing { target, .. } = reading else {
                                return None;
                            };
                            let text = if ending.heard_speech {
                                transcript::join(&ending.pieces)
                            } else {
                                String::new()
                            };
                            let deliver = this.deliver.take();
                            this.end();
                            if let Some(error) = &ending.error {
                                this.tell(target, DictationNotice::Failed(error.clone()));
                            } else if text.is_empty() {
                                this.tell(target, DictationNotice::Silent);
                            }
                            cx.notify();
                            Some((deliver, text))
                        });
                        let Ok(Some((deliver, text))) = read else {
                            return false;
                        };
                        if let (Some(deliver), false) = (deliver, text.is_empty()) {
                            cx.update(|cx| deliver(text, cx));
                        }
                        ending.error.is_none()
                    })
                    .shared();
                self.finishing = Some(task.clone());
                cx.spawn(async move |_, _| task.await)
            }
        }
    }

    /// Stops and throws away what was said.
    pub fn cancel(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.phase == DictationPhase::Idle {
            return Task::ready(());
        }
        self.end();
        cx.notify();
        let cancel = self.engine.cancel();
        cx.spawn(async move |_, _| cancel.await)
    }

    /// Waits for a finish an interruption started.
    pub fn settled(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let interruption = self.interruption.clone();
        let finishing = self.finishing.clone();
        cx.spawn(async move |_, _| {
            if let Some(interruption) = interruption {
                interruption.await;
            }
            if let Some(finishing) = finishing {
                finishing.await;
            }
        })
    }

    fn start(&mut self, target: String, deliver: Deliver, cx: &mut Context<Self>) -> Task<()> {
        self.notice = None;
        self.phase = DictationPhase::Starting {
            target: target.clone(),
        };
        cx.notify();
        let load = self.load(cx);
        let starting = self.phase.clone();
        cx.spawn(async move |this, cx| {
            load.await;
            let begun = this.update(cx, |this, cx| this.begin(&starting, &target, cx));
            let Ok(Some((language, outcome))) = begun else {
                return;
            };
            let outcome = outcome.await;
            let late = this.update(cx, |this, cx| {
                if this.phase != starting {
                    // Cancelled while the engine was starting.
                    return matches!(outcome, SpeechStart::Started(_));
                }
                this.started(&target, &language, outcome, deliver, cx);
                false
            });
            if late.unwrap_or(false) {
                let cancel = this.read_with(cx, |this, _| this.engine.cancel());
                if let Ok(cancel) = cancel {
                    cancel.await;
                }
            }
        })
    }

    /// The checks before listening; the engine's start when they pass.
    fn begin(
        &mut self,
        starting: &DictationPhase,
        target: &str,
        cx: &mut Context<Self>,
    ) -> Option<(
        String,
        futures::future::LocalBoxFuture<'static, SpeechStart>,
    )> {
        if &self.phase != starting {
            return None;
        }
        if !self.is_supported() {
            self.end();
            cx.notify();
            return None;
        }
        let Some(language) = self.language() else {
            self.fail(target, DictationNotice::NoLanguage, cx);
            return None;
        };
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.model != SpeechModel::Ready)
        {
            self.fail(target, DictationNotice::Model, cx);
            return None;
        }
        self.recording += 1;
        let current = self.recording;
        self.heard_speech = false;
        let (events, mut heard) = mpsc::unbounded();
        self.events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = heard.next().await {
                let handled = this.update(cx, |this, cx| {
                    if this.recording == current {
                        this.handle(event, cx);
                    }
                });
                if handled.is_err() {
                    return;
                }
            }
        }));
        let start = self.engine.start(&language, events);
        Some((language, start))
    }

    fn started(
        &mut self,
        target: &str,
        _language: &str,
        outcome: SpeechStart,
        deliver: Deliver,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            SpeechStart::Started(place) => {
                self.deliver = Some(deliver);
                if let Some(status) = &mut self.status {
                    status.place = place;
                }
                self.phase = DictationPhase::Recording {
                    target: target.to_owned(),
                    started_at: (self.now)(),
                    place,
                };
                cx.notify();
            }
            SpeechStart::Blocked(permission) => {
                self.fail(target, DictationNotice::Blocked(permission), cx)
            }
            SpeechStart::ModelMissing => {
                if let Some(status) = &mut self.status {
                    status.model = SpeechModel::Absent;
                }
                self.fail(target, DictationNotice::Model, cx);
            }
            SpeechStart::Unavailable(reason) => {
                self.fail(target, DictationNotice::Failed(reason), cx)
            }
        }
    }

    fn handle(&mut self, event: SpeechEvent, cx: &mut Context<Self>) {
        if !self.phase.is_recording() {
            return;
        }
        match event {
            SpeechEvent::Audio {
                levels,
                heard_speech,
            } => {
                self.heard_speech = heard_speech;
                self.levels.extend(levels);
                let excess = self.levels.len().saturating_sub(LEVEL_HISTORY);
                self.levels.drain(..excess);
            }
            SpeechEvent::Words { settled, volatile } => {
                self.live_text = if self.heard_speech {
                    let mut pieces = settled;
                    pieces.push(volatile);
                    transcript::join(&pieces)
                } else {
                    String::new()
                };
            }
            SpeechEvent::Interrupted => {
                self.interruption = Some(self.finish(cx).shared());
            }
        }
        cx.notify();
    }

    fn fail(&mut self, target: &str, notice: DictationNotice, cx: &mut Context<Self>) {
        self.end();
        self.tell(target.to_owned(), notice);
        cx.notify();
    }

    fn tell(&mut self, target: String, notice: DictationNotice) {
        self.notice = Some(DictationNoticeState { target, notice });
    }

    /// Back to idle, forgetting the recording.
    fn end(&mut self) {
        self.recording += 1;
        self.phase = DictationPhase::Idle;
        self.deliver = None;
        self.live_text.clear();
        self.heard_speech = false;
        self.levels = vec![0.; LEVEL_HISTORY];
        self.events = None;
    }
}

async fn refresh_status(this: &WeakEntity<Dictation>, cx: &mut AsyncApp) {
    let Ok((language, engine)) =
        this.read_with(cx, |this, _| (this.language(), this.engine.clone()))
    else {
        return;
    };
    let Some(language) = language else {
        let _ = this.update(cx, |this, cx| {
            this.status = None;
            cx.notify();
        });
        return;
    };
    let read = engine.status(&language).await;
    let _ = this.update(cx, |this, cx| {
        if this.language().as_deref() == Some(language.as_str()) {
            this.status = Some(read);
            cx.notify();
        }
    });
}

/// A language's name in the app's language (English): ja_JP → Japanese (Japan).
pub fn language_name(identifier: &str) -> String {
    #[cfg(target_os = "ios")]
    {
        system::language_name(identifier)
    }
    #[cfg(not(target_os = "ios"))]
    {
        identifier.to_owned()
    }
}

/// Opens this app's page in the Settings app, where a permission that is off
/// is turned on (no-op off iOS).
pub fn open_settings(cx: &mut App) {
    #[cfg(target_os = "ios")]
    cx.open_url("app-settings:");
    #[cfg(not(target_os = "ios"))]
    let _ = cx;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;
    use futures::future::LocalBoxFuture;
    use gpui::TestAppContext;
    use std::cell::RefCell;
    use std::time::{Duration, UNIX_EPOCH};

    /// The recognizer, answering as told.
    #[derive(Default)]
    struct Fake {
        languages: Vec<String>,
        statuses: HashMap<String, SpeechLanguageStatus>,
        start_outcome: Option<SpeechStart>,
        start_place: Option<SpeechRecognitionPlace>,
        ending: SpeechEnding,
        download_steps: Vec<SpeechModel>,
        download_seen: Vec<SpeechModel>,
        started_languages: Vec<String>,
        finishes: usize,
        starts_asked: usize,
        cancels: usize,
        start_gate: Option<oneshot::Receiver<()>>,
        finish_gate: Option<oneshot::Receiver<()>>,
        events: Option<mpsc::UnboundedSender<SpeechEvent>>,
    }

    #[derive(Clone)]
    struct FakeEngine(Rc<RefCell<Fake>>);

    impl FakeEngine {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(Fake {
                languages: vec!["en_US".into(), "ja_JP".into(), "fr_FR".into()],
                ending: SpeechEnding {
                    pieces: vec!["こんにちは。".into()],
                    heard_speech: true,
                    error: None,
                },
                download_steps: vec![SpeechModel::Ready],
                ..Fake::default()
            })))
        }

        fn send(&self, event: SpeechEvent) {
            if let Some(events) = &self.0.borrow().events {
                let _ = events.unbounded_send(event);
            }
        }

        fn hold_start(&self) -> oneshot::Sender<()> {
            let (release, gate) = oneshot::channel();
            self.0.borrow_mut().start_gate = Some(gate);
            release
        }

        fn hold_finish(&self) -> oneshot::Sender<()> {
            let (release, gate) = oneshot::channel();
            self.0.borrow_mut().finish_gate = Some(gate);
            release
        }

        fn place(&self) -> SpeechRecognitionPlace {
            self.0
                .borrow()
                .start_place
                .unwrap_or(SpeechRecognitionPlace::OnDevice)
        }
    }

    impl SpeechEngine for FakeEngine {
        fn supported_languages(&self) -> LocalBoxFuture<'static, Vec<String>> {
            let languages = self.0.borrow().languages.clone();
            Box::pin(async move { languages })
        }

        fn status(&self, language: &str) -> LocalBoxFuture<'static, SpeechLanguageStatus> {
            let status =
                self.0
                    .borrow()
                    .statuses
                    .get(language)
                    .cloned()
                    .unwrap_or(SpeechLanguageStatus {
                        place: self.place(),
                        model: SpeechModel::Ready,
                        is_downloadable: true,
                    });
            Box::pin(async move { status })
        }

        fn download(
            &self,
            language: &str,
            progress: mpsc::UnboundedSender<SpeechModel>,
        ) -> LocalBoxFuture<'static, SpeechModel> {
            let fake = self.0.clone();
            let language = language.to_owned();
            Box::pin(async move {
                let steps = fake.borrow().download_steps.clone();
                for step in &steps {
                    fake.borrow_mut().download_seen.push(step.clone());
                    let _ = progress.unbounded_send(step.clone());
                }
                if steps.last() == Some(&SpeechModel::Ready) {
                    fake.borrow_mut().statuses.insert(
                        language,
                        SpeechLanguageStatus {
                            place: SpeechRecognitionPlace::OnDevice,
                            model: SpeechModel::Ready,
                            is_downloadable: true,
                        },
                    );
                }
                steps.last().cloned().unwrap_or(SpeechModel::Absent)
            })
        }

        fn start(
            &self,
            language: &str,
            events: mpsc::UnboundedSender<SpeechEvent>,
        ) -> LocalBoxFuture<'static, SpeechStart> {
            let fake = self.0.clone();
            let language = language.to_owned();
            let place = self.place();
            Box::pin(async move {
                fake.borrow_mut().starts_asked += 1;
                let gate = fake.borrow_mut().start_gate.take();
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                let mut fake = fake.borrow_mut();
                match fake.start_outcome.clone() {
                    None | Some(SpeechStart::Started(_)) => {
                        fake.started_languages.push(language);
                        fake.events = Some(events);
                        SpeechStart::Started(place)
                    }
                    Some(other) => other,
                }
            })
        }

        fn finish(&self) -> LocalBoxFuture<'static, SpeechEnding> {
            let fake = self.0.clone();
            Box::pin(async move {
                fake.borrow_mut().finishes += 1;
                let gate = fake.borrow_mut().finish_gate.take();
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                let ending = fake.borrow().ending.clone();
                ending
            })
        }

        fn cancel(&self) -> LocalBoxFuture<'static, ()> {
            self.0.borrow_mut().cancels += 1;
            Box::pin(async {})
        }
    }

    /// A draft the words go into, as a composer takes them.
    #[derive(Clone, Default)]
    struct Draft(Rc<RefCell<String>>);

    impl Draft {
        fn deliver(&self) -> Deliver {
            let draft = self.0.clone();
            Box::new(move |words, _| {
                let inserted = transcript::insert(&words, &draft.borrow(), None);
                *draft.borrow_mut() = inserted.text;
            })
        }

        fn text(&self) -> String {
            self.0.borrow().clone()
        }
    }

    fn nothing() -> Deliver {
        Box::new(|_, _| {})
    }

    fn at_100() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(100)
    }

    struct Setup {
        engine: FakeEngine,
        defaults: Arc<MemoryDefaults>,
    }

    impl Setup {
        fn new() -> Self {
            Self {
                engine: FakeEngine::new(),
                defaults: Arc::new(MemoryDefaults::default()),
            }
        }

        fn dictation(&self, cx: &mut TestAppContext) -> Entity<Dictation> {
            self.dictation_preferring(&["ja-JP", "en-US"], cx)
        }

        fn dictation_preferring(
            &self,
            preferred: &[&str],
            cx: &mut TestAppContext,
        ) -> Entity<Dictation> {
            let preferred: Vec<String> = preferred.iter().map(|s| s.to_string()).collect();
            let engine = self.engine.clone();
            let defaults = self.defaults.clone();
            cx.new(|_| {
                Dictation::new(
                    Rc::new(engine),
                    defaults,
                    Rc::new(move || preferred.clone()),
                    Rc::new(at_100),
                )
            })
        }
    }

    async fn toggle(
        dictation: &Entity<Dictation>,
        target: &str,
        deliver: Deliver,
        cx: &mut TestAppContext,
    ) {
        let task = dictation.update(cx, |d, cx| d.toggle(target, deliver, cx));
        cx.run_until_parked();
        task.await;
    }

    async fn finish(dictation: &Entity<Dictation>, cx: &mut TestAppContext) -> bool {
        let task = dictation.update(cx, |d, cx| d.finish(cx));
        cx.run_until_parked();
        task.await
    }

    fn phase(dictation: &Entity<Dictation>, cx: &mut TestAppContext) -> DictationPhase {
        dictation.read_with(cx, |d, _| d.phase.clone())
    }

    fn notice(dictation: &Entity<Dictation>, cx: &mut TestAppContext) -> Option<DictationNotice> {
        dictation.read_with(cx, |d, _| d.notice.clone().map(|n| n.notice))
    }

    #[gpui::test]
    async fn puts_what_was_said_into_the_composer_it_was_started_from(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        assert_eq!(
            phase(&dictation, cx),
            DictationPhase::Recording {
                target: "a".into(),
                started_at: at_100(),
                place: SpeechRecognitionPlace::OnDevice
            }
        );
        assert_eq!(setup.engine.0.borrow().started_languages, ["ja_JP"]);
        toggle(&dictation, "a", draft.deliver(), cx).await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(draft.text(), "こんにちは。");
        assert_eq!(notice(&dictation, cx), None);
    }

    #[gpui::test]
    async fn shows_the_words_while_speaking(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        setup.engine.send(SpeechEvent::Audio {
            levels: vec![0.2, 0.6],
            heard_speech: true,
        });
        setup.engine.send(SpeechEvent::Words {
            settled: vec!["First part.".into()],
            volatile: "and the".into(),
        });
        cx.run_until_parked();
        dictation.read_with(cx, |d, _| {
            assert_eq!(d.live_text(), "First part. and the");
            assert_eq!(&d.levels()[LEVEL_HISTORY - 2..], [0.2, 0.6]);
            assert_eq!(d.levels().len(), LEVEL_HISTORY);
        });
        let cancel = dictation.update(cx, |d, cx| d.cancel(cx));
        cancel.await;
        dictation.read_with(cx, |d, _| {
            assert_eq!(d.live_text(), "");
            assert!(d.levels().iter().all(|l| *l == 0.));
        });
    }

    #[gpui::test]
    async fn shows_no_words_before_speech_is_heard(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        setup.engine.send(SpeechEvent::Audio {
            levels: vec![0.],
            heard_speech: false,
        });
        setup.engine.send(SpeechEvent::Words {
            settled: vec![],
            volatile: "。".into(),
        });
        cx.run_until_parked();
        dictation.read_with(cx, |d, _| assert_eq!(d.live_text(), ""));
    }

    #[gpui::test]
    async fn inserts_nothing_recognized_from_silence(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().ending = SpeechEnding {
            pieces: vec!["。".into()],
            heard_speech: false,
            error: None,
        };
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        assert!(finish(&dictation, cx).await);
        assert_eq!(draft.text(), "");
        assert_eq!(
            dictation.read_with(cx, |d, _| d.notice.clone()),
            Some(DictationNoticeState {
                target: "a".into(),
                notice: DictationNotice::Silent
            })
        );
    }

    #[gpui::test]
    async fn says_so_when_nothing_was_heard(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().ending = SpeechEnding {
            pieces: vec![],
            heard_speech: true,
            error: None,
        };
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        finish(&dictation, cx).await;
        assert_eq!(notice(&dictation, cx), Some(DictationNotice::Silent));
        assert_eq!(draft.text(), "");
    }

    #[gpui::test]
    async fn keeps_what_could_be_read_when_a_part_could_not(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().ending = SpeechEnding {
            pieces: vec!["読めた。".into()],
            heard_speech: true,
            error: Some("The recognizer stopped".into()),
        };
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        assert!(!finish(&dictation, cx).await);
        assert_eq!(draft.text(), "読めた。");
        assert_eq!(
            notice(&dictation, cx),
            Some(DictationNotice::Failed("The recognizer stopped".into()))
        );
    }

    #[gpui::test]
    async fn names_the_permission_that_is_off(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().start_outcome =
            Some(SpeechStart::Blocked(DictationPermission::SpeechRecognition));
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(
            dictation.read_with(cx, |d, _| d.notice.clone()),
            Some(DictationNoticeState {
                target: "a".into(),
                notice: DictationNotice::Blocked(DictationPermission::SpeechRecognition)
            })
        );
    }

    #[gpui::test]
    async fn offers_the_model_instead_of_listening_when_it_is_not_there(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().statuses.insert(
            "ja_JP".into(),
            SpeechLanguageStatus {
                place: SpeechRecognitionPlace::OnDevice,
                model: SpeechModel::Absent,
                is_downloadable: true,
            },
        );
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert!(setup.engine.0.borrow().started_languages.is_empty());
        assert_eq!(notice(&dictation, cx), Some(DictationNotice::Model));
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
    }

    fn absent_japanese(setup: &Setup) {
        setup.engine.0.borrow_mut().statuses.insert(
            "ja_JP".into(),
            SpeechLanguageStatus {
                place: SpeechRecognitionPlace::OnDevice,
                model: SpeechModel::Absent,
                is_downloadable: true,
            },
        );
    }

    async fn load(dictation: &Entity<Dictation>, cx: &mut TestAppContext) {
        let task = dictation.update(cx, |d, cx| d.load(cx));
        cx.run_until_parked();
        task.await;
    }

    async fn download(dictation: &Entity<Dictation>, cx: &mut TestAppContext) {
        let task = dictation.update(cx, |d, cx| d.download_model(cx));
        cx.run_until_parked();
        task.await;
    }

    #[gpui::test]
    async fn downloads_the_model_with_its_progress(cx: &mut TestAppContext) {
        let setup = Setup::new();
        absent_japanese(&setup);
        let dictation = setup.dictation(cx);
        load(&dictation, cx).await;
        setup.engine.0.borrow_mut().download_steps =
            vec![SpeechModel::Downloading(0.5), SpeechModel::Ready];
        download(&dictation, cx).await;
        assert_eq!(
            setup.engine.0.borrow().download_seen,
            [SpeechModel::Downloading(0.5), SpeechModel::Ready]
        );
        assert_eq!(
            dictation.read_with(cx, |d, _| d.status.clone().map(|s| s.model)),
            Some(SpeechModel::Ready)
        );
    }

    #[gpui::test]
    async fn a_failed_download_says_why(cx: &mut TestAppContext) {
        let setup = Setup::new();
        absent_japanese(&setup);
        let dictation = setup.dictation(cx);
        load(&dictation, cx).await;
        setup.engine.0.borrow_mut().download_steps = vec![
            SpeechModel::Downloading(0.1),
            SpeechModel::Failed("No network".into()),
        ];
        download(&dictation, cx).await;
        assert_eq!(
            dictation.read_with(cx, |d, _| d.status.clone().map(|s| s.model)),
            Some(SpeechModel::Failed("No network".into()))
        );
    }

    #[gpui::test]
    async fn a_model_missing_at_start_is_offered(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().start_outcome = Some(SpeechStart::ModelMissing);
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(notice(&dictation, cx), Some(DictationNotice::Model));
        assert_eq!(
            dictation.read_with(cx, |d, _| d.status.clone().map(|s| s.model)),
            Some(SpeechModel::Absent)
        );
    }

    #[gpui::test]
    async fn reports_a_start_that_failed(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().start_outcome =
            Some(SpeechStart::Unavailable("The microphone is in use".into()));
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(
            notice(&dictation, cx),
            Some(DictationNotice::Failed("The microphone is in use".into()))
        );
    }

    #[gpui::test]
    async fn does_nothing_where_dictation_is_not_supported(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().languages = vec![];
        let dictation = setup.dictation(cx);
        load(&dictation, cx).await;
        assert!(!dictation.read_with(cx, |d, _| d.is_supported()));
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(notice(&dictation, cx), None);
        assert!(setup.engine.0.borrow().started_languages.is_empty());
    }

    #[gpui::test]
    async fn asks_for_a_language_when_none_of_the_phones_is_read(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation_preferring(&["de-DE"], cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(notice(&dictation, cx), Some(DictationNotice::NoLanguage));
        assert!(setup.engine.0.borrow().started_languages.is_empty());
    }

    #[gpui::test]
    async fn listens_for_the_chosen_language_and_remembers_it(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let first = setup.dictation(cx);
        load(&first, cx).await;
        first.update(cx, |d, cx| d.choose(Some("en_US".into()), cx));
        first.read_with(cx, |d, _| {
            assert_eq!(d.chosen_language(), Some("en_US"));
            assert_eq!(d.language().as_deref(), Some("en_US"));
        });
        let again = setup.dictation(cx);
        toggle(&again, "a", nothing(), cx).await;
        assert_eq!(setup.engine.0.borrow().started_languages, ["en_US"]);
        again.update(cx, |d, cx| d.choose(None, cx));
        assert_eq!(
            again.read_with(cx, |d, _| d.language()).as_deref(),
            Some("ja_JP")
        );
    }

    #[gpui::test]
    async fn drops_the_words_when_cancelled_while_they_are_being_read(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        let release = setup.engine.hold_finish();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        let finished = dictation.update(cx, |d, cx| d.finish(cx));
        cx.run_until_parked();
        assert_eq!(setup.engine.0.borrow().finishes, 1);
        assert_eq!(
            phase(&dictation, cx),
            DictationPhase::Finishing {
                target: "a".into(),
                started_at: at_100()
            }
        );
        let cancel = dictation.update(cx, |d, cx| d.cancel(cx));
        cancel.await;
        release.send(()).unwrap();
        cx.run_until_parked();
        assert!(!finished.await);
        assert_eq!(draft.text(), "");
    }

    #[gpui::test]
    async fn stops_the_microphone_when_cancelled_before_it_started(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        load(&dictation, cx).await;
        let release = setup.engine.hold_start();
        let started = dictation.update(cx, |d, cx| d.toggle("a", nothing(), cx));
        cx.run_until_parked();
        assert_eq!(setup.engine.0.borrow().starts_asked, 1);
        assert_eq!(
            phase(&dictation, cx),
            DictationPhase::Starting { target: "a".into() }
        );
        let cancel = dictation.update(cx, |d, cx| d.cancel(cx));
        cancel.await;
        release.send(()).unwrap();
        cx.run_until_parked();
        started.await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(setup.engine.0.borrow().cancels, 2);
    }

    #[gpui::test]
    async fn finishes_once_however_often_it_is_asked(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        let one = dictation.update(cx, |d, cx| d.finish(cx));
        let two = dictation.update(cx, |d, cx| d.finish(cx));
        cx.run_until_parked();
        assert!(one.await);
        assert!(two.await);
        assert_eq!(setup.engine.0.borrow().finishes, 1);
        assert_eq!(draft.text(), "こんにちは。");
    }

    #[gpui::test]
    async fn an_interruption_keeps_what_was_said(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        setup.engine.send(SpeechEvent::Interrupted);
        cx.run_until_parked();
        let settled = dictation.update(cx, |d, cx| d.settled(cx));
        settled.await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(draft.text(), "こんにちは。");
    }

    #[gpui::test]
    async fn a_second_composer_finishes_the_firsts_dictation(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let (first, second) = (Draft::default(), Draft::default());
        toggle(&dictation, "a", first.deliver(), cx).await;
        toggle(&dictation, "b", second.deliver(), cx).await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(first.text(), "こんにちは。");
        assert_eq!(second.text(), "");
    }

    #[gpui::test]
    async fn sending_waits_for_the_words_of_that_composer_only(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        toggle(&dictation, "a", draft.deliver(), cx).await;
        let other = dictation.update(cx, |d, cx| d.settle("b", cx));
        assert!(other.await);
        assert_eq!(phase(&dictation, cx).target(), Some("a"));
        let own = dictation.update(cx, |d, cx| d.settle("a", cx));
        cx.run_until_parked();
        assert!(own.await);
        assert_eq!(draft.text(), "こんにちは。");
    }

    #[gpui::test]
    async fn holds_the_message_back_when_the_words_could_not_be_read(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().ending = SpeechEnding {
            pieces: vec![],
            heard_speech: true,
            error: Some("failed".into()),
        };
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        let settle = dictation.update(cx, |d, cx| d.settle("a", cx));
        cx.run_until_parked();
        assert!(!settle.await);
    }

    #[gpui::test]
    async fn a_composer_that_goes_away_ends_its_recording_into_its_draft(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        let draft = Draft::default();
        dictation.update(cx, |d, _| d.composer_appeared("a"));
        toggle(&dictation, "a", draft.deliver(), cx).await;
        let left = dictation.update(cx, |d, cx| d.composer_left("a", cx));
        cx.run_until_parked();
        left.await;
        assert_eq!(phase(&dictation, cx), DictationPhase::Idle);
        assert_eq!(draft.text(), "こんにちは。");
    }

    #[gpui::test]
    async fn goes_on_recording_when_the_composer_reappears_at_once(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        dictation.update(cx, |d, _| d.composer_appeared("a"));
        toggle(&dictation, "a", nothing(), cx).await;
        dictation.update(cx, |d, _| d.composer_appeared("a"));
        let left = dictation.update(cx, |d, cx| d.composer_left("a", cx));
        cx.run_until_parked();
        left.await;
        assert_eq!(phase(&dictation, cx).target(), Some("a"));
    }

    #[gpui::test]
    async fn a_notice_belongs_to_its_composer_and_can_be_dismissed(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().start_outcome =
            Some(SpeechStart::Blocked(DictationPermission::Microphone));
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        dictation.update(cx, |d, cx| d.dismiss_notice("b", cx));
        assert!(notice(&dictation, cx).is_some());
        dictation.update(cx, |d, cx| d.dismiss_notice("a", cx));
        assert_eq!(notice(&dictation, cx), None);
    }

    #[gpui::test]
    async fn a_new_start_clears_the_last_notice(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().ending = SpeechEnding {
            pieces: vec![],
            heard_speech: false,
            error: None,
        };
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        finish(&dictation, cx).await;
        assert_eq!(notice(&dictation, cx), Some(DictationNotice::Silent));
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(notice(&dictation, cx), None);
    }

    #[gpui::test]
    async fn events_after_the_end_are_ignored(cx: &mut TestAppContext) {
        let setup = Setup::new();
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        finish(&dictation, cx).await;
        setup.engine.send(SpeechEvent::Words {
            settled: vec!["late".into()],
            volatile: String::new(),
        });
        cx.run_until_parked();
        dictation.read_with(cx, |d, _| assert_eq!(d.live_text(), ""));
    }

    #[gpui::test]
    async fn reports_where_speech_is_recognized(cx: &mut TestAppContext) {
        let setup = Setup::new();
        setup.engine.0.borrow_mut().statuses.insert(
            "ja_JP".into(),
            SpeechLanguageStatus {
                place: SpeechRecognitionPlace::Server,
                model: SpeechModel::Ready,
                is_downloadable: false,
            },
        );
        setup.engine.0.borrow_mut().start_place = Some(SpeechRecognitionPlace::Server);
        let dictation = setup.dictation(cx);
        toggle(&dictation, "a", nothing(), cx).await;
        assert_eq!(
            phase(&dictation, cx),
            DictationPhase::Recording {
                target: "a".into(),
                started_at: at_100(),
                place: SpeechRecognitionPlace::Server
            }
        );
        assert_eq!(
            dictation.read_with(cx, |d, _| d.status.clone().map(|s| s.place)),
            Some(SpeechRecognitionPlace::Server)
        );
    }
}

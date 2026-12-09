//! The recognizer with its audio input, as the dictation controller sees it
//! (the SwiftUI app's `SpeechEngine`). `SystemSpeechEngine` is the phone's;
//! tests and other platforms supply their own.
use futures::channel::mpsc::UnboundedSender;
use futures::future::LocalBoxFuture;

/// Where a language's speech is turned into text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechRecognitionPlace {
    OnDevice,
    /// The system's recognition service: the audio leaves the phone.
    Server,
}

/// The on-device speech model of a language.
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechModel {
    Ready,
    /// Not on the phone yet; it can be downloaded.
    Absent,
    /// Downloading, `0..=1` done.
    Downloading(f64),
    Failed(String),
}

/// How a language can be dictated on this phone.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechLanguageStatus {
    pub place: SpeechRecognitionPlace,
    pub model: SpeechModel,
    /// The model is one the app downloads; false where the system manages it.
    pub is_downloadable: bool,
}

/// A permission dictation needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DictationPermission {
    Microphone,
    SpeechRecognition,
}

/// What came of asking the engine to listen.
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechStart {
    Started(SpeechRecognitionPlace),
    Blocked(DictationPermission),
    /// The language's model went missing since its status was read.
    ModelMissing,
    Unavailable(String),
}

/// What the engine reports while listening.
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechEvent {
    /// Levels for the waveform, and whether speech was heard so far.
    Audio {
        levels: Vec<f32>,
        heard_speech: bool,
    },
    /// The words so far: settled pieces, and the guess at what is being said.
    Words {
        settled: Vec<String>,
        volatile: String,
    },
    /// Listening had to stop (a call, another app took the audio, the app
    /// went to the background, the input device went away).
    Interrupted,
}

/// What was said, once listening stopped.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SpeechEnding {
    pub pieces: Vec<String>,
    /// Whether the audio had speech in it at all (`SpeechMeter`).
    pub heard_speech: bool,
    /// Why recognition stopped early; the pieces read before it still count.
    pub error: Option<String>,
}

/// The recognizer and its audio. There is one microphone, so at most one
/// recording at a time. Everything runs on the main thread; senders may be
/// used from any thread.
pub trait SpeechEngine {
    /// The recognizer's identifiers (`en_US`) of the languages it reads;
    /// empty where the phone cannot dictate.
    fn supported_languages(&self) -> LocalBoxFuture<'static, Vec<String>>;
    fn status(&self, language: &str) -> LocalBoxFuture<'static, SpeechLanguageStatus>;
    /// Downloads the language's model, sending its progress; resolves to how
    /// it ended. Dropping the future stops it.
    fn download(
        &self,
        language: &str,
        progress: UnboundedSender<SpeechModel>,
    ) -> LocalBoxFuture<'static, SpeechModel>;
    /// Starts listening; `events` receives what is heard until `finish` or
    /// `cancel`.
    fn start(
        &self,
        language: &str,
        events: UnboundedSender<SpeechEvent>,
    ) -> LocalBoxFuture<'static, SpeechStart>;
    /// Stops listening and resolves to what was said.
    fn finish(&self) -> LocalBoxFuture<'static, SpeechEnding>;
    /// Stops listening and drops what was said.
    fn cancel(&self) -> LocalBoxFuture<'static, ()>;
}

/// Where the phone cannot dictate (the macOS development window): no
/// language, so the composer offers no microphone.
pub struct NoSpeechEngine;

impl SpeechEngine for NoSpeechEngine {
    fn supported_languages(&self) -> LocalBoxFuture<'static, Vec<String>> {
        Box::pin(async { Vec::new() })
    }

    fn status(&self, _: &str) -> LocalBoxFuture<'static, SpeechLanguageStatus> {
        Box::pin(async {
            SpeechLanguageStatus {
                place: SpeechRecognitionPlace::OnDevice,
                model: SpeechModel::Absent,
                is_downloadable: false,
            }
        })
    }

    fn download(
        &self,
        _: &str,
        _: UnboundedSender<SpeechModel>,
    ) -> LocalBoxFuture<'static, SpeechModel> {
        Box::pin(async { SpeechModel::Absent })
    }

    fn start(
        &self,
        _: &str,
        _: UnboundedSender<SpeechEvent>,
    ) -> LocalBoxFuture<'static, SpeechStart> {
        Box::pin(async { SpeechStart::Unavailable("Dictation is not available here".into()) })
    }

    fn finish(&self) -> LocalBoxFuture<'static, SpeechEnding> {
        Box::pin(async { SpeechEnding::default() })
    }

    fn cancel(&self) -> LocalBoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

//! `SpeechEngine` on the phone's own recognizer, fed by the microphone or,
//! with `-ChroAudioInput <path>`, by a file (the SwiftUI app's
//! SystemSpeechEngine.swift, AudioInput.swift, SpeechRecognizers.swift and
//! DictationPermissions.swift).
//!
//! The recognizer is `SFSpeechRecognizer`: on the device where it has the
//! language's model, otherwise through Apple's speech service (reported as
//! `Server`). The audio session is taken only while listening (record
//! category, measurement mode, other audio ducked) and handed back after. A
//! call, an app taking the audio, the input device going away or the app
//! going to the background stops listening; what was recognized until then
//! is kept.
use super::engine::{
    DictationPermission, SpeechEnding, SpeechEngine, SpeechEvent, SpeechLanguageStatus,
    SpeechModel, SpeechRecognitionPlace, SpeechStart,
};
use super::meter::SpeechMeter;
use block2::RcBlock;
use futures::channel::{mpsc::UnboundedSender, oneshot};
use futures::future::LocalBoxFuture;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::AnyThread;
use objc2_avf_audio::{
    AVAudioApplication, AVAudioApplicationRecordPermission, AVAudioCommonFormat, AVAudioEngine,
    AVAudioEngineConfigurationChangeNotification, AVAudioFile, AVAudioFormat, AVAudioPCMBuffer,
    AVAudioSession, AVAudioSessionCategoryOptions, AVAudioSessionCategoryRecord,
    AVAudioSessionInterruptionNotification, AVAudioSessionInterruptionType,
    AVAudioSessionInterruptionTypeKey, AVAudioSessionMediaServicesWereResetNotification,
    AVAudioSessionModeMeasurement, AVAudioSessionRouteChangeNotification,
    AVAudioSessionRouteChangeReason, AVAudioSessionRouteChangeReasonKey,
    AVAudioSessionSetActiveOptions, AVAudioTime,
};
use objc2_foundation::{
    NSError, NSLocale, NSNotification, NSNotificationCenter, NSNotificationName, NSNumber,
    NSObjectProtocol, NSOperationQueue, NSString, NSURL,
};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
    SFSpeechRecognitionTaskHint, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long to wait for the last words once the audio ended.
const FINAL_WAIT: Duration = Duration::from_secs(5);

/// The phone's languages, most preferred first (`ja-JP`).
pub fn preferred_languages() -> Vec<String> {
    NSLocale::preferredLanguages()
        .iter()
        .map(|language| language.to_string())
        .collect()
}

/// A language's name in English: ja_JP → Japanese (Japan).
pub fn language_name(identifier: &str) -> String {
    NSLocale::localeWithLocaleIdentifier(&NSString::from_str("en_US"))
        .localizedStringForLocaleIdentifier(&NSString::from_str(identifier))
        .to_string()
}

/// What the launch options change about the engine.
#[derive(Clone, Debug, Default)]
pub struct SystemSpeechOptions {
    /// Hear this file, then silence, instead of the microphone.
    pub input_file: Option<PathBuf>,
    /// This permission reads as off.
    pub denied_permission: Option<DictationPermission>,
    /// Always the speech service: the simulator has no working on-device recognizer.
    pub server_only: bool,
}

pub struct SystemSpeechEngine {
    options: SystemSpeechOptions,
    recording: Rc<RefCell<Option<Recording>>>,
}

impl SystemSpeechEngine {
    pub fn new(options: SystemSpeechOptions) -> Self {
        Self {
            options,
            recording: Rc::default(),
        }
    }
}

/// An Objective-C object handed between the main thread and the audio or
/// recognition threads.
struct Shared<T: ?Sized>(Retained<T>);
// SAFETY: the objects wrapped are used as Apple documents them across
// threads (a buffer request appended to from the audio thread, a file read
// on one feeding thread), never concurrently from two.
unsafe impl<T: ?Sized> Send for Shared<T> {}
unsafe impl<T: ?Sized> Sync for Shared<T> {}

impl SpeechEngine for SystemSpeechEngine {
    fn supported_languages(&self) -> LocalBoxFuture<'static, Vec<String>> {
        let locales = unsafe { SFSpeechRecognizer::supportedLocales() };
        let mut languages: Vec<String> = locales
            .iter()
            .map(|locale| locale.localeIdentifier().to_string())
            .collect();
        languages.sort();
        Box::pin(async move { languages })
    }

    fn status(&self, language: &str) -> LocalBoxFuture<'static, SpeechLanguageStatus> {
        let on_device = !self.options.server_only
            && recognizer(language).is_some_and(|r| unsafe { r.supportsOnDeviceRecognition() });
        Box::pin(async move {
            SpeechLanguageStatus {
                place: if on_device {
                    SpeechRecognitionPlace::OnDevice
                } else {
                    SpeechRecognitionPlace::Server
                },
                model: SpeechModel::Ready,
                is_downloadable: false,
            }
        })
    }

    fn download(
        &self,
        _: &str,
        _: UnboundedSender<SpeechModel>,
    ) -> LocalBoxFuture<'static, SpeechModel> {
        // The system manages the recognizer's models.
        Box::pin(async { SpeechModel::Ready })
    }

    fn start(
        &self,
        language: &str,
        events: UnboundedSender<SpeechEvent>,
    ) -> LocalBoxFuture<'static, SpeechStart> {
        let options = self.options.clone();
        let slot = self.recording.clone();
        let language = language.to_owned();
        Box::pin(async move {
            let previous = slot.borrow_mut().take();
            if let Some(previous) = previous {
                previous.stop();
                previous.recognition.cancel();
            }
            if let Some(denied) = permissions(&options).await {
                return SpeechStart::Blocked(denied);
            }
            let input = match Input::open(options.input_file.as_deref()) {
                Ok(input) => input,
                Err(reason) => {
                    release_audio_session();
                    return SpeechStart::Unavailable(reason);
                }
            };
            let meter = Arc::new(LevelReporter::new(events));
            let started = Recognition::start(&language, options.server_only, meter.clone());
            let (recognition, place) = match started {
                Ok(started) => started,
                Err(reason) => {
                    release_audio_session();
                    return SpeechStart::Unavailable(reason);
                }
            };
            let receiving = (recognition.clone(), meter.clone());
            let receive = move |buffer: &AVAudioPCMBuffer| {
                receiving.0.append(buffer);
                receiving.1.measure(buffer);
            };
            if let Err(reason) = input.start(receive) {
                recognition.cancel();
                release_audio_session();
                return SpeechStart::Unavailable(reason);
            }
            let interrupted = meter.clone();
            let observers =
                observe_interruptions(move || interrupted.report(SpeechEvent::Interrupted));
            tracing::info!(
                target: "dictation",
                language,
                on_device = place == SpeechRecognitionPlace::OnDevice,
                "listening"
            );
            *slot.borrow_mut() = Some(Recording {
                input,
                recognition,
                meter,
                observers,
            });
            SpeechStart::Started(place)
        })
    }

    fn finish(&self) -> LocalBoxFuture<'static, SpeechEnding> {
        let recording = self.recording.borrow_mut().take();
        Box::pin(async move {
            let Some(recording) = recording else {
                return SpeechEnding::default();
            };
            recording.stop();
            let (pieces, error) = recording.recognition.finish().await;
            let heard_speech = recording.meter.heard_speech();
            tracing::info!(
                target: "dictation",
                pieces = pieces.len(),
                heard_speech,
                error = error.as_deref().unwrap_or("none"),
                "finished"
            );
            SpeechEnding {
                pieces,
                heard_speech,
                error,
            }
        })
    }

    fn cancel(&self) -> LocalBoxFuture<'static, ()> {
        let recording = self.recording.borrow_mut().take();
        if let Some(recording) = recording {
            recording.stop();
            recording.recognition.cancel();
        }
        Box::pin(async {})
    }
}

/// One recording: its audio, its recognizer, its meter, and what ends it.
struct Recording {
    input: Input,
    recognition: Arc<Recognition>,
    meter: Arc<LevelReporter>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl Recording {
    fn stop(&self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in &self.observers {
            let observer: &ProtocolObject<dyn NSObjectProtocol> = observer;
            let observer: &objc2::runtime::AnyObject = observer.as_ref();
            unsafe { center.removeObserver(observer) };
        }
        self.meter.close();
        self.input.stop();
        release_audio_session();
    }
}

fn recognizer(language: &str) -> Option<Retained<SFSpeechRecognizer>> {
    let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(language));
    unsafe { SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale) }
}

fn describe(error: &NSError) -> String {
    error.localizedDescription().to_string()
}

// Permissions

/// Asks for what is not decided yet; returns the first one that is off.
async fn permissions(options: &SystemSpeechOptions) -> Option<DictationPermission> {
    if let Some(denied) = options.denied_permission {
        return Some(denied);
    }
    if options.input_file.is_none() && !microphone_allowed().await {
        return Some(DictationPermission::Microphone);
    }
    if !speech_recognition_allowed().await {
        return Some(DictationPermission::SpeechRecognition);
    }
    None
}

async fn microphone_allowed() -> bool {
    let application = unsafe { AVAudioApplication::sharedInstance() };
    match unsafe { application.recordPermission() } {
        AVAudioApplicationRecordPermission::Granted => true,
        AVAudioApplicationRecordPermission::Undetermined => {
            let (answered, answer) = oneshot::channel();
            let answered = Mutex::new(Some(answered));
            // Called on another thread.
            let block = RcBlock::new(move |granted: Bool| {
                if let Some(answered) = answered.lock().ok().and_then(|mut a| a.take()) {
                    let _ = answered.send(granted.as_bool());
                }
            });
            unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&block) };
            answer.await.unwrap_or(false)
        }
        _ => false,
    }
}

async fn speech_recognition_allowed() -> bool {
    match unsafe { SFSpeechRecognizer::authorizationStatus() } {
        SFSpeechRecognizerAuthorizationStatus::Authorized => true,
        SFSpeechRecognizerAuthorizationStatus::NotDetermined => {
            let (answered, answer) = oneshot::channel();
            let answered = Mutex::new(Some(answered));
            // The system answers on a queue of its own.
            let block = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
                if let Some(answered) = answered.lock().ok().and_then(|mut a| a.take()) {
                    let _ =
                        answered.send(status == SFSpeechRecognizerAuthorizationStatus::Authorized);
                }
            });
            unsafe { SFSpeechRecognizer::requestAuthorization(&block) };
            answer.await.unwrap_or(false)
        }
        _ => false,
    }
}

// Audio

/// Where a dictation's audio comes from. Buffers arrive on an audio thread.
enum Input {
    Microphone(Retained<AVAudioEngine>),
    File(FileInput),
}

impl Input {
    /// The microphone (taking the audio session), or the file.
    fn open(file: Option<&std::path::Path>) -> Result<Self, String> {
        if let Some(path) = file {
            return FileInput::open(path).map(Input::File);
        }
        let session = unsafe { AVAudioSession::sharedInstance() };
        let (Some(record), Some(measurement)) = (unsafe { AVAudioSessionCategoryRecord }, unsafe {
            AVAudioSessionModeMeasurement
        }) else {
            return Err("No microphone is available".into());
        };
        unsafe {
            session
                .setCategory_mode_options_error(
                    record,
                    measurement,
                    AVAudioSessionCategoryOptions::DuckOthers,
                )
                .map_err(|e| describe(&e))?;
            session.setActive_error(true).map_err(|e| describe(&e))?;
        }
        let engine = unsafe { AVAudioEngine::new() };
        let format = unsafe { engine.inputNode().outputFormatForBus(0) };
        // No input device has a 0 Hz format.
        if unsafe { format.sampleRate() } <= 0. || unsafe { format.channelCount() } == 0 {
            return Err("No microphone is available".into());
        }
        Ok(Input::Microphone(engine))
    }

    fn start(
        &self,
        receive: impl Fn(&AVAudioPCMBuffer) + Send + Sync + 'static,
    ) -> Result<(), String> {
        match self {
            Input::Microphone(engine) => unsafe {
                let input = engine.inputNode();
                input.removeTapOnBus(0);
                let format = input.outputFormatForBus(0);
                let tap = RcBlock::new(
                    move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
                        receive(buffer.as_ref());
                    },
                );
                input.installTapOnBus_bufferSize_format_block(
                    0,
                    1024,
                    Some(&format),
                    RcBlock::as_ptr(&tap),
                );
                engine.prepare();
                engine.startAndReturnError().map_err(|e| {
                    input.removeTapOnBus(0);
                    describe(&e)
                })
            },
            Input::File(file) => {
                file.start(receive);
                Ok(())
            }
        }
    }

    fn stop(&self) {
        match self {
            Input::Microphone(engine) => unsafe {
                engine.inputNode().removeTapOnBus(0);
                engine.stop();
            },
            Input::File(file) => file.stop(),
        }
    }
}

/// A file played at the pace it was recorded, then the silence of a quiet
/// room until stopped (the desktop's `CHRO_AUDIO_INPUT_FILE`).
struct FileInput {
    file: Arc<Shared<AVAudioFile>>,
    running: Arc<AtomicBool>,
    feeding: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl FileInput {
    /// Length of one buffer handed over.
    const CHUNK: Duration = Duration::from_millis(100);

    fn open(path: &std::path::Path) -> Result<Self, String> {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let file = unsafe {
            AVAudioFile::initForReading_commonFormat_interleaved_error(
                AVAudioFile::alloc(),
                &url,
                AVAudioCommonFormat::PCMFormatFloat32,
                false,
            )
        }
        .map_err(|e| describe(&e))?;
        Ok(Self {
            file: Arc::new(Shared(file)),
            running: Arc::new(AtomicBool::new(false)),
            feeding: Mutex::new(None),
        })
    }

    fn start(&self, receive: impl Fn(&AVAudioPCMBuffer) + Send + 'static) {
        let file = self.file.clone();
        let running = self.running.clone();
        running.store(true, Ordering::SeqCst);
        let feeding = std::thread::spawn(move || {
            let file = &file.0;
            let format: Retained<AVAudioFormat> = unsafe { file.processingFormat() };
            let frames = (unsafe { format.sampleRate() } * Self::CHUNK.as_secs_f64()) as u32;
            let channels = unsafe { format.channelCount() } as usize;
            unsafe { file.setFramePosition(0) };
            while running.load(Ordering::SeqCst) {
                let Some(buffer) = (unsafe {
                    AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                        AVAudioPCMBuffer::alloc(),
                        &format,
                        frames,
                    )
                }) else {
                    return;
                };
                unsafe {
                    if file.framePosition() < file.length() {
                        let _ = file.readIntoBuffer_frameCount_error(&buffer, frames);
                    }
                    let read = buffer.frameLength() as usize;
                    if read < frames as usize {
                        // Past the end: silence, as a microphone in a quiet room would give.
                        let data = buffer.floatChannelData();
                        for channel in 0..channels {
                            let samples = (*data.add(channel)).as_ptr();
                            std::ptr::write_bytes(samples.add(read), 0, frames as usize - read);
                        }
                        buffer.setFrameLength(frames);
                    }
                }
                receive(&buffer);
                std::thread::sleep(Self::CHUNK);
            }
        });
        *self.feeding.lock().expect("feeding lock") = Some(feeding);
    }

    /// A buffer being handed over finishes before stop returns.
    fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(feeding) = self.feeding.lock().expect("feeding lock").take() {
            let _ = feeding.join();
        }
    }
}

fn release_audio_session() {
    let session = unsafe { AVAudioSession::sharedInstance() };
    let _ = unsafe {
        session.setActive_withOptions_error(
            false,
            AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
        )
    };
}

/// What ends listening from outside the app.
fn observe_interruptions(
    interrupted: impl Fn() + 'static,
) -> Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> {
    let interrupted = Rc::new(interrupted);
    let center = NSNotificationCenter::defaultCenter();
    let main = NSOperationQueue::mainQueue();
    let session = unsafe { AVAudioSession::sharedInstance() };
    let number = |note: &NSNotification, key: Option<&NSString>| -> Option<usize> {
        let info = note.userInfo()?;
        let value = info.objectForKey(key?)?;
        Some(value.downcast::<NSNumber>().ok()?.unsignedIntegerValue())
    };
    let observe = |name: Option<&NSNotificationName>,
                   object: Option<&objc2::runtime::AnyObject>,
                   ends: Box<dyn Fn(&NSNotification) -> bool>| {
        let interrupted = interrupted.clone();
        let block = RcBlock::new(move |note: NonNull<NSNotification>| {
            if ends(unsafe { note.as_ref() }) {
                interrupted();
            }
        });
        unsafe {
            center.addObserverForName_object_queue_usingBlock(name, object, Some(&main), &block)
        }
    };
    let session_object: &objc2::runtime::AnyObject = &session;
    unsafe {
        vec![
            observe(
                AVAudioSessionInterruptionNotification,
                Some(session_object),
                Box::new(move |note| {
                    number(note, AVAudioSessionInterruptionTypeKey)
                        == Some(AVAudioSessionInterruptionType::Began.0)
                }),
            ),
            observe(
                AVAudioSessionRouteChangeNotification,
                Some(session_object),
                Box::new(move |note| {
                    number(note, AVAudioSessionRouteChangeReasonKey)
                        == Some(AVAudioSessionRouteChangeReason::OldDeviceUnavailable.0)
                }),
            ),
            observe(
                AVAudioSessionMediaServicesWereResetNotification,
                Some(session_object),
                Box::new(|_| true),
            ),
            observe(
                Some(AVAudioEngineConfigurationChangeNotification),
                None,
                Box::new(|_| true),
            ),
            observe(
                Some(objc2_ui_kit::UIApplicationDidEnterBackgroundNotification),
                None,
                Box::new(|_| true),
            ),
        ]
    }
}

// Levels

/// Measures the audio on the audio thread (`SpeechMeter`) and reports it,
/// with the words, in the order it happened.
struct LevelReporter {
    meter: Mutex<SpeechMeter>,
    events: Mutex<Option<UnboundedSender<SpeechEvent>>>,
}

impl LevelReporter {
    fn new(events: UnboundedSender<SpeechEvent>) -> Self {
        Self {
            meter: Mutex::new(SpeechMeter::new()),
            events: Mutex::new(Some(events)),
        }
    }

    fn heard_speech(&self) -> bool {
        self.meter.lock().map(|m| m.heard_speech()).unwrap_or(false)
    }

    fn measure(&self, buffer: &AVAudioPCMBuffer) {
        let samples = unsafe {
            let data = buffer.floatChannelData();
            if data.is_null() {
                return;
            }
            std::slice::from_raw_parts((*data).as_ptr(), buffer.frameLength() as usize)
        };
        let rate = unsafe { buffer.format().sampleRate() };
        let (levels, heard_speech) = {
            let Ok(mut meter) = self.meter.lock() else {
                return;
            };
            (meter.feed(samples, rate), meter.heard_speech())
        };
        if !levels.is_empty() {
            self.report(SpeechEvent::Audio {
                levels,
                heard_speech,
            });
        }
    }

    fn report(&self, event: SpeechEvent) {
        if let Some(events) = self.events.lock().ok().and_then(|e| e.clone()) {
            let _ = events.unbounded_send(event);
        }
    }

    /// No more events, also of buffers still on their way.
    fn close(&self) {
        if let Ok(mut events) = self.events.lock() {
            *events = None;
        }
    }
}

// Recognition

/// The words of one recording (the SwiftUI app's `LegacyRecognition`).
struct Recognition {
    request: Shared<SFSpeechAudioBufferRecognitionRequest>,
    task: Mutex<Option<Shared<SFSpeechRecognitionTask>>>,
    state: Mutex<RecognitionState>,
}

#[derive(Default)]
struct RecognitionState {
    transcript: String,
    failure: Option<String>,
    done: bool,
    /// `finish` was asked: an end from here on is the one expected.
    finishing: bool,
    ended: Option<oneshot::Sender<()>>,
}

impl Recognition {
    fn start(
        language: &str,
        server_only: bool,
        reporter: Arc<LevelReporter>,
    ) -> Result<(Arc<Self>, SpeechRecognitionPlace), String> {
        let recognizer = recognizer(language)
            .filter(|r| unsafe { r.isAvailable() })
            .ok_or_else(|| "Speech recognition is not available right now".to_owned())?;
        let on_device = !server_only && unsafe { recognizer.supportsOnDeviceRecognition() };
        let request = unsafe { SFSpeechAudioBufferRecognitionRequest::new() };
        unsafe {
            request.setRequiresOnDeviceRecognition(on_device);
            request.setShouldReportPartialResults(true);
            request.setAddsPunctuation(true);
            request.setTaskHint(SFSpeechRecognitionTaskHint::Dictation);
        }
        let recognition = Arc::new(Self {
            request: Shared(request),
            task: Mutex::new(None),
            state: Mutex::new(RecognitionState::default()),
        });
        let weak = Arc::downgrade(&recognition);
        let handler = RcBlock::new(
            move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
                if let Some(recognition) = weak.upgrade() {
                    let result = unsafe { result.as_ref() };
                    let error = unsafe { error.as_ref() };
                    recognition.receive(result, error, &reporter);
                }
            },
        );
        let task = unsafe {
            recognizer.recognitionTaskWithRequest_resultHandler(&recognition.request.0, &handler)
        };
        *recognition.task.lock().expect("task lock") = Some(Shared(task));
        let place = if on_device {
            SpeechRecognitionPlace::OnDevice
        } else {
            SpeechRecognitionPlace::Server
        };
        Ok((recognition, place))
    }

    fn receive(
        &self,
        result: Option<&SFSpeechRecognitionResult>,
        error: Option<&NSError>,
        reporter: &LevelReporter,
    ) {
        let is_final = result.is_some_and(|r| unsafe { r.isFinal() });
        if let Some(result) = result {
            let text = unsafe { result.bestTranscription().formattedString() }.to_string();
            if let Ok(mut state) = self.state.lock() {
                state.transcript = text.clone();
            }
            reporter.report(if is_final {
                SpeechEvent::Words {
                    settled: vec![text],
                    volatile: String::new(),
                }
            } else {
                SpeechEvent::Words {
                    settled: Vec::new(),
                    volatile: text,
                }
            });
        }
        if !is_final && error.is_none() {
            return;
        }
        if let Some(error) = error {
            tracing::info!(
                target: "dictation",
                domain = %error.domain(),
                code = error.code(),
                "recognition ended: {}",
                describe(error)
            );
        }
        let (waiting, on_its_own) = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if let Some(error) = error.filter(|e| !is_no_speech(e)) {
                state.failure = Some(describe(error));
            }
            state.done = true;
            (state.ended.take(), !state.finishing)
        };
        if let Some(waiting) = waiting {
            let _ = waiting.send(());
        }
        // Ended on its own (an error, the service's time limit): stop
        // listening rather than go on unheard.
        if on_its_own {
            reporter.report(SpeechEvent::Interrupted);
        }
    }

    fn append(&self, buffer: &AVAudioPCMBuffer) {
        unsafe { self.request.0.appendAudioPCMBuffer(buffer) };
    }

    /// Ends the audio and waits for the last words.
    async fn finish(&self) -> (Vec<String>, Option<String>) {
        let ended = {
            let mut state = self.state.lock().expect("recognition lock");
            state.finishing = true;
            if state.done {
                None
            } else {
                let (ended, waiting) = oneshot::channel();
                state.ended = Some(ended);
                Some(waiting)
            }
        };
        unsafe { self.request.0.endAudio() };
        if let Some(ended) = ended {
            let timeout = after(FINAL_WAIT);
            futures::pin_mut!(timeout);
            let _ = futures::future::select(ended, timeout).await;
        }
        // Waited long enough: what was heard so far is what was said.
        if let Some(task) = self.task.lock().expect("task lock").as_ref() {
            unsafe { task.0.finish() };
        }
        let mut state = self.state.lock().expect("recognition lock");
        state.done = true;
        state.ended = None;
        let pieces = if state.transcript.is_empty() {
            Vec::new()
        } else {
            vec![state.transcript.clone()]
        };
        (pieces, state.failure.clone())
    }

    fn cancel(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.finishing = true;
        }
        if let Some(task) = self.task.lock().expect("task lock").as_ref() {
            unsafe { task.0.cancel() };
        }
        unsafe { self.request.0.endAudio() };
    }
}

/// "No speech detected" ends a recording of silence; it is not a failure.
fn is_no_speech(error: &NSError) -> bool {
    error.domain().to_string() == "kAFAssistantErrorDomain" && [1110, 203].contains(&error.code())
}

/// Resolves after `duration`.
async fn after(duration: Duration) {
    let (done, waited) = oneshot::channel::<()>();
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        let _ = done.send(());
    });
    let _ = waited.await;
}

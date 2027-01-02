//! One recording: the microphone's samples are cut into pieces on the audio
//! thread, and read one after the other while the recording goes on. A live
//! recording also shows its words as they are spoken: what is unfinished is
//! read over and over, each reading replacing the one before.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::debug;

use super::remote::RemoteSpeech;
use super::segments::{conditioned, Segmenter};
use super::worker::Speech;

/// What a recording came to.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    /// The text of each piece that had words, in order.
    pub pieces: Vec<String>,
    /// Why some of it could not be read.
    pub error: Option<String>,
}

/// The words so far: the pieces read, and the unfinished one last. Each one
/// replaces the words before, since a reading can be revised.
pub type OnWords = Box<dyn Fn(Vec<String>) + Send + Sync>;

/// Rest between two readings of what is unfinished, and never shorter than
/// the reading took, so a slower machine is not kept busy.
const LIVE_REST: Duration = Duration::from_millis(500);

/// Sample rate and samples of one piece.
type Piece = (f64, Vec<f32>);

/// The cutting side, shared with the audio thread.
#[derive(Default)]
struct Cutter {
    segmenter: Option<Segmenter>,
    /// Gone once the recording has ended: late buffers are dropped.
    pieces: Option<mpsc::UnboundedSender<Piece>>,
}

impl Cutter {
    fn feed(&mut self, samples: &[f32], rate: f64) {
        let Some(pieces) = &self.pieces else {
            return;
        };
        let segmenter = self.segmenter.get_or_insert_with(|| Segmenter::new(rate));
        if let Some(piece) = segmenter.feed(samples) {
            let _ = pieces.send((segmenter.rate(), piece));
        }
    }

    /// Hand over the rest and close the recording.
    fn end(&mut self) {
        let Some(pieces) = self.pieces.take() else {
            return;
        };
        if let Some(mut segmenter) = self.segmenter.take() {
            if let Some(piece) = segmenter.finish() {
                let _ = pieces.send((segmenter.rate(), piece));
            }
        }
    }
}

/// The samples' way from the audio thread into the recording.
#[derive(Clone)]
pub struct Feed(Arc<Mutex<Cutter>>);

impl Feed {
    pub fn push(&self, samples: &[f32], rate: f64) {
        if let Ok(mut cutter) = self.0.lock() {
            cutter.feed(samples, rate);
        }
    }
}

/// A recording being read.
pub struct Recording {
    cutter: Arc<Mutex<Cutter>>,
    discarded: Arc<AtomicBool>,
    reader: JoinHandle<Transcript>,
}

impl Recording {
    /// Start reading; samples come in through the returned feed. With
    /// `on_words` the recording is live.
    pub fn start(
        speech: Arc<Speech>,
        expected: Vec<String>,
        on_words: Option<OnWords>,
    ) -> (Self, Feed) {
        Self::spawn(Backend::Local(speech, expected), on_words)
    }

    pub(crate) fn start_remote(
        speech: Arc<RemoteSpeech>,
        language: Option<String>,
        on_words: Option<OnWords>,
    ) -> (Self, Feed) {
        Self::spawn(Backend::Remote(speech, language), on_words)
    }

    fn spawn(backend: Backend, on_words: Option<OnWords>) -> (Self, Feed) {
        let (pieces, incoming) = mpsc::unbounded_channel();
        let cutter = Arc::new(Mutex::new(Cutter {
            segmenter: None,
            pieces: Some(pieces),
        }));
        let discarded = Arc::new(AtomicBool::new(false));
        let reader = Reader {
            backend,
            cutter: Arc::clone(&cutter),
            discarded: Arc::clone(&discarded),
            on_words,
        };
        let reader = tokio::spawn(read(reader, incoming));
        (
            Self {
                cutter: Arc::clone(&cutter),
                discarded,
                reader,
            },
            Feed(cutter),
        )
    }

    /// The text of the whole recording, once its last piece is read.
    pub async fn finish(self) -> Transcript {
        if let Ok(mut cutter) = self.cutter.lock() {
            cutter.end();
        }
        self.reader.await.unwrap_or_else(|err| Transcript {
            error: Some(err.to_string()),
            ..Transcript::default()
        })
    }

    /// Throw the recording away. A reading under way is left to end by itself,
    /// so the recognizer stays loaded for the next recording.
    pub fn discard(self) {
        self.discarded.store(true, Ordering::SeqCst);
        if let Ok(mut cutter) = self.cutter.lock() {
            *cutter = Cutter::default();
        }
    }
}

enum Backend {
    Local(Arc<Speech>, Vec<String>),
    Remote(Arc<RemoteSpeech>, Option<String>),
}

struct Reader {
    backend: Backend,
    cutter: Arc<Mutex<Cutter>>,
    discarded: Arc<AtomicBool>,
    on_words: Option<OnWords>,
}

impl Reader {
    async fn transcribe(&self, samples: &[f32], rate: f64) -> anyhow::Result<String> {
        let started = std::time::Instant::now();
        let heard = conditioned(samples, rate);
        let prepared = started.elapsed();
        let text = match &self.backend {
            Backend::Local(speech, expected) => speech.transcribe(&heard, expected).await,
            Backend::Remote(speech, language) => {
                speech.transcribe(&heard, language.as_deref()).await
            }
        };
        debug!(
            "[dictation] read {:.1}s in {:?} (prepared in {prepared:?})",
            samples.len() as f64 / rate,
            started.elapsed()
        );
        text
    }

    /// What is unfinished, when more was said than `spoken` frames of it.
    fn unfinished(&self, spoken: usize) -> Option<(f64, Vec<f32>, usize)> {
        let cutter = self.cutter.lock().ok()?;
        let segmenter = cutter.segmenter.as_ref()?;
        let (samples, now) = segmenter.unfinished()?;
        (now != spoken).then(|| (segmenter.rate(), samples, now))
    }

    fn say(&self, pieces: &[String], last: Option<String>) {
        if self.discarded.load(Ordering::SeqCst) {
            return;
        }
        if let Some(on_words) = &self.on_words {
            on_words(
                pieces
                    .iter()
                    .cloned()
                    .chain(last.filter(|text| !text.is_empty()))
                    .collect(),
            );
        }
    }
}

async fn read(reader: Reader, mut incoming: mpsc::UnboundedReceiver<Piece>) -> Transcript {
    let mut transcript = Transcript::default();
    // How much of the unfinished piece the last reading had.
    let mut spoken = 0;
    let mut rest = LIVE_REST;
    loop {
        let piece = tokio::select! {
            biased;
            piece = incoming.recv() => piece,
            () = tokio::time::sleep(rest), if reader.on_words.is_some() => {
                let started = tokio::time::Instant::now();
                if let Some((rate, samples, now)) = reader.unfinished(spoken) {
                    spoken = now;
                    match reader.transcribe(&samples, rate).await {
                        Ok(text) => reader.say(&transcript.pieces, Some(text)),
                        // The finished piece is read again and reports it.
                        Err(err) => debug!("[dictation] live reading failed: {err:#}"),
                    }
                }
                rest = LIVE_REST.max(started.elapsed());
                continue;
            }
        };
        let Some((rate, samples)) = piece else {
            return transcript;
        };
        if reader.discarded.load(Ordering::SeqCst) {
            return transcript;
        }
        spoken = 0;
        match reader.transcribe(&samples, rate).await {
            Ok(text) if text.is_empty() => {}
            Ok(text) => transcript.pieces.push(text),
            Err(err) => transcript.error = Some(format!("{err:#}")),
        }
        reader.say(&transcript.pieces, None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A worker that answers each piece with its number, or refuses the first.
    fn speech(dir: &std::path::Path, first: &str) -> Arc<Speech> {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("worker.py");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, sys, socket
out = lambda answer: print(json.dumps(answer), flush=True)
out("ready")
answers = [json.loads('{first}'), {{"text": "second"}}, {{"text": "third"}}]
for answer in answers:
    line = sys.stdin.buffer.readline()
    if not line: break
    sys.stdin.buffer.read(json.loads(line)["samples"] * 4)
    barrier = answer.pop("barrier", None)
    if barrier:
        with socket.socket(socket.AF_UNIX) as gate:
            gate.connect(barrier)
            gate.recv(1)
    out(answer)
"#
        );
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Arc::new(Speech::new(path, dir.into(), dir.into()))
    }

    const RATE: f64 = 16_000.0;

    fn tone(seconds: f64) -> Vec<f32> {
        (0..(seconds * RATE) as usize)
            .map(|i| 0.2 * (i as f32 * 0.2).sin())
            .collect()
    }

    #[tokio::test]
    async fn a_long_recording_is_the_pieces_in_the_order_they_were_spoken() {
        let dir = tempfile::tempdir().unwrap();
        let (recording, feed) =
            Recording::start(speech(dir.path(), r#"{"text": "first"}"#), vec![], None);
        for chunk in tone(16.0).chunks(1600) {
            feed.push(chunk, RATE);
        }
        feed.push(&vec![0.0; RATE as usize], RATE);
        feed.push(&tone(1.0), RATE);
        let transcript = recording.finish().await;
        assert_eq!(
            transcript,
            Transcript {
                pieces: vec!["first".into(), "second".into()],
                error: None
            }
        );
    }

    #[tokio::test]
    async fn a_piece_that_cannot_be_read_keeps_the_others_and_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (recording, feed) = Recording::start(
            speech(dir.path(), r#"{"failed": "out of memory"}"#),
            vec![],
            None,
        );
        for chunk in tone(16.0).chunks(1600) {
            feed.push(chunk, RATE);
        }
        feed.push(&vec![0.0; RATE as usize], RATE);
        feed.push(&tone(1.0), RATE);
        let transcript = recording.finish().await;
        assert_eq!(transcript.pieces, ["second"]);
        assert_eq!(transcript.error.as_deref(), Some("out of memory"));
    }

    #[tokio::test]
    async fn a_recording_without_speech_asks_the_recognizer_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = Arc::new(Speech::new(
            dir.path().join("none"),
            dir.path().into(),
            dir.path().into(),
        ));
        let (recording, feed) = Recording::start(missing, vec![], None);
        feed.push(&vec![0.0; 3 * RATE as usize], RATE);
        assert_eq!(recording.finish().await, Transcript::default());
    }

    #[tokio::test]
    async fn samples_after_the_end_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let (recording, feed) =
            Recording::start(speech(dir.path(), r#"{"text": "first"}"#), vec![], None);
        feed.push(&tone(1.0), RATE);
        let late = feed.clone();
        assert_eq!(recording.finish().await.pieces, ["first"]);
        late.push(&tone(30.0), RATE);
    }

    #[tokio::test]
    async fn a_live_recording_says_its_words_while_they_are_spoken() {
        let dir = tempfile::tempdir().unwrap();
        let (said, mut hear) = mpsc::unbounded_channel();
        let on_words: OnWords = Box::new(move |words| drop(said.send(words)));
        let (recording, feed) = Recording::start(
            speech(dir.path(), r#"{"text": "first"}"#),
            vec![],
            Some(on_words),
        );
        feed.push(&tone(1.0), RATE);
        assert_eq!(hear.recv().await.unwrap(), ["first"]);
        // Silence is not read again.
        tokio::time::pause();
        feed.push(&vec![0.0; RATE as usize], RATE);
        tokio::time::advance(LIVE_REST * 3).await;
        assert!(matches!(
            hear.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        tokio::time::resume();
        // More words are, and replace the ones before.
        feed.push(&tone(1.0), RATE);
        assert_eq!(hear.recv().await.unwrap(), ["second"]);
        assert_eq!(recording.finish().await.pieces, ["third"]);
    }

    #[tokio::test]
    async fn a_discarded_recording_says_nothing_more_and_leaves_the_recognizer_ready() {
        let dir = tempfile::tempdir().unwrap();
        let gate = crate::test_support::WorkerGate::new(dir.path());
        let first = serde_json::json!({"text":"first", "barrier":gate.path}).to_string();
        let speech = speech(dir.path(), &first);
        let (said, mut hear) = mpsc::unbounded_channel();
        let on_words: OnWords = Box::new(move |words| drop(said.send(words)));
        let (dropped, feed) = Recording::start(Arc::clone(&speech), vec![], Some(on_words));
        feed.push(&tone(1.0), RATE);
        // Discarded while its first reading is under way.
        let worker = gate.requested().await;
        dropped.discard();
        crate::test_support::WorkerGate::release(worker).await;
        let (next, feed) = Recording::start(speech, vec![], None);
        feed.push(&tone(1.0), RATE);
        // The same worker, which numbers its answers, read both.
        assert_eq!(next.finish().await.pieces, ["second"]);
        assert!(hear.recv().await.is_none());
    }

    /// The real worker and model, spoken to as a person does: started and
    /// cancelled several times, then a whole recording at its own pace.
    /// `CHRO_SPEECH_WORKER=<signed app executable> CHRO_SPEECH_MODEL_DIR=… CHRO_NATIVE_PACK_DIR=… CHRO_SPEECH_WAV=…
    /// cargo test speaks_to_the_real_worker -- --ignored --nocapture` (48 kHz mono 16-bit WAV)
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs the model, the app and a recording"]
    async fn speaks_to_the_real_worker() {
        const WAV_RATE: f64 = 48_000.0;
        let env = |name: &str| std::path::PathBuf::from(std::env::var(name).unwrap());
        let speech = Arc::new(Speech::new(
            env("CHRO_SPEECH_WORKER"),
            env("CHRO_SPEECH_MODEL_DIR"),
            env("CHRO_NATIVE_PACK_DIR"),
        ));
        let wav = std::fs::read(env("CHRO_SPEECH_WAV")).unwrap();
        let data = wav.windows(4).position(|w| w == b"data").unwrap() + 8;
        let samples: Vec<f32> = wav[data..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
            .collect();
        let expected = vec!["English".to_string(), "Japanese".to_string()];
        let begun = std::time::Instant::now();
        let on_words = move || -> Option<OnWords> {
            Some(Box::new(move |words| {
                println!(
                    "{:6.2}s {}",
                    begun.elapsed().as_secs_f64(),
                    words.join(" / ")
                )
            }))
        };
        let speak = |feed: Feed, seconds: f64| {
            let spoken = samples[..((seconds * WAV_RATE) as usize).min(samples.len())].to_vec();
            for chunk in spoken.chunks(4800) {
                feed.push(chunk, WAV_RATE);
            }
        };
        for seconds in [0.7, 1.3, 2.1, 2.9, 1.7] {
            let (dropped, feed) =
                Recording::start(Arc::clone(&speech), expected.clone(), on_words());
            speak(feed, seconds);
            dropped.discard();
            println!("--- cancelled at {seconds}s");
        }
        let (whole, feed) = Recording::start(speech, expected, on_words());
        speak(feed, f64::MAX);
        let ended = std::time::Instant::now();
        let transcript = whole.finish().await;
        println!("--- finished in {:?}: {transcript:?}", ended.elapsed());
        assert_eq!(transcript.error, None);
        assert!(transcript.pieces.len() > 1);
    }
}

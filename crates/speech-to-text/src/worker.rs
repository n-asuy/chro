//! The recognizer in a process of its own: this same executable started with
//! [`WORKER_FLAG`]. The model takes gigabytes of memory, which the process
//! gives back by exiting when dictation has been idle, and a crash in native
//! inference code ends the worker, never the app.
//!
//! The app writes requests to the worker's standard input, each a JSON line
//! followed by its samples as little-endian floats, and reads one JSON line
//! per answer. The worker exits when its input closes.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;
use tracing::{debug, warn};

use super::recognizer::{Recognizer, ENGINE_PACK};

/// First argument of the executable when it is to run as the worker; the
/// second is the model's directory and the third the native pack cache.
pub const WORKER_FLAG: &str = "--speech-worker";

/// The memory is given back after this long without a dictation.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// The first load on a machine also compiles the GPU shaders.
const LOAD_TIMEOUT: Duration = Duration::from_secs(120);

const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    samples: usize,
    expected: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Answer {
    Ready,
    Text(String),
    Failed(String),
}

/// Run as the worker when the arguments say so; true when they did. `packs`
/// is the application's compiled pack trust for a cache directory: the
/// worker verifies and admits the engine itself instead of trusting its
/// parent's word for it.
pub fn run_if_requested(packs: impl FnOnce(&Path) -> anyhow::Result<native_packs::Config>) -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(WORKER_FLAG)) {
        return false;
    }
    let model = args.next().map(PathBuf::from).unwrap_or_default();
    let cache = args.next().map(PathBuf::from).unwrap_or_default();
    let mut recognizer = match load(&model, &cache, packs) {
        Ok(recognizer) => recognizer,
        Err(err) => {
            let _ = answer(&mut std::io::stdout(), &Answer::Failed(format!("{err:#}")));
            return true;
        }
    };
    let served = serve(
        &mut std::io::stdin().lock(),
        &mut std::io::stdout(),
        |samples, expected| recognizer.transcribe(samples, expected),
    );
    if let Err(err) = served {
        eprintln!("speech worker: {err}");
    }
    true
}

fn load(
    model: &Path,
    cache: &Path,
    packs: impl FnOnce(&Path) -> anyhow::Result<native_packs::Config>,
) -> anyhow::Result<Recognizer> {
    let manager = native_packs::Manager::new(packs(cache)?);
    let artifact = manager
        .cached(ENGINE_PACK, native_packs::Kind::SpeechEngine)
        .context("the speech engine is not installed")?;
    let library = native_packs::native::Library::open(artifact)
        .context("the speech engine could not be admitted")?;
    Recognizer::open(library, model)
}

fn answer(out: &mut impl Write, answer: &Answer) -> std::io::Result<()> {
    serde_json::to_writer(&mut *out, answer)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Answer requests until the input closes.
fn serve(
    input: &mut impl BufRead,
    out: &mut impl Write,
    mut transcribe: impl FnMut(&[f32], &[String]) -> anyhow::Result<String>,
) -> std::io::Result<()> {
    answer(out, &Answer::Ready)?;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let request: Request = serde_json::from_str(&line)?;
        let mut bytes = vec![0; request.samples * 4];
        input.read_exact(&mut bytes)?;
        let samples: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let reply = match transcribe(&samples, &request.expected) {
            Ok(text) => Answer::Text(text),
            Err(err) => Answer::Failed(format!("{err:#}")),
        };
        answer(out, &reply)?;
    }
}

struct Worker {
    _child: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    used: Instant,
}

impl Worker {
    async fn start(executable: &Path, model: &Path, packs: &Path) -> anyhow::Result<Self> {
        let started = Instant::now();
        let mut child = process::tokio_command(executable)
            .arg(WORKER_FLAG)
            .arg(model)
            .arg(packs)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            anyhow::bail!("the speech worker has no pipes");
        };
        let mut worker = Self {
            _child: child,
            input,
            output: BufReader::new(output).lines(),
            used: Instant::now(),
        };
        match worker.next_answer(LOAD_TIMEOUT).await? {
            Answer::Ready => {
                debug!("[dictation] model loaded in {:?}", started.elapsed());
                Ok(worker)
            }
            Answer::Failed(reason) => anyhow::bail!(reason),
            Answer::Text(_) => anyhow::bail!("the speech worker answered before it was asked"),
        }
    }

    async fn transcribe(&mut self, samples: &[f32], expected: &[String]) -> anyhow::Result<Answer> {
        self.used = Instant::now();
        let mut request = serde_json::to_vec(&Request {
            samples: samples.len(),
            expected: expected.to_vec(),
        })?;
        request.push(b'\n');
        request.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        self.input.write_all(&request).await?;
        self.input.flush().await?;
        let answer = self.next_answer(READ_TIMEOUT).await?;
        self.used = Instant::now();
        Ok(answer)
    }

    async fn next_answer(&mut self, timeout: Duration) -> anyhow::Result<Answer> {
        let line = tokio::time::timeout(timeout, self.output.next_line())
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "the speech worker did not answer within {} s",
                    timeout.as_secs()
                )
            })??
            .ok_or_else(|| anyhow::anyhow!("the speech worker stopped"))?;
        Ok(serde_json::from_str(&line)?)
    }
}

/// The app's side: one worker, started when needed and stopped when idle.
pub struct Speech {
    executable: PathBuf,
    model: PathBuf,
    packs: PathBuf,
    worker: Mutex<Option<Worker>>,
}

impl Speech {
    /// `packs` is the native pack cache the worker admits its engine from.
    pub fn new(executable: PathBuf, model: PathBuf, packs: PathBuf) -> Self {
        Self {
            executable,
            model,
            packs,
            worker: Mutex::new(None),
        }
    }

    /// Load the model ahead of the first piece. A failure is left to the
    /// piece, which tries again and reports it.
    pub async fn warm_up(&self) {
        let mut slot = self.worker.lock().await;
        match self.take_running(&mut slot).await {
            Ok(worker) => *slot = Some(worker),
            Err(err) => warn!("[dictation] loading ahead failed: {err:#}"),
        }
    }

    /// What was said. A worker that died is started again, once.
    pub async fn transcribe(&self, samples: &[f32], expected: &[String]) -> anyhow::Result<String> {
        let mut slot = self.worker.lock().await;
        let mut answer = self.ask(&mut slot, samples, expected).await;
        if let Err(err) = &answer {
            warn!("[dictation] worker failed, starting it again: {err:#}");
            answer = self.ask(&mut slot, samples, expected).await;
        }
        match answer? {
            Answer::Text(text) => Ok(text),
            Answer::Failed(reason) => anyhow::bail!(reason),
            Answer::Ready => anyhow::bail!("the speech worker started over"),
        }
    }

    /// Ask the worker, which is out of its slot meanwhile: when the asking is
    /// abandoned half way, the worker goes with it, so its answer can never be
    /// taken for the answer to a later request.
    async fn ask(
        &self,
        slot: &mut Option<Worker>,
        samples: &[f32],
        expected: &[String],
    ) -> anyhow::Result<Answer> {
        let mut worker = self.take_running(slot).await?;
        let answer = worker.transcribe(samples, expected).await?;
        *slot = Some(worker);
        Ok(answer)
    }

    async fn take_running(&self, slot: &mut Option<Worker>) -> anyhow::Result<Worker> {
        match slot.take() {
            Some(worker) => Ok(worker),
            None => Worker::start(&self.executable, &self.model, &self.packs).await,
        }
    }

    /// Stop the worker when it has been idle; returns when to look again, or
    /// `None` when there is nothing left to watch.
    pub async fn stop_when_idle(&self) -> Option<Duration> {
        let mut slot = self.worker.lock().await;
        let idle = slot.as_ref()?.used.elapsed();
        if idle < IDLE {
            return Some(IDLE - idle);
        }
        debug!("[dictation] worker idle, stopping it");
        *slot = None;
        None
    }

    /// Stop the worker now (the model is being removed).
    pub async fn stop(&self) {
        *self.worker.lock().await = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(samples: &[f32], expected: &[&str]) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(&Request {
            samples: samples.len(),
            expected: expected.iter().map(|s| (*s).to_string()).collect(),
        })
        .unwrap();
        bytes.push(b'\n');
        bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        bytes
    }

    fn answers(out: &[u8]) -> Vec<Answer> {
        String::from_utf8_lossy(out)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn the_worker_answers_each_request_in_turn_until_its_input_closes() {
        // Samples whose bytes contain line breaks stay samples.
        let newline = f32::from_le_bytes(*b"\n\n\n\n");
        let mut input = request(&[newline, 0.5], &["Japanese"]);
        input.extend(request(&[], &[]));
        let mut out = Vec::new();
        serve(
            &mut input.as_slice(),
            &mut out,
            |samples, expected| match samples.len() {
                0 => anyhow::bail!("nothing to read"),
                n => Ok(format!("{n} {}", expected.join(","))),
            },
        )
        .unwrap();
        assert_eq!(
            answers(&out),
            [
                Answer::Ready,
                Answer::Text("2 Japanese".into()),
                Answer::Failed("nothing to read".into())
            ]
        );
    }

    #[test]
    fn a_worker_without_an_installed_engine_says_so_before_touching_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let packs = |cache: &Path| {
            native_packs::Config::new(
                "https://packs.invalid/",
                cache,
                "0.0.0",
                "test-target",
                include_str!("../../native-packs/tests/fixtures/public.pub"),
            )
        };
        let error = load(&dir.path().join("model"), &dir.path().join("packs"), packs)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "the speech engine is not installed");
    }

    /// A stand-in worker: a shell script that ignores its arguments.
    #[cfg(unix)]
    fn script(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("worker.sh");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_worker_that_died_is_started_again() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("died");
        // Publish the first-worker marker before readiness. Otherwise dropping
        // that worker after a pipe error can kill it before `touch`, causing
        // the bounded retry to launch another supposed first worker.
        let body = format!(
            "if [ ! -e {m} ]; then touch {m}; echo '\"ready\"'; exit 1; fi\necho '\"ready\"'\nread line\necho '{{\"text\":\"again\"}}'\ncat >/dev/null",
            m = mark.display()
        );
        let speech = Speech::new(
            script(dir.path(), &body),
            dir.path().into(),
            dir.path().into(),
        );
        assert_eq!(speech.transcribe(&[0.0], &[]).await.unwrap(), "again");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_abandoned_request_never_answers_a_later_one() {
        let dir = tempfile::tempdir().unwrap();
        // The first worker answers late; a second one answers at once.
        let mark = dir.path().join("started");
        let gate = crate::test_support::WorkerGate::new(dir.path());
        let wait = format!(
            r#"python3 -c "import socket; s=socket.socket(socket.AF_UNIX); s.connect('{}'); s.recv(1)""#,
            gate.path.display()
        );
        let body = format!(
            "echo '\"ready\"'\nread line\nif [ ! -e {m} ]; then touch {m}; {wait}; echo '{{\"text\":\"late\"}}'; else echo '{{\"text\":\"own\"}}'; fi\ncat >/dev/null",
            m = mark.display()
        );
        let speech = std::sync::Arc::new(Speech::new(
            script(dir.path(), &body),
            dir.path().into(),
            dir.path().into(),
        ));
        let asking = tokio::spawn({
            let speech = std::sync::Arc::clone(&speech);
            async move { speech.transcribe(&[0.0], &[]).await }
        });
        let worker = gate.requested().await;
        asking.abort();
        let _ = asking.await;
        crate::test_support::WorkerGate::release(worker).await;
        assert_eq!(speech.transcribe(&[0.0], &[]).await.unwrap(), "own");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_model_that_does_not_load_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let speech = Speech::new(
            script(dir.path(), "echo '{\"failed\":\"no such model\"}'"),
            dir.path().into(),
            dir.path().into(),
        );
        speech.warm_up().await;
        assert_eq!(
            speech
                .transcribe(&[0.0], &[])
                .await
                .unwrap_err()
                .to_string(),
            "no such model"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_worker_in_use_is_kept_and_a_stopped_one_is_not_watched() {
        let dir = tempfile::tempdir().unwrap();
        let speech = Speech::new(
            script(
                dir.path(),
                "echo '\"ready\"'\nread line\necho '{\"text\":\"working\"}'\ncat >/dev/null",
            ),
            dir.path().into(),
            dir.path().into(),
        );
        assert!(speech.stop_when_idle().await.is_none());
        speech.warm_up().await;
        assert_eq!(speech.transcribe(&[0.0], &[]).await.unwrap(), "working");
        assert!(speech.stop_when_idle().await.unwrap() <= IDLE);
        speech.stop().await;
        assert!(speech.stop_when_idle().await.is_none());
    }
}

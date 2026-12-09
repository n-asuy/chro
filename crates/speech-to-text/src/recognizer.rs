//! Reading speech with Qwen3-ASR through the signed speech engine pack. The
//! answer starts by naming the language it heard ("language
//! Japanese<asr_text>…", or "language None" for audio without speech).
//! Stating a language writes that start for it; that takes the None away, and
//! silence then comes back as made-up words, so the language is always
//! detected first.

use std::ffi::c_void;
use std::path::Path;

use native_packs::native::Library;

use super::languages::{instead_of, RECOGNIZER_RATE};
use super::model::{DECODER, PROJECTOR};

/// Identity of the engine in the signed pack inventory.
pub const ENGINE_PACK: &str = "speech-engine";

/// The engine's C ABI version this host speaks.
const ABI: u32 = 1;

/// A transcript longer than this for its audio is a runaway, not speech: fast
/// speech is well under this many tokens a second.
const TOKENS_PER_SECOND: f64 = 15.0;

const TEXT_MARKER: &str = "<asr_text>";

type Sink = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type AbiFn = unsafe extern "C" fn() -> u32;
type OpenFn =
    unsafe extern "C" fn(*const u8, usize, *const u8, usize, Sink, *mut c_void) -> *mut c_void;
type ReadFn = unsafe extern "C" fn(
    *mut c_void,
    *const f32,
    usize,
    *const u8,
    usize,
    u32,
    Sink,
    *mut c_void,
) -> i32;
type CloseFn = unsafe extern "C" fn(*mut c_void);

unsafe extern "C" fn collect(context: *mut c_void, bytes: *const u8, len: usize) {
    let out = unsafe { &mut *context.cast::<Vec<u8>>() };
    if len > 0 {
        out.extend_from_slice(unsafe { std::slice::from_raw_parts(bytes, len) });
    }
}

fn received(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).into_owned()
}

/// An opened model in the admitted engine. Fields drop in order: the engine
/// is closed before its library can be unmapped.
pub struct Recognizer {
    engine: *mut c_void,
    read: ReadFn,
    close: CloseFn,
    _library: Library,
}

impl Recognizer {
    /// Open the model in an admitted engine; seconds of work.
    pub fn open(library: Library, dir: &Path) -> anyhow::Result<Self> {
        // SAFETY: the signatures are those of engine ABI 1, which is checked
        // before any other symbol is called.
        let (abi, open, read, close) = unsafe {
            (
                *library.symbol::<AbiFn>(b"chro_speech_engine_abi\0")?,
                *library.symbol::<OpenFn>(b"chro_speech_engine_open\0")?,
                *library.symbol::<ReadFn>(b"chro_speech_engine_read\0")?,
                *library.symbol::<CloseFn>(b"chro_speech_engine_close\0")?,
            )
        };
        let version = unsafe { abi() };
        anyhow::ensure!(
            version == ABI,
            "the speech engine speaks ABI {version}, not {ABI}"
        );
        let decoder = dir.join(DECODER.name);
        let projector = dir.join(PROJECTOR.name);
        let decoder = decoder
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("the model path is not UTF-8"))?;
        let projector = projector
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("the model path is not UTF-8"))?;
        let mut reason = Vec::new();
        let engine = unsafe {
            open(
                decoder.as_ptr(),
                decoder.len(),
                projector.as_ptr(),
                projector.len(),
                collect,
                (&mut reason as *mut Vec<u8>).cast(),
            )
        };
        // Release checks look for this wording: it proves the engine was
        // admitted and called, whatever the model files are.
        anyhow::ensure!(
            !engine.is_null(),
            "the model could not be opened: {}",
            received(reason)
        );
        Ok(Self {
            engine,
            read,
            close,
            _library: library,
        })
    }

    /// What was said, in one of the `expected` languages (any, when empty).
    /// `samples` are mono at the recognizer's rate.
    pub fn transcribe(&mut self, samples: &[f32], expected: &[String]) -> anyhow::Result<String> {
        transcribe(samples, expected, |samples, stated| {
            self.read(samples, stated)
        })
    }

    fn read(&mut self, samples: &[f32], stated: Option<&str>) -> anyhow::Result<String> {
        let stated = stated.unwrap_or_default();
        let mut out = Vec::new();
        let status = unsafe {
            (self.read)(
                self.engine,
                samples.as_ptr(),
                samples.len(),
                stated.as_ptr(),
                stated.len(),
                token_limit(samples.len()),
                collect,
                (&mut out as *mut Vec<u8>).cast(),
            )
        };
        match status {
            0 => Ok(received(out)),
            _ => anyhow::bail!("{}", received(out)),
        }
    }
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        unsafe { (self.close)(self.engine) };
    }
}

/// Detect the language first; read again in an expected language only when
/// the detected one is not among them.
fn transcribe(
    samples: &[f32],
    expected: &[String],
    mut read: impl FnMut(&[f32], Option<&str>) -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let heard = parse(&read(samples, None)?);
    if heard.text.is_empty() {
        return Ok(heard.text);
    }
    match instead_of(&heard.language, expected) {
        Some(language) => Ok(read(samples, Some(&language))?.trim().to_string()),
        None => Ok(heard.text),
    }
}

/// Tokens a piece of this many samples may take.
fn token_limit(samples: usize) -> u32 {
    (samples as f64 / RECOGNIZER_RATE * TOKENS_PER_SECOND) as u32
}

#[derive(Debug, PartialEq)]
struct Heard {
    language: String,
    text: String,
}

/// The language an answer names and the words after it. An answer without
/// words (silence) has none.
fn parse(answer: &str) -> Heard {
    let (head, text) = answer.split_once(TEXT_MARKER).unwrap_or((answer, ""));
    let language = head.trim();
    Heard {
        language: language
            .strip_prefix("language ")
            .unwrap_or(language)
            .to_string(),
        text: text.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_language_is_not_part_of_the_words() {
        assert_eq!(
            parse("language Japanese<asr_text>今日は晴れです。"),
            Heard {
                language: "Japanese".into(),
                text: "今日は晴れです。".into()
            }
        );
    }

    #[test]
    fn silence_has_no_words() {
        assert_eq!(parse("language None<asr_text>").text, "");
        assert_eq!(parse("language None").text, "");
    }

    fn expected(languages: &[&str]) -> Vec<String> {
        languages.iter().map(|l| (*l).to_string()).collect()
    }

    #[test]
    fn an_expected_language_is_read_once() {
        let mut stated = Vec::new();
        let text = transcribe(&[0.0], &expected(&["Japanese"]), |_, language| {
            stated.push(language.map(str::to_owned));
            Ok("language Japanese<asr_text> 晴れ ".into())
        })
        .unwrap();
        assert_eq!(text, "晴れ");
        assert_eq!(stated, [None]);
    }

    #[test]
    fn an_unexpected_language_is_read_again_in_an_expected_one() {
        let mut stated = Vec::new();
        let text = transcribe(&[0.0], &expected(&["Japanese"]), |_, language| {
            stated.push(language.map(str::to_owned));
            Ok(match language {
                None => "language Chinese<asr_text>晴".into(),
                Some(_) => " 晴れ ".into(),
            })
        })
        .unwrap();
        assert_eq!(text, "晴れ");
        assert_eq!(stated, [None, Some("Japanese".to_string())]);
    }

    #[test]
    fn silence_is_never_read_again() {
        let mut reads = 0;
        let text = transcribe(&[0.0], &expected(&["Japanese"]), |_, _| {
            reads += 1;
            Ok("language None<asr_text>".into())
        })
        .unwrap();
        assert_eq!((text.as_str(), reads), ("", 1));
    }

    #[test]
    fn an_engine_failure_is_the_reading_failure() {
        let error = transcribe(&[0.0], &[], |_, _| anyhow::bail!("decoder failed")).unwrap_err();
        assert_eq!(error.to_string(), "decoder failed");
    }

    #[test]
    fn a_second_of_audio_allows_fifteen_tokens() {
        assert_eq!(token_limit(16_000), 15);
        assert_eq!(token_limit(0), 0);
    }
}

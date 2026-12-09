//! Qwen3-ASR inference behind a versioned C ABI.
//!
//! The model is an LLM decoder with an audio projector: the audio is one turn
//! of a chat, and the answer starts by naming the language it heard
//! ("language Japanese<asr_text>…", or "language None" for audio without
//! speech). A caller that states a language writes that start itself.
//!
//! Only C types cross the boundary. Text leaves through a caller-supplied
//! sink while the call is running, so no allocation is ever freed by the
//! other side. Every entry point catches panics: unwinding never crosses it.
//!
//! ABI version 1:
//! - `chro_speech_engine_abi() -> u32` returns 1.
//! - `chro_speech_engine_open(decoder, decoder_len, projector, projector_len,
//!   sink, context) -> *mut c_void` loads UTF-8 model paths; null on failure,
//!   after sending the reason to the sink.
//! - `chro_speech_engine_read(engine, samples, count, stated, stated_len,
//!   max_tokens, sink, context) -> i32` reads mono 16 kHz samples. An empty
//!   `stated` lets the model name the language. It returns 0 after sending
//!   the raw answer, otherwise 1 after sending the reason.
//! - `chro_speech_engine_close(engine)` releases an opened engine.

use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const ABI: u32 = 1;

/// Receives UTF-8 bytes that are valid only during the call.
pub type Sink = unsafe extern "C" fn(context: *mut c_void, bytes: *const u8, len: usize);

#[unsafe(no_mangle)]
pub extern "C" fn chro_speech_engine_abi() -> u32 {
    ABI
}

/// # Safety
/// Paths are `len` readable bytes; `sink` is callable with `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chro_speech_engine_open(
    decoder: *const u8,
    decoder_len: usize,
    projector: *const u8,
    projector_len: usize,
    sink: Sink,
    context: *mut c_void,
) -> *mut c_void {
    let opened = guarded(|| {
        let decoder = unsafe { text(decoder, decoder_len) }?;
        let projector = unsafe { text(projector, projector_len) }?;
        inference::Engine::open(decoder, projector)
    });
    match opened {
        Ok(engine) => Box::into_raw(Box::new(engine)).cast(),
        Err(reason) => {
            unsafe { send(sink, context, &reason) };
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `engine` comes from `chro_speech_engine_open` and is used by one thread at
/// a time; `samples` is `count` floats; `stated` is `stated_len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chro_speech_engine_read(
    engine: *mut c_void,
    samples: *const f32,
    count: usize,
    stated: *const u8,
    stated_len: usize,
    max_tokens: u32,
    sink: Sink,
    context: *mut c_void,
) -> i32 {
    let read = guarded(|| {
        let engine = unsafe { engine.cast::<inference::Engine>().as_mut() }
            .ok_or_else(|| "no engine".to_string())?;
        let samples = unsafe { slice(samples, count) };
        let stated = unsafe { text(stated, stated_len) }?;
        let stated = (!stated.is_empty()).then_some(stated);
        engine.read(samples, stated, max_tokens)
    });
    let (status, message) = match &read {
        Ok(answer) => (0, answer.as_str()),
        Err(reason) => (1, reason.as_str()),
    };
    unsafe { send(sink, context, message) };
    status
}

/// # Safety
/// `engine` comes from `chro_speech_engine_open` and is not used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn chro_speech_engine_close(engine: *mut c_void) {
    if !engine.is_null() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(engine.cast::<inference::Engine>()) })
        }));
    }
}

fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err("the speech engine failed unexpectedly".into()))
}

unsafe fn send(sink: Sink, context: *mut c_void, message: &str) {
    unsafe { sink(context, message.as_ptr(), message.len()) }
}

unsafe fn slice<'a, T>(data: *const T, len: usize) -> &'a [T] {
    if len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

unsafe fn text<'a>(data: *const u8, len: usize) -> Result<&'a str, String> {
    std::str::from_utf8(unsafe { slice(data, len) }).map_err(|_| "text is not UTF-8".to_string())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod inference {
    use std::ffi::CString;
    use std::num::NonZeroU32;

    use llama_cpp_2::context::params::LlamaContextParams;
    use llama_cpp_2::llama_backend::LlamaBackend;
    use llama_cpp_2::llama_batch::LlamaBatch;
    use llama_cpp_2::model::params::LlamaModelParams;
    use llama_cpp_2::model::LlamaModel;
    use llama_cpp_2::mtmd::{
        mtmd_default_marker, MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText,
    };
    use llama_cpp_2::sampling::LlamaSampler;
    use llama_cpp_2::token::LlamaToken;
    use llama_cpp_2::{send_logs_to_tracing, LogOptions};

    /// Room for the longest piece (its audio is about 13 tokens a second) and
    /// its transcript.
    const CONTEXT_TOKENS: u32 = 4096;

    pub struct Engine {
        backend: LlamaBackend,
        model: LlamaModel,
        projector: MtmdContext,
    }

    fn failed(error: impl std::fmt::Display) -> String {
        error.to_string()
    }

    impl Engine {
        /// Seconds of work.
        pub fn open(decoder: &str, projector: &str) -> Result<Self, String> {
            // The worker's standard output carries its answers.
            send_logs_to_tracing(LogOptions::default().with_logs_enabled(false));
            let backend = LlamaBackend::init().map_err(failed)?;
            let model = LlamaModel::load_from_file(&backend, decoder, &LlamaModelParams::default())
                .map_err(failed)?;
            let projector = MtmdContext::init_from_file(
                projector,
                &model,
                &MtmdContextParams {
                    use_gpu: true,
                    print_timings: false,
                    media_marker: CString::new(mtmd_default_marker()).map_err(failed)?,
                    ..MtmdContextParams::default()
                },
            )
            .map_err(failed)?;
            if !projector.support_audio() {
                return Err("the model does not read audio".into());
            }
            Ok(Self {
                backend,
                model,
                projector,
            })
        }

        pub fn read(
            &mut self,
            samples: &[f32],
            stated: Option<&str>,
            max_tokens: u32,
        ) -> Result<String, String> {
            // A fresh context per piece: nothing carries over from the last one.
            let mut context = self
                .model
                .new_context(
                    &self.backend,
                    LlamaContextParams::default()
                        .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
                        .with_n_batch(CONTEXT_TOKENS),
                )
                .map_err(failed)?;
            let audio = MtmdBitmap::from_audio_data(samples).map_err(failed)?;
            let chunks = self
                .projector
                .tokenize(
                    MtmdInputText {
                        text: super::prompt(mtmd_default_marker(), stated),
                        add_special: false,
                        parse_special: true,
                    },
                    &[&audio],
                )
                .map_err(failed)?;
            let start = chunks
                .eval_chunks(
                    &mut self.projector,
                    &mut context,
                    0,
                    0,
                    CONTEXT_TOKENS as i32,
                    true,
                )
                .map_err(failed)?;

            // Greedy: the same audio gives the same words.
            let mut sampler = LlamaSampler::greedy();
            let mut batch = LlamaBatch::new(1, 1);
            let limit = i32::try_from(max_tokens).unwrap_or(i32::MAX);
            // Text only at the end: a character can straddle two tokens.
            let mut answer: Vec<LlamaToken> = Vec::new();
            for position in start..start.saturating_add(limit).min(CONTEXT_TOKENS as i32) {
                let token = sampler.sample(&context, -1);
                sampler.accept(token);
                if self.model.vocab().is_eog(token) {
                    break;
                }
                answer.push(token);
                batch.clear();
                batch.add(token, position, &[0], true).map_err(failed)?;
                context.decode(&mut batch).map_err(failed)?;
            }
            let text = self.model.vocab().detokenize(&answer, false, true);
            Ok(String::from_utf8_lossy(&text).into_owned())
        }
    }
}

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
mod inference {
    pub struct Engine;

    impl Engine {
        pub fn open(_decoder: &str, _projector: &str) -> Result<Self, String> {
            Err("dictation is not available on this machine".into())
        }

        pub fn read(
            &mut self,
            _samples: &[f32],
            _stated: Option<&str>,
            _max_tokens: u32,
        ) -> Result<String, String> {
            Err("dictation is not available on this machine".into())
        }
    }
}

/// The chat turn the model answers. Stating a language writes the start of
/// its answer.
#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn prompt(audio: &str, stated: Option<&str>) -> String {
    let start = stated
        .map(|language| format!("language {language}<asr_text>"))
        .unwrap_or_default();
    format!(
        "<|im_start|>system\n<|im_end|>\n<|im_start|>user\n{audio}<|im_end|>\n<|im_start|>assistant\n{start}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn collect(context: *mut c_void, bytes: *const u8, len: usize) {
        let out = unsafe { &mut *context.cast::<Vec<u8>>() };
        out.extend_from_slice(unsafe { slice(bytes, len) });
    }

    #[test]
    fn stating_a_language_writes_the_start_of_the_answer() {
        assert!(
            prompt("<audio>", Some("Japanese")).ends_with("assistant\nlanguage Japanese<asr_text>")
        );
        assert!(
            prompt("<audio>", None).ends_with("user\n<audio><|im_end|>\n<|im_start|>assistant\n")
        );
    }

    #[test]
    fn the_abi_version_is_one() {
        assert_eq!(chro_speech_engine_abi(), 1);
    }

    #[test]
    fn a_model_that_cannot_open_says_why_through_the_sink() {
        let mut reason = Vec::new();
        let missing = b"/nonexistent/decoder.gguf";
        let engine = unsafe {
            chro_speech_engine_open(
                missing.as_ptr(),
                missing.len(),
                missing.as_ptr(),
                missing.len(),
                collect,
                (&mut reason as *mut Vec<u8>).cast(),
            )
        };
        assert!(engine.is_null());
        assert!(!reason.is_empty());
        unsafe { chro_speech_engine_close(engine) };
    }

    #[test]
    fn reading_without_an_engine_fails_through_the_sink() {
        let mut reason = Vec::new();
        let status = unsafe {
            chro_speech_engine_read(
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                10,
                collect,
                (&mut reason as *mut Vec<u8>).cast(),
            )
        };
        assert_eq!(status, 1);
        assert_eq!(reason, b"no engine");
    }

    #[test]
    fn paths_that_are_not_utf8_are_refused() {
        let mut reason = Vec::new();
        let invalid = [0xff_u8, 0xfe];
        let engine = unsafe {
            chro_speech_engine_open(
                invalid.as_ptr(),
                invalid.len(),
                invalid.as_ptr(),
                invalid.len(),
                collect,
                (&mut reason as *mut Vec<u8>).cast(),
            )
        };
        assert!(engine.is_null());
        assert_eq!(reason, b"text is not UTF-8");
    }
}

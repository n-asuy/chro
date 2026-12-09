//! Audio from the microphone, as buffers of float samples in the input's own
//! format. Everything in the shell that listens (the edge toolbar's talk, the
//! composer's dictation) reads the microphone through here.
//!
//! Diagnostics: with `CHRO_AUDIO_INPUT_FILE` set to an audio file, that file
//! is played instead, at its own pace, so a listening feature can be checked
//! end to end without a person speaking.

use std::path::PathBuf;

/// Environment variable naming an audio file to use instead of the microphone.
pub const AUDIO_FILE_ENV: &str = "CHRO_AUDIO_INPUT_FILE";

/// Where the audio comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioSource {
    Microphone,
    /// An audio file played at its own pace (diagnostics).
    File(PathBuf),
}

pub fn audio_source() -> AudioSource {
    match std::env::var_os(AUDIO_FILE_ENV) {
        Some(path) if !path.is_empty() => AudioSource::File(path.into()),
        _ => AudioSource::Microphone,
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::AllocAnyThread;
    use objc2_avf_audio::{AVAudioEngine, AVAudioFile, AVAudioPCMBuffer, AVAudioTime};
    use objc2_foundation::{NSString, NSURL};
    use tracing::debug;

    use super::AudioSource;

    /// A running input. Started, stopped and dropped on the main thread;
    /// buffers arrive on the audio thread. Stops when dropped.
    pub struct AudioInput {
        engine: Option<Retained<AVAudioEngine>>,
        stopped: Arc<AtomicBool>,
    }

    impl AudioInput {
        /// Start listening; `on_buffer` gets each buffer and its sample rate.
        /// The error is worded for the person. Main thread.
        pub fn start(
            source: AudioSource,
            on_buffer: impl Fn(&AVAudioPCMBuffer, f64) + Send + 'static,
        ) -> Result<Self, String> {
            let stopped = Arc::new(AtomicBool::new(false));
            let engine = match source {
                AudioSource::Microphone => Some(start_microphone(on_buffer, Arc::clone(&stopped))?),
                AudioSource::File(path) => {
                    debug!("[audio] playing {}", path.display());
                    let stopped = Arc::clone(&stopped);
                    std::thread::spawn(move || play_file(&path, &on_buffer, &stopped));
                    None
                }
            };
            Ok(Self { engine, stopped })
        }

        /// Stop listening; no buffer is delivered afterwards. Main thread.
        pub fn stop(&self) {
            if self.stopped.swap(true, Ordering::SeqCst) {
                return;
            }
            if let Some(engine) = &self.engine {
                unsafe {
                    engine.stop();
                    engine.inputNode().removeTapOnBus(0);
                }
            }
        }
    }

    impl Drop for AudioInput {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn start_microphone(
        on_buffer: impl Fn(&AVAudioPCMBuffer, f64) + 'static,
        stopped: Arc<AtomicBool>,
    ) -> Result<Retained<AVAudioEngine>, String> {
        if objc2::runtime::AnyClass::get(c"AVAudioEngine").is_none() {
            return Err("This version of macOS cannot listen.".into());
        }
        let engine = unsafe { AVAudioEngine::new() };
        let input = unsafe { engine.inputNode() };
        let format = unsafe { input.outputFormatForBus(0) };
        let sample_rate = unsafe { format.sampleRate() };
        let channels = unsafe { format.channelCount() };
        if channels == 0 {
            return Err("No microphone is available.".into());
        }
        let tap = RcBlock::new(
            move |buffer: NonNull<AVAudioPCMBuffer>, _when: NonNull<AVAudioTime>| {
                if !stopped.load(Ordering::SeqCst) {
                    on_buffer(unsafe { buffer.as_ref() }, sample_rate);
                }
            },
        );
        unsafe {
            input.installTapOnBus_bufferSize_format_block(
                0,
                1024,
                Some(&format),
                RcBlock::as_ptr(&tap),
            );
            engine.prepare();
        }
        if let Err(err) = unsafe { engine.startAndReturnError() } {
            unsafe { input.removeTapOnBus(0) };
            return Err(err.localizedDescription().to_string());
        }
        debug!("[audio] engine started format={sample_rate}Hz {channels}ch");
        Ok(engine)
    }

    /// Play an audio file in 100 ms buffers, one every 100 ms, as a
    /// microphone would deliver them.
    fn play_file(
        path: &std::path::Path,
        on_buffer: &dyn Fn(&AVAudioPCMBuffer, f64),
        stopped: &AtomicBool,
    ) {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let file = match unsafe { AVAudioFile::initForReading_error(AVAudioFile::alloc(), &url) } {
            Ok(file) => file,
            Err(err) => {
                debug!("[audio] file unreadable: {}", err.localizedDescription());
                return;
            }
        };
        let format = unsafe { file.processingFormat() };
        let sample_rate = unsafe { format.sampleRate() };
        let step = (sample_rate / 10.0).round().max(1.0) as u32;
        while !stopped.load(Ordering::SeqCst) {
            let Some(buffer) = (unsafe {
                AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &format,
                    step,
                )
            }) else {
                return;
            };
            if unsafe { file.readIntoBuffer_error(&buffer) }.is_err()
                || unsafe { buffer.frameLength() } == 0
            {
                debug!("[audio] file ended");
                return;
            }
            on_buffer(&buffer, sample_rate);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// The first channel's samples (the engine delivers deinterleaved float).
    pub fn first_channel(buffer: &AVAudioPCMBuffer) -> Option<&[f32]> {
        let channels = unsafe { buffer.floatChannelData() };
        if channels.is_null() {
            return None;
        }
        let frames = unsafe { buffer.frameLength() } as usize;
        Some(unsafe { std::slice::from_raw_parts((*channels).as_ptr(), frames) })
    }
}

#[cfg(target_os = "macos")]
pub use platform::{first_channel, AudioInput};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_microphone_is_the_source_unless_a_file_is_configured() {
        // The test process never sets the variable.
        if std::env::var_os(AUDIO_FILE_ENV).is_none() {
            assert_eq!(audio_source(), AudioSource::Microphone);
        }
    }
}

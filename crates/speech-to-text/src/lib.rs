//! Local and remote speech recognition, microphone capture and model management.
//!
//! Share one [`Dictation`] across windows. Its methods run on Tokio; capture
//! is marshalled to the macOS main queue. Subscribe before calling `start`.
//! Partial transcripts replace earlier partials; `stop` returns the final
//! transcript and emits it too. Owners isolate composer and toolbar sessions.
//! Call [`worker::run_if_requested`] before initializing the GUI.

pub mod audio_input;
mod capture;
mod controller;
mod events;
pub mod languages;
pub mod model;
mod observation;
pub mod privacy;
mod recognizer;
mod remote;
pub use remote::{encode_wav_16k_mono, RemoteProbe, RemoteSttConfig};
pub mod segments;
pub mod session;
pub mod targets;
pub mod transcript;
pub mod worker;

pub use controller::{Dictation, DictationStart, DictationStatus, Event, ModelState};
pub use events::{OwnerEvent, SessionEvent};
pub use observation::{SessionSnapshot, SessionStatus};
pub use recognizer::ENGINE_PACK;
pub use session::Transcript;

pub const SUPPORTED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

#[cfg(all(test, unix))]
mod test_support;

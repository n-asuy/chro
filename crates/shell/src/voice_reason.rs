//! Why a voice session did not start, as hosts report it in
//! `VoiceEvent::Blocked { reason }`. A reason that is none of these codes is
//! the engine's own explanation, shown as is.

/// The speech model is not on this machine yet.
pub const MODEL_MISSING: &str = "model-missing";
/// Another gesture owns the microphone; it was left untouched.
pub const BUSY: &str = "busy";
/// The microphone permission is off.
pub const MICROPHONE: &str = "microphone";
/// The screen recording permission is off.
pub const SCREEN_RECORDING: &str = "screen-recording";
/// The session ended before listening began.
pub const CANCELLED: &str = "cancelled";

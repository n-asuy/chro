//! Dictation's words: the desktop's (locales/en.ts, `dictate*` and
//! `dictation*`) with "this Mac" as "this iPhone", and the phone's own for
//! what the desktop does not have (speech recognition permission, a
//! language read by the recognition service, no language to read). The
//! SwiftUI app's `DictationText`, word for word.
use super::engine::{SpeechModel, SpeechRecognitionPlace};

pub const DICTATE: &str = "Dictate";
pub const FINISH: &str = "Insert text";
pub const CANCEL: &str = "Cancel dictation";
pub const READING: &str = "Transcribing";
pub const HEARD: &str = "Heard so far";
pub const DISMISS: &str = "Dismiss";
pub const MODEL_TITLE: &str = "Dictation runs on this iPhone";
pub const DOWNLOAD: &str = "Download";
pub const RETRY: &str = "Try again";
pub const CANCEL_DOWNLOAD: &str = "Cancel";
pub const DOWNLOADING: &str = "Downloading";
pub const MODEL_READY: &str = "Ready to dictate. Tap the microphone.";
pub const MICROPHONE_OFF: &str = "Microphone access is off for Chro";
pub const SPEECH_RECOGNITION_OFF: &str = "Speech recognition is off for Chro";
pub const OPEN_SETTINGS: &str = "Open Settings";
pub const SILENT: &str = "No speech was heard";
pub const NO_LANGUAGE: &str = "None of this iPhone's languages can be dictated. Choose the spoken language in Settings › General › Dictation.";
pub const RECOGNIZED_ON_SERVER: &str = "Recognized by Apple's speech service";

// Settings › General › Dictation
pub const SETTINGS_TITLE: &str = "Dictation";
pub const MODEL_ROW_TITLE: &str = "Speech model";
pub const LANGUAGE_TITLE: &str = "Spoken language";
pub const LANGUAGE_DESCRIPTION: &str =
    "Automatic uses the first of this iPhone's languages that dictation can read";
pub const AUTOMATIC: &str = "Automatic";
pub const RECOGNITION_TITLE: &str = "Recognition";

pub fn failed(reason: &str) -> String {
    format!("Dictation stopped: {reason}")
}

pub fn model(model: &SpeechModel, language: &str) -> String {
    match model {
        SpeechModel::Ready => format!("{language}, on this iPhone"),
        SpeechModel::Absent => format!(
            "Download the speech model for {language} once. Audio never leaves this iPhone."
        ),
        SpeechModel::Downloading(share) => {
            format!(
                "Downloading {}%",
                (share.clamp(0., 1.) * 100.).round() as i64
            )
        }
        SpeechModel::Failed(reason) => format!("Download failed: {reason}"),
    }
}

pub fn recognition(place: SpeechRecognitionPlace) -> &'static str {
    match place {
        SpeechRecognitionPlace::OnDevice => "On this iPhone. Audio never leaves it.",
        SpeechRecognitionPlace::Server => "This language has no speech model on this iPhone, so its audio is sent to Apple's speech service to be read.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_the_model_as_the_swiftui_app_does() {
        assert_eq!(
            model(&SpeechModel::Downloading(0.426), "Japanese (Japan)"),
            "Downloading 43%"
        );
        assert_eq!(model(&SpeechModel::Downloading(3.), ""), "Downloading 100%");
        assert_eq!(
            model(&SpeechModel::Ready, "English (United States)"),
            "English (United States), on this iPhone"
        );
        assert_eq!(failed("No network"), "Dictation stopped: No network");
    }
}

import ChroDomain
import Foundation

/// Dictation's words: the desktop's (locales/en.ts, `dictate*` and
/// `dictation*`) with "this Mac" as "this iPhone", and the phone's own for
/// what the desktop does not have (speech recognition permission, a
/// language read by the recognition service, no language to read).
enum DictationText {
    static let dictate = "Dictate"
    static let finish = "Insert text"
    static let cancel = "Cancel dictation"
    static let reading = "Transcribing"
    static let heard = "Heard so far"
    static let dismiss = "Dismiss"
    static let modelTitle = "Dictation runs on this iPhone"
    static let download = "Download"
    static let retry = "Try again"
    static let cancelDownload = "Cancel"
    static let downloading = "Downloading"
    static let modelReady = "Ready to dictate. Tap the microphone."
    static let microphoneOff = "Microphone access is off for Chro"
    static let speechRecognitionOff = "Speech recognition is off for Chro"
    static let openSettings = "Open Settings"
    static let silent = "No speech was heard"
    static let noLanguage = "None of this iPhone's languages can be dictated. Choose the spoken language in Settings › General › Dictation."
    static let recognizedOnServer = "Recognized by Apple's speech service"

    static func failed(_ reason: String) -> String { "Dictation stopped: \(reason)" }

    static func model(_ model: SpeechModel, language: String) -> String {
        switch model {
        case .ready: "\(language), on this iPhone"
        case .absent: "Download the speech model for \(language) once. Audio never leaves this iPhone."
        case .downloading(let share): "Downloading \(Int((min(max(share, 0), 1) * 100).rounded()))%"
        case .failed(let reason): "Download failed: \(reason)"
        }
    }

    // Settings › General › Dictation
    static let settingsTitle = "Dictation"
    static let modelRowTitle = "Speech model"
    static let languageTitle = "Spoken language"
    static let languageDescription = "Automatic uses the first of this iPhone's languages that dictation can read"
    static let automatic = "Automatic"
    static let recognitionTitle = "Recognition"

    static func recognition(_ place: SpeechRecognitionPlace) -> String {
        switch place {
        case .onDevice: "On this iPhone. Audio never leaves it."
        case .server: "This language has no speech model on this iPhone, so its audio is sent to Apple's speech service to be read."
        }
    }

    /// A language's name in the app's language (English): ja_JP → Japanese (Japan).
    static func languageName(_ identifier: String) -> String {
        Locale(identifier: "en_US").localizedString(forIdentifier: identifier) ?? identifier
    }
}

@preconcurrency import AVFoundation
import ChroDomain
@preconcurrency import Speech

/// The microphone and speech recognition permissions: asked the first time,
/// and reported when off (the composer then offers the app's Settings).
@MainActor
protocol DictationPermissionSource {
    /// Asks for what is not decided yet; returns the first one that is off.
    func request(microphone: Bool, speechRecognition: Bool) async -> DictationPermission?
}

struct SystemDictationPermissions: DictationPermissionSource {
    func request(microphone: Bool, speechRecognition: Bool) async -> DictationPermission? {
        if microphone, !(await Self.microphoneAllowed()) { return .microphone }
        if speechRecognition, !(await Self.speechRecognitionAllowed()) { return .speechRecognition }
        return nil
    }

    nonisolated private static func microphoneAllowed() async -> Bool {
        switch AVAudioApplication.shared.recordPermission {
        case .granted: return true
        case .denied: return false
        case .undetermined: return await AVAudioApplication.requestRecordPermission()
        @unknown default: return false
        }
    }

    // Not on the main actor: the system answers on a queue of its own.
    nonisolated private static func speechRecognitionAllowed() async -> Bool {
        switch SFSpeechRecognizer.authorizationStatus() {
        case .authorized: return true
        case .denied, .restricted: return false
        case .notDetermined:
            return await withCheckedContinuation { continuation in
                SFSpeechRecognizer.requestAuthorization { continuation.resume(returning: $0 == .authorized) }
            }
        @unknown default: return false
        }
    }
}

/// `-ChroDictationPermission microphone|speech-recognition`: that permission
/// reads as off, so UI tests can walk the denied path the simulator cannot
/// be scripted into.
struct DeniedDictationPermission: DictationPermissionSource {
    let denied: DictationPermission

    func request(microphone: Bool, speechRecognition: Bool) async -> DictationPermission? { denied }
}

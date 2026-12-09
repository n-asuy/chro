import ChroDomain
import SwiftUI
import UIKit

// The composer's dictation (dictation-button.tsx, dictation-recorder.tsx and
// dictation-waveform.tsx): the microphone beside Send, the recorder in place
// of the composer's controls while dictating, the words heard so far, and
// what stands in the way.

extension ComposerModel {
    /// The composer a dictation belongs to: this model, wherever it is shown.
    var dictationTarget: String { "composer-\(ObjectIdentifier(self).hashValue)" }
}

extension View {
    /// Registers the composer for dictation for as long as it is on screen.
    func dictationComposer(_ model: ComposerModel, dictation: Dictation) -> some View {
        let target = model.dictationTarget
        return onAppear { dictation.composerAppeared(target) }
            .onDisappear { Task { await dictation.composerLeft(target) } }
    }
}

/// The composer's microphone. Absent where the phone cannot dictate.
struct DictationButton: View {
    let model: ComposerModel
    @Environment(Dictation.self) private var dictation

    var body: some View {
        if dictation.isSupported {
            Button { Task { await dictation.toggle(model.dictationTarget, deliver: model.insertDictated) } } label: {
                Icon(.mic, size: 18).frame(width: 36, height: 36).minimumHitArea()
            }
            .buttonStyle(PressableStyle(cornerRadius: 18))
            .foregroundStyle(Palette.t300)
            .accessibilityLabel(DictationText.dictate)
            // The keyboard has a "Dictate" key of its own.
            .accessibilityIdentifier("composer-dictate")
        }
    }
}

/// In place of the composer's controls while dictating: the voice, how long,
/// and how to end it. Send stays beside it and sends what was said.
struct DictationRecorder: View {
    let model: ComposerModel
    @Environment(Dictation.self) private var dictation

    var body: some View {
        let phase = dictation.phase
        let reading = phase.isFinishing
        HStack(spacing: 6) {
            DictationWaveform(levels: dictation.levels, live: !reading)
                .frame(height: 24)
                .frame(maxWidth: .infinity)
                .opacity(reading ? 0.4 : 1)
                .padding(.leading, 4)
            if case .recording(_, _, .server) = phase {
                Icon(.cloud, size: 14).foregroundStyle(Palette.t300)
                    .accessibilityLabel(DictationText.recognizedOnServer)
            }
            if let startedAt = Self.startedAt(phase) {
                DictationElapsed(since: startedAt, running: !reading)
            }
            Button { Task { await dictation.cancel() } } label: {
                Icon(.x, size: 17).frame(width: 36, height: 36).minimumHitArea()
            }
            .buttonStyle(PressableStyle(cornerRadius: 18))
            .foregroundStyle(Palette.t300)
            .accessibilityLabel(DictationText.cancel)
            Button { Task { await dictation.finish() } } label: {
                Group {
                    if case .recording = phase { Icon(.checkBold, size: 16) } else { Spinner(size: 16) }
                }
                .foregroundStyle(Palette.primary)
                .frame(width: 36, height: 36)
                .background(Circle().fill(Palette.primary.opacity(0.1)))
                .minimumHitArea()
            }
            .buttonStyle(.plain)
            .disabled(!Self.isRecording(phase))
            .accessibilityLabel(reading ? DictationText.reading : DictationText.finish)
        }
        .frame(minHeight: 40)
    }

    private static func startedAt(_ phase: DictationPhase) -> Date? {
        switch phase {
        case .recording(_, let startedAt, _), .finishing(_, let startedAt): startedAt
        case .idle, .starting: nil
        }
    }

    private static func isRecording(_ phase: DictationPhase) -> Bool {
        if case .recording = phase { true } else { false }
    }
}

/// The words heard so far, under what was typed, until they go in.
struct DictationLiveWords: View {
    let model: ComposerModel
    @Environment(Dictation.self) private var dictation

    var body: some View {
        if dictation.phase.target == model.dictationTarget, !dictation.liveText.isEmpty {
            Text(dictation.liveText)
                .textStyle(.composer)
                .foregroundStyle(Palette.t300)
                .lineLimit(4)
                .frame(maxWidth: .infinity, alignment: .leading)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityLabel(DictationText.heard)
                .accessibilityValue(dictation.liveText)
                .accessibilityIdentifier("dictation-live-words")
        }
    }
}

/// How long the dictation has run.
private struct DictationElapsed: View {
    let since: Date
    let running: Bool

    var body: some View {
        TimelineView(.periodic(from: since, by: 0.5)) { context in
            let seconds = max(0, Int((running ? context.date : Date()).timeIntervalSince(since)))
            Text("\(seconds / 60):\(String(format: "%02d", seconds % 60))")
                .textStyle(TextStyle(size: 12, weight: 500))
                .monospacedDigit()
                .foregroundStyle(Palette.t300)
        }
        .accessibilityHidden(true)
    }
}

/// The voice as it was spoken: bars that follow the microphone's level,
/// newest on the right.
struct DictationWaveform: View {
    let levels: [Float]
    let live: Bool

    private static let barWidth: CGFloat = 2
    private static let barStep: CGFloat = 4
    private static let minHeight: CGFloat = 2
    /// One bar for this many levels, so the voice moves at a readable pace.
    private static let levelsPerBar = 2

    var body: some View {
        Canvas { context, size in
            let bars = Self.bars(levels)
            let count = Int(size.width / Self.barStep)
            for index in 0..<count {
                let level = CGFloat(bars.count > index ? bars[bars.count - 1 - index] : 0)
                let height = max(Self.minHeight, level * size.height)
                let rect = CGRect(x: size.width - CGFloat(index + 1) * Self.barStep + Self.barStep - Self.barWidth,
                                  y: (size.height - height) / 2, width: Self.barWidth, height: height)
                context.fill(Path(roundedRect: rect, cornerRadius: Self.barWidth / 2), with: .color(Palette.fg.opacity(level > 0 ? 1 : 0.35)))
            }
        }
        .accessibilityHidden(true)
    }

    private static func bars(_ levels: [Float]) -> [Float] {
        stride(from: levels.count % levelsPerBar, to: levels.count, by: levelsPerBar).map { start in
            levels[start..<min(start + levelsPerBar, levels.count)].max() ?? 0
        }
    }
}

/// What the microphone has to say, inside the composer it was used from.
struct DictationNoticeBanner: View {
    let model: ComposerModel
    @Environment(Dictation.self) private var dictation

    var body: some View {
        if let notice = dictation.notice, notice.target == model.dictationTarget {
            HStack(alignment: .top, spacing: 8) {
                VStack(alignment: .leading, spacing: 8) { content(notice.notice) }
                    .frame(maxWidth: .infinity, alignment: .leading)
                Button { dictation.dismissNotice(notice.target) } label: {
                    Icon(.x, size: 14).frame(width: 28, height: 28).minimumHitArea()
                }
                .buttonStyle(.plain)
                .foregroundStyle(Palette.t300)
                .accessibilityLabel(DictationText.dismiss)
                .padding(.top, -10)
                .padding(.trailing, -8)
            }
            .textStyle(TextStyle(size: 13, lineHeight: 1.5))
            .foregroundStyle(Palette.fg)
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            .background(RoundedRectangle(cornerRadius: 10).fill(Palette.bg90))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Palette.border))
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("dictation-notice")
        }
    }

    @ViewBuilder private func content(_ notice: DictationNotice) -> some View {
        switch notice {
        case .model:
            DictationModelNotice()
        case .blocked(let permission):
            Text(permission == .microphone ? DictationText.microphoneOff : DictationText.speechRecognitionOff)
                .fixedSize(horizontal: false, vertical: true)
            GhostButton(title: DictationText.openSettings, bordered: true) {
                if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
            }
        case .silent:
            Text(DictationText.silent)
        case .failed(let reason):
            Text(DictationText.failed(reason)).fixedSize(horizontal: false, vertical: true)
        case .noLanguage:
            Text(DictationText.noLanguage).fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// The model to download before dictating, with its progress.
private struct DictationModelNotice: View {
    @Environment(Dictation.self) private var dictation

    var body: some View {
        if dictation.status?.model == .ready {
            Text(DictationText.modelReady)
        } else {
            Text(DictationText.modelTitle).textStyle(TextStyle(size: 13, weight: 600))
            DictationModelDescription()
            DictationModelProgress()
            HStack {
                Spacer(minLength: 0)
                DictationModelAction()
            }
        }
    }
}

/// The model's state in one sentence.
struct DictationModelDescription: View {
    @Environment(Dictation.self) private var dictation

    var body: some View {
        Text(DictationText.model(dictation.status?.model ?? .absent, language: dictation.language.map(DictationText.languageName) ?? ""))
            .textStyle(TextStyle(size: 12.5, lineHeight: 1.5))
            .foregroundStyle(Palette.t300)
            .fixedSize(horizontal: false, vertical: true)
    }
}

/// The download's progress bar.
struct DictationModelProgress: View {
    @Environment(Dictation.self) private var dictation

    var body: some View {
        if case .downloading(let share) = dictation.status?.model {
            ProgressView(value: min(max(share, 0), 1))
                .tint(Palette.primary)
                .accessibilityLabel(DictationText.downloading)
        }
    }
}

/// Download, or stop downloading. Nothing once the model is there.
struct DictationModelAction: View {
    @Environment(Dictation.self) private var dictation

    var body: some View {
        switch dictation.status?.model {
        case .ready?, nil:
            EmptyView()
        case .downloading?:
            GhostButton(title: DictationText.cancelDownload, bordered: true) { dictation.cancelDownload() }
        case .absent?, .failed?:
            SmallPrimaryButton(title: dictation.status?.model == .absent ? DictationText.download : DictationText.retry) {
                Task { await dictation.downloadModel() }
            }
        }
    }
}

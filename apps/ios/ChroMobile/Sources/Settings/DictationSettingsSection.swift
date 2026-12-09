import ChroDomain
import SwiftUI

/// Settings › General › Dictation (dictation-settings-section.tsx). This
/// phone's own setting: the desktop's dictation runs on the desktop. Absent
/// where the phone cannot dictate.
struct DictationSettingsSection: View {
    let model: SettingsModel
    @Environment(Dictation.self) private var dictation
    @Environment(SheetPresenter.self) private var sheets

    var body: some View {
        if dictation.isSupported {
            SettingsSection(heading: DictationText.settingsTitle) {
                if dictation.status?.isDownloadable == true { modelRow }
                languageRow(isFirst: !(dictation.status?.isDownloadable ?? false))
                if let status = dictation.status, !status.isDownloadable {
                    SettingsRow(title: DictationText.recognitionTitle, description: DictationText.recognition(status.place)) { EmptyView() }
                }
            }
        }
    }

    private var modelRow: some View {
        SettingsRow(title: DictationText.modelRowTitle, isFirst: true) {
            DictationModelAction()
        } extra: {
            DictationModelDescription()
            DictationModelProgress()
        }
    }

    private func languageRow(isFirst: Bool) -> some View {
        // The chosen language while the recognizer still reads it, spelled as the options are.
        let chosen = dictation.chosenLanguage.flatMap { DictationLanguage.resolve(chosen: $0, preferred: [], supported: dictation.languages ?? []) }
        return SettingsRow(title: DictationText.languageTitle, description: DictationText.languageDescription, isFirst: isFirst) {
            SettingsSelectButton(title: DictationText.languageTitle, value: chosen.map(DictationText.languageName) ?? DictationText.automatic) {
                let automatic = dictation.automaticLanguage.map { "\(DictationText.automatic) (\(DictationText.languageName($0)))" } ?? DictationText.automatic
                let options = DictationLanguage.options(dictation.languages ?? [], name: DictationText.languageName)
                SettingsOptions.present(sheets, model: model, pane: .general, title: DictationText.languageTitle,
                                        groups: [SettingsOptionGroup(options: [.init(id: Self.automaticID, label: automatic)]),
                                                 SettingsOptionGroup(
                                                                     options: options.map { .init(id: $0.id, label: $0.label) })],
                                        selected: chosen ?? Self.automaticID) { id in
                    dictation.choose(language: id == Self.automaticID ? nil : id)
                }
            }
        }
    }

    private static let automaticID = "automatic"
}

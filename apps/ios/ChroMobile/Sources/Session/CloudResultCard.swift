import ChroDomain
import ChroServices
import SwiftUI

/// cloud-result-notice.tsx: a cloud turn's result that was not applied because
/// the session's files changed while the turn ran. The session takes no new
/// turn until one of the three choices is made; whichever it is, both sides
/// stay recoverable. After a merge with conflicts, the files to resolve.
struct CloudResultCard: View {
    let model: CloudResultModel

    var body: some View {
        switch model.state {
        case .none:
            EmptyView()
        case .waiting:
            waiting
        case .conflicts(let files):
            conflicts(files)
        }
    }

    private var waiting: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 8) {
                Icon(.cloudDownload, size: 16).padding(.top, 2).accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text(CloudText.resultTitle).fontWeight(.medium).foregroundStyle(Palette.fg)
                    Text(CloudText.resultDescription).foregroundStyle(Palette.t300).fixedSize(horizontal: false, vertical: true)
                }
            }
            VStack(spacing: 6) {
                ForEach(CloudResultChoice.allCases, id: \.self) { choice in choiceButton(choice) }
            }
            if let error = model.error {
                Text(error).foregroundStyle(Palette.destructive).fixedSize(horizontal: false, vertical: true)
            }
        }
        .modifier(NoticeChrome())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("cloud-result")
    }

    private func choiceButton(_ choice: CloudResultChoice) -> some View {
        Button { Task { await model.choose(choice) } } label: {
            HStack(alignment: .top, spacing: 8) {
                if model.busy == choice { LoaderCircle(size: 14).padding(.top, 2) }
                VStack(alignment: .leading, spacing: 1) {
                    Text(choice.label).foregroundStyle(Palette.fg)
                    Text(choice.hint).textStyle(TextStyle(size: 12.5)).foregroundStyle(Palette.t300)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 7)
            .frame(minHeight: 44)
            .background(RoundedRectangle(cornerRadius: 6).fill(Palette.bg))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border))
            .contentShape(RoundedRectangle(cornerRadius: 6))
        }
        .buttonStyle(.plain)
        .disabled(model.busy != nil)
        .opacity(model.busy != nil && model.busy != choice ? 0.5 : 1)
        .accessibilityHint(choice.hint)
    }

    private func conflicts(_ files: [String]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(CloudText.resultConflicts(files.count)).fontWeight(.medium).foregroundStyle(Palette.fg)
            VStack(alignment: .leading, spacing: 2) {
                ForEach(files, id: \.self) { file in
                    Text("• \(file)").textStyle(TextStyle(size: 12.5, design: .monospaced)).lineLimit(1).truncationMode(.middle)
                }
            }
            .foregroundStyle(Palette.t200)
            Button(CloudText.resultDismiss) { model.dismissConflicts() }
                .textStyle(TextStyle(size: 13.5, weight: 500))
                .foregroundStyle(Palette.fg)
                .frame(minHeight: 44)
                .buttonStyle(.plain)
        }
        .modifier(NoticeChrome())
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("cloud-result-conflicts")
    }
}

/// The warning tint the desktop's notice has (`border-warning/40 bg-warning/10`).
private struct NoticeChrome: ViewModifier {
    func body(content: Content) -> some View {
        content
            .textStyle(TextStyle(size: 14, lineHeight: 1.5))
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 6).fill(Palette.amber.opacity(0.1)))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.amber.opacity(0.4)))
    }
}

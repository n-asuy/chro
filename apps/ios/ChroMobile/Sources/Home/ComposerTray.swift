import ChroDomain
import ChroServices
import SwiftUI

/// execution-options-controls.tsx `NewSessionExecutionControls`: the row of
/// chips on the tray above a new session's composer. The tray's lower edge is
/// tucked behind the card.
struct ComposerTray: View {
    @Bindable var model: ComposerModel
    @Environment(CloudAccess.self) private var cloud
    @Environment(SheetPresenter.self) private var sheets
    /// The project whose new session this tray was opened for.
    @State private var openedFor: String?

    private static let overlap: CGFloat = 16

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 12) {
                if cloud.isAvailable {
                    locationChip
                    Button { sheets.present { ExecutionOptionsSheet(model: model) } } label: { TrayChipLabel(icon: .ellipsis) }
                        .buttonStyle(TrayChipLabel.style)
                        .accessibilityLabel("More options")
                } else {
                    branchChip
                    checkoutChip
                }
            }
            if let error = model.locationError {
                // A phone's row has no room beside the chips for a whole sentence.
                Text(error).textStyle(TextStyle(size: 12, lineHeight: 1.5)).foregroundStyle(Palette.destructive)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 8)
            }
        }
        .padding(.horizontal, 10)
        .padding(.bottom, Self.overlap)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(UnevenRoundedRectangle(topLeadingRadius: 20, topTrailingRadius: 20).fill(Palette.muted.opacity(0.6)))
        .padding(.horizontal, 12)
        .padding(.bottom, -Self.overlap)
        .onAppear {
            guard openedFor != model.projectID else { return }
            openedFor = model.projectID
            model.resetExecutionLocation()
        }
    }

    private var locationChip: some View {
        let location = model.executionLocation
        return Button { sheets.present { ExecutionLocationSheet(model: model) } } label: {
            TrayChipLabel(icon: location.icon, text: model.isChoosingCloud ? CloudText.signingIn : location.label)
        }
        .buttonStyle(TrayChipLabel.style)
        .disabled(model.isChoosingCloud)
        .opacity(model.isChoosingCloud ? 0.4 : 1)
        .accessibilityLabel(location.label)
        .accessibilityValue(model.isChoosingCloud ? CloudText.signingIn : "")
    }

    private var branchChip: some View {
        Button { sheets.present { BranchSheet(model: model) } } label: {
            TrayChipLabel(icon: .gitBranch, text: model.baseBranchLabel)
        }
        .buttonStyle(TrayChipLabel.style)
        .accessibilityLabel("From: \(model.baseBranchLabel)")
    }

    private var checkoutChip: some View {
        let checkout = CheckoutMode(useWorktree: model.useWorktree)
        return Button { sheets.present { CheckoutSheet(model: model) } } label: {
            TrayChipLabel(icon: checkout.icon, text: checkout.label)
        }
        .buttonStyle(TrayChipLabel.style)
        .accessibilityLabel(checkout.label)
        // A long branch name gives way first.
        .layoutPriority(1)
    }
}

/// A chip's glyph and value directly on the tray: no outline, no chevron.
private struct TrayChipLabel: View {
    let icon: LucideName
    var text: String?

    @MainActor static let style = PressableStyle(cornerRadius: 22)

    var body: some View {
        HStack(spacing: 8) {
            Icon(icon, size: 16)
            if let text { Text(text).textStyle(.trayChip).lineLimit(1) }
        }
        .foregroundStyle(Palette.fg)
        .padding(.horizontal, 12)
        .frame(minWidth: 44, minHeight: 44)
    }
}

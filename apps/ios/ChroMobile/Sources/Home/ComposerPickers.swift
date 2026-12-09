import ChroDomain
import ChroServices
import SwiftUI

// The execution pickers of execution-options-controls.tsx as sheets: a search
// field on top, then a row per choice with its icon, the current one checked.

extension CheckoutMode {
    var icon: LucideName {
        switch self {
        case .worktree: .gitFork
        case .currentCheckout: .folder
        }
    }
}

extension ExecutionLocation {
    var icon: LucideName {
        switch self {
        case .computer: .laptop
        case .cloud: .cloud
        }
    }
}

extension ComposerModel {
    /// The From chip's value until the branches are known.
    var baseBranchLabel: String { baseBranch ?? "main" }
}

/// `PickerContent`: the search field and the rows that match it.
private struct PickerSheet<Row: Hashable, RowView: View>: View {
    let placeholder: String
    var emptyText = "No results found"
    let rows: [Row]
    let searchText: (Row) -> String
    @ViewBuilder let rowView: (Row) -> RowView
    @State private var search = ""

    var body: some View {
        let shown = PickerSearch.rows(rows, matching: search, by: searchText)
        VStack(spacing: 0) {
            SheetSearchField(placeholder: placeholder, text: $search)
                .padding(.horizontal, 10).padding(.top, 8).padding(.bottom, 6)
            ScrollView {
                SheetMenu {
                    if shown.isEmpty { SheetHint(text: emptyText) }
                    ForEach(shown, id: \.self) { rowView($0) }
                }
            }
            .frame(maxHeight: 420)
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct PickerRow: View {
    let icon: LucideName
    let label: String
    var detail: String?
    let isCurrent: Bool
    var isEnabled = true
    let action: () -> Void

    var body: some View {
        SheetMenuRow(isHighlighted: isCurrent, isEnabled: isEnabled, action: action) {
            Icon(icon, size: 16).foregroundStyle(Palette.t300)
            HStack(spacing: 8) {
                Text(label).lineLimit(1)
                if let detail { Text(detail).foregroundStyle(Palette.t300).lineLimit(1).layoutPriority(1) }
            }
            .textStyle(.menuValue)
            .frame(maxWidth: .infinity, alignment: .leading)
            if isCurrent { Icon(.check, size: 16).foregroundStyle(Palette.t300) }
        }
        .accessibilityAddTraits(isCurrent ? .isSelected : [])
    }
}

private struct BranchPicker: View {
    let model: ComposerModel
    let onPicked: () -> Void

    var body: some View {
        PickerSheet(placeholder: "Search branches...", emptyText: "No branches found", rows: model.branches, searchText: \.name) { branch in
            PickerRow(icon: .gitBranch, label: branch.name, detail: branch.isCurrent ? "current" : nil, isCurrent: model.baseBranch == branch.name) {
                model.baseBranch = branch.name
                onPicked()
            }
        }
        .task { await model.loadBranches() }
    }
}

private struct CheckoutPicker: View {
    let model: ComposerModel
    let onPicked: () -> Void

    var body: some View {
        PickerSheet(placeholder: "Environment", rows: CheckoutMode.allCases, searchText: \.label) { checkout in
            PickerRow(icon: checkout.icon, label: checkout.label, isCurrent: model.useWorktree == checkout.usesWorktree) {
                model.useWorktree = checkout.usesWorktree
                onPicked()
            }
        }
    }
}

/// "From": the branch a worktree starts from.
struct BranchSheet: View {
    let model: ComposerModel
    @Environment(SheetPresenter.self) private var sheets

    var body: some View { BranchPicker(model: model) { sheets.dismiss() } }
}

/// A worktree of its own, or the project's checkout.
struct CheckoutSheet: View {
    let model: ComposerModel
    @Environment(SheetPresenter.self) private var sheets

    var body: some View { CheckoutPicker(model: model) { sheets.dismiss() } }
}

/// This computer or Cloud.
struct ExecutionLocationSheet: View {
    let model: ComposerModel
    @Environment(CloudAccess.self) private var cloud
    @Environment(SheetPresenter.self) private var sheets

    var body: some View {
        let agent = model.runtime.agent
        PickerSheet(placeholder: CloudText.workIn, rows: ExecutionLocation.allCases, searchText: \.searchText) { location in
            PickerRow(icon: location.icon, label: location.label, detail: location.detail(for: agent), isCurrent: model.executionLocation == location,
                      isEnabled: location.isOffered(to: agent)) {
                sheets.dismiss()
                switch location {
                case .computer: model.executionLocation = .computer
                case .cloud: Task { await model.chooseCloud(cloud) }
                }
            }
        }
    }
}

/// "…": the branch and the checkout, with Cloud available. Picking returns
/// here, as the desktop's popover stays open behind its menus.
struct ExecutionOptionsSheet: View {
    let model: ComposerModel
    @State private var level = Level.root

    private enum Level { case root, branch, checkout }

    var body: some View {
        switch level {
        case .root:
            VStack(spacing: 0) {
                SheetHeader(title: "More options")
                SheetMenu {
                    MenuItem(icon: .gitBranch, title: model.baseBranchLabel, disclosure: true) { level = .branch }
                        .accessibilityLabel("From: \(model.baseBranchLabel)")
                    let checkout = CheckoutMode(useWorktree: model.useWorktree)
                    MenuItem(icon: checkout.icon, title: checkout.label, disclosure: true) { level = .checkout }
                }
            }
        case .branch:
            VStack(spacing: 0) {
                SheetBackHeader(label: "More options") { level = .root }
                BranchPicker(model: model) { level = .root }
            }
        case .checkout:
            VStack(spacing: 0) {
                SheetBackHeader(label: "More options") { level = .root }
                CheckoutPicker(model: model) { level = .root }
            }
        }
    }
}

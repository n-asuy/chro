import ChroDomain
import ChroServices
import SwiftUI
import UIKit

/// The confirmations of archive and delete (session-removal.tsx), as system
/// alerts over whatever screen asked.
struct SessionRemovalDialogs: ViewModifier {
    let removal: SessionRemoval

    func body(content: Content) -> some View {
        content
            .alert(SessionRemovalText.archiveRunningTitle, isPresented: stopIsPresented, presenting: removal.stopRequest) { session in
                Button(SessionRemovalText.cancel, role: .cancel) {}
                Button(SessionRemovalText.stopAndArchive) { removal.confirmStop(session) }
            } message: { session in
                Text(SessionRemovalText.archiveRunningDescription(session.displayTitle))
            }
            .background { DeleteSessionAlert(request: removal.deleteRequest, removal: removal).frame(width: 0, height: 0).accessibilityHidden(true) }
    }

    private var stopIsPresented: Binding<Bool> {
        Binding(get: { removal.stopRequest != nil }, set: { if !$0 { removal.dismissStop() } })
    }
}

/// The delete confirmation. It opens at once and fills in what goes when the
/// plan arrives; SwiftUI's `alert` keeps the content it opened with, so the
/// system alert is driven directly.
private struct DeleteSessionAlert: UIViewControllerRepresentable {
    let request: SessionRemoval.DeleteRequest?
    let removal: SessionRemoval

    func makeUIViewController(context: Context) -> Presenter { Presenter(removal: removal) }

    func updateUIViewController(_ presenter: Presenter, context: Context) { presenter.show(request) }

    final class Presenter: UIViewController {
        private let removal: SessionRemoval
        private var request: SessionRemoval.DeleteRequest?
        private var shown: (sessionID: String, alert: UIAlertController, delete: UIAlertAction)?

        init(removal: SessionRemoval) {
            self.removal = removal
            super.init(nibName: nil, bundle: nil)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            sync()
        }

        func show(_ request: SessionRemoval.DeleteRequest?) {
            self.request = request
            sync()
        }

        private func sync() {
            if let shown, shown.sessionID != request?.session.id {
                self.shown = nil
                shown.alert.dismiss(animated: true) { [weak self] in self?.sync() }
                return
            }
            guard let request else { return }
            if shown == nil { present(request) }
            shown?.alert.message = request.description
            shown?.delete.isEnabled = request.canDelete
        }

        private func present(_ request: SessionRemoval.DeleteRequest) {
            // Asked before this view is on screen: `viewDidAppear` presents it.
            guard view.window != nil else { return }
            let alert = UIAlertController(title: request.title, message: request.description, preferredStyle: .alert)
            let removal = removal
            alert.addAction(UIAlertAction(title: SessionRemovalText.cancel, style: .cancel) { [weak self] _ in
                self?.shown = nil
                removal.dismissDelete()
            })
            let delete = UIAlertAction(title: SessionRemovalText.delete, style: .destructive) { [weak self] _ in
                self?.shown = nil
                removal.confirmDelete(request.session)
            }
            alert.addAction(delete)
            shown = (request.session.id, alert, delete)
            present(alert, animated: true)
        }
    }
}

extension ToastCenter {
    /// What archive and delete report. Undo stays up for the desktop's 8 seconds.
    func show(_ notice: SessionRemoval.Notice, from removal: SessionRemoval) {
        switch notice {
        case .archived(let session):
            show(SessionRemovalText.archived, duration: .seconds(8),
                 action: Action(title: SessionRemovalText.undo) { removal.undoArchive(session) })
        case .archiveFailed(let reason): show(SessionRemovalText.archiveFailed, description: reason)
        case .restoreFailed(let reason): show("Failed to restore session", description: reason)
        case .deleted(let title): show(SessionRemovalText.deleted(title))
        case .deleteFailed(let title, let reason): show(SessionRemovalText.deleteFailed(title), description: reason)
        }
    }
}

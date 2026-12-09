import SwiftUI

/// The desktop's toast (title, optional description and action), dark card above the composer.
@MainActor @Observable
final class ToastCenter {
    struct Toast: Identifiable, Equatable {
        let id = UUID()
        var title: String
        var description: String?
        var action: Action?

        static func == (left: Toast, right: Toast) -> Bool { left.id == right.id }
    }

    /// The toast's button (ToastAction); using it closes the toast.
    struct Action {
        var title: String
        var perform: @MainActor () -> Void
    }

    private(set) var current: Toast?
    private var dismissal: Task<Void, Never>?

    func show(_ title: String, description: String? = nil, duration: Duration = .seconds(4), action: Action? = nil) {
        current = Toast(title: title, description: description, action: action)
        dismissal?.cancel()
        dismissal = Task { [weak self] in
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled else { return }
            self?.current = nil
        }
    }

    func perform(_ action: Action) {
        dismissal?.cancel()
        current = nil
        action.perform()
    }
}

struct ToastHost<Content: View>: View {
    let center: ToastCenter
    @ViewBuilder var content: () -> Content

    var body: some View {
        content()
            .overlay(alignment: .bottom) {
                if let toast = center.current {
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 0) {
                            Text(toast.title).textStyle(TextStyle(size: 13.5, weight: 600))
                            if let description = toast.description { Text(description).textStyle(TextStyle(size: 13.5)) }
                        }
                        .padding(.vertical, 12)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        if let action = toast.action {
                            Button { center.perform(action) } label: {
                                Text(action.title).textStyle(TextStyle(size: 13.5, weight: 600)).padding(.horizontal, 10).minimumHitArea()
                            }
                            .buttonStyle(PressableStyle(pressedFill: .white.opacity(0.15)))
                        }
                    }
                    .foregroundStyle(.white)
                    .padding(.leading, 14)
                    .padding(.trailing, toast.action == nil ? 14 : 4)
                    .background(RoundedRectangle(cornerRadius: 8).surface(Palette.toast, elevation: .raised))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 120)
                    .transition(.opacity.combined(with: .move(edge: .bottom)))
                    .accessibilityAddTraits(.updatesFrequently)
                }
            }
            .animation(.easeOut(duration: 0.2), value: center.current)
            .environment(center)
    }
}

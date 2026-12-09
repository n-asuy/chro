import ChroServices
import SwiftUI

/// While the active desktop has not answered: which one the phone is trying,
/// a retry that skips the wait between attempts, and the way to another desktop.
struct HostConnectingScreen: View {
    let host: PairedHost
    let onRetry: () -> Void
    let onShowDesktops: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            Spinner(size: 24).foregroundStyle(Palette.primary).accessibilityHidden(true)
            Text("Connecting to \(host.name)…").textStyle(TextStyle(size: 16, weight: 500)).foregroundStyle(Palette.fg).padding(.top, 14)
            Text(host.endpoint).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.t300).padding(.top, 6)
            Text("Check that Chro is running on the desktop and that this phone can reach it.")
                .textStyle(TextStyle(size: 14, lineHeight: 1.5)).foregroundStyle(Palette.t300).padding(.top, 12)
            VStack(spacing: 8) {
                BigButton(title: "Retry", action: onRetry)
                BigButton(title: "Desktops", kind: .outline, action: onShowDesktops)
            }
            .padding(.top, 22)
        }
        .multilineTextAlignment(.center)
        .padding(.horizontal, 28)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Palette.bg.ignoresSafeArea())
    }
}

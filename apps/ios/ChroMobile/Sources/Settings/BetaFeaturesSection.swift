import ChroDomain
import ChroServices
import SwiftUI

/// beta-features-section.tsx.
struct BetaFeaturesSection: View {
    @Environment(CloudAccess.self) private var cloud
    @Environment(FeatureFlags.self) private var flags

    var body: some View {
        let model = BetaFeaturesModel(cloud: cloud, flags: flags)
        SettingsSection(heading: "Beta features", description: "Features still being tested. Turn them on or off on this machine.") {
            CloudSignInSettingsRow(model: model)
            ForEach(model.offered) { feature in
                SettingsRow(title: feature.title, description: feature.description) {
                    SettingsSwitch(title: feature.title, isOn: model.isOn(feature)) { model.set(feature, $0) }
                }
            }
        }
    }
}

/// Cloud sessions: the switch, how the sign-in stands, and its buttons. The
/// sign-in continues in the desktop's browser, so there is no link to copy here.
private struct CloudSignInSettingsRow: View {
    let model: BetaFeaturesModel

    var body: some View {
        let row = model.row
        SettingsRow(title: CloudText.title, description: row.description, isFirst: true) {
            if let toggle = row.toggle {
                SettingsSwitch(title: CloudText.title, isOn: toggle.isOn, isEnabled: toggle.isEnabled) { model.setSignedIn($0) }
            }
        } extra: {
            if let error = row.error { SettingsErrorLine(text: error) }
            if let control = row.control { controls(control) }
        }
    }

    @ViewBuilder private func controls(_ control: CloudSignInRow.Control) -> some View {
        switch control {
        case .retry:
            GhostButton(title: CloudText.retryConnection, bordered: true) { model.retry() }
        case .signIn:
            SmallPrimaryButton(title: CloudText.signIn) { model.signIn() }
        case .signingIn:
            HStack(spacing: 12) {
                Spinner(size: 16).foregroundStyle(Palette.t300).accessibilityLabel(CloudText.signingIn)
                GhostButton(title: "Cancel") { model.cancelSignIn() }
            }
        case .signedIn(let label, let canSignOut):
            HStack(spacing: 12) {
                Text(label).textStyle(TextStyle(size: 13)).foregroundStyle(Palette.fg).lineLimit(1).truncationMode(.middle)
                GhostButton(title: CloudText.signOut, bordered: true, isEnabled: canSignOut) { model.signOut() }
            }
        }
    }
}

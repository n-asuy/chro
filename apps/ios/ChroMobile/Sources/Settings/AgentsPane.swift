import ChroDomain
import ChroServices
import SwiftUI

/// Settings > Agents (settings-panel.tsx, agent-list.tsx): the agent CLIs the desktop
/// detected, the ones it did not, and the chro CLI. Launch arguments and pi credentials
/// stay on the desktop: the server refuses them to phones.
struct AgentsPane: View {
    let model: SettingsModel
    @Environment(\.scenePhase) private var scenePhase

    /// The npm command the desktop's web build shows; registering the
    /// bundled command writes to the desktop computer and stays there.
    static let cliInstallCommand = "npm install -g @chro-ai/cli"

    var body: some View {
        Group {
            if let error = model.defaultAgentError {
                SettingsAlert(title: "Unable to load the agent profile.", text: error)
            }
            if model.questionToolLoadError {
                SettingsAlert(text: "Could not load launch arguments. Saved values may be missing below.")
            }
            installedSection
            if let missing = model.cliStatus?.missingAgents, !missing.isEmpty { missingSection(missing) }
            chroCliSection
        }
        // The desktop probes again when its window gets the focus.
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { Task { await model.refreshCli() } }
        }
    }

    private var installedSection: some View {
        let installed = model.cliStatus?.installedAgents
        // The 44pt Refresh already sets the rows off from the heading.
        return VStack(alignment: .leading, spacing: 0) {
            SettingsRowLayout(spacing: 8, stackedSpacing: 4) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 8) { installedHeading(installed?.count) }
                    VStack(alignment: .leading, spacing: 4) { installedHeading(installed?.count) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                GhostButton(title: "Refresh", isEnabled: !model.cliLoading) {
                    GhostGlyph(icon: .refreshCcw, busy: model.cliLoading)
                } action: {
                    Task { await model.refreshCli() }
                }
            }
            if model.cliError { SettingsErrorLine(text: "Unable to read agent CLI status.") }
            if installed == nil, model.cliLoading { LoadingLine(text: "Probing agent CLIs...") }
            if let installed {
                DividedRows(rows: installed) { InstalledAgentRow(row: $0, model: model) }
            }
        }
        .padding(.horizontal, 2)
    }

    @ViewBuilder private func installedHeading(_ count: Int?) -> some View {
        Text("Installed").textStyle(TextStyle(size: 14, weight: 600)).foregroundStyle(Palette.fg)
            .accessibilityAddTraits(.isHeader)
        if let count { Badge(text: AgentCliText.detected(count)).fixedSize(horizontal: false, vertical: true) }
    }

    private func missingSection(_ missing: [AgentRow]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Not detected").textStyle(TextStyle(size: 14, weight: 600)).foregroundStyle(Palette.t300)
                .accessibilityAddTraits(.isHeader)
            DividedRows(rows: missing) { row in
                HStack(alignment: .top, spacing: 12) {
                    AgentTile(agent: row.kind).opacity(0.7)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(row.kind.displayName).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.t300)
                        // A phone has no hover to read a cut hint by, so it wraps.
                        Text(row.status.installHint).textStyle(.code(11)).foregroundStyle(Palette.t300)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, minHeight: AgentRowMetrics.tile, alignment: .leading)
                    GuideButton(agent: row.kind, label: "Install guide").padding(.top, -AgentRowMetrics.controlOverhang)
                }
                .padding(.trailing, -AgentRowMetrics.glyphInset)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("agent:\(row.kind.rawValue)")
            }
        }
        .padding(.horizontal, 2)
    }

    private var chroCliSection: some View {
        SettingsSection(heading: "Chro CLI",
                        description: "Use `chro` from your terminal to create tasks, read logs, and merge runs. The command links to this app, so it updates with it.") {
            SettingsRow(title: "Shell command", isFirst: true) {
                EmptyView()
            } extra: {
                VStack(alignment: .leading, spacing: 0) {
                    Text("Install the CLI from npm to drive tasks from your terminal:")
                        .textStyle(TextStyle(size: 12, lineHeight: 1.5)).foregroundStyle(Palette.t300)
                    CommandSnippet(command: Self.cliInstallCommand)
                }
            }
        }
    }
}

private enum AgentRowMetrics {
    static let tile: CGFloat = 28
    /// A 44pt control around the 28pt tile's line reaches this far above and below it.
    static let controlOverhang: CGFloat = (44 - tile) / 2
    /// From the edge of a 44pt icon control to its glyph's, less a little air.
    static let glyphInset: CGFloat = 8
    /// The disclosure's text starts under the agent's name.
    static let nameInset: CGFloat = tile + 12
}

/// `divide-y`: rows with a hairline between them.
private struct DividedRows<Row: View>: View {
    let rows: [AgentRow]
    @ViewBuilder var row: (AgentRow) -> Row

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(rows) { item in
                row(item)
                    .padding(.vertical, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .overlay(alignment: .top) {
                        if item.id != rows.first?.id { Rectangle().fill(SettingsStyle.rowSeparator).frame(height: 1) }
                    }
            }
        }
    }
}

/// `AgentIcon`: the agent's logo in a bordered tile.
private struct AgentTile: View {
    let agent: AgentKind

    var body: some View {
        AgentLogo(agent: agent, size: 16).foregroundStyle(Palette.fg)
            .frame(width: AgentRowMetrics.tile, height: AgentRowMetrics.tile)
            .background(RoundedRectangle(cornerRadius: 6).fill(Palette.bg.opacity(0.5)))
            .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border.opacity(0.5)))
    }
}

private struct GuideButton: View {
    let agent: AgentKind
    let label: String
    @Environment(\.openURL) private var openURL

    var body: some View {
        IconButton(icon: .externalLink, size: 14, label: label) { openURL(AgentInstallGuide.url(for: agent)) }
    }
}

/// `InstalledAgentRow`: the agent, its default button, docs link and disclosure.
private struct InstalledAgentRow: View {
    let row: AgentRow
    let model: SettingsModel
    /// nil until the reader (or a change in this row) decides: a row that
    /// differs from the defaults starts open so an override is never hidden.
    @State private var chosenOpen: Bool?

    private var questionTool: Bool? { model.questionTool?.isOn(row.kind) }
    private var isOpen: Bool { chosenOpen ?? (questionTool == false) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            // One line; at large text the controls go under the name, on the trailing edge.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) {
                    identity
                    Spacer(minLength: 0)
                    controls
                }
                VStack(alignment: .trailing, spacing: 8) {
                    identity.frame(maxWidth: .infinity, alignment: .leading)
                    controls
                }
            }
            .padding(.trailing, -AgentRowMetrics.glyphInset)
            if isOpen { details }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("agent:\(row.kind.rawValue)")
    }

    private var identity: some View {
        HStack(spacing: 12) {
            AgentTile(agent: row.kind)
            VStack(alignment: .leading, spacing: 4) {
                Text(row.kind.displayName).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.fg)
                Text(row.status.name).textStyle(.code(11)).foregroundStyle(Palette.t300)
            }
            .lineLimit(1)
            .accessibilityElement(children: .combine)
        }
    }

    private var controls: some View {
        HStack(spacing: 0) {
            DefaultAgentButton(isDefault: model.defaultAgent == row.kind, isEnabled: !model.defaultAgentBusy) {
                Task { await model.setDefaultAgent(row.kind) }
            }
            GuideButton(agent: row.kind, label: "Docs")
            Button { chosenOpen = !isOpen } label: {
                Icon(.chevronDown, size: 14)
                    .rotationEffect(.degrees(isOpen ? 180 : 0))
                    .animation(.easeOut(duration: 0.15), value: isOpen)
                    .frame(width: 44, height: 44)
            }
            .buttonStyle(PressableStyle(pressedForeground: Palette.fg))
            .foregroundStyle(Palette.t300)
            .accessibilityLabel(isOpen ? "Hide launch settings" : "Show launch settings")
        }
    }

    private var details: some View {
        VStack(alignment: .leading, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                Text("Executable").textStyle(TextStyle(size: 12)).foregroundStyle(Palette.t300)
                ExecutableField(path: row.status.path, version: row.status.version)
            }
            if let questionTool {
                QuestionToolField(isOn: questionTool, error: model.questionToolErrors[row.kind]) { on in
                    chosenOpen = true
                    Task { await model.setQuestionTool(on, for: row.kind) }
                }
            }
        }
        .padding(.leading, AgentRowMetrics.nameInset)
    }
}

/// "Set default", or a checked "Default" on the default agent's row. Both sit in
/// one width so the rows' controls line up.
private struct DefaultAgentButton: View {
    let isDefault: Bool
    let isEnabled: Bool
    let action: () -> Void

    var body: some View {
        Button { if !isDefault { action() } } label: {
            ZStack {
                label("Set default").opacity(isDefault ? 0 : 1)
                HStack(spacing: 4) {
                    Icon(.check, size: 12)
                    label("Default")
                }
                .opacity(isDefault ? 1 : 0)
            }
            .foregroundStyle(isEnabled ? Palette.fg : Palette.disabledForeground)
            .padding(.horizontal, 10)
            .frame(minHeight: 32)
            .background(RoundedRectangle(cornerRadius: 6).fill(isDefault ? Palette.muted : .clear))
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .accessibilityLabel(isDefault ? "Default" : "Set default")
        .accessibilityAddTraits(isDefault ? .isSelected : [])
    }

    private func label(_ text: String) -> some View {
        Text(text).textStyle(TextStyle(size: 12.5, weight: 500)).lineLimit(1)
    }
}

/// `ExecutableField`: the resolved path and its version. The desktop cuts a long
/// path and shows it on hover; here the version moves under it.
private struct ExecutableField: View {
    let path: String?
    let version: String?

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                pathText.lineLimit(1)
                Spacer(minLength: 0)
                versionLabel.lineLimit(1)
            }
            VStack(alignment: .leading, spacing: 4) {
                pathText.fixedSize(horizontal: false, vertical: true)
                versionLabel
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 6).fill(Palette.muted.opacity(0.2)))
    }

    @ViewBuilder private var pathText: some View {
        if let path { Text(path).textStyle(.code(12)).foregroundStyle(Palette.fg) }
    }

    private var versionLabel: some View {
        HStack(spacing: 6) {
            Icon(.circleCheck, size: 14).foregroundStyle(Palette.emerald500).accessibilityHidden(true)
            Text(AgentCliText.executableVersion(version)).textStyle(.code(12)).foregroundStyle(Palette.t300)
        }
    }
}

/// `QuestionToolField`: the "Ask questions" switch and why its last change was refused.
private struct QuestionToolField: View {
    let isOn: Bool
    let error: String?
    let onChange: (Bool) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 16) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Ask questions").textStyle(TextStyle(size: 12)).foregroundStyle(Palette.fg)
                    Text("Claude confirms with multiple-choice questions. The run waits until you answer.")
                        .textStyle(TextStyle(size: 12, lineHeight: 1.5)).foregroundStyle(Palette.t300)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                SettingsSwitch(title: "Ask questions", isOn: isOn, action: onChange)
            }
            if let error { SettingsErrorLine(text: error) }
        }
    }
}

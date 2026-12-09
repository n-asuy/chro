import ChroDomain
import ChroServices
import SwiftUI

/// The session header's schedule chip (schedule-chip.tsx), left of the branch
/// chip, for a session an automation runs in: the schedule and the next run.
/// It opens the automation's settings and Run now / Pause / Resume as a system
/// menu (§22.4: the desktop's popovers of actions are menus on the phone).
/// Editing stays on the desktop, so its Edit… is not offered.
struct ScheduleChip: View {
    let automation: Automation
    let model: AutomationsModel
    let composer: any ComposerService

    var body: some View {
        Menu {
            Section {
                ForEach(details, id: \.label) { detail in
                    // A disabled item with a subtitle: the menu's way to show a value.
                    Button {} label: {
                        Text(detail.value)
                        Text(detail.label)
                    }
                    .disabled(true)
                }
            }
            Section {
                Button {
                    Task { await model.runNow(automation) }
                } label: {
                    Label("Run now", lucide: .play)
                }
                .disabled(automation.completed)
                if !automation.completed {
                    Button {
                        Task { await model.setEnabled(automation, !automation.enabled) }
                    } label: {
                        Label(automation.enabled ? "Pause" : "Resume", lucide: automation.enabled ? .pause : .play)
                    }
                }
            }
        } label: {
            chip
        }
        .task { await model.loadModels(from: composer) }
    }

    private var chip: some View {
        TimelineView(.everyMinute) { context in
            HStack(spacing: 6) {
                Icon(automation.enabled || automation.completed ? .clock : .pause, size: 12)
                Text(AutomationFormat.scheduleChipLabel(automation, now: context.date)).lineLimit(1).truncationMode(.tail)
                Icon(.chevronDown, size: 12).foregroundStyle(Palette.t400)
            }
            .textStyle(.chip)
            .foregroundStyle(Palette.fg)
            .padding(.horizontal, 10)
            .frame(height: 32)
            .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.border))
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .accessibilityElement(children: .ignore)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel("Schedule")
        .accessibilityValue(AutomationFormat.scheduleChipLabel(automation, now: .now))
        .accessibilityIdentifier("schedule-chip")
    }

    /// The popover's rows: Repeat, Next run, Agent, Location, Check (when there is one), Inbox.
    private var details: [(label: String, value: String)] {
        var rows: [(label: String, value: String)] = [
            ("Repeat", AutomationFormat.scheduleDetailLabel(automation.schedule, timezone: automation.timezone)),
            ("Next run", AutomationFormat.nextRunDetail(automation)),
            ("Agent", AutomationFormat.agentDetail(automation.agent, models: model.models)),
            ("Location", automation.useWorktree ? "Its own worktree" : "The working folder"),
        ]
        if let check = automation.precheckCommand { rows.append(("Check", check)) }
        rows.append(("Inbox", AutomationFormat.notifyLabel(automation.notify)))
        return rows
    }
}

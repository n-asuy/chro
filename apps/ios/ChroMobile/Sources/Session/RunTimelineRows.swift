import ChroDomain
import ChroServices
import SwiftUI

/// The rows an automation's runs add to the conversation (run-timeline-rows.tsx):
/// the line above each run, a run that failed before its turn, runs with
/// nothing to say folded into one row, and a skipped run inside that row.

/// The runs of the automation a conversation's session belongs to, oldest first,
/// with the timezone their times are read in.
struct RunTimelineRuns: Equatable {
    var runs: [AutomationRun]
    var timezone: TimeZone

    /// Nil for a session no automation runs in, or none of whose runs are known yet.
    init?(_ timeline: AutomationsModel.Timeline) {
        guard case .ready(let runs, let timezone) = timeline else { return nil }
        self.runs = runs
        self.timezone = timezone
    }
}

/// The thin line with the run's time and how it went.
struct RunDivider: View {
    let label: String

    var body: some View {
        HStack(spacing: 10) {
            Rectangle().fill(Palette.border).frame(height: 1)
            HStack(spacing: 5) {
                Icon(.clock, size: 12)
                Text(label).textStyle(TextStyle(size: 11.5)).lineLimit(1, accessibility: 2)
            }
            .layoutPriority(1)
            Rectangle().fill(Palette.border).frame(height: 1)
        }
        .foregroundStyle(Palette.t400)
        .padding(.vertical, 8)
        .padding(.horizontal, ConversationTimeline.gutter + 4)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityIdentifier("run-divider")
    }

    init(_ label: String) { self.label = label }

    init(run: AutomationRun, timezone: TimeZone, now: Date) {
        label = AutomationFormat.runDividerLabel(run, now: now, timezone: timezone)
    }
}

/// A run that failed before it could ask the agent anything.
struct FailedRunRow: View {
    let run: AutomationRun
    let timezone: TimeZone
    let now: Date

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Icon(.circleAlert, size: 14).foregroundStyle(Palette.destructive).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 3 }
            Text(AutomationFormat.failedRunLabel(run, now: now, timezone: timezone))
                .textStyle(TextStyle(size: 12.5))
                .foregroundStyle(Palette.t200)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 7)
        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(Palette.destructive.opacity(0.3)))
        .padding(.horizontal, ConversationTimeline.gutter + 4)
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("failed-run")
    }
}

/// The folded runs' row: the time they cover, what they came to, and the
/// chevron that unfolds them.
struct QuietRunsHeader: View {
    let runs: [AutomationRun]
    let timezone: TimeZone
    let now: Date
    let expanded: Bool
    let toggle: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            RunDivider(AutomationFormat.runRangeLabel(runs, now: now, timezone: timezone))
            Button(action: toggle) {
                HStack(spacing: 6) {
                    Icon(.archive, size: 12)
                    Text(AutomationFormat.quietRunsLabel(runs))
                        .textStyle(TextStyle(size: 12))
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Icon(.chevronDown, size: 12).rotationEffect(.degrees(expanded ? 180 : 0))
                }
                .foregroundStyle(Palette.t300)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .frame(minHeight: 32)
                .background(RoundedRectangle(cornerRadius: 7).fill(Palette.bg90))
                .contentShape(Rectangle())
            }
            .buttonStyle(PressableStyle())
            .padding(.horizontal, ConversationTimeline.gutter + 4)
            .padding(.bottom, 8)
            // The strip is 32pt tall; the row around it takes the touches of a 44pt target.
            .contentShape(Rectangle().inset(by: -6))
            .accessibilityLabel(AutomationFormat.quietRunsLabel(runs))
            .accessibilityValue(expanded ? "Expanded" : "Collapsed")
            .accessibilityHint(expanded ? "Fold these runs" : "Show these runs")
            .accessibilityIdentifier("quiet-runs")
        }
    }
}

/// A folded run that has no turn: when it was due and why it did not run.
struct SkippedRunRow: View {
    let run: AutomationRun
    let timezone: TimeZone
    let now: Date

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            RunDivider(run: run, timezone: timezone, now: now)
            Text(run.detail ?? AutomationFormat.quietRunsLabel([run]))
                .textStyle(TextStyle(size: 12))
                .foregroundStyle(Palette.t300)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, ConversationTimeline.gutter + 4)
                .padding(.bottom, 8)
                .accessibilityIdentifier("skipped-run")
        }
    }
}

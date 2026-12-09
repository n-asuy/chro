import ChroDomain
import Foundation

/// The paired desktop's scheduled automations (`/rpc/automations`, automation-client.ts).
/// The phone reads them, runs one now and pauses or resumes it; creating and
/// editing stay on the desktop.
public protocol AutomationsService: Sendable {
    /// Every automation, the quiet sessions and each session's latest run; nil
    /// when the desktop has no automations to offer (an older host refuses the routes).
    func automationList() async throws -> AutomationList?
    /// The automation with its runs, newest first.
    func automationDetail(id: String) async throws -> AutomationDetail
    func setAutomationEnabled(id: String, _ enabled: Bool) async throws -> Automation
    /// Runs it now, skipping the precheck.
    func runAutomationNow(id: String) async throws -> AutomationRun
    /// Marks every run of the automation read.
    func markAutomationRead(id: String) async throws -> Automation
}

extension ServiceError {
    /// A response that does not follow the automations contract: named in the logs, never shown as data.
    static func unreadable(_ path: String) -> ServiceError { .unavailable("Unexpected response from the desktop (\(path)).") }
}

/// A desktop applying every automation change and then losing its answer (`-ChroLoseAnswers`).
struct LostAnswerAutomations: AutomationsService {
    let base: any AutomationsService

    func automationList() async throws -> AutomationList? { try await base.automationList() }
    func automationDetail(id: String) async throws -> AutomationDetail { try await base.automationDetail(id: id) }
    func setAutomationEnabled(id: String, _ enabled: Bool) async throws -> Automation {
        try await LostAnswer.applied { try await base.setAutomationEnabled(id: id, enabled) }
    }
    func runAutomationNow(id: String) async throws -> AutomationRun { try await LostAnswer.applied { try await base.runAutomationNow(id: id) } }
    func markAutomationRead(id: String) async throws -> Automation { try await base.markAutomationRead(id: id) }
}

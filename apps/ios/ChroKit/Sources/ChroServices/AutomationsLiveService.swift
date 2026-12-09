import ChroAPI
import ChroDomain
import ChroLink
import Foundation

/// `/rpc/automations` of the paired desktop, the routes the desktop app calls
/// (automation-client.ts). Answers are parsed by `AutomationContract`: a field
/// that drifted is logged with its path and the call fails.
extension LiveWorkspace: AutomationsService {
    private static let automationsPath = ["rpc", "automations"]

    public func automationList() async throws -> AutomationList? {
        let request = RawRequest(path: RawRequest.path(Self.automationsPath))
        let response: RawResponse
        do {
            response = try await link().send(request)
        } catch let error as APIError {
            // A server from before automations: the dispatcher does not let phones reach the route.
            if error.code.rawValue == "forbidden" { return nil }
            throw Self.serviceError(error, method: .get)
        }
        if response.status == 403 || response.status == 404 { return nil }
        return try Self.parse(response, request) { try AutomationContract.list($0) }
    }

    public func automationDetail(id: String) async throws -> AutomationDetail {
        let request = RawRequest(path: RawRequest.path(Self.automationsPath + [id]))
        return try Self.parse(try await send(request), request) { try AutomationContract.detail($0) }
    }

    public func setAutomationEnabled(id: String, _ enabled: Bool) async throws -> Automation {
        let request = RawRequest(method: .patch, path: RawRequest.path(Self.automationsPath + [id]), body: Self.body(["enabled": enabled]))
        return try Self.parse(try await send(request), request) { try AutomationContract.automation($0) }
    }

    public func runAutomationNow(id: String) async throws -> AutomationRun {
        let request = RawRequest(method: .post, path: RawRequest.path(Self.automationsPath + [id, "run"]))
        return try Self.parse(try await send(request), request) { try AutomationContract.run($0) }
    }

    public func markAutomationRead(id: String) async throws -> Automation {
        let request = RawRequest(method: .post, path: RawRequest.path(Self.automationsPath + [id, "read"]))
        return try Self.parse(try await send(request), request) { try AutomationContract.automation($0) }
    }

    /// A 2xx answer read by the contract; an error answer throws its text, as the desktop shows it.
    private static func parse<T>(_ response: RawResponse, _ request: RawRequest, _ read: (JSONValue) throws -> T) throws -> T {
        let body = try successBody(response)
        do {
            return try read(try JSONDecoder().decode(JSONValue.self, from: body))
        } catch let error as AutomationContractError {
            Diagnostics.contract.error("\(request.method.rawValue, privacy: .public) \(request.path, privacy: .public): \(error.description, privacy: .public)")
            throw ServiceError.unreadable(request.path)
        } catch {
            Diagnostics.contract.error("\(request.method.rawValue, privacy: .public) \(request.path, privacy: .public): not JSON (\(body.count) bytes)")
            throw ServiceError.unreadable(request.path)
        }
    }
}

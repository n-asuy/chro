import ChroAPI
import ChroLink
import Foundation

/// `/rpc/cloud/*` of the paired desktop (lib/cloud-access-store.ts).
extension LiveWorkspace: CloudService {
    private struct StatusWire: Decodable {
        let configured: Bool
        let signedIn: Bool
        let busy: Bool
        let email: String?
        let error: String?
    }

    public func cloudStatus() async throws -> CloudStatus {
        let wire = try await json(StatusWire.self, RawRequest(path: "/rpc/cloud/status"))
        // A code from a newer desktop is still a sign-in that failed.
        let error = wire.error.map { CloudSignInError(rawValue: $0) ?? .failed }
        return CloudStatus(configured: wire.configured, signedIn: wire.signedIn, busy: wire.busy, email: wire.email, error: error)
    }

    public func startCloudSignIn() async throws { try await post("login") }
    public func cancelCloudSignIn() async throws { try await post("cancel") }
    public func signOutOfCloud() async throws { try await post("logout") }

    private struct WaitingWire: Decodable { let taskRunId: String }
    private struct ResolutionWire: Decodable {
        let outcome: String
        let conflicts: [String]
    }
    private struct ChoiceWire: Encodable {
        let taskRunId: String
        let choice: String
    }

    public func waitingCloudResult(sessionID: String) async throws -> CloudWaitingResult? {
        let request = RawRequest(path: RawRequest.path("rpc", "cloud", "sessions", sessionID, "waiting-result"))
        let response: RawResponse
        do {
            response = try await link().send(request)
        } catch let error as APIError {
            // A desktop from before phones could choose keeps the choice to itself.
            if error.code.rawValue == "forbidden" { return nil }
            throw Self.serviceError(error, method: .get)
        }
        if response.status == 403 || response.status == 404 { return nil }
        let body = try Self.successBody(response)
        do {
            return try APIDecoder.make().decode(WaitingWire?.self, from: body).map { CloudWaitingResult(taskRunID: $0.taskRunId) }
        } catch {
            throw ServiceError.unavailable("Unexpected response from the desktop (\(request.path)).")
        }
    }

    public func resolveCloudResult(sessionID: String, _ result: CloudWaitingResult, choice: CloudResultChoice) async throws -> CloudResolution {
        let body = Self.body(ChoiceWire(taskRunId: result.taskRunID, choice: choice.rawValue))
        let path = RawRequest.path("rpc", "cloud", "sessions", sessionID, "waiting-result", "resolution")
        let wire = try await json(ResolutionWire.self, RawRequest(method: .post, path: path, body: body))
        return CloudResolution(outcome: wire.outcome, conflicts: wire.conflicts)
    }

    private func post(_ action: String) async throws {
        _ = try Self.successBody(try await send(RawRequest(method: .post, path: RawRequest.path("rpc", "cloud", action))))
    }
}

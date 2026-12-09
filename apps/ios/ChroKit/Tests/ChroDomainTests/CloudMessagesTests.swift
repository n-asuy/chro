import ChroDomain
import Testing

/// lib/cloud-messages.test.ts, and every row of its table.
struct CloudMessagesTests {
    @Test(arguments: [
        ("Preparing cloud environment…", "Preparing cloud environment…"),
        ("Agent is running in Cloud.", "Agent is running in Cloud."),
        ("Cloud result imported into this session’s branch.", "Cloud result imported into this session’s branch."),
        ("Could not deliver cloud approval: gone", "Could not deliver the cloud approval. Sign in again and retry the turn."),
        ("This account cannot use cloud sessions", "This account cannot use cloud sessions. Check Access permissions and try signing in again."),
        ("Cloud sign-in expired. Sign in again.", "Cloud sign-in expired. Sign in again."),
        ("Sign in to Cloud first", "Sign in to Cloud first."),
        ("Cloud instance limit reached. Stop another cloud session and try again.", "Cloud instance limit reached. Stop another cloud session and try again."),
        ("Cannot reach cloud service: timed out", "Cannot reach the cloud service. Try again."),
        ("Cloud requires a Git repository; image attachments are not supported yet", "Cloud requires a Git repository; image attachments are not supported yet."),
        ("Cloud image attachments are not supported yet", "Cloud image attachments are not supported yet."),
        ("execution location cannot change after a session starts", "The execution location cannot change after a session starts."),
        ("Cloud repository upload failed (413)", "Could not upload the repository to Cloud. Sign in again and retry."),
        ("Cloud is not configured. Set CHRO_CLOUD_CONTROL_PLANE_URL and CHRO_CLOUD_ACCESS_AUDIENCE.",
         "Cloud is not configured. Check the control-plane URL and Access audience."),
        ("Cloud Access audience is missing", "Cloud is not configured. Check the control-plane URL and Access audience."),
        ("Configure CHRO_CLOUD_ACCESS_AUDIENCE", "Cloud is not configured. Check the control-plane URL and Access audience."),
        ("Cannot locate cloud configuration", "Cloud is not configured. Check the control-plane URL and Access audience."),
        ("Cloud transfer failed: fatal: the remote end hung up", "Could not exchange this session’s files with Cloud. Retry the turn."),
        ("This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it.",
         "This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it."),
        ("Choose what to do with the cloud result before sending another message",
         "Choose what to do with the cloud result before sending another message."),
        ("This agent runs only on this computer, not in Cloud", "This agent runs only on this computer, not in Cloud."),
        ("This session's files are with its cloud turn. Try again when the turn ends.",
         "This session’s files are with its cloud turn. Edit them when the turn ends."),
        ("Cloud provisioning took too long", "Cloud did not respond in time. Retry this session."),
        ("Cloud instance start timed out", "Cloud did not respond in time. Retry this session."),
        ("Cloud exploded", "Cloud execution failed. Retry the session or check your cloud configuration."),
        ("Unknown cloud run", "Cloud execution failed. Retry the session or check your cloud configuration."),
    ])
    func cloudStatusesAndErrorsReadAsTheDesktopShowsThem(raw: String, shown: String) {
        #expect(CloudMessages.localize(raw) == shown)
    }

    @Test(arguments: ["Agent executable missing", "Cloudflare answered 502", "The Cloud is down", "", "Unknown cloudy run"])
    func unrelatedDiagnosticsStay(raw: String) {
        #expect(CloudMessages.localize(raw) == raw)
    }

    /// `.` stops at a line break and `^` is the start of the whole message, as in the desktop's expressions.
    @Test func expressionsDoNotSpanLines() {
        #expect(CloudMessages.localize("Agent failed\nCloud") == "Agent failed\nCloud")
        #expect(CloudMessages.localize("Agent in Cloud\nrequest timed out") == "Agent in Cloud\nrequest timed out")
    }

    @Test func aFallbackReplacesWhatIsNotCloudText() {
        #expect(CloudMessages.localize("keychain unavailable", fallback: CloudText.signInFailed) == "Could not sign in to Cloud. Try signing in again.")
        #expect(CloudMessages.localize("Sign in to Cloud first", fallback: CloudText.signInFailed) == "Sign in to Cloud first.")
        #expect(["Cloud exploded"].map(CloudMessages.localize) == ["Cloud execution failed. Retry the session or check your cloud configuration."])
    }
}

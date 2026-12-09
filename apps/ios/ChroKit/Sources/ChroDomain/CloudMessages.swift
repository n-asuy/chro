import Foundation

/// The desktop's cloud wording (en.ts).
public enum CloudText {
    // Settings > Beta features.
    public static let title = "Cloud sessions"
    public static let description = "Run agents in the cloud and bring their work back to this computer."
    public static let unavailable = "Cloud sessions are not available in this build."
    public static let continueInBrowser = "Continue signing in in your browser."
    public static let signIn = "Sign in with browser"
    public static let signOut = "Sign out"
    public static let signedIn = "Signed in to Cloud."
    public static let retryConnection = "Retry connection"
    // How a sign-in ended.
    public static let signInCancelled = "Sign-in cancelled. Sign in again when you’re ready."
    public static let signInTimeout = "Sign-in timed out. Start again and finish signing in in your browser."
    public static let signInUnreachable = "Cannot reach the cloud service. Check your connection and try again."
    public static let signInFailed = "Could not sign in to Cloud. Try signing in again."
    public static let accountRefused = "This account cannot use cloud sessions. Check Access permissions and try signing in again."
    // Choosing where a session runs.
    public static let locationComputer = "This computer"
    public static let locationCloud = "Cloud"
    public static let defaultEnvironment = "Default environment"
    public static let workIn = "Work in"
    public static let signingIn = "Signing in…"
    public static let computerOnly = "This computer only"
    // The waiting cloud result (cloud-result-notice.tsx).
    public static let resultTitle = "Cloud result on hold"
    public static let resultDescription = "This session’s files changed while the turn ran in Cloud, so its result was not applied. Choose what to do with it before the next message."
    public static let resultMerge = "Merge"
    public static let resultMergeHint = "Combine the result with the changes made here"
    public static let resultReplace = "Use the result"
    public static let resultReplaceHint = "Replace the changes made here, which are saved to a Git ref"
    public static let resultKeep = "Keep the changes made here"
    public static let resultKeepHint = "Leave the result unapplied in its Git ref"
    public static func resultConflicts(_ count: Int) -> String { "Merged. \(count) files have conflicts to resolve:" }
    public static let resultDismiss = "Dismiss"
    public static let resultFailed = "Could not apply the choice. Try again."
}

/// lib/cloud-messages.ts. The desktop's server keeps its diagnostics in fixed
/// English; cloud-owned statuses and failures are worded for the reader when
/// they are shown, including replayed run logs.
public enum CloudMessages {
    /// The message as the desktop shows it; text that is not about Cloud stays.
    public static func localize(_ message: String) -> String {
        known(message) ?? message
    }

    /// As `localize(_:)`, with `fallback` in place of text that is not about Cloud.
    public static func localize(_ message: String, fallback: String) -> String {
        known(message) ?? fallback
    }

    private static func known(_ message: String) -> String? {
        let whole = NSRange(message.startIndex..., in: message)
        return table.first { $0.pattern.firstMatch(in: message, range: whole) != nil }?.text
    }

    private struct Entry {
        let pattern: NSRegularExpression
        let text: String

        init(_ pattern: String, _ text: String) {
            self.pattern = try! NSRegularExpression(pattern: pattern)
            self.text = text
        }
    }

    /// The first match wins, so the specific rows come before the general one.
    private static let table = [
        Entry("Preparing cloud environment", "Preparing cloud environment…"),
        Entry("Agent is running in Cloud", "Agent is running in Cloud."),
        Entry("Cloud result imported", "Cloud result imported into this session’s branch."),
        Entry("Could not deliver cloud approval", "Could not deliver the cloud approval. Sign in again and retry the turn."),
        Entry("This account cannot use cloud sessions", CloudText.accountRefused),
        Entry("Cloud sign-in expired", "Cloud sign-in expired. Sign in again."),
        Entry("Sign in to Cloud first", "Sign in to Cloud first."),
        Entry("Cloud instance limit", "Cloud instance limit reached. Stop another cloud session and try again."),
        Entry("Cannot reach cloud service", "Cannot reach the cloud service. Try again."),
        Entry("Cloud requires a Git repository", "Cloud requires a Git repository; image attachments are not supported yet."),
        Entry("Cloud image attachments", "Cloud image attachments are not supported yet."),
        Entry("execution location cannot change", "The execution location cannot change after a session starts."),
        Entry("Cloud repository upload failed", "Could not upload the repository to Cloud. Sign in again and retry."),
        Entry("Cloud transfer failed", "Could not exchange this session’s files with Cloud. Retry the turn."),
        Entry("files changed while the turn ran in Cloud",
              "This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it."),
        Entry("Choose what to do with the cloud result", "Choose what to do with the cloud result before sending another message."),
        Entry("runs only on this computer, not in Cloud", "This agent runs only on this computer, not in Cloud."),
        Entry("files are with its cloud turn", "This session’s files are with its cloud turn. Edit them when the turn ends."),
        Entry("Cloud.*(?:not configured|audience is missing)|Configure CHRO_CLOUD_ACCESS_AUDIENCE|Cannot locate cloud configuration",
              "Cloud is not configured. Check the control-plane URL and Access audience."),
        Entry("Cloud.*(?:timed out|took too long)", "Cloud did not respond in time. Retry this session."),
        Entry(#"^Cloud\b|^Unknown cloud\b"#, "Cloud execution failed. Retry the session or check your cloud configuration."),
    ]
}

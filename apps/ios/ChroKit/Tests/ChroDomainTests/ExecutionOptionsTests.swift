import ChroDomain
import Testing

/// execution-options-controls.test.tsx and use-session-execution-options.ts.
struct ExecutionOptionsTests {
    private func checkouts(_ search: String) -> [CheckoutMode] {
        PickerSearch.rows(CheckoutMode.allCases, matching: search, by: \.label)
    }

    private func locations(_ search: String) -> [ExecutionLocation] {
        PickerSearch.rows(ExecutionLocation.allCases, matching: search, by: \.searchText)
    }

    @Test func rowsInTheDesktopsOrderAndWords() {
        #expect(checkouts("").map(\.label) == ["Worktree", "Current checkout"])
        #expect(locations("").map(\.label) == ["This computer", "Cloud"])
        #expect(ExecutionLocation.computer.detail == nil)
        #expect(ExecutionLocation.cloud.detail == "Default environment")
    }

    /// agent-runtime-options.ts `runsInCloud`: the cloud image carries these CLIs.
    @Test func onlyTheAgentsTheCloudImageCarriesRunInCloud() {
        #expect(AgentKind.allCases.filter(\.runsInCloud) == [.claudeCode, .codex, .pi])
    }

    /// execution-options-controls.tsx: Cloud is offered disabled, with the reason, to an agent that runs only here.
    @Test func cloudNamesTheAgentThatCannotGoThere() {
        #expect(ExecutionLocation.cloud.detail(for: .claudeCode) == "Default environment")
        #expect(ExecutionLocation.cloud.detail(for: .hermes) == "Hermes: This computer only")
        #expect(ExecutionLocation.computer.detail(for: .hermes) == nil)
        #expect(ExecutionLocation.cloud.isOffered(to: .codex))
        #expect(!ExecutionLocation.cloud.isOffered(to: .antigravity))
        #expect(ExecutionLocation.computer.isOffered(to: .antigravity))
    }

    /// single-agent-session.tsx: with Cloud chosen, the model list keeps the runtimes Cloud can run.
    @Test func cloudKeepsTheModelsOfAgentsItCanRun() {
        let models = [
            ModelOption(label: "Opus", value: "Opus", agent: .claudeCode, description: "", efforts: [], supportsFastSpeed: false),
            ModelOption(label: "Hermes default", value: "Hermes default", agent: .hermes, description: "", efforts: [], supportsFastSpeed: false),
            ModelOption(label: "pi model", value: "pi model", agent: .pi, description: "", efforts: [], supportsFastSpeed: false),
        ]
        #expect(ExecutionLocation.cloud.offered(models).map(\.label) == ["Opus", "pi model"])
        #expect(ExecutionLocation.computer.offered(models) == models)
    }

    @Test func checkoutFollowsTheWorktreeChoice() {
        #expect(CheckoutMode(useWorktree: true) == .worktree)
        #expect(CheckoutMode(useWorktree: false) == .currentCheckout)
        #expect(CheckoutMode.allCases.map(\.usesWorktree) == [true, false])
    }

    @Test func searchIgnoresCaseAndSurroundingSpace() {
        #expect(checkouts("  CURRENT ") == [.currentCheckout])
        #expect(checkouts("e") == [.worktree, .currentCheckout])
        #expect(checkouts("\n") == [.worktree, .currentCheckout])
        #expect(checkouts("no-match-123").isEmpty)
    }

    @Test func locationsMatchTheirSecondaryText() {
        #expect(locations("Default environment") == [.cloud])
        #expect(locations("cloud default") == [.cloud])
        #expect(locations("computer") == [.computer])
        #expect(locations("no-match-123").isEmpty)
    }

    @Test func branchesMatchByName() {
        let names = ["main", "ch/Add-Stock", "release"]
        #expect(PickerSearch.rows(names, matching: "add-", by: \.self) == ["ch/Add-Stock"])
        #expect(PickerSearch.rows(names, matching: "", by: \.self) == names)
    }

    /// Cloud counts only while it is available (single-agent-session.tsx).
    @Test func theChosenLocationCountsOnlyWhileCloudIsAvailable() {
        #expect(ExecutionLocation.cloud.effective(cloudEnabled: true) == .cloud)
        #expect(ExecutionLocation.cloud.effective(cloudEnabled: false) == .computer)
        #expect(ExecutionLocation.computer.effective(cloudEnabled: true) == .computer)
    }

    /// A chosen branch that still exists stays; otherwise the checked-out one is the base.
    @Test func theBaseBranchDefaultsToTheCheckedOutOne() {
        #expect(BaseBranch.resolve(previous: nil, branches: ["trunk", "dev"], current: "trunk") == "trunk")
        #expect(BaseBranch.resolve(previous: "dev", branches: ["trunk", "dev"], current: "trunk") == "dev")
        #expect(BaseBranch.resolve(previous: "gone", branches: ["trunk", "dev"], current: "trunk") == "trunk")
        #expect(BaseBranch.resolve(previous: "gone", branches: ["trunk"], current: nil) == "gone")
        #expect(BaseBranch.resolve(previous: nil, branches: [], current: nil) == nil)
    }
}

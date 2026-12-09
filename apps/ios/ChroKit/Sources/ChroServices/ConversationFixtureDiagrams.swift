import ChroAPI
import ChroDomain
import Foundation

/// A hand-made conversation whose replies draw Mermaid diagrams, and a note that does.
enum DiagramReplies {
    static let sessionID = DockFixtureCheckouts.Run.images
    static let notePath = "docs/restock-flow.md"

    /// As many as a long design discussion holds.
    static let many = (1...20).map { number in
        """
        ### Step \(number)

        ```mermaid
        graph TD
          A[Receive order \(number)] --> B{In stock?}
          B -->|yes| C[Ship from shelf \(number)]
          B -->|no| D[Restock]
          D --> B
        ```
        """
    }
    .joined(separator: "\n\n")

    static let sequence = """
    The counter asks the ledger:

    ```mermaid
    sequenceDiagram
      accTitle: Counting a shelf
      participant C as 棚カウンター
      participant L as Ledger
      C->>L: GET /stock?sku=A1
      L-->>C: 12 on hand
      C->>L: adjust(-2)
    ```

    - In a list:

      ```mermaid
      pie title Stock by warehouse
        "Yokohama" : 62
        "Osaka" : 38
      ```

    > ```mermaid
    > stateDiagram-v2
    >   [*] --> Counted
    >   Counted --> Reconciled
    > ```
    """

    static let failing = """
    This one has a mistake:

    ```mermaid
    graph TD
      A --> --> B
    ```

    And code stays code:

    ```ts
    const diagram = "mermaid";
    ```

    The flow is written down in [the note](\(notePath)).
    """

    static let closing = """
    ```mermaid
    flowchart LR
      accTitle: Restock flow
      A[Count] --> B{Below minimum?}
      B -->|yes| C[(Order)]
      B -->|no| A
    ```
    """

    /// What a sent turn writes: prose, a diagram, and more prose.
    static let streamed = """
    Here is the flow as it stands:

    ```mermaid
    graph TD
      accTitle: Streamed flow
      S[Scan] --> T{Matches?}
      T -->|yes| U[Close]
      T -->|no| S
    ```

    The scan repeats until it matches.

    Nothing else changed.
    """

    static let note = """
    # Restock flow

    The order of the steps:

    ```mermaid
    graph TD
      accTitle: Restock note
      A[Count] --> B[Order]
      B --> C[Receive]
    ```

    A draft that does not parse yet:

    ```mermaid
    graph TD
      A --> --> B
    ```

    End of the note.
    """

    static let conversation: SessionConversation = {
        var t = ConversationCapture.Transcript(sessionID)
        t.turn("Draw every step of the restock flow.")
        t.add(.assistantMessage(many))
        t.turn("How does a count reach the ledger?")
        t.add(.assistantMessage(sequence))
        t.turn("Is anything unfinished?")
        t.add(.assistantMessage(failing))
        t.turn("Show the whole flow.")
        t.add(.assistantMessage(closing))
        return SessionConversation(sessionID: sessionID, entries: t.entries, branchStatus: SessionBranchStatus(targetBranch: "main"),
                                   runtime: RuntimeChoice(agent: .claudeCode, model: "Haiku 5.5"), hasRun: true)
    }()
}

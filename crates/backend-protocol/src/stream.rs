use crate::{PatchDocument, StreamFrame};

#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// First document state of a (re)connection.
    Snapshot(PatchDocument),
    /// Document state after applying a live patch.
    Update(PatchDocument),
    /// A non-patch frame (stdout/stderr/session id/user prompt/ui event).
    Frame(StreamFrame),
    /// The producing run signalled completion.
    Finished,
    /// A problem worth showing: a connection the client will retry, or a
    /// stream-level failure the server reported before closing (a run whose
    /// worktree is gone, say). A later `Snapshot`/`Update` supersedes it.
    Disconnected(String),
}

/// Turn an `http://host:port` base into its `ws://` equivalent.
pub fn websocket_base(base_url: &str) -> String {
    if let Some(rest) = base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        base_url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn websocket_base_rewrites_the_scheme() {
        assert_eq!(
            websocket_base("http://127.0.0.1:4300"),
            "ws://127.0.0.1:4300"
        );
        assert_eq!(websocket_base("https://example:1"), "wss://example:1");
        assert_eq!(websocket_base("ws://already"), "ws://already");
    }
}

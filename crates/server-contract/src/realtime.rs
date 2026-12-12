use serde::{Deserialize, Serialize};

/// - `HeadMoved`: this worktree's HEAD commit may have changed.
/// - `RefsChanged`: some ref changed (another branch moved, a remote-tracking
///   ref was fetched, a branch was created or deleted).
/// - `IndexChanged` / `OperationChanged`: this worktree's index, or an
///   in-progress rebase/merge.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GitStateKind {
    HeadMoved,
    RefsChanged,
    IndexChanged,
    OperationChanged,
    /// A kind a newer server reports; consumers treat it as relevant.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "channel", rename_all = "snake_case")]
pub enum RepoEventPayload {
    Files {
        #[serde(skip_serializing_if = "Option::is_none")]
        paths: Option<Vec<String>>,
    },
    Git {
        kinds: Vec<GitStateKind>,
        /// The full names of the refs behind `RefsChanged`; `None` when the
        /// change cannot be attributed to single refs (match any filter).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        refs: Option<Vec<String>>,
    },
    Resync,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoEventFrame {
    #[serde(rename = "type")]
    pub frame_type: RepoEventFrameType,
    pub payload: RepoEventPayload,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RepoEventFrameType {
    RepoEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoEventStream(pub RepoEventFrame);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_frames_match_the_original_tags() {
        let repo = RepoEventFrame {
            frame_type: RepoEventFrameType::RepoEvent,
            payload: RepoEventPayload::Git {
                kinds: vec![GitStateKind::HeadMoved],
                refs: None,
            },
        };
        assert_eq!(
            serde_json::to_value(repo).unwrap(),
            serde_json::json!({
                "type": "repo_event",
                "payload": {"channel": "git", "kinds": ["headMoved"]}
            })
        );
    }

    #[test]
    fn ref_changes_name_their_refs_and_unknown_kinds_survive() {
        let frame: RepoEventFrame = serde_json::from_value(serde_json::json!({
            "type": "repo_event",
            "payload": {
                "channel": "git",
                "kinds": ["refsChanged", "stashChanged"],
                "refs": ["refs/heads/ch/a1"]
            }
        }))
        .unwrap();
        assert_eq!(
            frame.payload,
            RepoEventPayload::Git {
                kinds: vec![GitStateKind::RefsChanged, GitStateKind::Unknown],
                refs: Some(vec!["refs/heads/ch/a1".into()]),
            }
        );
    }
}

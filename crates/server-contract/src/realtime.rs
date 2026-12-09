use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserQuery {
    pub url: Option<String>,
    pub headless: Option<bool>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserInboundFrame {
    Navigate {
        url: String,
    },
    Back,
    Forward,
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        clicks: Option<u32>,
    },
    Type {
        text: String,
    },
    Key {
        key: String,
        #[serde(default)]
        modifiers: Option<i64>,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    SwitchTab {
        target_id: String,
    },
    NewTab {
        #[serde(default)]
        url: Option<String>,
    },
    CloseTab {
        target_id: String,
    },
    Resize {
        width: u32,
        height: u32,
    },
    ListTabs,
    Ping,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScreencastMetadata {
    #[serde(rename = "offsetTop", default)]
    pub offset_top: f64,
    #[serde(rename = "pageScaleFactor", default = "one")]
    pub page_scale_factor: f64,
    #[serde(rename = "deviceWidth", default)]
    pub device_width: f64,
    #[serde(rename = "deviceHeight", default)]
    pub device_height: f64,
    #[serde(rename = "scrollOffsetX", default)]
    pub scroll_offset_x: f64,
    #[serde(rename = "scrollOffsetY", default)]
    pub scroll_offset_y: f64,
}

const fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageState {
    pub target_id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TabInfo {
    #[serde(rename = "targetId")]
    pub target_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserOutboundFrame {
    Ready {
        session_id: String,
    },
    Frame {
        data: String,
        metadata: ScreencastMetadata,
    },
    State {
        state: PageState,
    },
    Tabs {
        tabs: Vec<TabInfo>,
    },
    Error {
        message: String,
    },
}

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

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserStream {
    pub inbound: BrowserInboundFrame,
    pub outbound: BrowserOutboundFrame,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoEventStream(pub RepoEventFrame);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_and_repo_frames_match_the_original_tags() {
        assert_eq!(
            serde_json::to_value(BrowserInboundFrame::Resize {
                width: 1280,
                height: 800,
            })
            .unwrap(),
            serde_json::json!({"type": "resize", "width": 1280, "height": 800})
        );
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

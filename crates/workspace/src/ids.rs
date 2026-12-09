//! Typed identifiers. Each is a `Uuid` newtype so a project id can never be
//! passed where a tab id is expected.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Mint a fresh random id.
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(
    /// Identifies one workspace window.
    WorkspaceId
);
id_type!(
    /// Identifies a project (a repository root) within a workspace.
    ProjectId
);
id_type!(
    /// Identifies a tab in the tab manager.
    TabId
);
id_type!(
    /// Identifies a leaf in the persistent pane tree.
    PaneId
);
id_type!(
    /// Identifies an internal split in the persistent pane tree.
    SplitId
);
id_type!(
    /// Identifies a chat session (one agent conversation).
    ChatSessionId
);
id_type!(
    /// Identifies a terminal pane instance.
    TerminalId
);
id_type!(
    /// Identifies a browser pane instance.
    BrowserViewId
);

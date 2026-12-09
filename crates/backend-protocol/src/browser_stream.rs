use server_contract::{PageState, ScreencastMetadata, TabInfo};

#[derive(Debug, Clone, PartialEq)]
pub enum BrowserStreamEvent {
    Connecting,
    Connected {
        reconnected: bool,
    },
    Frame {
        data: String,
        metadata: ScreencastMetadata,
    },
    State(PageState),
    Tabs(Vec<TabInfo>),
    Error(String),
    Disconnected(String),
}

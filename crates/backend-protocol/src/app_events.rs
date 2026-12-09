use server_contract::LogEntry;

#[derive(Debug, Clone, PartialEq)]
pub enum AppEventStreamEvent {
    Connected { reconnected: bool },
    Entry(LogEntry),
    Disconnected(String),
}

//! What shared UI reports as developer events (`Runtime::developer_event`):
//! never typed text, only shortcuts, navigation keys, clicks and routes.

/// Whether a key press is recorded: modified keys and navigation keys, but
/// no modifier alone and no plain typing.
pub fn recordable_key(key: &str, modified: bool) -> bool {
    if matches!(
        key,
        "shift" | "alt" | "control" | "ctrl" | "cmd" | "meta" | "fn"
    ) {
        return false;
    }
    modified
        || matches!(
            key,
            "escape" | "tab" | "enter" | "up" | "down" | "left" | "right"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shortcuts_and_navigation_keys_are_recorded() {
        assert!(recordable_key("enter", false));
        assert!(recordable_key("q", true));
        assert!(!recordable_key("a", false));
        assert!(!recordable_key("日本語", false));
        assert!(!recordable_key("shift", true));
    }
}

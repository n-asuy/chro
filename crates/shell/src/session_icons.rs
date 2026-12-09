//! The session icon vocabulary and shared native rendering.
use gpui::prelude::*;
use gpui::{px, svg, Rgba, Svg};
pub const STORAGE_KEY: &str = "workspace-layout:session-icons:v1";
pub const DEFAULT_ICON: &str = "chat";
pub const NAMES: [&str; 48] = [
    "agent", "search", "pencil", "shield", "flask", "book", "box", "chat", "eye", "bolt",
    "terminal", "globe", "code", "server", "database", "cloud", "phone", "monitor", "browser",
    "branch", "bug", "rocket", "chart", "coin", "cart", "mail", "calendar", "music", "camera",
    "image", "map", "home", "building", "people", "user", "heart", "star", "flag", "leaf", "sun",
    "moon", "key", "lock", "gift", "coffee", "gamepad", "puzzle", "wrench",
];
pub fn resolve(value: Option<&str>) -> &str {
    value
        .filter(|name| NAMES.contains(name))
        .unwrap_or(DEFAULT_ICON)
}
pub fn render(value: Option<&str>, size: f32, color: Rgba) -> Svg {
    svg()
        .path(format!("icons/session/{}.svg", resolve(value)))
        .size(px(size))
        .text_color(color)
        .flex_none()
}
pub fn asset(path: &str) -> Option<&'static [u8]> {
    match path {
        "icons/session-card/question.svg" => Some(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M8.75 9a3.25 3.25 0 1 1 4.6 2.96c-.83.37-1.35 1.03-1.35 1.94v.6"/><circle cx="12" cy="18.1" r="1.25" fill="currentColor" stroke="none"/></svg>"#),
        "icons/session/agent.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/agent.svg")),
        "icons/session/search.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/search.svg")),
        "icons/session/pencil.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/pencil.svg")),
        "icons/session/shield.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/shield.svg")),
        "icons/session/flask.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/flask.svg")),
        "icons/session/book.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/book.svg")),
        "icons/session/box.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/box.svg")),
        "icons/session/chat.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/chat.svg")),
        "icons/session/eye.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/eye.svg")),
        "icons/session/bolt.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/bolt.svg")),
        "icons/session/terminal.svg" => {
            Some(include_bytes!("../../../apps/desktop/assets/icons/session/terminal.svg"))
        }
        "icons/session/globe.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/globe.svg")),
        "icons/session/code.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/code.svg")),
        "icons/session/server.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/server.svg")),
        "icons/session/database.svg" => {
            Some(include_bytes!("../../../apps/desktop/assets/icons/session/database.svg"))
        }
        "icons/session/cloud.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/cloud.svg")),
        "icons/session/phone.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/phone.svg")),
        "icons/session/monitor.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/monitor.svg")),
        "icons/session/browser.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/browser.svg")),
        "icons/session/branch.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/branch.svg")),
        "icons/session/bug.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/bug.svg")),
        "icons/session/rocket.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/rocket.svg")),
        "icons/session/chart.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/chart.svg")),
        "icons/session/coin.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/coin.svg")),
        "icons/session/cart.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/cart.svg")),
        "icons/session/mail.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/mail.svg")),
        "icons/session/calendar.svg" => {
            Some(include_bytes!("../../../apps/desktop/assets/icons/session/calendar.svg"))
        }
        "icons/session/music.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/music.svg")),
        "icons/session/camera.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/camera.svg")),
        "icons/session/image.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/image.svg")),
        "icons/session/map.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/map.svg")),
        "icons/session/home.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/home.svg")),
        "icons/session/building.svg" => {
            Some(include_bytes!("../../../apps/desktop/assets/icons/session/building.svg"))
        }
        "icons/session/people.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/people.svg")),
        "icons/session/user.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/user.svg")),
        "icons/session/heart.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/heart.svg")),
        "icons/session/star.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/star.svg")),
        "icons/session/flag.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/flag.svg")),
        "icons/session/leaf.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/leaf.svg")),
        "icons/session/sun.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/sun.svg")),
        "icons/session/moon.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/moon.svg")),
        "icons/session/key.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/key.svg")),
        "icons/session/lock.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/lock.svg")),
        "icons/session/gift.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/gift.svg")),
        "icons/session/coffee.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/coffee.svg")),
        "icons/session/gamepad.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/gamepad.svg")),
        "icons/session/puzzle.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/puzzle.svg")),
        "icons/session/wrench.svg" => Some(include_bytes!("../../../apps/desktop/assets/icons/session/wrench.svg")),
        _ => None,
    }
}
fn read_enabled(state: &serde_json::Map<String, serde_json::Value>) -> bool {
    state
        .get(STORAGE_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}
static VISIBILITY: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);
pub fn enabled(state: &serde_json::Map<String, serde_json::Value>) -> bool {
    VISIBILITY
        .lock()
        .expect("session icon preference")
        .unwrap_or_else(|| read_enabled(state))
}
pub fn toggle(state: &serde_json::Map<String, serde_json::Value>) -> bool {
    let mut chosen = VISIBILITY.lock().expect("session icon preference");
    let next = !chosen.unwrap_or_else(|| read_enabled(state));
    *chosen = Some(next);
    next
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vocabulary_has_48_unique_names_and_complete_drawings() {
        assert_eq!(NAMES.len(), 48);
        assert_eq!(
            NAMES
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            48
        );
        for name in NAMES {
            let bytes = asset(&format!("icons/session/{name}.svg")).unwrap();
            let source = std::str::from_utf8(bytes).unwrap();
            assert!(source.contains("stroke-width=\"1.4\""));
            assert!(source.contains("<path d="));
        }
    }
    #[test]
    fn missing_unknown_and_prototype_names_are_neutral() {
        for name in [
            None,
            Some(""),
            Some("unknown"),
            Some("constructor"),
            Some("toString"),
        ] {
            assert_eq!(resolve(name), "chat");
        }
        assert_eq!(resolve(Some("rocket")), "rocket");
    }
    #[test]
    fn visibility_defaults_on_and_ignores_invalid_values() {
        let mut state = serde_json::Map::new();
        assert!(read_enabled(&state));
        state.insert(STORAGE_KEY.into(), serde_json::json!("false"));
        assert!(read_enabled(&state));
        state.insert(STORAGE_KEY.into(), serde_json::json!(false));
        assert!(!read_enabled(&state));
    }
}

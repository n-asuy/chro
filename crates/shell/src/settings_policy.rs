//! Pure decisions shared by settings and onboarding surfaces.

use ui_core::i18n::TranslationKey as T;

pub fn normalize_tool_version(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v').trim_end_matches([',', ')']);
        let mut parts = word.split('.');
        let major = parts.next()?;
        let minor = parts.next()?;
        let patch = parts.next()?.split(['-', '+']).next()?;
        [major, minor, patch]
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| word.to_owned())
    })
}

pub fn narrow_settings(pane_width: f32) -> bool {
    pane_width < 768.0
}

pub fn history_loader_copy(loading: bool, failed: bool) -> T {
    match (loading, failed) {
        (true, _) => T::LoadingEarlierMessages,
        (false, true) => T::ConversationHistoryRetry,
        (false, false) => T::LoadEarlierMessages,
    }
}

#[derive(Clone, Copy)]
pub enum PreviewCopyState {
    Loading,
    Failed,
    Empty,
}

pub fn session_preview_copy(state: PreviewCopyState) -> T {
    match state {
        PreviewCopyState::Loading => T::SessionPreviewLoading,
        PreviewCopyState::Failed => T::SessionPreviewError,
        PreviewCopyState::Empty => T::SessionPreviewEmpty,
    }
}

pub fn beta_copy(key: &str, offered: bool) -> Option<(T, T)> {
    if !offered {
        return None;
    }
    match key {
        "session_references_popover" => {
            Some((T::BetaTaskReferencesTitle, T::BetaTaskReferencesDescription))
        }
        "edge_toolbar" => Some((T::BetaEdgeToolbarTitle, T::BetaEdgeToolbarDescription)),
        crate::remote_hosts::BETA_KEY => {
            Some((T::BetaRemoteHostsTitle, T::BetaRemoteHostsDescription))
        }
        _ => None,
    }
}

pub const PROJECT_PRESETS: [&str; 9] = [
    "neutral", "red", "orange", "amber", "green", "teal", "blue", "purple", "pink",
];
pub fn preset_color(name: &str, dark: bool) -> Option<u32> {
    let index = PROJECT_PRESETS.iter().position(|value| *value == name)?;
    Some(if dark {
        [
            0x9aa1ac, 0xe0736c, 0xe08d4e, 0xd9b04c, 0x6cba72, 0x58b6ad, 0x6f9be2, 0xa086e0,
            0xdd82b1,
        ][index]
    } else {
        [
            0x8b919c, 0xd25c55, 0xd2793a, 0xc99e38, 0x5aa860, 0x45a49b, 0x5b87d6, 0x8a6ad2,
            0xcf6d9e,
        ][index]
    })
}

pub fn hsv_to_hex(h: f32, s: f32, v: f32) -> String {
    let channel = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 60.0) % 6.0;
        ((v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(5.0),
        channel(3.0),
        channel(1.0)
    )
}

pub fn project_field_color(x: f32, y: f32, saturation: f32) -> String {
    hsv_to_hex(
        x.clamp(0.0, 1.0) * 360.0,
        0.3 + saturation.clamp(10.0, 100.0) / 100.0 * 0.45,
        0.92 - y.clamp(0.0, 1.0) * 0.62,
    )
}

pub fn worktree_modified_time(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|date| {
            date.with_timezone(&chrono::Local)
                .format("%Y/%m/%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_owned())
}

pub const DEV_FLAG_OVERRIDES_KEY: &str = "chro:dev-flag-overrides";

pub fn read_dev_flag_overrides(
    value: Option<&serde_json::Value>,
) -> std::collections::BTreeMap<String, bool> {
    value
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_bool().map(|value| (key.clone(), value)))
        .collect()
}

pub fn effective_flag(
    server_enabled: bool,
    opted_out: bool,
    debug_override: Option<bool>,
    debug_build: bool,
) -> bool {
    if debug_build {
        if let Some(value) = debug_override {
            return value;
        }
    }
    server_enabled && !opted_out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_previews_use_the_original_reply_copy_in_both_locales() {
        use ui_core::i18n::Locale;
        for (state, en, ja) in [
            (
                PreviewCopyState::Loading,
                "Loading reply…",
                "返信を読み込み中…",
            ),
            (
                PreviewCopyState::Failed,
                "Couldn't load the reply",
                "返信を読み込めませんでした",
            ),
            (
                PreviewCopyState::Empty,
                "No reply yet",
                "まだ返信はありません",
            ),
        ] {
            let key = session_preview_copy(state);
            assert_eq!(Locale::En.original_text(key), en);
            assert_eq!(Locale::Ja.original_text(key), ja);
        }
    }

    #[test]
    fn history_retry_copy_tracks_failed_loading_and_normal_states() {
        assert_eq!(
            history_loader_copy(false, true),
            T::ConversationHistoryRetry
        );
        assert_eq!(history_loader_copy(true, true), T::LoadingEarlierMessages);
        assert_eq!(history_loader_copy(true, false), T::LoadingEarlierMessages);
        assert_eq!(history_loader_copy(false, false), T::LoadEarlierMessages);
    }

    #[test]
    fn navigation_uses_the_pane_width_and_switches_below_768_pixels() {
        assert!(narrow_settings(480.0));
        assert!(narrow_settings(767.9));
        assert!(!narrow_settings(768.0));
        assert!(!narrow_settings(1280.0));
    }

    #[test]
    fn development_forces_override_opt_out_and_release_ignores_them() {
        assert!(effective_flag(false, false, Some(true), true));
        assert!(effective_flag(true, true, Some(true), true));
        assert!(!effective_flag(true, false, Some(false), true));
        assert!(!effective_flag(false, false, None, true));
        assert!(!effective_flag(false, false, Some(true), false));
        let value = serde_json::json!({"good":false,"bad":"yes","on":true});
        let decoded = read_dev_flag_overrides(Some(&value));
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.get("good"), Some(&false));
        assert_eq!(
            read_dev_flag_overrides(Some(&serde_json::to_value(&decoded).unwrap())),
            decoded
        );
        assert!(read_dev_flag_overrides(None).is_empty());
    }

    #[test]
    fn tool_versions_normalize_cli_prefixes_and_existing_v() {
        assert_eq!(
            normalize_tool_version("git version 2.43.0"),
            Some("2.43.0".into())
        );
        assert_eq!(
            normalize_tool_version("codex-cli 0.162.1"),
            Some("0.162.1".into())
        );
        assert_eq!(
            normalize_tool_version("v1.2.3-beta.1"),
            Some("1.2.3-beta.1".into())
        );
        assert_eq!(normalize_tool_version("unavailable"), None);
    }
    #[test]
    fn beta_allowlist_hides_unknown_and_unoffered_flags() {
        assert!(beta_copy("session_references_popover", true).is_some());
        assert!(beta_copy("session_references_popover", false).is_none());
        assert!(beta_copy("unfinished", true).is_none());
    }
    #[test]
    fn field_and_saturation_use_the_soft_project_color_band() {
        assert_eq!(hsv_to_hex(0.0, 1.0, 1.0), "#ff0000");
        assert_eq!(hsv_to_hex(120.0, 1.0, 1.0), "#00ff00");
        assert_eq!(hsv_to_hex(240.0, 1.0, 1.0), "#0000ff");
        assert_eq!(hsv_to_hex(0.0, 0.0, 0.5), "#808080");
        assert_eq!(project_field_color(0.0, 0.0, 100.0), "#eb3b3b");
        assert_eq!(preset_color("red", false), Some(0xd25c55));
        assert_eq!(preset_color("red", true), Some(0xe0736c));
    }
}

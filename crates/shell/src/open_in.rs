//! The "Open in" model: the applications a workspace can be opened in on
//! each platform, their stored ids, labels and icons, the persisted
//! selection and how a failed handoff is described. The host launches them
//! (`Interaction::open_external`).

use serde_json::{Map, Value};
use ui_core::host::Platform;

pub const STORAGE_KEY: &str = "workspace-layout:open-in-app:v1";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenInAppId {
    #[default]
    FileManager,
    Cursor,
    Zed,
    Obsidian,
    Cmux,
    Terminal,
    Iterm2,
    Powershell,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenInIconId {
    Cmux,
    Cursor,
    FileExplorer,
    Finder,
    Iterm2,
    Obsidian,
    Powershell,
    Terminal,
    Zed,
}

#[cfg(test)]
impl OpenInIconId {
    pub const ALL: [Self; 9] = [
        Self::Cmux,
        Self::Cursor,
        Self::FileExplorer,
        Self::Finder,
        Self::Iterm2,
        Self::Obsidian,
        Self::Powershell,
        Self::Terminal,
        Self::Zed,
    ];

    pub const fn asset_name(self) -> &'static str {
        match self {
            Self::Cmux => "cmux",
            Self::Cursor => "cursor",
            Self::FileExplorer => "file-explorer",
            Self::Finder => "finder",
            Self::Iterm2 => "iterm2",
            Self::Obsidian => "obsidian",
            Self::Powershell => "powershell",
            Self::Terminal => "terminal",
            Self::Zed => "zed",
        }
    }
}

impl OpenInAppId {
    pub const fn storage_value(self) -> &'static str {
        match self {
            Self::FileManager => "file-manager",
            Self::Cursor => "cursor",
            Self::Zed => "zed",
            Self::Obsidian => "obsidian",
            Self::Cmux => "cmux",
            Self::Terminal => "terminal",
            Self::Iterm2 => "iterm2",
            Self::Powershell => "powershell",
        }
    }

    pub fn from_storage(value: &str) -> Option<Self> {
        match value {
            "file-manager" => Some(Self::FileManager),
            "cursor" => Some(Self::Cursor),
            "zed" => Some(Self::Zed),
            "obsidian" => Some(Self::Obsidian),
            "cmux" => Some(Self::Cmux),
            "terminal" => Some(Self::Terminal),
            "iterm2" => Some(Self::Iterm2),
            "powershell" => Some(Self::Powershell),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenInOption {
    pub id: OpenInAppId,
    pub label: &'static str,
    pub icon: OpenInIconId,
}

impl OpenInOption {
    pub fn display_label(self, locale: ui_core::i18n::Locale) -> &'static str {
        if locale == ui_core::i18n::Locale::Ja {
            match self.label {
                "Terminal" => return "ターミナル",
                "File Explorer" => return "エクスプローラー",
                "File Manager" => return "ファイルマネージャー",
                _ => {}
            }
        }
        self.label
    }
}

/// The applications a workspace opens in on `platform`; none on the web,
/// which has no local applications.
pub fn options(platform: Platform) -> Vec<OpenInOption> {
    match platform {
        Platform::Mac => vec![
            option(OpenInAppId::FileManager, "Finder", OpenInIconId::Finder),
            option(OpenInAppId::Cursor, "Cursor", OpenInIconId::Cursor),
            option(OpenInAppId::Zed, "Zed", OpenInIconId::Zed),
            option(OpenInAppId::Obsidian, "Obsidian", OpenInIconId::Obsidian),
            option(OpenInAppId::Cmux, "cmux", OpenInIconId::Cmux),
            option(OpenInAppId::Terminal, "Terminal", OpenInIconId::Terminal),
            option(OpenInAppId::Iterm2, "iTerm2", OpenInIconId::Iterm2),
        ],
        Platform::Windows => vec![
            option(
                OpenInAppId::FileManager,
                "File Explorer",
                OpenInIconId::FileExplorer,
            ),
            option(OpenInAppId::Cursor, "Cursor", OpenInIconId::Cursor),
            option(OpenInAppId::Zed, "Zed", OpenInIconId::Zed),
            option(OpenInAppId::Obsidian, "Obsidian", OpenInIconId::Obsidian),
            option(
                OpenInAppId::Powershell,
                "PowerShell",
                OpenInIconId::Powershell,
            ),
        ],
        Platform::Linux => vec![
            option(
                OpenInAppId::FileManager,
                "File Manager",
                OpenInIconId::FileExplorer,
            ),
            option(OpenInAppId::Cursor, "Cursor", OpenInIconId::Cursor),
            option(OpenInAppId::Zed, "Zed", OpenInIconId::Zed),
            option(OpenInAppId::Obsidian, "Obsidian", OpenInIconId::Obsidian),
        ],
        Platform::Web => Vec::new(),
    }
}

const fn option(id: OpenInAppId, label: &'static str, icon: OpenInIconId) -> OpenInOption {
    OpenInOption { id, label, icon }
}

pub fn read(ui_state: &Map<String, Value>, platform: Platform) -> OpenInAppId {
    ui_state
        .get(STORAGE_KEY)
        .and_then(Value::as_str)
        .and_then(OpenInAppId::from_storage)
        .filter(|selected| {
            options(platform)
                .iter()
                .any(|option| option.id == *selected)
        })
        .unwrap_or_default()
}

/// The selected application, else the platform's first; `None` where
/// nothing opens workspaces.
pub fn selected_option(selected: OpenInAppId, platform: Platform) -> Option<OpenInOption> {
    let options = options(platform);
    options
        .iter()
        .find(|option| option.id == selected)
        .or_else(|| options.first())
        .copied()
}

pub fn error_description(
    label: &str,
    error: &str,
    locale: ui_core::i18n::Locale,
    platform: Platform,
) -> String {
    use ui_core::i18n::TranslationKey as T;
    if error.contains("ExitStatus") || error.contains("failed with") {
        let system = if platform == Platform::Mac {
            "macOS"
        } else {
            locale.original_text(T::WorkspaceSystem)
        };
        return locale
            .original_text(T::WorkspaceOpenInHandoffFailed)
            .replace("{system}", system)
            .replace("{app}", label);
    }
    if locale == ui_core::i18n::Locale::Ja {
        match error.strip_prefix("i/o error: ").unwrap_or(error) {
            "The workspace path must be absolute." => {
                return "ワークスペースのパスは絶対パスで指定してください。".into()
            }
            "That Open in option is not available on Windows." => {
                return format!("Windows では {label} で開けません。")
            }
            "That Open in option is not available on Linux." => {
                return format!("Linux では {label} で開けません。")
            }
            _ => {}
        }
    }
    if error.encode_utf16().count() <= 180 {
        return error.into();
    }
    let mut length = 0;
    let prefix = error
        .chars()
        .take_while(|ch| {
            length += ch.len_utf16();
            length <= 177
        })
        .collect::<String>();
    format!("{prefix}...")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_errors_explain_the_recovery_and_limit_other_messages() {
        assert_eq!(
            error_description(
                "Editor",
                "The workspace path must be absolute.",
                ui_core::i18n::Locale::Ja,
                Platform::Mac
            ),
            "ワークスペースのパスは絶対パスで指定してください。"
        );
        let description = error_description(
            "Editor",
            "Open in failed with exit status: 1",
            ui_core::i18n::Locale::En,
            Platform::Mac,
        );
        assert!(description.contains("Open it from Editor directly."));
        assert!(description.contains("macOS"));
        assert_eq!(
            error_description(
                "Editor",
                &"x".repeat(181),
                ui_core::i18n::Locale::En,
                Platform::Mac
            )
            .len(),
            180
        );
        assert!(error_description(
            "Editor",
            "ExitStatus(1)",
            ui_core::i18n::Locale::Ja,
            Platform::Windows
        )
        .contains("直接開いて"));
    }

    #[test]
    fn persisted_selection_rejects_unknown_and_unavailable_values() {
        let mut state = Map::new();
        state.insert(STORAGE_KEY.into(), Value::String("cursor".into()));
        assert_eq!(read(&state, Platform::Mac), OpenInAppId::Cursor);
        state.insert(STORAGE_KEY.into(), Value::String("iterm2".into()));
        assert_eq!(read(&state, Platform::Windows), OpenInAppId::FileManager);
        state.insert(STORAGE_KEY.into(), Value::String("made-up".into()));
        assert_eq!(read(&state, Platform::Mac), OpenInAppId::FileManager);
    }

    #[test]
    fn selected_option_falls_back_to_the_platform_default() {
        let fallback = selected_option(OpenInAppId::Powershell, Platform::Mac).unwrap();
        assert_eq!(fallback.id, OpenInAppId::FileManager);
        let chosen = selected_option(OpenInAppId::Powershell, Platform::Windows).unwrap();
        assert_eq!(chosen.id, OpenInAppId::Powershell);
        assert!(selected_option(OpenInAppId::FileManager, Platform::Web).is_none());
    }
}

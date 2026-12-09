//! `chro settings`: the app's settings by name. Open windows are told to
//! reload them, so a change shows at once, as one made in the app does.

use axum::{
    extract::{Path, State},
    Json,
};
use config::settings::{self as registry, Kind, Setting, SettingError, SETTINGS};
use runtime::Runtime;
use server_contract::operator::api::{SetSetting, SettingKind, SettingList, SettingView};

use super::{V1Error, V1Result, V1};
use crate::AppState;

fn kind(kind: &Kind) -> SettingKind {
    match kind {
        Kind::Bool => SettingKind::Bool,
        Kind::Integer { min, max } => SettingKind::Integer {
            min: *min,
            max: *max,
        },
        Kind::Number { min, max } => SettingKind::Number {
            min: *min,
            max: *max,
        },
        Kind::Choice(choices) => SettingKind::Choice {
            choices: choices.iter().map(|c| c.to_string()).collect(),
        },
        Kind::Text { nullable } => SettingKind::Text {
            nullable: *nullable,
        },
    }
}

fn view(setting: &Setting, config: &config::Config) -> SettingView {
    SettingView {
        key: setting.key.to_string(),
        kind: kind(&setting.kind),
        value: setting.value(config),
        default: setting.default_value(),
        help: setting.help.to_string(),
    }
}

impl From<SettingError> for V1Error {
    fn from(err: SettingError) -> Self {
        match err {
            SettingError::Unknown(_) => V1Error::new(
                server_contract::operator::ErrorCode::NotFound,
                err.to_string(),
            )
            .with_next("chro settings list"),
            SettingError::Invalid { .. } => V1Error::invalid(err.to_string()),
        }
    }
}

pub(crate) async fn list(State(state): State<AppState>) -> V1Result<SettingList> {
    let config = state.runtime().current_config().await;
    Ok(V1(SettingList {
        settings: SETTINGS
            .iter()
            .map(|setting| view(setting, &config))
            .collect(),
    }))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> V1Result<SettingView> {
    let setting = registry::find(&key)?;
    Ok(V1(view(setting, &state.runtime().current_config().await)))
}

pub(crate) async fn update(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<SetSetting>,
) -> V1Result<SettingView> {
    let setting = registry::find(&key)?;
    // Validate against the current file first, so a refused value never
    // reaches the save.
    let mut candidate = state.runtime().current_config().await;
    setting.apply(&mut candidate, body.value.as_deref())?;
    let value = body.value;
    let saved = state
        .runtime()
        .update_config(|config| {
            setting
                .apply(config, value.as_deref())
                .expect("validated against the same setting above");
        })
        .await?;
    if setting.key == "worktrees.archived_limit_gb" {
        // A lower limit takes effect now, not at the next scheduled pass.
        state.runtime().archived_worktree_limit().wake();
    }
    state
        .runtime()
        .events()
        .emit_ui_event(log_types::UiEventKind::SettingsChanged, None);
    Ok(V1(view(setting, &saved)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use server_contract::operator::ErrorCode;

    fn set(value: Option<&str>) -> Json<SetSetting> {
        Json(SetSetting {
            value: value.map(str::to_string),
        })
    }

    #[tokio::test]
    async fn a_setting_changes_saves_and_resets() {
        let app = crate::test_support::app().await;
        let V1(changed) = update(
            State(app.state.clone()),
            Path("editor.font_size".into()),
            set(Some("20")),
        )
        .await
        .unwrap();
        assert_eq!(changed.value, serde_json::json!(20));
        assert_eq!(changed.default, serde_json::json!(15));
        assert_eq!(
            app.state.runtime().current_config().await.editor.font_size,
            20
        );

        let V1(reset) = update(
            State(app.state.clone()),
            Path("editor.font_size".into()),
            set(None),
        )
        .await
        .unwrap();
        assert_eq!(reset.value, reset.default);
    }

    #[tokio::test]
    async fn refused_values_and_unknown_keys_change_nothing() {
        let app = crate::test_support::app().await;
        let before = app.state.runtime().current_config().await.editor.font_size;
        let refused = update(
            State(app.state.clone()),
            Path("editor.font_size".into()),
            set(Some("99")),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(refused.0.code, ErrorCode::InvalidRequest);
        assert_eq!(
            app.state.runtime().current_config().await.editor.font_size,
            before
        );
        let unknown = show(State(app.state.clone()), Path("github_token".into()))
            .await
            .err()
            .unwrap();
        assert_eq!(unknown.0.code, ErrorCode::NotFound);
    }

    #[tokio::test]
    async fn the_list_covers_every_setting_with_its_type() {
        let app = crate::test_support::app().await;
        let V1(list) = list(State(app.state.clone())).await.unwrap();
        assert_eq!(list.settings.len(), SETTINGS.len());
        let theme = list
            .settings
            .iter()
            .find(|s| s.key == "appearance.theme")
            .unwrap();
        assert_eq!(
            theme.kind,
            SettingKind::Choice {
                choices: vec!["system".into(), "light".into(), "dark".into()]
            }
        );
    }
}

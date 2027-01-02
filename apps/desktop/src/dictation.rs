//! The process's speech engine, which the host's media adapter
//! and the edge window share.
use speech_to_text::{Dictation, RemoteSttConfig};
use std::sync::{Arc, OnceLock};

pub fn engine() -> Arc<Dictation> {
    static ENGINE: OnceLock<Arc<Dictation>> = OnceLock::new();
    Arc::clone(ENGINE.get_or_init(|| {
        let root = model_root(
            &settings::app_data_dir(),
            &settings::server_database_path(),
            settings::isolated_server_config_path().is_some(),
        );
        let engine = Dictation::new(
            &root,
            std::env::current_exe().unwrap_or_default(),
            crate::updater::native_pack_config(&speech_to_text::model::engine_directory(&root))
                .expect("the compiled native pack trust is valid"),
        );
        if let Err(error) = initialize(&engine, &settings::app_data_dir(), environment_config()) {
            tracing::warn!("Using on-device dictation: {error}");
        }
        Arc::new(engine)
    }))
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

pub fn env_override_active() -> bool {
    variable("CHRO_STT_URL").is_some()
}

fn environment_config() -> Option<RemoteSttConfig> {
    env_override_active().then(|| RemoteSttConfig {
        url: variable("CHRO_STT_URL").unwrap_or_default(),
        api_key: variable("CHRO_STT_API_KEY"),
        model: variable("CHRO_STT_MODEL"),
    })
}

fn initialize(
    engine: &Dictation,
    profile: &std::path::Path,
    override_config: Option<RemoteSttConfig>,
) -> anyhow::Result<()> {
    if override_config.is_some() {
        return engine.set_remote(override_config);
    }
    let settings = settings::DictationSettings::load_in(profile)?;
    apply_settings(engine, &settings, None)
}

/// The host supplies the credential after startup. Never send audio to a
/// protected endpoint while its credential is unavailable.
pub fn apply_settings(
    engine: &Dictation,
    settings: &settings::DictationSettings,
    api_key: Option<String>,
) -> anyhow::Result<()> {
    use settings::DictationEndpointConfig::*;
    let config = match &settings.endpoint {
        OnDevice => None,
        Remote {
            url,
            model,
            has_api_key,
        } => {
            let key = api_key.filter(|key| !key.trim().is_empty());
            if *has_api_key && key.is_none() {
                None
            } else {
                Some(RemoteSttConfig {
                    url: url.clone(),
                    model: model.clone(),
                    api_key: if *has_api_key { key } else { None },
                })
            }
        }
    };
    engine.set_remote(config)
}

/// Normal launches reuse the shared model; explicit profiles stay isolated.
fn model_root(
    app_data: &std::path::Path,
    database: &std::path::Path,
    isolated: bool,
) -> std::path::PathBuf {
    if isolated {
        app_data.to_path_buf()
    } else {
        database.parent().unwrap_or(app_data).to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_placement_shares_normal_data_but_keeps_isolated_profiles_separate() {
        use std::path::Path;
        let app = Path::new("/profile");
        let db = Path::new("/shared/chro/db.sqlite");
        assert_eq!(model_root(app, db, false), Path::new("/shared/chro"));
        assert_eq!(model_root(app, db, true), app);
    }

    #[test]
    fn profile_uses_the_key_only_when_requested() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Dictation::new(
            dir.path(),
            "chro".into(),
            crate::updater::native_pack_config(dir.path()).unwrap(),
        );
        let remote = |has_api_key| settings::DictationEndpointConfig::Remote {
            url: "ssh://box:80".into(),
            model: Some("tiny".into()),
            has_api_key,
        };
        let mut prefs = settings::DictationSettings::update_in(dir.path(), |prefs| {
            prefs.endpoint = remote(false)
        })
        .unwrap();
        initialize(&engine, dir.path(), None).unwrap();
        assert_eq!(
            engine.remote_config().unwrap().model.as_deref(),
            Some("tiny")
        );
        prefs.endpoint = remote(true);
        apply_settings(&engine, &prefs, None).unwrap();
        assert!(!engine.is_remote());
        apply_settings(&engine, &prefs, Some("value".into())).unwrap();
        assert_eq!(
            engine.remote_config().unwrap().api_key.as_deref(),
            Some("value")
        );
        apply_settings(&engine, &settings::DictationSettings::default(), None).unwrap();
        assert!(!engine.is_remote());
    }

    #[test]
    fn override_precedes_profile_even_when_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Dictation::new(
            dir.path(),
            "chro".into(),
            crate::updater::native_pack_config(dir.path()).unwrap(),
        );
        settings::DictationSettings::update_in(dir.path(), |prefs| {
            prefs.endpoint = settings::DictationEndpointConfig::Remote {
                url: "ssh://profile:80".into(),
                model: None,
                has_api_key: false,
            };
        })
        .unwrap();
        let mut config = RemoteSttConfig {
            url: "invalid".into(),
            model: None,
            api_key: None,
        };
        assert!(initialize(&engine, dir.path(), Some(config.clone())).is_err());
        assert!(!engine.is_remote());
        config.url = "ssh://override:80".into();
        initialize(&engine, dir.path(), Some(config.clone())).unwrap();
        assert_eq!(engine.remote_config(), Some(config));
    }
}

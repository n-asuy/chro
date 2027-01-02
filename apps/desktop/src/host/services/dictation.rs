//! One credential store and serialized preference updates across windows.
use crate::{dictation, host::DesktopServices};
use futures::lock::Mutex;
use settings::{DictationEndpointConfig as Config, DictationSettings};
use shell::{dictation_control::*, shell::host::ShellHost};
use speech_to_text::{Dictation, RemoteSttConfig};
use std::{cell::RefCell, rc::Rc};
use ui_core::host::{HostError, HostFuture};

#[derive(Clone)]
struct Control {
    app: gpui::AsyncApp,
    services: Rc<DesktopServices>,
    endpoint: Rc<RefCell<Config>>,
    writer: Rc<Mutex<()>>,
}

fn io(error: anyhow::Error) -> HostError {
    HostError::Io(error.to_string())
}

pub(crate) fn install_dictation(cx: &mut gpui::App) {
    let endpoint = DictationSettings::load().unwrap_or_default().endpoint;
    let control = Control {
        app: cx.to_async(),
        services: DesktopServices::global(cx),
        endpoint: Rc::new(RefCell::new(endpoint.clone())),
        writer: Rc::default(),
    };
    ShellHost::install_dictation(cx, Rc::new(control.clone()));
    // The engine already initialized unprotected endpoints, including isolated profiles.
    if dictation::env_override_active() || settings::isolated_app_data_dir().is_some() {
        return;
    }
    if let Config::Remote {
        ref url,
        has_api_key: true,
        ..
    } = endpoint
    {
        let url = url.clone();
        cx.spawn(async move |_| {
            let _guard = control.writer.lock().await;
            if *control.endpoint.borrow() != endpoint {
                return;
            }
            let result = async {
                RemoteSttConfig::validate_url(&url).map_err(io)?;
                let key = control.read(&url).await?;
                dictation::apply_settings(
                    &dictation::engine(),
                    &DictationSettings {
                        endpoint,
                        ..Default::default()
                    },
                    Some(key),
                )
                .map_err(io)
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(%error,"Could not restore dictation credential");
            }
        })
        .detach();
    }
}

fn credential(url: &str) -> Result<String, HostError> {
    if settings::isolated_app_data_dir().is_some() {
        return Err(HostError::Unsupported);
    }
    Ok(settings::dictation_token_key(url))
}

fn save_endpoint(profile: &std::path::Path, endpoint: Config) -> anyhow::Result<DictationSettings> {
    DictationSettings::update_in(profile, |prefs| prefs.endpoint = endpoint)
}

impl Control {
    async fn read(&self, url: &str) -> Result<String, HostError> {
        let name = credential(url)?;
        let stored = self
            .app
            .update(|cx| cx.read_credentials(&name))
            .await
            .map_err(io)?;
        settings::read_dictation_token(stored).map_err(io)
    }

    fn save(&self, remote: Option<(String, Option<String>, KeyUpdate)>) -> HostFuture<()> {
        let this = self.clone();
        Box::pin(async move {
            let _guard = this.writer.lock().await;
            if dictation::env_override_active() {
                return Err(HostError::Unsupported);
            }
            let (endpoint, key) = if let Some((url, model, update)) = remote {
                let url = url.trim().to_owned();
                RemoteSttConfig::validate_url(&url).map_err(io)?;
                let saved = this.preferences().saved_key(&url);
                let key = match update {
                    KeyUpdate::Replace(key) if !key.trim().is_empty() => {
                        let name = credential(&url)?;
                        this.app
                            .update(|cx| cx.write_credentials(&name, "owner", key.as_bytes()))
                            .await
                            .map_err(io)?;
                        Some(key)
                    }
                    KeyUpdate::Clear => {
                        let name = credential(&url)?;
                        this.app
                            .update(|cx| cx.delete_credentials(&name))
                            .await
                            .map_err(io)?;
                        None
                    }
                    _ if saved => Some(this.read(&url).await?),
                    _ => None,
                };
                (
                    Config::Remote {
                        url,
                        model,
                        has_api_key: key.is_some(),
                    },
                    key,
                )
            } else {
                (Config::OnDevice, None)
            };
            let prefs = this
                .app
                .background_executor()
                .spawn(
                    async move { save_endpoint(&settings::app_data_dir(), endpoint).map_err(io) },
                )
                .await?;
            *this.endpoint.borrow_mut() = prefs.endpoint.clone();
            dictation::apply_settings(&dictation::engine(), &prefs, key).map_err(io)
        })
    }
}

impl DictationControlHost for Control {
    fn preferences(&self) -> Preferences {
        let endpoint = match self.endpoint.borrow().clone() {
            Config::OnDevice => Endpoint::OnDevice,
            Config::Remote {
                url,
                model,
                has_api_key,
            } => Endpoint::Remote {
                url,
                model,
                has_api_key,
            },
        };
        Preferences {
            endpoint,
            env_override_url: std::env::var("CHRO_STT_URL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            remote_active: dictation::engine().is_remote(),
        }
    }
    fn probe(
        &self,
        url: String,
        model: Option<String>,
        api_key: Option<String>,
        use_saved_key: bool,
    ) -> HostFuture<RemoteCheckResult> {
        let this = self.clone();
        Box::pin(async move {
            RemoteSttConfig::validate_url(&url).map_err(io)?;
            let api_key = if use_saved_key {
                if !this.preferences().saved_key(&url) {
                    return Err(HostError::Unsupported);
                }
                Some(this.read(&url).await?)
            } else {
                api_key
            };
            this.services
                .transport
                .run(move |_, _| {
                    Box::pin(async move {
                        let result = Dictation::probe_remote(&RemoteSttConfig {
                            url,
                            model,
                            api_key,
                        })
                        .await
                        .map_err(io)?;
                        Ok(RemoteCheckResult {
                            latency_ms: result.latency_ms,
                            detail: result.detail,
                        })
                    })
                })
                .await
        })
    }
    fn save_on_device(&self) -> HostFuture<()> {
        self.save(None)
    }
    fn save_remote(&self, url: String, model: Option<String>, update: KeyUpdate) -> HostFuture<()> {
        self.save(Some((url, model, update)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyless_profile_switches_without_a_model_or_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let engine = Dictation::new(
            profile,
            "chro".into(),
            crate::updater::native_pack_config(profile).unwrap(),
        );
        for url in ["http://example.com/v1", "ssh://box:8791"] {
            let remote = Config::Remote {
                url: url.into(),
                model: None,
                has_api_key: false,
            };
            let prefs = save_endpoint(profile, remote.clone()).unwrap();
            assert_eq!(
                DictationSettings::load_in(profile).unwrap().endpoint,
                remote
            );
            dictation::apply_settings(&engine, &prefs, None).unwrap();
            assert_eq!(engine.status().model, speech_to_text::ModelState::Installed);
            assert_eq!(engine.remote_config().unwrap().url, url);
            let prefs = save_endpoint(profile, Config::OnDevice).unwrap();
            dictation::apply_settings(&engine, &prefs, None).unwrap();
            assert!(!engine.is_remote());
            assert_eq!(
                DictationSettings::load_in(profile).unwrap().endpoint,
                Config::OnDevice
            );
        }
    }
}

//! One desktop operator for every window. Only the supervisor holds a live
//! attachment. Candidate probes run on the transport thread without publishing
//! credentials, and only a confirmed switch writes the platform keychain.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use backend_client::{Attachment, Endpoint};
use settings::{BackendEndpointConfig, BackendSettings};
use shell::backend_control::{
    BackendDrain, BackendHost, BackendLogs, BackendPreferences, BackendStatus, BackendStop,
    QuitScope, RemoteCheck, RemoteEndpoint, RemoteRoute, RunLocation,
};
use shell::shell::host::ShellHost;
use ui_core::host::{HostError, HostFuture};

use super::supervisor::Command;
use crate::host::DesktopServices;

struct DesktopBackend {
    app: gpui::AsyncApp,
    services: Rc<DesktopServices>,
    preferences: Rc<RefCell<BackendPreferences>>,
}

pub(crate) fn install_backend(cx: &mut gpui::App, settings: BackendSettings) {
    // The menu bar icon appears with the stored choice from the first frame.
    crate::windowing::set_menu_bar_visible(settings.show_in_menu_bar);
    // Isolated profiles retain the shell's unattached host and parity previews.
    if settings::isolated_app_data_dir().is_some() {
        return;
    }
    let backend = DesktopBackend {
        app: cx.to_async(),
        services: DesktopServices::global(cx),
        preferences: Rc::new(RefCell::new(preferences(&settings))),
    };
    ShellHost::install_backend(cx, Rc::new(backend));
}

fn preferences(settings: &BackendSettings) -> BackendPreferences {
    BackendPreferences {
        location: match &settings.endpoint {
            BackendEndpointConfig::Local => RunLocation::ThisMac,
            BackendEndpointConfig::Remote { url } => RunLocation::Remote(RemoteEndpoint {
                url: url.clone(),
                route: if settings.extra.get("remote_route").and_then(|v| v.as_str())
                    == Some("ssh_tunnel")
                {
                    RemoteRoute::SshTunnel
                } else {
                    RemoteRoute::Tailscale
                },
            }),
        },
        quit_behavior: settings.quit_behavior,
        start_at_login: settings.start_backend_at_login,
        show_in_menu_bar: settings.show_in_menu_bar,
        prevent_sleep: settings.prevent_sleep_while_running,
    }
}

fn set_location(settings: &mut BackendSettings, location: RunLocation) {
    settings.endpoint = match location {
        RunLocation::ThisMac => BackendEndpointConfig::Local,
        RunLocation::Remote(remote) => {
            settings
                .extra
                .insert("remote_route".into(), serde_json::json!(remote.route));
            BackendEndpointConfig::Remote { url: remote.url }
        }
    };
}

fn set_options(settings: &mut BackendSettings, options: BackendPreferences) {
    settings.quit_behavior = options.quit_behavior;
    settings.start_backend_at_login = options.start_at_login;
    settings.show_in_menu_bar = options.show_in_menu_bar;
    settings.prevent_sleep_while_running = options.prevent_sleep;
}

pub(crate) fn sync_login(settings: &BackendSettings) -> anyhow::Result<()> {
    #[cfg(all(target_os = "macos", not(test)))]
    if settings::isolated_app_data_dir().is_none() {
        let dirs = directories::BaseDirs::new()
            .ok_or_else(|| anyhow::anyhow!("Missing home directory"))?;
        settings::sync_backend_launch_agent(
            &dirs.home_dir().join("Library/LaunchAgents"),
            &std::env::current_exe()?,
            settings.start_backend_at_login && settings.endpoint == BackendEndpointConfig::Local,
        )?;
    }
    #[cfg(any(not(target_os = "macos"), test))]
    let _ = settings;
    Ok(())
}

fn io(error: anyhow::Error) -> HostError {
    HostError::Io(error.to_string())
}

impl DesktopBackend {
    fn save(&self, edit: impl FnOnce(&mut BackendSettings) + Send + 'static) -> HostFuture<()> {
        let cache = self.preferences.clone();
        let executor = self.app.background_executor().clone();
        Box::pin(async move {
            let saved = executor
                .spawn(async move {
                    let settings =
                        BackendSettings::update_in(&settings::app_data_dir(), edit).map_err(io)?;
                    let login = sync_login(&settings);
                    Ok::<_, HostError>((preferences(&settings), login))
                })
                .await?;
            *cache.borrow_mut() = saved.0;
            saved.1.map_err(io)
        })
    }

    fn probe(&self, url: String, token: String) -> HostFuture<RemoteCheck> {
        self.services.transport.run(move |_, _| {
            Box::pin(async move {
                let start = Instant::now();
                let health = Attachment::probe_remote(&url, &token).await.map_err(io)?;
                Ok(RemoteCheck {
                    latency_ms: Some(
                        u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
                    ),
                    authenticated: true,
                    version: health.version.unwrap_or_default(),
                    compatible: true,
                })
            })
        })
    }

    fn interrupt(&self, restart: bool) -> HostFuture<BackendStop> {
        let broker = &self.services.process.broker;
        let ready = restart.then(|| broker.next_ready());
        let response = if restart && broker.stopped_status().is_some() {
            broker.start_stopped();
            Box::pin(async { Ok(BackendStop::default()) }) as HostFuture<BackendStop>
        } else {
            broker.command(|reply| Command::Stop { restart, reply })
        };
        Box::pin(async move {
            let result = response.await?;
            if let Some(ready) = ready {
                ready.await?;
            }
            Ok(result)
        })
    }
}

impl BackendHost for DesktopBackend {
    fn status(&self) -> HostFuture<Option<BackendStatus>> {
        let broker = &self.services.process.broker;
        if let Some(status) = broker.stopped_status() {
            return Box::pin(async move { Ok(Some(status)) });
        }
        let response = broker.command(Command::Status);
        Box::pin(async move { response.await.map(Some) })
    }

    fn drain(&self) -> HostFuture<BackendDrain> {
        self.services.process.broker.command(Command::Drain)
    }

    fn stop(&self) -> HostFuture<BackendStop> {
        self.interrupt(false)
    }

    fn restart_now(&self) -> HostFuture<BackendStop> {
        self.interrupt(true)
    }

    fn logs(&self) -> HostFuture<BackendLogs> {
        self.services.process.broker.command(Command::Logs)
    }

    fn reveal_logs(&self) -> HostFuture<()> {
        if self.preferences().location != RunLocation::ThisMac {
            return Box::pin(async { Err(HostError::Unsupported) });
        }
        let status = self.status();
        let app = self.app.clone();
        Box::pin(async move {
            let status = status.await?.ok_or(HostError::Disconnected)?;
            if !status.is_local() || status.log_path.is_empty() {
                return Err(HostError::Unsupported);
            }
            app.update(|cx| cx.reveal_path(std::path::Path::new(&status.log_path)));
            Ok(())
        })
    }

    fn preferences(&self) -> BackendPreferences {
        self.preferences.borrow().clone()
    }

    fn set_preferences(&self, options: BackendPreferences) -> HostFuture<()> {
        // A stale window must never switch the endpoint as a side effect.
        self.save(move |settings| set_options(settings, options))
    }

    fn verify_remote(&self, endpoint: RemoteEndpoint, token: String) -> HostFuture<RemoteCheck> {
        self.probe(endpoint.url, token)
    }

    fn switch_location(&self, location: RunLocation, token: Option<String>) -> HostFuture<()> {
        let save = self.save({
            let location = location.clone();
            move |settings| set_location(settings, location)
        });
        let process = self.services.process.clone();
        let app = self.app.clone();
        let candidate = match location {
            RunLocation::ThisMac => None,
            RunLocation::Remote(remote) => {
                let token = token.unwrap_or_default();
                let check = self.probe(remote.url.clone(), token.clone());
                Some((remote.url, token, check))
            }
        };
        Box::pin(async move {
            let endpoint = match candidate {
                None => Endpoint::Local,
                Some((url, token, check)) => {
                    check.await?;
                    app.update(|cx| {
                        settings::store_backend_token(&url, &token, |key, user, bytes| {
                            cx.write_credentials(key, user, bytes)
                        })
                    })
                    .await
                    .map_err(io)?;
                    Endpoint::Remote { url, token }
                }
            };
            save.await?;
            let ready = process.broker.next_ready();
            process.broker.switch(endpoint, process.metrics.clone());
            ready.await
        })
    }

    fn prepare_quit(&self, scope: QuitScope) -> HostFuture<()> {
        Box::pin(async move {
            crate::windowing::prepare_backend_quit(scope);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_round_trip_without_changing_location_from_a_stale_window() {
        let mut settings = BackendSettings::default();
        assert_eq!(preferences(&settings), BackendPreferences::default());
        let remote = RunLocation::Remote(RemoteEndpoint {
            url: "https://example.test".into(),
            route: RemoteRoute::SshTunnel,
        });
        set_location(&mut settings, remote.clone());
        let options = BackendPreferences {
            quit_behavior: settings::QuitBehavior::KeepRunning,
            start_at_login: true,
            show_in_menu_bar: false,
            prevent_sleep: false,
            ..Default::default()
        };
        set_options(&mut settings, options.clone());
        assert_eq!(settings.quit_behavior, settings::QuitBehavior::KeepRunning);
        assert!(!settings.show_in_menu_bar && !settings.prevent_sleep_while_running);
        assert_eq!(
            preferences(&settings),
            BackendPreferences {
                location: remote,
                ..options
            }
        );
        set_location(&mut settings, RunLocation::ThisMac);
        assert_eq!(preferences(&settings).location, RunLocation::ThisMac);
    }
}

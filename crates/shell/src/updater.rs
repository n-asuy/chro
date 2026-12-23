//! The update flow as shared UI presents it: what the title bar and
//! settings show, and how host results move it. Checking, downloading,
//! verifying and installing are the host's (`Lifecycle::CheckUpdate`,
//! `DownloadUpdate`, `InstallUpdate`); results arrive as `update_status`.

use serde::{Deserialize, Serialize};

/// Operation name of the host results this module applies.
pub const UPDATE_STATUS: &str = "update_status";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRelease {
    pub version: String,
    pub release_notes: Option<String>,
    pub download_url: String,
    pub signature: String,
    /// Signed emergency controls. They are only acted on after manifest
    /// signature verification.
    pub disabled: bool,
    pub allow_downgrade: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum UpdateView {
    Hidden,
    Checking,
    Available(UpdateRelease),
    Downloading {
        version: String,
        percent: f64,
    },
    Downloaded {
        version: String,
    },
    Installing {
        version: String,
    },
    Error {
        message: String,
        version: Option<String>,
    },
    Disabled,
}

pub fn action_tooltip(view: &UpdateView, locale: ui_core::i18n::Locale) -> String {
    use ui_core::i18n::TranslationKey as T;
    let (key, version) = match view {
        UpdateView::Available(release) => (T::UpdateAvailableTitle, release.version.as_str()),
        UpdateView::Downloaded { version } | UpdateView::Installing { version } => {
            (T::UpdateDownloadedTitle, version.as_str())
        }
        UpdateView::Downloading { version, .. } => (T::UpdateAvailableTitle, version.as_str()),
        UpdateView::Error { message, .. } => return message.clone(),
        _ => return locale.original_text(T::ReleaseCheckAction).to_string(),
    };
    locale.original_text(key).replace("{version}", version)
}

#[derive(Clone, Debug, PartialEq)]
pub struct UpdaterState {
    pub view: UpdateView,
    latest_release: Option<UpdateRelease>,
    check_in_flight: bool,
    /// Whether the check in flight was asked for by the user, whose failure
    /// is shown rather than hidden.
    check_user_initiated: bool,
    dismissed_version: Option<String>,
    progress_dismissed: bool,
    /// The host can check for and install updates.
    enabled: bool,
}

impl UpdaterState {
    /// The state of a host that `enabled` updates (`Capability::Update`).
    pub fn new(enabled: bool) -> Self {
        Self {
            view: if enabled {
                UpdateView::Hidden
            } else {
                UpdateView::Disabled
            },
            latest_release: None,
            check_in_flight: false,
            check_user_initiated: false,
            dismissed_version: None,
            progress_dismissed: false,
            enabled,
        }
    }

    pub fn begin_check(&mut self, user_initiated: bool) -> bool {
        if !self.enabled || self.busy() {
            return false;
        }
        self.check_in_flight = true;
        self.check_user_initiated = user_initiated;
        if !matches!(
            self.view,
            UpdateView::Available(_) | UpdateView::Downloaded { .. }
        ) {
            self.view = UpdateView::Checking;
        }
        true
    }

    pub fn finish_check(&mut self, result: Result<Option<UpdateRelease>, String>) {
        // Another window or the automatic schedule may have made this
        // request. A failed background probe must not erase a retry action.
        if !self.check_in_flight && result.is_err() && matches!(self.view, UpdateView::Error { .. })
        {
            return;
        }
        let user_initiated = self.check_user_initiated;
        self.check_in_flight = false;
        self.check_user_initiated = false;
        if matches!(
            self.view,
            UpdateView::Downloaded { .. }
                | UpdateView::Downloading { .. }
                | UpdateView::Installing { .. }
        ) {
            return;
        }
        if matches!((&self.view, &result), (UpdateView::Available(current), Ok(Some(next))) if current.version == next.version)
            || matches!(
                (&self.view, &result),
                (UpdateView::Available(_), Ok(None) | Err(_))
            )
        {
            return;
        }
        match result {
            Ok(Some(release)) => {
                let dismissed = self.dismissed_version.as_deref() == Some(&release.version);
                self.latest_release = Some(release.clone());
                self.progress_dismissed = false;
                self.view = if dismissed {
                    UpdateView::Hidden
                } else {
                    UpdateView::Available(release)
                };
            }
            Ok(None) => {
                self.latest_release = None;
                self.progress_dismissed = false;
                if !matches!(
                    self.view,
                    UpdateView::Downloading { .. } | UpdateView::Downloaded { .. }
                ) {
                    self.view = UpdateView::Hidden;
                }
            }
            Err(_) if !user_initiated => {
                self.view = self
                    .latest_release
                    .clone()
                    .filter(|release| self.dismissed_version.as_deref() != Some(&release.version))
                    .map_or(UpdateView::Hidden, UpdateView::Available);
            }
            Err(message) => {
                self.progress_dismissed = false;
                self.view = UpdateView::Error {
                    message,
                    version: self
                        .latest_release
                        .as_ref()
                        .map(|release| release.version.clone()),
                };
            }
        }
    }

    pub fn begin_download(&mut self) -> Option<UpdateRelease> {
        let release = match &self.view {
            UpdateView::Available(release) => release.clone(),
            _ => return None,
        };
        self.progress_dismissed = false;
        self.view = UpdateView::Downloading {
            version: release.version.clone(),
            percent: 0.0,
        };
        Some(release)
    }

    pub fn set_progress(&mut self, downloaded: u64, total: Option<u64>) {
        if self.progress_dismissed {
            return;
        }
        if let UpdateView::Downloading { percent, .. } = &mut self.view {
            *percent = total
                .filter(|total| *total > 0)
                .map(|total| (downloaded as f64 / total as f64 * 100.0).clamp(0.0, 100.0))
                .unwrap_or(*percent);
        }
    }

    pub fn finish_download(&mut self, result: Result<(), String>) {
        let version = self
            .latest_release
            .as_ref()
            .map(|release| release.version.clone());
        match (version, result) {
            (Some(version), Ok(())) => {
                self.progress_dismissed = false;
                self.dismissed_version = None;
                self.view = UpdateView::Downloaded { version };
            }
            (version, Err(message)) => {
                self.progress_dismissed = false;
                self.view = UpdateView::Error { message, version };
            }
            (None, Ok(())) => {
                self.view = UpdateView::Error {
                    message: "The downloaded update has no version metadata.".into(),
                    version: None,
                };
            }
        }
    }

    /// Starts installing the staged update; its version, if one is staged.
    pub fn begin_install(&mut self) -> Option<String> {
        let version = match &self.view {
            UpdateView::Downloaded { version } => version.clone(),
            _ => return None,
        };
        self.view = UpdateView::Installing {
            version: version.clone(),
        };
        Some(version)
    }

    pub fn install_failed(&mut self, version: String, message: String) {
        self.view = UpdateView::Error {
            message,
            version: Some(version),
        };
    }

    pub fn busy(&self) -> bool {
        self.check_in_flight
            || matches!(
                self.view,
                UpdateView::Checking
                    | UpdateView::Downloading { .. }
                    | UpdateView::Installing { .. }
            )
    }
}

/// The `update_status` results the host reports for update actions
/// (`HostEvent::NativeResult`); a successful install quits the app instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum UpdaterEvent {
    Checked {
        result: Result<Option<UpdateRelease>, String>,
    },
    /// The host no longer has a download for the previously offered release.
    Withdrawn,
    DownloadProgress {
        downloaded: u64,
        total: Option<u64>,
    },
    Downloaded(Result<(), String>),
    InstallFailed {
        version: String,
        message: String,
    },
}

impl UpdaterState {
    /// Applies one host result to the state.
    pub fn apply(&mut self, event: UpdaterEvent) {
        match event {
            UpdaterEvent::Checked { result } => self.finish_check(result),
            UpdaterEvent::Withdrawn => {
                if matches!(self.view, UpdateView::Available(_)) {
                    self.view = UpdateView::Hidden;
                }
                self.finish_check(Ok(None));
            }
            UpdaterEvent::DownloadProgress { downloaded, total } => {
                self.set_progress(downloaded, total)
            }
            UpdaterEvent::Downloaded(result) => self.finish_download(result),
            UpdaterEvent::InstallFailed { version, message } => {
                self.install_failed(version, message)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> UpdateRelease {
        UpdateRelease {
            version: version.into(),
            release_notes: Some("Notes".into()),
            download_url: "https://example.com/chro.tar.gz".into(),
            signature: "signature".into(),
            disabled: false,
            allow_downgrade: false,
        }
    }

    #[test]
    fn rechecking_preserves_available_and_staged_updates() {
        let package = UpdateView::Downloaded {
            version: "0.1.59".into(),
        };
        for view in [UpdateView::Available(release("0.1.59")), package] {
            for answer in [Ok(None), Ok(Some(release("0.1.59"))), Err("offline".into())] {
                let mut state = UpdaterState {
                    view: view.clone(),
                    ..UpdaterState::new(true)
                };
                assert!(state.begin_check(true));
                assert_eq!(state.view, view);
                assert!(!state.begin_check(true));
                state.finish_check(answer);
                assert_eq!(state.view, view);
            }
        }
    }

    #[test]
    fn scheduled_checks_refresh_offers_without_downloading_or_dismissing_errors() {
        let mut state = UpdaterState::new(true);
        let offer = |version| UpdaterEvent::Checked {
            result: Ok(Some(release(version))),
        };
        state.apply(offer("0.1.59"));
        state.apply(offer("0.1.60"));
        assert_eq!(state.view, UpdateView::Available(release("0.1.60")));
        state.begin_download().unwrap();
        state.finish_download(Err("retry".into()));
        let error = state.view.clone();
        state.apply(UpdaterEvent::Checked {
            result: Err("offline".into()),
        });
        assert_eq!(state.view, error);
        state.apply(offer("0.1.60"));
        assert!(state.begin_check(true));
        state.apply(UpdaterEvent::Withdrawn);
        assert!(!state.busy());
        assert_eq!(state.view, UpdateView::Hidden);
        assert!(state.begin_download().is_none());
        state.apply(offer("0.1.61"));
        state.begin_download().unwrap();
        state.finish_download(Ok(()));
        state.apply(UpdaterEvent::Withdrawn);
        assert!(matches!(state.view, UpdateView::Downloaded { .. }));
    }

    #[test]
    fn action_tooltip_names_the_version_or_explains_the_failure() {
        use ui_core::i18n::Locale;
        let available = UpdateView::Available(release("0.1.65"));
        for locale in [Locale::En, Locale::Ja] {
            assert!(action_tooltip(&available, locale).contains("0.1.65"));
            let error = UpdateView::Error {
                message: "Reason".into(),
                version: None,
            };
            assert_eq!(action_tooltip(&error, locale), "Reason");
        }
    }

    #[test]
    fn background_failure_is_hidden_but_user_failure_has_a_reason() {
        let mut state = UpdaterState {
            view: UpdateView::Checking,
            ..UpdaterState::new(true)
        };
        state.finish_check(Err("offline".into()));
        assert_eq!(state.view, UpdateView::Hidden);
        assert!(state.begin_check(true));
        state.finish_check(Err("Please try again later.".into()));
        assert!(
            matches!(state.view, UpdateView::Error { ref message, .. } if message == "Please try again later.")
        );
    }

    #[test]
    fn updater_reducer_preserves_dismiss_and_progress_contract() {
        let mut state = UpdaterState::new(true);
        state.finish_check(Ok(Some(release("0.1.48"))));
        assert!(matches!(state.view, UpdateView::Available(_)));
        state.dismissed_version = Some("0.1.48".into());
        state.view = UpdateView::Hidden;
        state.finish_check(Ok(Some(release("0.1.48"))));
        assert_eq!(state.view, UpdateView::Hidden);
        state.finish_check(Ok(Some(release("0.1.49"))));
        assert!(matches!(state.view, UpdateView::Available(_)));
        assert_eq!(state.begin_download().unwrap().version, "0.1.49");
        state.set_progress(50, Some(100));
        assert!(matches!(
            state.view,
            UpdateView::Downloading { percent, .. } if percent == 50.0
        ));
        state.finish_download(Ok(()));
        assert!(matches!(state.view, UpdateView::Downloaded { .. }));
    }
}

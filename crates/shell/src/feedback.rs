//! The feedback Worker's wire shape: categories, platform vocabulary,
//! payload and error detail. The host's transport sends it
//! (`Transport::submit_feedback`), never through the backend.

use ui_core::i18n::TranslationKey as T;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FeedbackCategory {
    Feedback,
    Bug,
    Feature,
}

impl FeedbackCategory {
    pub(crate) const ALL: [Self; 3] = [Self::Feedback, Self::Bug, Self::Feature];

    pub(crate) const fn api_value(self) -> &'static str {
        match self {
            Self::Feedback => "feedback",
            Self::Bug => "bug",
            Self::Feature => "feature",
        }
    }

    pub(crate) const fn title_key(self) -> T {
        match self {
            Self::Feedback => T::FeedbackMenuGiveTitle,
            Self::Bug => T::FeedbackMenuBugTitle,
            Self::Feature => T::FeedbackMenuFeatureTitle,
        }
    }

    pub(crate) const fn description_key(self) -> T {
        match self {
            Self::Feedback => T::FeedbackMenuGiveDescription,
            Self::Bug => T::FeedbackMenuBugDescription,
            Self::Feature => T::FeedbackMenuFeatureDescription,
        }
    }

    pub(crate) const fn icon(self) -> &'static str {
        match self {
            Self::Feedback => "messages-square",
            Self::Bug => "triangle-alert",
            Self::Feature => "sparkles",
        }
    }
}

/// The worker's platform vocabulary (Node's `process.platform`).
pub(crate) fn platform_name(platform: ui_core::host::Platform) -> &'static str {
    match platform {
        ui_core::host::Platform::Mac => "darwin",
        ui_core::host::Platform::Windows => "win32",
        ui_core::host::Platform::Linux => "linux",
        ui_core::host::Platform::Web => "unknown",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FeedbackDiagnostics {
    pub(crate) backend_state: &'static str,
}

fn payload(
    category: FeedbackCategory,
    message: &str,
    app_version: &str,
    platform: &str,
    diagnostics: Option<&FeedbackDiagnostics>,
) -> serde_json::Value {
    let mut value = serde_json::json!({
        "category": category.api_value(),
        "message": message,
        "appVersion": app_version,
        "platform": platform,
    });
    if let Some(diagnostics) = diagnostics {
        value["diagnostics"] = serde_json::json!({
            "backendState": diagnostics.backend_state,
        });
    }
    value
}

/// What submitting would send, for the user to review first; also what
/// [`ui_core::host::Transport::submit_feedback`] sends.
pub(crate) fn submission(
    category: FeedbackCategory,
    message: &str,
    diagnostics: Option<&FeedbackDiagnostics>,
    platform: ui_core::host::Platform,
) -> serde_json::Value {
    payload(
        category,
        message,
        crate::product::version(),
        platform_name(platform),
        diagnostics,
    )
}

/// The worker's answer: the service's detail wins over the status.
pub(crate) fn outcome(
    response: Result<ui_core::host::Response, ui_core::host::HostError>,
) -> Result<(), String> {
    let response = response.map_err(|error| error.to_string())?;
    if (200..300).contains(&response.status) {
        return Ok(());
    }
    Err(feedback_error(
        response.status,
        &String::from_utf8_lossy(&response.body),
    ))
}

fn feedback_error(status: u16, detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        format!("Feedback request failed with status {status}")
    } else {
        detail.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_matches_the_cloud_worker_and_node_platform_contract() {
        assert_eq!(
            payload(
                FeedbackCategory::Bug,
                "The pane jumped",
                "0.1.0",
                "darwin",
                None,
            ),
            serde_json::json!({
                "category": "bug",
                "message": "The pane jumped",
                "appVersion": "0.1.0",
                "platform": "darwin"
            })
        );
        use ui_core::host::Platform;
        assert_eq!(platform_name(Platform::Mac), "darwin");
        assert_eq!(platform_name(Platform::Windows), "win32");
        assert_eq!(platform_name(Platform::Linux), "linux");
        assert_eq!(platform_name(Platform::Web), "unknown");
    }

    #[test]
    fn diagnostics_are_absent_without_explicit_consent_and_bounded_when_enabled() {
        let without = payload(FeedbackCategory::Feedback, "hello", "1.0.0", "darwin", None);
        assert!(without.get("diagnostics").is_none());
        let with = payload(
            FeedbackCategory::Feedback,
            "hello",
            "1.0.0",
            "darwin",
            Some(&FeedbackDiagnostics {
                backend_state: "ready",
            }),
        );
        assert_eq!(
            with.get("diagnostics"),
            Some(&serde_json::json!({"backendState": "ready"}))
        );
        assert!(!with.to_string().contains("/Users/"));
    }

    #[test]
    fn service_detail_wins_and_empty_errors_keep_the_status() {
        assert_eq!(feedback_error(429, "slow down\n"), "slow down");
        assert_eq!(
            feedback_error(503, "  "),
            "Feedback request failed with status 503"
        );
        let response = |status, body: &str| {
            Ok(ui_core::host::Response {
                status,
                content_type: None,
                revision: None,
                body: body.as_bytes().to_vec(),
            })
        };
        assert_eq!(outcome(response(204, "")), Ok(()));
        assert_eq!(outcome(response(503, "try later")), Err("try later".into()));
        assert!(outcome(Err(ui_core::host::HostError::Disconnected)).is_err());
    }
}

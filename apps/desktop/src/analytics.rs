//! Local developer events for startup and render failures.

use std::collections::BTreeMap;

use ::analytics::dev::{Config as LocalEventConfig, DevEvent, Source};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AnalyticsEvent {
    AppOpened,
    ErrorBoundary { label: String, message: String },
}

impl AnalyticsEvent {
    fn name(&self) -> &'static str {
        match self {
            Self::AppOpened => "app_opened",
            Self::ErrorBoundary { .. } => "error_boundary",
        }
    }

    fn properties(&self) -> BTreeMap<String, String> {
        match self {
            Self::AppOpened => BTreeMap::new(),
            Self::ErrorBoundary { label, message } => BTreeMap::from([
                ("label".into(), label.clone()),
                ("message".into(), message.clone()),
            ]),
        }
    }

    fn local_dev_event(&self) -> DevEvent {
        DevEvent {
            source: Source::Frontend,
            event: self.name().into(),
            props: serde_json::to_value(self.properties()).unwrap_or_default(),
            ts: None,
            session: None,
        }
    }

    pub(crate) fn record_locally(&self) {
        ::analytics::dev::record(self.local_dev_event());
    }
}

/// Start the local developer event sink after resolving the data directory.
pub(crate) fn init_local_sink() {
    crate::ui_events::start();
    let config = LocalEventConfig {
        dir: settings::app_data_dir().join("dev-events/frontend"),
        enabled: ::analytics::dev::should_enable(),
    };
    match crate::external_io::spawn(async move {
        ::analytics::dev::init(config);
        AnalyticsEvent::AppOpened.record_locally();
    }) {
        Ok(task) => {
            if let Err(error) = futures::executor::block_on(task) {
                tracing::warn!(target: "analytics", %error, "local event sink initialization failed");
            }
        }
        Err(error) => {
            tracing::warn!(target: "analytics", %error, "local event runtime initialization failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_failure_produces_only_a_local_developer_event() {
        let event = AnalyticsEvent::ErrorBoundary {
            label: "shell.render".into(),
            message: "render boundary panic".into(),
        }
        .local_dev_event();
        assert_eq!(event.source, Source::Frontend);
        assert_eq!(event.event, "error_boundary");
        assert_eq!(event.props["label"], "shell.render");
        assert_eq!(event.props["message"], "render boundary panic");
        assert!(event.ts.is_none());
        assert!(event.session.is_none());
    }
}

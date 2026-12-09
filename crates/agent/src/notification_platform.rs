//! Platform abstraction for delivering notifications. The app supplies a
//! concrete platform (native toast); a logging implementation is provided so
//! headless contexts and tests have a real, side-effect-free target.

use crate::notifications::Notification;

pub trait NotificationPlatform: Send + Sync {
    fn deliver(&self, notification: &Notification);
}

/// Default platform: log the notification. Useful in tests and headless runs.
pub struct LoggingNotifier;

impl NotificationPlatform for LoggingNotifier {
    fn deliver(&self, notification: &Notification) {
        tracing::info!(
            target: "agent",
            title = %notification.title,
            body = %notification.body,
            "notification"
        );
    }
}

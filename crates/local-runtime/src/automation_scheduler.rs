//! Fires scheduled automations. Only the app's server starts it: a runtime
//! booted for a test or a one-off command must never start someone's
//! automations.

use std::time::Duration;

use crate::automations::AutomationService;
use chrono::Utc;
use tokio::time::{self, MissedTickBehavior};
use tracing::warn;

use crate::LocalRuntime;

/// How often due automations are looked for. A run starts at most this late.
const TICK: Duration = Duration::from_secs(30);

pub fn spawn_automation_scheduler(runtime: LocalRuntime) {
    tokio::spawn(async move {
        let service = AutomationService::new(&runtime);
        if let Err(err) = service.recover().await {
            warn!(error = %err, "settling interrupted automation runs failed");
        }
        let mut interval = time::interval(TICK);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut sockets = std::collections::HashMap::new();
        loop {
            interval.tick().await;
            if let Err(err) = service.refresh_slack(&mut sockets).await {
                warn!(error = %err, "refreshing Slack automations failed");
            }
            // On its own: a tick lasts as long as its slowest precheck, and
            // what falls due meanwhile must not wait for it.
            let runtime = runtime.clone();
            tokio::spawn(async move {
                if let Err(err) = AutomationService::new(&runtime).tick(Utc::now()).await {
                    warn!(error = %err, "automation tick failed");
                }
            });
        }
    });
}

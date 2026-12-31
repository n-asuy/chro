//! One Cloud machine shared by all of the owner's Cloud sessions.
use crate::{ProjectId, TaskId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const CLOUD_IDLE_TIMEOUT_MINUTES: u32 = 30;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudVmSize {
    Small,
    #[default]
    Medium,
    Large,
}

impl CloudVmSize {
    pub const fn vcpus(self) -> u32 {
        match self {
            Self::Small => 2,
            Self::Medium => 4,
            Self::Large => 8,
        }
    }

    pub const fn memory_gib(self) -> u32 {
        self.vcpus() * 2
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudVmState {
    #[default]
    None,
    Sleeping,
    #[serde(alias = "provisioning")]
    Starting,
    Ready,
    Stopping,
    Resizing,
    Failed,
    Destroying,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct CloudVmMonthlyUsage {
    pub month: String,
    pub used_seconds: u64,
    pub limit_seconds: u64,
    pub large_used_seconds: u64,
    pub large_limit_seconds: u64,
}

impl Default for CloudVmMonthlyUsage {
    fn default() -> Self {
        Self {
            month: String::new(),
            used_seconds: 0,
            limit_seconds: 360_000,
            large_used_seconds: 0,
            large_limit_seconds: 36_000,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloudVmSessionActivity {
    Running,
    WaitingResult,
    Idle,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudVmSessionSummary {
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub project_name: String,
    pub title: String,
    pub activity: CloudVmSessionActivity,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct CloudVmView {
    pub signed_in: bool,
    pub instance_id: Option<String>,
    pub state: CloudVmState,
    pub size: CloudVmSize,
    pub desired_size: Option<CloudVmSize>,
    pub revision: u64,
    pub idle_timeout_minutes: u32,
    pub monthly_usage: CloudVmMonthlyUsage,
    pub sessions: Vec<CloudVmSessionSummary>,
    pub agents: Option<Vec<Value>>,
    pub can_sleep: bool,
    pub can_reset: bool,
    pub block_reason: Option<String>,
    pub failure_reason: Option<String>,
}

impl Default for CloudVmView {
    fn default() -> Self {
        Self {
            signed_in: false,
            instance_id: None,
            state: CloudVmState::None,
            size: CloudVmSize::Medium,
            desired_size: None,
            revision: 0,
            idle_timeout_minutes: CLOUD_IDLE_TIMEOUT_MINUTES,
            monthly_usage: CloudVmMonthlyUsage::default(),
            sessions: Vec::new(),
            agents: None,
            can_sleep: false,
            can_reset: false,
            block_reason: None,
            failure_reason: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudVmRevisionRequest {
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudVmResizeRequest {
    pub size: CloudVmSize,
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_usage_and_future_states_decode() {
        let view: CloudVmView =
            serde_json::from_str(r#"{"state":"migrating","monthly_usage":{"used_seconds":78}}"#)
                .unwrap();
        assert_eq!(view.state, CloudVmState::Unknown);
        assert_eq!(view.size, CloudVmSize::Medium);
        assert_eq!(view.monthly_usage.limit_seconds, 360_000);
        assert_eq!(view.monthly_usage.large_limit_seconds, 36_000);
        assert_eq!(view.idle_timeout_minutes, 30);
        for (size, cores) in [
            (CloudVmSize::Small, 2),
            (CloudVmSize::Medium, 4),
            (CloudVmSize::Large, 8),
        ] {
            assert_eq!((size.vcpus(), size.memory_gib()), (cores, cores * 2));
            assert_eq!(serde_json::to_value(size).unwrap(), size.as_str());
        }
    }
}

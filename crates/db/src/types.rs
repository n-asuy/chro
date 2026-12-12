use serde::{Deserialize, Serialize};
use sqlx::{
    encode::IsNull,
    error::BoxDynError,
    sqlite::{SqliteArgumentValue, SqliteTypeInfo, SqliteValueRef},
    Decode, Encode, Sqlite, Type,
};
use ts_rs::TS;

/// Execution mode for task runs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "execution-mode.ts")]
#[serde(rename_all = "lowercase")]
pub enum ExecutionMode {
    Local,
    Remote,
}

impl Type<Sqlite> for ExecutionMode {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for ExecutionMode {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        let s = match self {
            ExecutionMode::Local => "local",
            ExecutionMode::Remote => "remote",
        };
        args.push(SqliteArgumentValue::Text(s.into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for ExecutionMode {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "local" => Ok(ExecutionMode::Local),
            "remote" => Ok(ExecutionMode::Remote),
            _ => Err(format!("Invalid execution mode: {}", s).into()),
        }
    }
}

/// Task record status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "task-status.ts")]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl Type<Sqlite> for TaskStatus {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for TaskStatus {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        let s = match self {
            TaskStatus::Pending => "pending",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        };
        args.push(SqliteArgumentValue::Text(s.into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for TaskStatus {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "pending" => Ok(TaskStatus::Pending),
            "in_progress" => Ok(TaskStatus::InProgress),
            "completed" => Ok(TaskStatus::Completed),
            "failed" => Ok(TaskStatus::Failed),
            "cancelled" => Ok(TaskStatus::Cancelled),
            _ => Err(format!("Invalid task status: {}", s).into()),
        }
    }
}

/// Task run status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "run-status.ts")]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl Type<Sqlite> for RunStatus {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for RunStatus {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        let s = match self {
            RunStatus::Pending => "pending",
            RunStatus::Running => "running",
            RunStatus::Completed => "completed",
            RunStatus::Failed => "failed",
            RunStatus::Cancelled => "cancelled",
        };
        args.push(SqliteArgumentValue::Text(s.into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for RunStatus {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "pending" => Ok(RunStatus::Pending),
            "running" => Ok(RunStatus::Running),
            "completed" => Ok(RunStatus::Completed),
            "failed" => Ok(RunStatus::Failed),
            "cancelled" => Ok(RunStatus::Cancelled),
            _ => Err(format!("Invalid run status: {}", s).into()),
        }
    }
}

/// Where a run is in its lifecycle.
///
/// The persisted [`RunStatus`] has no stopping value (shipped clients reject
/// unknown statuses), so a stop request is recorded beside it: a run asked to
/// stop stays `running`, and therefore busy, until its process is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Pending,
    Running,
    Stopping,
    Completed,
    Failed,
    Cancelled,
}

impl RunPhase {
    pub fn of(status: RunStatus, stop_requested: bool) -> Self {
        match status {
            RunStatus::Pending | RunStatus::Running if stop_requested => Self::Stopping,
            RunStatus::Pending => Self::Pending,
            RunStatus::Running => Self::Running,
            RunStatus::Completed => Self::Completed,
            RunStatus::Failed => Self::Failed,
            RunStatus::Cancelled => Self::Cancelled,
        }
    }

    /// The status this phase is stored and sent as.
    pub fn status(self) -> RunStatus {
        match self {
            Self::Pending => RunStatus::Pending,
            Self::Running | Self::Stopping => RunStatus::Running,
            Self::Completed => RunStatus::Completed,
            Self::Failed => RunStatus::Failed,
            Self::Cancelled => RunStatus::Cancelled,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Draft type for task drafts
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "draft-type.ts")]
#[serde(rename_all = "snake_case")]
pub enum DraftType {
    Initial,
    Retry,
    FollowUp,
}

impl Type<Sqlite> for DraftType {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for DraftType {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        let s = match self {
            DraftType::Initial => "initial",
            DraftType::Retry => "retry",
            DraftType::FollowUp => "follow_up",
        };
        args.push(SqliteArgumentValue::Text(s.into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for DraftType {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "initial" => Ok(DraftType::Initial),
            "retry" => Ok(DraftType::Retry),
            "follow_up" => Ok(DraftType::FollowUp),
            _ => Err(format!("Invalid draft type: {}", s).into()),
        }
    }
}

/// Merge record type (direct merge commit or pull request tracking)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "merge-type.ts")]
#[serde(rename_all = "snake_case")]
pub enum MergeType {
    Direct,
    Pr,
}

impl MergeType {
    fn as_str(&self) -> &'static str {
        match self {
            MergeType::Direct => "direct",
            MergeType::Pr => "pr",
        }
    }
}

impl Type<Sqlite> for MergeType {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for MergeType {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        args.push(SqliteArgumentValue::Text(self.as_str().into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for MergeType {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "direct" => Ok(MergeType::Direct),
            "pr" => Ok(MergeType::Pr),
            other => Err(format!("invalid merge type: {other}").into()),
        }
    }
}

/// Status for tracked pull request merges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "merge-status.ts")]
#[serde(rename_all = "snake_case")]
pub enum MergeStatus {
    Open,
    Merged,
    Closed,
}

impl MergeStatus {
    fn as_str(&self) -> &'static str {
        match self {
            MergeStatus::Open => "open",
            MergeStatus::Merged => "merged",
            MergeStatus::Closed => "closed",
        }
    }
}

impl Type<Sqlite> for MergeStatus {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for MergeStatus {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        args.push(SqliteArgumentValue::Text(self.as_str().into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for MergeStatus {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "open" => Ok(MergeStatus::Open),
            "merged" => Ok(MergeStatus::Merged),
            "closed" => Ok(MergeStatus::Closed),
            other => Err(format!("invalid merge status: {other}").into()),
        }
    }
}

/// Why a session was archived. Every archived session carries one; a session
/// that is not archived carries none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "archive-reason.ts")]
#[serde(rename_all = "snake_case")]
pub enum ArchiveReason {
    /// A person archived it.
    Manual,
    /// Its work merged, locally or through its pull request.
    Merged,
}

impl ArchiveReason {
    fn as_str(&self) -> &'static str {
        match self {
            ArchiveReason::Manual => "manual",
            ArchiveReason::Merged => "merged",
        }
    }
}

impl Type<Sqlite> for ArchiveReason {
    fn type_info() -> SqliteTypeInfo {
        <String as Type<Sqlite>>::type_info()
    }
}

impl<'q> Encode<'q, Sqlite> for ArchiveReason {
    fn encode_by_ref(
        &self,
        args: &mut Vec<SqliteArgumentValue<'q>>,
    ) -> Result<IsNull, BoxDynError> {
        args.push(SqliteArgumentValue::Text(self.as_str().into()));
        Ok(IsNull::No)
    }
}

impl<'r> Decode<'r, Sqlite> for ArchiveReason {
    fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
        let s = <&str as Decode<Sqlite>>::decode(value)?;
        match s {
            "manual" => Ok(ArchiveReason::Manual),
            "merged" => Ok(ArchiveReason::Merged),
            other => Err(format!("invalid archive reason: {other}").into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_execution_mode_serialization() {
        assert_eq!(
            serde_json::to_string(&ExecutionMode::Local).unwrap(),
            "\"local\""
        );
        assert_eq!(
            serde_json::to_string(&ExecutionMode::Remote).unwrap(),
            "\"remote\""
        );
    }

    #[test]
    fn test_task_status_serialization() {
        assert_eq!(
            serde_json::to_string(&TaskStatus::InProgress).unwrap(),
            "\"in_progress\""
        );
    }
}

//! Convert domain records at the HTTP boundary; only contract DTOs leave it.
use serde::{de::DeserializeOwned, Serialize};

use crate::ApiError;

pub(super) fn response<T: DeserializeOwned>(record: impl Serialize) -> Result<T, ApiError> {
    let value =
        serde_json::to_value(record).map_err(|error| ApiError::Internal(error.to_string()))?;
    serde_json::from_value(value)
        .map_err(|error| ApiError::Internal(format!("wire projection: {error}")))
}

pub(super) fn request<T: DeserializeOwned>(dto: impl Serialize) -> Result<T, ApiError> {
    let value =
        serde_json::to_value(dto).map_err(|error| ApiError::BadRequest(error.to_string()))?;
    serde_json::from_value(value).map_err(|error| ApiError::BadRequest(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    #[tokio::test]
    async fn task_projection_preserves_every_shipped_record_field() {
        let app = test_support::app().await;
        let project = app.project("wire-record").await;
        let task = app.task(&project, "wire task").await;
        let original = serde_json::to_value(&task).unwrap();
        let dto: server_contract::Task = response(task).unwrap();
        assert_eq!(serde_json::to_value(dto).unwrap(), original);
    }

    #[test]
    fn run_projection_preserves_stop_requests_and_legacy_fields() {
        let mut record = db::models::TaskRun::new_local(uuid::Uuid::nil(), None);
        record.status = db::types::RunStatus::Running;
        record.stop_requested_at = Some(chrono::Utc::now());
        let original = serde_json::to_value(&record).unwrap();
        let dto: server_contract::Run = response(record).unwrap();
        assert!(dto.stop_requested_at.is_some());
        assert_eq!(serde_json::to_value(dto).unwrap(), original);
    }
}

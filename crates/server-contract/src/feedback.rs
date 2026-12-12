//! Public feedback wire contract. iOS transport adoption belongs to V4.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const FEEDBACK_PATH: &str = "/feedback";
pub const FEEDBACK_ENDPOINT: &str = "https://api.chro-ai.com/feedback";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum FeedbackCategory {
    #[default]
    Feedback,
    Bug,
    Feature,
    Other(String),
}

impl FeedbackCategory {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Feedback => "feedback",
            Self::Bug => "bug",
            Self::Feature => "feature",
            Self::Other(value) => value,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Bug => "bug report",
            Self::Feature => "feature request",
            _ => self.as_str(),
        }
    }
}

impl From<String> for FeedbackCategory {
    fn from(value: String) -> Self {
        match value.as_str() {
            "feedback" => Self::Feedback,
            "bug" => Self::Bug,
            "feature" => Self::Feature,
            _ => Self::Other(value),
        }
    }
}

impl From<FeedbackCategory> for String {
    fn from(value: FeedbackCategory) -> Self {
        value.as_str().to_owned()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackRequest {
    #[serde(default)]
    pub category: FeedbackCategory,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Diagnostics and fields added by newer clients survive transport.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_future_feedback_survive() {
        let legacy: FeedbackRequest =
            serde_json::from_value(serde_json::json!({"message":"hello"})).unwrap();
        assert_eq!(legacy.category, FeedbackCategory::Feedback);
        let value = serde_json::json!({"category":"future", "message":"hello", "diagnostics":{"ready":true}});
        let request: FeedbackRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), value);
    }
}

//! What screens see of a failed call: the operator API's error codes plus
//! any other code a route or the device dispatcher answers with.
use mobile_link::client::{LinkError, RawResponse};
use server_contract::operator::ErrorCode;
use server_contract::GitFailure;
use std::fmt;

/// An error code of the operator API, or any other code a route or the
/// device dispatcher answers with (`forbidden`, `runtime_busy`, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiCode {
    Known(ErrorCode),
    Other(String),
}

impl ApiCode {
    pub fn parse(code: &str) -> Self {
        ErrorCode::ALL
            .into_iter()
            .find(|known| known.as_str() == code)
            .map(Self::Known)
            .unwrap_or_else(|| Self::Other(code.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Known(code) => code.as_str(),
            Self::Other(code) => code,
        }
    }
}

/// What a screen shows for a failed call.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct ApiError {
    pub code: ApiCode,
    pub message: String,
    /// Why the desktop refused a Git operation, when it said.
    pub git: Option<GitFailure>,
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: ApiCode::Known(code),
            message: message.into(),
            git: None,
        }
    }

    pub fn is(&self, code: ErrorCode) -> bool {
        self.code == ApiCode::Known(code)
    }
}

impl From<LinkError> for ApiError {
    fn from(error: LinkError) -> Self {
        let message = error.to_string();
        let code = match error {
            LinkError::Timeout => ErrorCode::Timeout,
            LinkError::Disconnected | LinkError::Stopped => ErrorCode::Unreachable,
            LinkError::AuthFailed => ErrorCode::Unauthorized,
            LinkError::IncompatibleApi => ErrorCode::ContractMismatch,
            LinkError::Rpc(rpc) => {
                return Self {
                    code: ApiCode::parse(&rpc.code),
                    message: rpc.message,
                    git: None,
                }
            }
            LinkError::RequestTooLarge => ErrorCode::InvalidRequest,
            LinkError::MalformedResponse(_) => ErrorCode::Internal,
        };
        Self::new(code, message)
    }
}

/// The operator API envelope `{ok, result|error, meta}` of a `/v1` route.
pub fn envelope_result<T: serde::de::DeserializeOwned>(
    response: RawResponse,
) -> Result<T, ApiError> {
    match response {
        RawResponse::Json { status, body } => {
            let envelope: server_contract::operator::Envelope<T> = serde_json::from_value(body)
                .map_err(|_| {
                    ApiError::new(
                        ErrorCode::Internal,
                        format!("HTTP {status} without an envelope"),
                    )
                })?;
            envelope.into_result().map_err(|e| ApiError {
                code: ApiCode::Known(e.code),
                message: e.message,
                git: None,
            })
        }
        RawResponse::Text { status, text, .. } => Err(ApiError::new(
            ErrorCode::Internal,
            format!("HTTP {status}: {text}"),
        )),
        RawResponse::Binary {
            status,
            content_type,
            ..
        } => Err(ApiError::new(
            ErrorCode::Internal,
            format!("HTTP {status} answered {content_type} instead of an envelope"),
        )),
    }
}

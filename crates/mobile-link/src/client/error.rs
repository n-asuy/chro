/// `error` of an `ok:false` RPC response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
    /// `error.data`, when present and not null.
    pub data: Option<serde_json::Value>,
}

impl RpcError {
    pub const UNAUTHORIZED: &'static str = "unauthorized";
    pub const INCOMPATIBLE_API: &'static str = "incompatible_api";
}

/// Failures of link calls that are not the server's answer, and the server's
/// `ok:false` answer itself.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("The desktop did not answer in time.")]
    Timeout,
    #[error("Disconnected from the desktop.")]
    Disconnected,
    #[error("Unauthorized: the pairing may have been revoked.")]
    AuthFailed,
    #[error("This app and the desktop's chro are not compatible. Update both.")]
    IncompatibleApi,
    #[error("The connection was closed.")]
    Stopped,
    #[error("{}", .0.message)]
    Rpc(RpcError),
    /// Larger than the host accepts (a 1 MiB message, a 20 MiB upload); nothing was sent.
    #[error("The request is too large to send to the desktop.")]
    RequestTooLarge,
    #[error("Unexpected response from the desktop ({0}).")]
    MalformedResponse(String),
}

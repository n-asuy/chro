use crate::wire::ReplyError;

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
    /// The host answered `ok: false`.
    #[error("{}", .0.message)]
    Rpc(ReplyError),
    /// Larger than the host accepts (a 1 MiB message, a 20 MiB upload); nothing was sent.
    #[error("The request is too large to send to the desktop.")]
    RequestTooLarge,
    #[error("Unexpected response from the desktop ({0}).")]
    MalformedResponse(String),
}

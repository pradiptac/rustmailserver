#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MailError {
    #[error("the mail server rejected the control-plane credential")]
    Unauthorized,
    #[error("the control-plane credential lacks permission: {0}")]
    Forbidden(String),
    #[error("not found on the mail server")]
    NotFound,
    /// An object of that name exists but is not the one requested. The engine
    /// never overwrites it.
    #[error("conflicts with existing state on the mail server: {0}")]
    Conflict(String),
    #[error("rejected by the mail server: {message} (properties: {properties:?})")]
    InvalidInput {
        message: String,
        properties: Vec<String>,
    },
    #[error("still referenced by other objects on the mail server")]
    InUse,
    /// The server is working on this object right now.
    #[error("the mail server is busy with this object")]
    Busy,
    /// The request never got there, or was turned away at the door. Nothing happened.
    #[error("the mail server was not reached: {0}")]
    Unreached(String),
    /// No usable answer. The operation may or may not have been applied.
    #[error("the mail server is unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from the mail server: {0}")]
    Protocol(String),
}

impl MailError {
    /// Whether repeating the same idempotent operation later may succeed.
    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::Unreached(_) | Self::Unavailable(_) | Self::Busy)
    }
}

use thiserror::Error;
use velox_storage::sanitize_text;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("HTTP request error: {0}")]
    Http(String),

    #[error("HTTP status {status}: {message}")]
    HttpStatus { status: u16, message: String },

    #[error("download link expired (HTTP {status}): {message}")]
    LinkExpired { status: u16, message: String },

    #[error("rate limited by server (HTTP {status})")]
    RateLimited {
        status: u16,
        retry_after_secs: Option<u64>,
    },

    #[error("connection stalled or half-open: {reason}")]
    ConnectionStalled { reason: String },

    #[error("network reset triggered (system wake or pool rebuild)")]
    NetworkReset,

    #[error("unsupported protocol '{protocol}': {hint}")]
    UnsupportedProtocol { protocol: String, hint: String },

    #[error("invalid URL: {0}")]
    InvalidUrl(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("storage error: {0}")]
    Storage(#[from] velox_storage::StorageError),

    #[error("HLS error: {0}")]
    Hls(String),

    #[error("crypto error: {0}")]
    Crypto(String),

    #[error("checksum mismatch ({algo}): expected {expected}, actual {actual}")]
    ChecksumMismatch {
        algo: String,
        expected: String,
        actual: String,
    },

    #[error("replacement source length mismatch: expected {expected_bytes} bytes, got {actual_bytes} bytes")]
    SourceMismatch {
        expected_bytes: u64,
        actual_bytes: u64,
    },

    #[error("task not found: {0}")]
    TaskNotFound(String),

    #[error("invalid task state: {0}")]
    InvalidState(String),

    #[error("download cancelled")]
    Cancelled,

    #[error("task join error: {0}")]
    Join(#[from] tokio::task::JoinError),
}

impl From<reqwest::Error> for CoreError {
    fn from(err: reqwest::Error) -> Self {
        Self::Http(sanitize_text(&err.to_string()))
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;

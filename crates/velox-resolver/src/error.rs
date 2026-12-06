use thiserror::Error;

#[derive(Debug, Error)]
pub enum ResolverError {
    #[error("core engine error: {0}")]
    Core(#[from] velox_core::CoreError),

    #[error("storage error: {0}")]
    Storage(#[from] velox_storage::StorageError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("sidecar '{name}' not found. {guidance}")]
    SidecarMissing { name: String, guidance: String },

    #[error("yt-dlp failed: {0}")]
    YtdlpFailed(String),

    #[error("ffmpeg failed: {0}")]
    FfmpegFailed(String),

    #[error("sidecar update failed: {0}")]
    SidecarUpdateFailed(String),

    #[error("process guard error: {0}")]
    ProcessGuard(String),

    #[error("command timed out after {secs}s")]
    Timeout { secs: u64 },
}

pub type Result<T> = std::result::Result<T, ResolverError>;

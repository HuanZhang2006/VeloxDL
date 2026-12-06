#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod checksum;
pub mod engine;
pub mod error;
pub mod filename;
pub mod hls;
pub mod http;
pub mod io;
pub mod limiter;
pub mod protocol;

pub use checksum::{compute_file_checksum, verify_file_checksum};
pub use engine::{
    CreateTaskRequest, DownloadManager, EngineEvent, ReplaceSourceRequest, TaskProgressItem,
    DEFAULT_MIN_SPLIT_SIZE, SINGLE_THREAD_THRESHOLD,
};
pub use error::{CoreError, Result};
pub use filename::{deduplicate_path, extract_filename, part_path_for, sanitize_filename};
pub use hls::{download_hls_stream, HlsDownloadOptions, HlsDownloadOutcome, HlsProgress};
pub use http::{
    build_http_client, detect_clock_jump, probe_http_url, spawn_wake_detector, ClientPool,
    HttpClientConfig, HttpProbeResult, ResilienceConfig,
};
pub use limiter::{CompositeLimiter, RateLimiter};
pub use protocol::{detect_protocol, DownloadProtocol, ProtocolKind, ProtocolProbeInfo};
pub use velox_storage::{
    sanitize_headers, sanitize_text, sanitize_url, AppSettings, ChecksumAlgo, ChunkRecord,
    ProxyMode, SqliteRepo, TaskKind, TaskMeta, TaskRecord, TaskStatus, ThemeMode,
};

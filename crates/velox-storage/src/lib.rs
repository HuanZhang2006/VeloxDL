#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod error;
pub mod migrations;
pub mod models;
pub mod repo;
pub mod sanitize;

pub use error::{Result, StorageError};
pub use models::{
    AppSettings, ChecksumAlgo, ChunkRecord, ProxyMode, TaskCheckpoint, TaskKind, TaskMeta,
    TaskRecord, TaskStatus, ThemeMode,
};
pub use repo::SqliteRepo;
pub use sanitize::{sanitize_headers, sanitize_text, sanitize_url, REDACTED};

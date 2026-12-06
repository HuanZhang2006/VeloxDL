use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::error::StorageError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    HttpMulti,
    HttpSingle,
    Hls,
    DashMux,
    Ytdlp,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HttpMulti => "http_multi",
            Self::HttpSingle => "http_single",
            Self::Hls => "hls",
            Self::DashMux => "dash_mux",
            Self::Ytdlp => "ytdlp",
        }
    }

    pub fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "http_multi" => Ok(Self::HttpMulti),
            "http_single" => Ok(Self::HttpSingle),
            "hls" => Ok(Self::Hls),
            "dash_mux" => Ok(Self::DashMux),
            "ytdlp" => Ok(Self::Ytdlp),
            other => Err(StorageError::InvalidValue {
                field: "kind",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Probing,
    Downloading,
    Muxing,
    Paused,
    Completed,
    Error,
    Expired,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Probing => "probing",
            Self::Downloading => "downloading",
            Self::Muxing => "muxing",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Error => "error",
            Self::Expired => "expired",
        }
    }

    pub fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "queued" => Ok(Self::Queued),
            "probing" => Ok(Self::Probing),
            "downloading" => Ok(Self::Downloading),
            "muxing" => Ok(Self::Muxing),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            "error" => Ok(Self::Error),
            "expired" => Ok(Self::Expired),
            other => Err(StorageError::InvalidValue {
                field: "status",
                value: other.to_string(),
            }),
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Probing | Self::Downloading | Self::Muxing
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumAlgo {
    Sha256,
    Md5,
}

impl ChecksumAlgo {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Md5 => "md5",
        }
    }

    pub fn parse(s: &str) -> Result<Self, StorageError> {
        match s {
            "sha256" => Ok(Self::Sha256),
            "md5" => Ok(Self::Md5),
            other => Err(StorageError::InvalidValue {
                field: "checksum_algo",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_label: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stage_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub url: String,
    pub final_url: Option<String>,
    pub filename: String,
    pub save_dir: PathBuf,
    pub file_path: PathBuf,
    pub part_path: PathBuf,
    pub kind: TaskKind,
    pub status: TaskStatus,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub threads: u32,
    pub speed_limit_bps: Option<u64>,
    pub checksum_algo: Option<ChecksumAlgo>,
    pub checksum_expected: Option<String>,
    pub checksum_actual: Option<String>,
    pub error_message: Option<String>,
    pub error_code: Option<u16>,
    pub meta: TaskMeta,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkRecord {
    pub chunk_id: u32,
    pub start: u64,
    pub current: u64,
    pub end: u64,
}

impl ChunkRecord {
    pub fn downloaded(&self) -> u64 {
        self.current.saturating_sub(self.start)
    }

    pub fn remaining(&self) -> u64 {
        self.end.saturating_sub(self.current)
    }

    pub fn is_complete(&self) -> bool {
        self.current >= self.end
    }
}

#[derive(Debug, Clone)]
pub struct TaskCheckpoint {
    pub task_id: String,
    pub downloaded_bytes: u64,
    pub chunks: Vec<ChunkRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    None,
    System,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub download_dir: PathBuf,
    pub default_threads: u32,
    pub max_concurrent_tasks: u32,
    pub global_speed_limit_bps: Option<u64>,
    pub proxy_mode: ProxyMode,
    pub proxy_url: Option<String>,
    pub theme: ThemeMode,
    pub close_to_tray: bool,
    pub auto_start: bool,
    pub auto_resume_on_start: bool,
    #[serde(default)]
    pub auto_open_on_complete: bool,
    pub rpc_port: u16,
    pub ytdlp_path: Option<PathBuf>,
    pub ffmpeg_path: Option<PathBuf>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let download_dir = directories::UserDirs::new()
            .and_then(|d| d.download_dir().map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));

        Self {
            download_dir,
            default_threads: 8,
            max_concurrent_tasks: 3,
            global_speed_limit_bps: None,
            proxy_mode: ProxyMode::System,
            proxy_url: None,
            theme: ThemeMode::System,
            close_to_tray: true,
            auto_start: false,
            auto_resume_on_start: false,
            auto_open_on_complete: false,
            rpc_port: 16800,
            ytdlp_path: None,
            ffmpeg_path: None,
        }
    }
}

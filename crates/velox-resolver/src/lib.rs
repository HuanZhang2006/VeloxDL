#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod error;
pub mod ffmpeg;
pub mod process_guard;
pub mod router;
pub mod sidecar;
pub mod ytdlp;

pub use error::{ResolverError, Result};
pub use ffmpeg::{mux_video_audio, remux_hls_to_mp4};
pub use process_guard::ProcessGuard;
pub use router::{DashMuxRequest, ProbeOutcome, SmartRouter};
pub use sidecar::{SidecarInfo, SidecarManager, SidecarSource, SidecarsReport};
pub use ytdlp::{
    extract_media_info, parse_ytdlp_json, MediaDownloadMode, MediaFormatOption, MediaInfo,
};

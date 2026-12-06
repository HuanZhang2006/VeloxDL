use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::{CoreError, Result};

/// Protocol classification used by the smart router and protocol extension trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtocolKind {
    Http,
    Hls,
    Dash,
    BitTorrent,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolProbeInfo {
    pub protocol: ProtocolKind,
    pub display_name: String,
    pub total_bytes: Option<u64>,
    pub supports_range: bool,
}

/// Extension point for pluggable download protocols (e.g. future `librqbit` BitTorrent backend).
#[async_trait]
pub trait DownloadProtocol: Send + Sync {
    fn name(&self) -> &'static str;

    fn supports_url(&self, url: &str) -> bool;

    async fn probe(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<ProtocolProbeInfo>;
}

/// Inspect URL scheme/path to classify protocol before performing HTTP requests.
pub fn detect_protocol(raw_url: &str) -> Result<ProtocolKind> {
    let trimmed = raw_url.trim();
    let lower = trimmed.to_ascii_lowercase();

    if lower.starts_with("magnet:") || lower.ends_with(".torrent") || lower.contains(".torrent?") {
        return Err(CoreError::UnsupportedProtocol {
            protocol: "bittorrent".to_string(),
            hint: "BitTorrent/Magnet links are not enabled yet; DownloadProtocol trait is ready for librqbit integration.".to_string(),
        });
    }

    if lower.starts_with("http://") || lower.starts_with("https://") {
        let path_part = lower.split('?').next().unwrap_or(&lower);
        let path_part = path_part.split('#').next().unwrap_or(path_part);
        if path_part.ends_with(".m3u8") || path_part.ends_with(".m3u") {
            return Ok(ProtocolKind::Hls);
        }
        if path_part.ends_with(".mpd") {
            return Ok(ProtocolKind::Dash);
        }
        return Ok(ProtocolKind::Http);
    }

    Err(CoreError::InvalidUrl(format!(
        "unsupported or invalid URL scheme: {}",
        velox_storage::sanitize_url(trimmed)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_protocols_and_rejects_magnet_with_structured_error() {
        assert_eq!(
            detect_protocol("https://cdn.example.com/live/master.m3u8?token=abc").unwrap(),
            ProtocolKind::Hls
        );
        assert_eq!(
            detect_protocol("https://cdn.example.com/stream.mpd").unwrap(),
            ProtocolKind::Dash
        );
        assert_eq!(
            detect_protocol("https://cdn.example.com/file.zip").unwrap(),
            ProtocolKind::Http
        );

        let err = detect_protocol("magnet:?xt=urn:btih:1234567890abcdef").unwrap_err();
        assert!(matches!(
            err,
            CoreError::UnsupportedProtocol { ref protocol, .. } if protocol == "bittorrent"
        ));

        let err2 = detect_protocol("https://tracker.example/ubuntu.torrent").unwrap_err();
        assert!(matches!(err2, CoreError::UnsupportedProtocol { .. }));
    }
}

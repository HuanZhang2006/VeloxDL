use reqwest::header::{
    CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, LAST_MODIFIED, RANGE,
};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::{CoreError, Result};
use crate::filename::extract_filename;
use crate::http::client::build_header_map;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpProbeResult {
    pub url: String,
    pub final_url: String,
    pub status: u16,
    pub content_type: Option<String>,
    pub total_bytes: Option<u64>,
    pub supports_range: bool,
    pub filename: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub is_html: bool,
}

/// Lightweight probe using `GET` with `Range: bytes=0-0` (never relying on `HEAD`).
pub async fn probe_http_url(
    client: &reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<HttpProbeResult> {
    let req_headers = build_header_map(headers);
    let response = client
        .get(url)
        .headers(req_headers)
        .header(RANGE, "bytes=0-0")
        .send()
        .await?;

    let status = response.status();
    let final_url = response.url().to_string();

    if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
    ) {
        return Err(CoreError::LinkExpired {
            status: status.as_u16(),
            message: format!(
                "source rejected probe with HTTP {} for {}",
                status.as_u16(),
                velox_storage::sanitize_url(&final_url)
            ),
        });
    }

    if !status.is_success() && status != StatusCode::PARTIAL_CONTENT {
        return Err(CoreError::HttpStatus {
            status: status.as_u16(),
            message: format!(
                "probe failed with HTTP {} for {}",
                status.as_u16(),
                velox_storage::sanitize_url(&final_url)
            ),
        });
    }

    let resp_headers = response.headers();
    let content_type = resp_headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let is_html = content_type
        .as_deref()
        .map(|ct| {
            let lower = ct.to_ascii_lowercase();
            lower.starts_with("text/html") || lower.starts_with("application/xhtml+xml")
        })
        .unwrap_or(false);

    let content_disposition = resp_headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok());

    let etag = resp_headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let last_modified = resp_headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let (supports_range, total_bytes) = if status == StatusCode::PARTIAL_CONTENT {
        let total = resp_headers
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        (total.is_some(), total)
    } else {
        let len = resp_headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok());
        (false, len)
    };

    let filename = extract_filename(content_disposition, &final_url, None);

    // Drop response immediately without reading remaining stream.
    drop(response);

    Ok(HttpProbeResult {
        url: url.to_string(),
        final_url,
        status: status.as_u16(),
        content_type,
        total_bytes,
        supports_range,
        filename,
        etag,
        last_modified,
        is_html,
    })
}

/// Parse total length from `Content-Range: bytes 0-0/12345` or `bytes 0-0/*`.
pub fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_part) = header.trim().rsplit_once('/')?;
    let trimmed = total_part.trim();
    if trimmed == "*" {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_range_header_values() {
        assert_eq!(
            parse_content_range_total("bytes 0-0/16777216"),
            Some(16777216)
        );
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }
}

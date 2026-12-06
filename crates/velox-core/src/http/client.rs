use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::collections::BTreeMap;
use std::time::Duration;
use velox_storage::ProxyMode;

use crate::error::{CoreError, Result};

pub const DEFAULT_USER_AGENT: &str = "VeloxDL/0.1.0";

#[derive(Debug, Clone)]
pub struct HttpClientConfig {
    pub proxy_mode: ProxyMode,
    pub proxy_url: Option<String>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub user_agent: String,
}

impl Default for HttpClientConfig {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::System,
            proxy_url: None,
            connect_timeout: Duration::from_secs(20),
            read_timeout: Duration::from_secs(45),
            user_agent: DEFAULT_USER_AGENT.to_string(),
        }
    }
}

/// Build the VeloxDL HTTP client with rustls and explicit auto-decompression DISABLED.
///
/// Explicitly calling `.no_gzip().no_brotli().no_deflate()` prevents silent byte-offset
/// corruption when servers respond with `Content-Encoding: gzip/br/deflate`.
pub fn build_http_client(cfg: &HttpClientConfig) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .connect_timeout(cfg.connect_timeout)
        .read_timeout(cfg.read_timeout)
        .pool_max_idle_per_host(32)
        .user_agent(&cfg.user_agent);

    match cfg.proxy_mode {
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::System => {
            // reqwest uses system proxy environment settings by default.
        }
        ProxyMode::Custom => {
            if let Some(url) = cfg.proxy_url.as_deref().filter(|s| !s.trim().is_empty()) {
                let proxy = reqwest::Proxy::all(url)
                    .map_err(|e| CoreError::InvalidUrl(format!("invalid proxy URL: {e}")))?;
                builder = builder.proxy(proxy);
            }
        }
    }

    Ok(builder.build()?)
}

/// Convert string header map into a `reqwest::header::HeaderMap`, skipping invalid headers
/// and stripping `Range` (managed explicitly by probe/workers).
pub fn build_header_map(headers: &BTreeMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        let lower = k.trim().to_ascii_lowercase();
        if lower == "range" || lower == "accept-encoding" || lower.is_empty() {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.trim().as_bytes()),
            HeaderValue::from_str(v.trim()),
        ) {
            map.insert(name, val);
        }
    }
    map
}

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use velox_storage::ProxyMode;

use crate::error::{CoreError, Result};

/// Shared holder for `reqwest::Client` that supports atomic full-pool replacement
/// on system sleep/wake or repeated half-open socket stalls.
#[derive(Clone)]
pub struct ClientPool {
    client: Arc<RwLock<reqwest::Client>>,
    config: Arc<RwLock<HttpClientConfig>>,
    rebuild_count: Arc<AtomicU64>,
}

impl ClientPool {
    pub fn new(cfg: HttpClientConfig) -> Result<Self> {
        let client = build_http_client(&cfg)?;
        Ok(Self {
            client: Arc::new(RwLock::new(client)),
            config: Arc::new(RwLock::new(cfg)),
            rebuild_count: Arc::new(AtomicU64::new(0)),
        })
    }

    pub async fn get(&self) -> reqwest::Client {
        self.client.read().await.clone()
    }

    pub async fn update_config(&self, cfg: HttpClientConfig) -> Result<()> {
        let fresh = build_http_client(&cfg)?;
        *self.config.write().await = cfg;
        *self.client.write().await = fresh;
        self.rebuild_count.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    /// Construct a brand-new `reqwest::Client` instance and swap it in,
    /// discarding all pooled TCP/H2 connections and stale DNS state.
    pub async fn rebuild(&self) -> Result<()> {
        let cfg = self.config.read().await.clone();
        let fresh = build_http_client(&cfg)?;
        *self.client.write().await = fresh;
        self.rebuild_count.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn rebuild_count(&self) -> u64 {
        self.rebuild_count.load(Ordering::Acquire)
    }
}

pub const DEFAULT_USER_AGENT: &str = "VeloxDL/0.1.0";

/// Layer 1–4 network resilience configuration for half-open dead sockets,
/// trickle-stall eviction, and system sleep/wake recovery.
#[derive(Debug, Clone)]
pub struct ResilienceConfig {
    /// L2: Max idle duration waiting for the next body packet before evicting a dead socket (default 15s).
    pub read_idle_timeout: Duration,
    /// L3: Sliding window duration for measuring connection throughput (default 10s).
    pub stall_window: Duration,
    /// L3: Minimum healthy throughput in bytes/sec when unthrottled (default 16 KiB/s).
    pub min_healthy_bps: u64,
    /// L3: Evict worker if its throughput falls below this fraction of sibling workers' average speed (default 0.10).
    pub peer_speed_ratio: f64,
    /// L4: Brief settle delay after a system sleep/wake reset to allow NIC/DHCP recovery (default 2s).
    pub wake_reset_delay: Duration,
}

impl Default for ResilienceConfig {
    fn default() -> Self {
        Self {
            read_idle_timeout: Duration::from_secs(15),
            stall_window: Duration::from_secs(10),
            min_healthy_bps: 16 * 1024,
            peer_speed_ratio: 0.10,
            wake_reset_delay: Duration::from_secs(2),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HttpClientConfig {
    pub proxy_mode: ProxyMode,
    pub proxy_url: Option<String>,
    /// L1: Connection establishment timeout only (NEVER set total request `.timeout()`).
    pub connect_timeout: Duration,
    /// L1: Kernel TCP Keepalive probe idle interval (default 15s).
    pub tcp_keepalive: Option<Duration>,
    /// L1: HTTP/2 PING interval for detecting dead multiplexed connections (default 15s).
    pub http2_keep_alive_interval: Option<Duration>,
    /// L1: HTTP/2 PING response timeout (default 10s).
    pub http2_keep_alive_timeout: Duration,
    /// L1: Evict stale pooled idle connections aggressively (default 30s).
    pub pool_idle_timeout: Option<Duration>,
    pub user_agent: String,
}

impl Default for HttpClientConfig {
    fn default() -> Self {
        Self {
            proxy_mode: ProxyMode::System,
            proxy_url: None,
            connect_timeout: Duration::from_secs(10),
            tcp_keepalive: Some(Duration::from_secs(15)),
            http2_keep_alive_interval: Some(Duration::from_secs(15)),
            http2_keep_alive_timeout: Duration::from_secs(10),
            pool_idle_timeout: Some(Duration::from_secs(30)),
            user_agent: DEFAULT_USER_AGENT.to_string(),
        }
    }
}

/// Build the resilient VeloxDL HTTP client with rustls, explicit auto-decompression DISABLED,
/// short-cycle TCP Keepalive, HTTP/2 PING probes, and NO total request `.timeout()`.
///
/// Explicitly calling `.no_gzip().no_brotli().no_deflate()` prevents silent byte-offset
/// corruption when servers respond with `Content-Encoding: gzip/br/deflate`.
pub fn build_http_client(cfg: &HttpClientConfig) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        // Only bound connect latency — NEVER configure global `.timeout()` which kills large downloads.
        .connect_timeout(cfg.connect_timeout)
        .tcp_keepalive(cfg.tcp_keepalive)
        .http2_keep_alive_interval(cfg.http2_keep_alive_interval)
        .http2_keep_alive_timeout(cfg.http2_keep_alive_timeout)
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(cfg.pool_idle_timeout)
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
/// and stripping `Range` / `Accept-Encoding` (managed explicitly by probe/workers).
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

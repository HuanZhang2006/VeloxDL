pub mod backoff;
pub mod client;
pub mod probe;
pub mod wake;

pub use backoff::{compute_jittered_backoff, parse_retry_after, AdaptiveConcurrency};
pub use client::{
    build_header_map, build_http_client, ClientPool, HttpClientConfig, ResilienceConfig,
    DEFAULT_USER_AGENT,
};
pub use probe::{parse_content_range_total, probe_http_url, HttpProbeResult};
pub use wake::{
    detect_clock_jump, spawn_wake_detector, WakeJump, WAKE_MONO_JUMP_THRESHOLD, WAKE_POLL_INTERVAL,
    WAKE_WALL_JUMP_THRESHOLD,
};

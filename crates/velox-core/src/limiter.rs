use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Debug)]
struct BucketState {
    rate_bps: Option<u64>,
    tokens: f64,
    capacity: f64,
    last_refill: Instant,
}

impl BucketState {
    fn new(rate_bps: Option<u64>) -> Self {
        let rate = rate_bps.filter(|&r| r > 0);
        let capacity = rate.map(compute_capacity).unwrap_or(0.0);
        // Start with a modest initial token fill (25% of burst capacity) to prevent large initial spikes.
        Self {
            rate_bps: rate,
            tokens: capacity * 0.25,
            capacity,
            last_refill: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let Some(rate) = self.rate_bps else {
            self.last_refill = now;
            return;
        };
        let elapsed = now
            .saturating_duration_since(self.last_refill)
            .as_secs_f64();
        if elapsed > 0.0 {
            self.tokens = (self.tokens + elapsed * (rate as f64)).min(self.capacity);
            self.last_refill = now;
        }
    }
}

fn compute_capacity(rate_bps: u64) -> f64 {
    // Burst window of ~100ms, clamped between 8 KiB and 256 KiB (never larger than rate itself).
    let burst = (rate_bps / 10).clamp(8 * 1024, 256 * 1024);
    burst.min(rate_bps.max(1024)) as f64
}

/// Async token-bucket bandwidth limiter supporting dynamic runtime rate updates.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    state: Arc<Mutex<BucketState>>,
    notify: Arc<Notify>,
}

impl RateLimiter {
    pub fn new(rate_bps: Option<u64>) -> Self {
        Self {
            state: Arc::new(Mutex::new(BucketState::new(rate_bps))),
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn unlimited() -> Self {
        Self::new(None)
    }

    pub fn current_limit(&self) -> Option<u64> {
        self.state.lock().ok().and_then(|s| s.rate_bps)
    }

    /// Update speed limit dynamically at runtime. `None` or `Some(0)` disables throttling.
    pub fn set_limit(&self, rate_bps: Option<u64>) {
        if let Ok(mut guard) = self.state.lock() {
            let now = Instant::now();
            guard.refill(now);
            let rate = rate_bps.filter(|&r| r > 0);
            guard.rate_bps = rate;
            guard.capacity = rate.map(compute_capacity).unwrap_or(0.0);
            guard.tokens = guard.tokens.min(guard.capacity);
            guard.last_refill = now;
        }
        self.notify.notify_waiters();
    }

    /// Acquire permission to transfer `bytes` bytes, sleeping as needed.
    pub async fn acquire(&self, mut bytes: u64) {
        if bytes == 0 {
            return;
        }

        while bytes > 0 {
            let wait_duration = {
                let Ok(mut guard) = self.state.lock() else {
                    return;
                };
                let Some(rate) = guard.rate_bps else {
                    return;
                };

                let now = Instant::now();
                guard.refill(now);

                // Process at most `capacity` per iteration so large reads don't deadlock.
                let chunk = (bytes as f64).min(guard.capacity.max(1.0));
                if guard.tokens >= chunk {
                    guard.tokens -= chunk;
                    bytes = bytes.saturating_sub(chunk as u64);
                    None
                } else {
                    let deficit = chunk - guard.tokens;
                    let secs = (deficit / (rate as f64)).max(0.002);
                    Some(Duration::from_secs_f64(secs.min(0.25)))
                }
            };

            if let Some(delay) = wait_duration {
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = self.notify.notified() => {}
                }
            }
        }
    }
}

/// Applies both a global limiter and an optional per-task limiter.
#[derive(Debug, Clone)]
pub struct CompositeLimiter {
    global: RateLimiter,
    task: RateLimiter,
}

impl CompositeLimiter {
    pub fn new(global: RateLimiter, task: RateLimiter) -> Self {
        Self { global, task }
    }

    pub async fn acquire(&self, bytes: u64) {
        self.task.acquire(bytes).await;
        self.global.acquire(bytes).await;
    }

    /// Returns `true` when either global or per-task bandwidth limiting is active.
    /// Used by the L3 Stall Watchdog to prevent false-positive eviction on intentionally throttled downloads.
    pub fn is_rate_limited(&self) -> bool {
        self.global.current_limit().is_some() || self.task.current_limit().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn token_bucket_throttles_within_tolerance_and_updates_dynamically() {
        let rate: u64 = 500 * 1024; // 500 KiB/s
        let limiter = RateLimiter::new(Some(rate));

        let start = Instant::now();
        let mut total = 0u64;
        while start.elapsed() < Duration::from_millis(700) {
            limiter.acquire(16 * 1024).await;
            total += 16 * 1024;
        }
        let elapsed = start.elapsed().as_secs_f64();
        let avg_bps = (total as f64) / elapsed;

        // Allow +/- 35% tolerance for OS timer granularity in CI/Windows environments.
        assert!(
            avg_bps >= (rate as f64) * 0.65 && avg_bps <= (rate as f64) * 1.35,
            "expected ~{} B/s, measured {:.0} B/s",
            rate,
            avg_bps
        );

        // Dynamically raise limit to unlimited and confirm near-instant acquisition.
        limiter.set_limit(None);
        let fast_start = Instant::now();
        limiter.acquire(2 * 1024 * 1024).await;
        assert!(fast_start.elapsed() < Duration::from_millis(50));
    }
}

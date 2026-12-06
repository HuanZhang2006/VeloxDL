use rand::Rng;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Parse `Retry-After` header (integer seconds or IMF-fixdate HTTP date).
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    if let Ok(target) = httpdate::parse_http_date(trimmed) {
        if let Ok(delta) = target.duration_since(SystemTime::now()) {
            return Some(delta);
        }
        return Some(Duration::from_secs(0));
    }
    None
}

/// Adaptive concurrency controller for 429 / 503 / connection-reset mitigation.
///
/// Whenever any worker hits rate limiting or transient overload, the active concurrency
/// cap is halved (down to 1) and a jittered exponential backoff (or server `Retry-After`)
/// is enforced before retrying.
#[derive(Debug)]
pub struct AdaptiveConcurrency {
    current_limit: AtomicU32,
    max_limit: u32,
    active_workers: AtomicU32,
    consecutive_throttles: AtomicU32,
    cooldown_until_ms: AtomicU64,
}

impl AdaptiveConcurrency {
    pub fn new(initial_limit: u32) -> Self {
        let cap = initial_limit.max(1);
        Self {
            current_limit: AtomicU32::new(cap),
            max_limit: cap,
            active_workers: AtomicU32::new(0),
            consecutive_throttles: AtomicU32::new(0),
            cooldown_until_ms: AtomicU64::new(0),
        }
    }

    pub fn current_limit(&self) -> u32 {
        self.current_limit.load(Ordering::Acquire)
    }

    pub fn active_count(&self) -> u32 {
        self.active_workers.load(Ordering::Acquire)
    }

    /// Try to acquire an active worker slot respecting the current adaptive concurrency limit.
    pub fn try_acquire_slot(&self) -> Option<ConcurrencyPermit<'_>> {
        loop {
            let limit = self.current_limit.load(Ordering::Acquire);
            let active = self.active_workers.load(Ordering::Acquire);
            if active >= limit {
                return None;
            }
            if self
                .active_workers
                .compare_exchange(active, active + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(ConcurrencyPermit { controller: self });
            }
        }
    }

    /// Record a `429` / `503` / reset event: halve concurrency (min 1) and compute backoff delay.
    pub fn on_rate_limited(&self, retry_after: Option<Duration>) -> Duration {
        let attempt = self.consecutive_throttles.fetch_add(1, Ordering::AcqRel) + 1;

        // Halve current limit atomically (down to 1).
        let _ = self
            .current_limit
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur <= 1 {
                    Some(1)
                } else {
                    Some((cur / 2).max(1))
                }
            });

        let delay = compute_jittered_backoff(attempt, retry_after);
        let until = now_ms().saturating_add(delay.as_millis() as u64);
        self.cooldown_until_ms.fetch_max(until, Ordering::AcqRel);
        delay
    }

    /// Record a successful healthy transfer chunk, clearing consecutive error counter.
    pub fn on_success(&self) {
        self.consecutive_throttles.store(0, Ordering::Release);
    }

    /// Wait if a shared rate-limit cooldown is currently active.
    pub async fn wait_cooldown(&self) {
        let now = now_ms();
        let until = self.cooldown_until_ms.load(Ordering::Acquire);
        if until > now {
            tokio::time::sleep(Duration::from_millis(until - now)).await;
        }
    }

    pub fn max_limit(&self) -> u32 {
        self.max_limit
    }
}

pub struct ConcurrencyPermit<'a> {
    controller: &'a AdaptiveConcurrency,
}

impl Drop for ConcurrencyPermit<'_> {
    fn drop(&mut self) {
        self.controller
            .active_workers
            .fetch_sub(1, Ordering::AcqRel);
    }
}

pub fn compute_jittered_backoff(attempt: u32, retry_after: Option<Duration>) -> Duration {
    let mut rng = rand::thread_rng();
    if let Some(ra) = retry_after {
        let capped = ra.min(Duration::from_secs(30));
        let jitter_ms = rng.gen_range(20u64..=120u64);
        return capped + Duration::from_millis(jitter_ms);
    }
    let exp = attempt.saturating_sub(1).min(6);
    let base_ms = 200u64.saturating_mul(1u64 << exp).min(15_000);
    let jitter_ms = rng.gen_range(0u64..=(base_ms / 3).max(25));
    Duration::from_millis(base_ms + jitter_ms)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_concurrency_down_to_one_and_parses_retry_after() {
        let ctrl = AdaptiveConcurrency::new(8);
        assert_eq!(ctrl.current_limit(), 8);

        let d1 = ctrl.on_rate_limited(Some(Duration::from_secs(1)));
        assert_eq!(ctrl.current_limit(), 4);
        assert!(d1 >= Duration::from_secs(1));

        ctrl.on_rate_limited(None);
        assert_eq!(ctrl.current_limit(), 2);

        ctrl.on_rate_limited(None);
        assert_eq!(ctrl.current_limit(), 1);

        ctrl.on_rate_limited(None);
        assert_eq!(ctrl.current_limit(), 1);

        assert_eq!(parse_retry_after("3"), Some(Duration::from_secs(3)));
        assert_eq!(parse_retry_after("0"), Some(Duration::from_secs(0)));
    }
}

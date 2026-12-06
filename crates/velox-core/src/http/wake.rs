use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Default tick cadence for wall-clock vs monotonic-clock sleep/wake checks.
pub const WAKE_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// Wall-clock jump relative to monotonic clock threshold indicating system sleep/wake.
pub const WAKE_WALL_JUMP_THRESHOLD: Duration = Duration::from_secs(8);
/// Monotonic jump threshold for platforms that freeze timers during system suspend.
pub const WAKE_MONO_JUMP_THRESHOLD: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeJump {
    pub wall_jump: Duration,
    pub mono_elapsed: Duration,
}

/// Pure sleep/wake detection check comparing monotonic elapsed time against wall-clock elapsed time.
pub fn detect_clock_jump(
    mono_elapsed: Duration,
    wall_elapsed: Duration,
    wall_threshold: Duration,
    mono_threshold: Duration,
) -> Option<WakeJump> {
    let wall_jump = wall_elapsed.saturating_sub(mono_elapsed);
    if wall_jump > wall_threshold || mono_elapsed > mono_threshold {
        Some(WakeJump {
            wall_jump,
            mono_elapsed,
        })
    } else {
        None
    }
}

/// Cross-platform zero-dependency system sleep/wake detector.
///
/// Periodically compares `Instant` (monotonic) against `SystemTime` (wall clock).
/// When a sleep/wake jump is detected, invokes `on_wake` so the manager rebuilds
/// `reqwest::Client` (evicting dead pooled sockets and stale DNS cache) and broadcasts
/// a network reset to all active workers.
pub fn spawn_wake_detector<F, Fut>(
    cancel: Arc<AtomicBool>,
    on_wake: F,
) -> tokio::task::JoinHandle<()>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut last_wall = SystemTime::now();
        let mut last_mono = Instant::now();

        while !cancel.load(Ordering::Acquire) {
            tokio::time::sleep(WAKE_POLL_INTERVAL).await;
            if cancel.load(Ordering::Acquire) {
                break;
            }

            let now_wall = SystemTime::now();
            let now_mono = Instant::now();
            let mono_elapsed = now_mono.saturating_duration_since(last_mono);
            let wall_elapsed = now_wall.duration_since(last_wall).unwrap_or(Duration::ZERO);

            if let Some(jump) = detect_clock_jump(
                mono_elapsed,
                wall_elapsed,
                WAKE_WALL_JUMP_THRESHOLD,
                WAKE_MONO_JUMP_THRESHOLD,
            ) {
                tracing::warn!(
                    wall_jump_ms = jump.wall_jump.as_millis() as u64,
                    mono_elapsed_ms = jump.mono_elapsed.as_millis() as u64,
                    "system wake or clock jump detected; rebuilding HTTP client pool and resetting workers"
                );
                on_wake().await;
            }

            last_wall = now_wall;
            last_mono = now_mono;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_wall_and_monotonic_sleep_jumps_without_false_positives() {
        // Normal 2s tick
        assert!(detect_clock_jump(
            Duration::from_secs(2),
            Duration::from_secs(2),
            WAKE_WALL_JUMP_THRESHOLD,
            WAKE_MONO_JUMP_THRESHOLD
        )
        .is_none());

        // Minor NTP forward adjustment (3s) -> ignored
        assert!(detect_clock_jump(
            Duration::from_secs(2),
            Duration::from_secs(5),
            WAKE_WALL_JUMP_THRESHOLD,
            WAKE_MONO_JUMP_THRESHOLD
        )
        .is_none());

        // Backwards NTP adjustment (wall_elapsed saturated to 0) -> ignored
        assert!(detect_clock_jump(
            Duration::from_secs(2),
            Duration::ZERO,
            WAKE_WALL_JUMP_THRESHOLD,
            WAKE_MONO_JUMP_THRESHOLD
        )
        .is_none());

        // Typical laptop sleep/wake: monotonic stepped 2s, wall jumped 45s
        let wake = detect_clock_jump(
            Duration::from_secs(2),
            Duration::from_secs(45),
            WAKE_WALL_JUMP_THRESHOLD,
            WAKE_MONO_JUMP_THRESHOLD,
        )
        .unwrap();
        assert_eq!(wake.wall_jump, Duration::from_secs(43));

        // Suspended timer platform: monotonic itself jumped 15s
        let mono_wake = detect_clock_jump(
            Duration::from_secs(15),
            Duration::from_secs(15),
            WAKE_WALL_JUMP_THRESHOLD,
            WAKE_MONO_JUMP_THRESHOLD,
        )
        .unwrap();
        assert_eq!(mono_wake.mono_elapsed, Duration::from_secs(15));
    }
}

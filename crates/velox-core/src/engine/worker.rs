use futures_util::StreamExt;
use reqwest::header::{RANGE, RETRY_AFTER};
use reqwest::StatusCode;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Notify};

use crate::engine::scheduler::ChunkScheduler;
use crate::error::{CoreError, Result};
use crate::http::backoff::{compute_jittered_backoff, parse_retry_after, AdaptiveConcurrency};
use crate::http::client::{build_header_map, ClientPool, ResilienceConfig};
use crate::io::{RandomAccessFile, WorkerWriteBuffer};
use crate::limiter::CompositeLimiter;

const MAX_CHUNK_RETRIES: u32 = 10;
const MIN_SIBLING_AVG_FOR_RELATIVE_STALL: u64 = 128 * 1024; // 128 KiB/s

pub struct MultiWorkerContext {
    pub client_pool: ClientPool,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub file: RandomAccessFile,
    pub scheduler: Arc<ChunkScheduler>,
    pub limiter: CompositeLimiter,
    pub concurrency: Arc<AdaptiveConcurrency>,
    pub resilience: ResilienceConfig,
    pub net_reset_tx: broadcast::Sender<()>,
    pub cancel: Arc<AtomicBool>,
    pub cancel_notify: Arc<Notify>,
    pub fatal_error: Arc<Mutex<Option<CoreError>>>,
    pub worker_speeds: Arc<Vec<AtomicU64>>,
    pub stall_evictions: Arc<AtomicU64>,
}

/// Run a single resilient worker coroutine in the dynamic work-stealing HTTP pool.
///
/// Implements 4-layer network defense:
/// - L1: Short-cycle TCP Keepalive + H2 PING configured in `ClientPool`
/// - L2: Per-packet `tokio::time::timeout(read_idle_timeout, stream.next())`
/// - L3: Sliding-window throughput Stall Watchdog (paused whenever rate limiting is active)
/// - L4: System wake / network-reset listener + full `ClientPool::rebuild()` after repeated stalls
pub async fn run_multi_worker(ctx: Arc<MultiWorkerContext>, worker_idx: usize) {
    let base_headers = build_header_map(&ctx.headers);
    let mut net_reset_rx = ctx.net_reset_tx.subscribe();
    let mut consecutive_failures = 0u32;
    let mut consecutive_stalls = 0u32;

    loop {
        if ctx.cancel.load(Ordering::Acquire) || ctx.scheduler.is_all_complete() {
            break;
        }

        // Honor any active server-wide cooldown from 429/503 responses.
        ctx.concurrency.wait_cooldown().await;
        if ctx.cancel.load(Ordering::Acquire) || ctx.scheduler.is_all_complete() {
            break;
        }

        // Respect adaptive concurrency limit before claiming a chunk.
        let Some(_permit) = ctx.concurrency.try_acquire_slot() else {
            sleep_or_cancel(Duration::from_millis(50), &ctx.cancel, &ctx.cancel_notify).await;
            continue;
        };

        let Some(handle) = ctx.scheduler.acquire_work() else {
            // No unassigned chunks and no active chunk has >= min_split_size left.
            break;
        };

        let progress_before = ctx.scheduler.downloaded_bytes();
        let outcome = download_chunk_range(
            &ctx,
            &base_headers,
            handle.chunk_id,
            worker_idx,
            &mut net_reset_rx,
        )
        .await;
        ctx.scheduler.release_chunk(handle.chunk_id);
        set_worker_speed(&ctx.worker_speeds, worker_idx, 0);

        // If durable progress was made on disk during this connection, reset failure counters.
        let made_progress = ctx.scheduler.downloaded_bytes() > progress_before;
        if made_progress {
            consecutive_failures = 0;
        }

        match outcome {
            Ok(()) => {
                consecutive_failures = 0;
                consecutive_stalls = 0;
                ctx.concurrency.on_success();
            }
            Err(CoreError::Cancelled) => {
                break;
            }
            Err(CoreError::NetworkReset) => {
                // System woke from sleep or network reset was broadcast; brief settle for NIC/DHCP.
                consecutive_stalls = 0;
                drop(_permit);
                sleep_or_cancel(
                    ctx.resilience.wake_reset_delay,
                    &ctx.cancel,
                    &ctx.cancel_notify,
                )
                .await;
            }
            Err(err @ CoreError::LinkExpired { .. }) => {
                tracing::warn!(worker = worker_idx, error = %err, "link expired during transfer");
                record_fatal(&ctx, err);
                break;
            }
            Err(CoreError::RateLimited {
                status,
                retry_after_secs,
            }) => {
                let ra = retry_after_secs.map(Duration::from_secs);
                let delay = ctx.concurrency.on_rate_limited(ra);
                tracing::warn!(
                    worker = worker_idx,
                    status,
                    new_limit = ctx.concurrency.current_limit(),
                    delay_ms = delay.as_millis() as u64,
                    "rate limited; reducing concurrency and backing off"
                );
                drop(_permit);
                sleep_or_cancel(delay, &ctx.cancel, &ctx.cancel_notify).await;
            }
            Err(CoreError::ConnectionStalled { reason }) => {
                consecutive_stalls += 1;
                if !made_progress {
                    consecutive_failures += 1;
                }
                tracing::warn!(
                    worker = worker_idx,
                    consecutive_stalls,
                    reason = %reason,
                    "evicted stalled/half-open connection; reconnecting from durable offset"
                );
                // After 2 consecutive stalls/timeouts, rebuild the entire Client to flush dirty pooled sockets.
                if consecutive_stalls >= 2 {
                    let _ = ctx.client_pool.rebuild().await;
                }
                if consecutive_failures > MAX_CHUNK_RETRIES {
                    record_fatal(&ctx, CoreError::ConnectionStalled { reason });
                    break;
                }
                let delay = compute_jittered_backoff(consecutive_stalls.min(4), None)
                    .min(Duration::from_secs(4));
                drop(_permit);
                sleep_or_cancel(delay, &ctx.cancel, &ctx.cancel_notify).await;
            }
            Err(err) => {
                consecutive_failures += 1;
                if consecutive_failures > MAX_CHUNK_RETRIES {
                    tracing::error!(
                        worker = worker_idx,
                        attempts = consecutive_failures,
                        error = %err,
                        "worker exceeded retry budget"
                    );
                    record_fatal(&ctx, err);
                    break;
                }
                let delay = if consecutive_failures >= 2 {
                    let _ = ctx.client_pool.rebuild().await;
                    ctx.concurrency.on_rate_limited(None)
                } else {
                    compute_jittered_backoff(consecutive_failures, None)
                };
                tracing::warn!(
                    worker = worker_idx,
                    attempt = consecutive_failures,
                    delay_ms = delay.as_millis() as u64,
                    error = %err,
                    "transient chunk error; retrying"
                );
                drop(_permit);
                sleep_or_cancel(delay, &ctx.cancel, &ctx.cancel_notify).await;
            }
        }
    }
}

async fn download_chunk_range(
    ctx: &MultiWorkerContext,
    base_headers: &reqwest::header::HeaderMap,
    chunk_id: u32,
    worker_idx: usize,
    net_reset_rx: &mut broadcast::Receiver<()>,
) -> Result<()> {
    let Some((start_pos, initial_end)) = ctx.scheduler.current_range(chunk_id) else {
        return Ok(());
    };
    if start_pos >= initial_end {
        return Ok(());
    }

    // Always grab the latest reqwest::Client from ClientPool so wake rebuilds take effect immediately.
    let client = ctx.client_pool.get().await;
    let range_header = format!("bytes={start_pos}-{}", initial_end - 1);
    let req_fut = client
        .get(&ctx.url)
        .headers(base_headers.clone())
        .header(RANGE, range_header)
        .send();

    let response = tokio::select! {
        _ = wait_cancelled(&ctx.cancel, &ctx.cancel_notify) => {
            return Err(CoreError::Cancelled);
        }
        recv = net_reset_rx.recv() => {
            if matches!(recv, Ok(()) | Err(broadcast::error::RecvError::Lagged(_))) {
                return Err(CoreError::NetworkReset);
            }
            return Err(CoreError::Cancelled);
        }
        res = tokio::time::timeout(ctx.resilience.read_idle_timeout, req_fut) => {
            match res {
                Ok(inner) => inner?,
                Err(_) => {
                    ctx.stall_evictions.fetch_add(1, Ordering::AcqRel);
                    return Err(CoreError::ConnectionStalled {
                        reason: "response header timeout".to_string(),
                    });
                }
            }
        }
    };

    let status = response.status();
    if matches!(
        status,
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
    ) {
        return Err(CoreError::LinkExpired {
            status: status.as_u16(),
            message: format!(
                "source returned HTTP {} for {}",
                status.as_u16(),
                velox_storage::sanitize_url(&ctx.url)
            ),
        });
    }

    if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
        let retry_after_secs = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after)
            .map(|d| d.as_secs());
        return Err(CoreError::RateLimited {
            status: status.as_u16(),
            retry_after_secs,
        });
    }

    if status != StatusCode::PARTIAL_CONTENT && !status.is_success() {
        return Err(CoreError::HttpStatus {
            status: status.as_u16(),
            message: format!(
                "unexpected HTTP {} on range request for {}",
                status.as_u16(),
                velox_storage::sanitize_url(&ctx.url)
            ),
        });
    }

    let mut write_buf = WorkerWriteBuffer::new(ctx.file.clone(), start_pos);
    let mut stream = response.bytes_stream();
    let mut stream_err: Option<CoreError> = None;

    // L3 Stall Watchdog sliding window state
    let mut window_start = Instant::now();
    let mut window_bytes: u64 = 0;

    loop {
        let next_pkt = tokio::select! {
            biased;
            _ = wait_cancelled(&ctx.cancel, &ctx.cancel_notify) => {
                stream_err = Some(CoreError::Cancelled);
                break;
            }
            recv = net_reset_rx.recv() => {
                if matches!(recv, Ok(()) | Err(broadcast::error::RecvError::Lagged(_))) {
                    tracing::info!(worker = worker_idx, "dropping stale stream on wake/network reset");
                    stream_err = Some(CoreError::NetworkReset);
                } else {
                    stream_err = Some(CoreError::Cancelled);
                }
                break;
            }
            pkt = tokio::time::timeout(ctx.resilience.read_idle_timeout, stream.next()) => pkt,
        };

        match next_pkt {
            Ok(Some(Ok(bytes))) => {
                if bytes.is_empty() {
                    continue;
                }

                let Some((_offset, allowed, reached_end)) =
                    ctx.scheduler.claim_bytes(chunk_id, bytes.len())
                else {
                    break;
                };

                if allowed == 0 {
                    // Chunk end was dynamically shrunk by a stealer; exit cleanly.
                    break;
                }

                ctx.limiter.acquire(allowed as u64).await;

                let flushed = write_buf.push(&bytes[..allowed]).await?;
                if flushed > 0 {
                    ctx.scheduler.commit_flushed(chunk_id, flushed);
                }

                window_bytes += allowed as u64;

                // L3: Sliding-window throughput Stall Watchdog (strictly paused while rate-limited).
                let elapsed = window_start.elapsed();
                if elapsed >= ctx.resilience.stall_window {
                    let bps = (window_bytes as f64 / elapsed.as_secs_f64()) as u64;
                    set_worker_speed(&ctx.worker_speeds, worker_idx, bps);

                    if !ctx.limiter.is_rate_limited() {
                        let sibling_avg = compute_sibling_avg_bps(&ctx.worker_speeds, worker_idx);
                        let below_absolute = bps < ctx.resilience.min_healthy_bps;
                        let below_relative = sibling_avg >= MIN_SIBLING_AVG_FOR_RELATIVE_STALL
                            && (bps as f64)
                                < (sibling_avg as f64) * ctx.resilience.peer_speed_ratio;

                        if below_absolute || below_relative {
                            ctx.stall_evictions.fetch_add(1, Ordering::AcqRel);
                            tracing::warn!(
                                worker = worker_idx,
                                bps,
                                sibling_avg,
                                min_healthy_bps = ctx.resilience.min_healthy_bps,
                                "L3 stall watchdog evicting trickling connection"
                            );
                            stream_err = Some(CoreError::ConnectionStalled {
                                reason: format!("trickle stall ({bps} B/s)"),
                            });
                            break;
                        }
                    }

                    window_start = Instant::now();
                    window_bytes = 0;
                }

                if reached_end {
                    break;
                }
            }
            Ok(Some(Err(e))) => {
                stream_err = Some(e.into());
                break;
            }
            Ok(None) => {
                // EOF reached (if premature, outer loop sees flushed < end and resumes seamlessly).
                break;
            }
            Err(_) => {
                // L2: Read-idle timeout — zero packets arrived within read_idle_timeout.
                ctx.stall_evictions.fetch_add(1, Ordering::AcqRel);
                tracing::warn!(
                    worker = worker_idx,
                    timeout_ms = ctx.resilience.read_idle_timeout.as_millis() as u64,
                    "L2 read-idle timeout detected half-open dead socket"
                );
                stream_err = Some(CoreError::ConnectionStalled {
                    reason: "read idle timeout".to_string(),
                });
                break;
            }
        }
    }

    // Always flush any valid buffered bytes to `.dlpart` BEFORE returning or reconnecting.
    let final_flushed = write_buf.flush().await?;
    if final_flushed > 0 {
        ctx.scheduler.commit_flushed(chunk_id, final_flushed);
    }

    if let Some(err) = stream_err {
        return Err(err);
    }

    Ok(())
}

/// Download a file sequentially when the origin server does not support HTTP Range requests,
/// protected by L2 read-idle timeout and L4 network reset / wake recovery.
#[allow(clippy::too_many_arguments)]
pub async fn run_single_stream_download(
    client_pool: ClientPool,
    url: &str,
    headers: &BTreeMap<String, String>,
    file: RandomAccessFile,
    limiter: CompositeLimiter,
    downloaded_counter: Arc<AtomicU64>,
    resilience: ResilienceConfig,
    mut net_reset_rx: broadcast::Receiver<()>,
    cancel: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
) -> Result<u64> {
    let base_headers = build_header_map(headers);

    for attempt in 0u32..3 {
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }

        let client = client_pool.get().await;
        let response = tokio::select! {
            _ = wait_cancelled(&cancel, &cancel_notify) => return Err(CoreError::Cancelled),
            recv = net_reset_rx.recv() => {
                if matches!(recv, Ok(()) | Err(broadcast::error::RecvError::Lagged(_))) {
                    sleep_or_cancel(resilience.wake_reset_delay, &cancel, &cancel_notify).await;
                    continue;
                }
                return Err(CoreError::Cancelled);
            }
            res = client.get(url).headers(base_headers.clone()).send() => res?,
        };

        let status = response.status();
        if matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
        ) {
            return Err(CoreError::LinkExpired {
                status: status.as_u16(),
                message: format!(
                    "source returned HTTP {} for {}",
                    status.as_u16(),
                    velox_storage::sanitize_url(url)
                ),
            });
        }

        if status == StatusCode::TOO_MANY_REQUESTS || status == StatusCode::SERVICE_UNAVAILABLE {
            let retry_after_secs = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_retry_after)
                .map(|d| d.as_secs());
            return Err(CoreError::RateLimited {
                status: status.as_u16(),
                retry_after_secs,
            });
        }

        if !status.is_success() {
            return Err(CoreError::HttpStatus {
                status: status.as_u16(),
                message: format!(
                    "single-stream request failed with HTTP {} for {}",
                    status.as_u16(),
                    velox_storage::sanitize_url(url)
                ),
            });
        }

        downloaded_counter.store(0, Ordering::Release);
        let mut write_buf = WorkerWriteBuffer::new(file.clone(), 0);
        let mut stream = response.bytes_stream();
        let mut total_written = 0u64;

        loop {
            let next_pkt = tokio::select! {
                biased;
                _ = wait_cancelled(&cancel, &cancel_notify) => {
                    let tail = write_buf.flush().await?;
                    total_written += tail;
                    downloaded_counter.store(total_written, Ordering::Release);
                    return Err(CoreError::Cancelled);
                }
                recv = net_reset_rx.recv() => {
                    if matches!(recv, Ok(()) | Err(broadcast::error::RecvError::Lagged(_))) {
                        break;
                    }
                    return Err(CoreError::Cancelled);
                }
                pkt = tokio::time::timeout(resilience.read_idle_timeout, stream.next()) => pkt,
            };

            match next_pkt {
                Ok(Some(Ok(bytes))) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    limiter.acquire(bytes.len() as u64).await;
                    let flushed = write_buf.push(&bytes).await?;
                    if flushed > 0 {
                        total_written += flushed;
                        downloaded_counter.store(total_written, Ordering::Release);
                    }
                }
                Ok(Some(Err(e))) => {
                    if attempt + 1 < 3 {
                        tracing::warn!(error = %e, "single-stream error; retrying from start");
                        break;
                    }
                    return Err(e.into());
                }
                Ok(None) => {
                    let tail = write_buf.flush().await?;
                    total_written += tail;
                    downloaded_counter.store(total_written, Ordering::Release);
                    return Ok(total_written);
                }
                Err(_) => {
                    if attempt + 1 < 3 {
                        tracing::warn!(
                            "single-stream read-idle timeout; rebuilding client and retrying"
                        );
                        let _ = client_pool.rebuild().await;
                        break;
                    }
                    return Err(CoreError::ConnectionStalled {
                        reason: "single-stream read idle timeout".into(),
                    });
                }
            }
        }

        sleep_or_cancel(resilience.wake_reset_delay, &cancel, &cancel_notify).await;
    }

    Err(CoreError::ConnectionStalled {
        reason: "single-stream exceeded retry attempts".into(),
    })
}

fn set_worker_speed(speeds: &[AtomicU64], idx: usize, bps: u64) {
    if let Some(slot) = speeds.get(idx) {
        slot.store(bps, Ordering::Release);
    }
}

fn compute_sibling_avg_bps(speeds: &[AtomicU64], my_idx: usize) -> u64 {
    let mut sum = 0u64;
    let mut count = 0u64;
    for (idx, slot) in speeds.iter().enumerate() {
        if idx == my_idx {
            continue;
        }
        let s = slot.load(Ordering::Acquire);
        if s > 0 {
            sum = sum.saturating_add(s);
            count += 1;
        }
    }
    sum.checked_div(count).unwrap_or(0)
}

fn record_fatal(ctx: &MultiWorkerContext, err: CoreError) {
    if let Ok(mut guard) = ctx.fatal_error.lock() {
        if guard.is_none() {
            *guard = Some(err);
        }
    }
    ctx.cancel.store(true, Ordering::Release);
    ctx.cancel_notify.notify_waiters();
}

async fn wait_cancelled(cancel: &AtomicBool, notify: &Notify) {
    loop {
        let notified = notify.notified();
        if cancel.load(Ordering::Acquire) {
            return;
        }
        notified.await;
    }
}

async fn sleep_or_cancel(duration: Duration, cancel: &AtomicBool, notify: &Notify) {
    if duration.is_zero() || cancel.load(Ordering::Acquire) {
        return;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => {}
        _ = wait_cancelled(cancel, notify) => {}
    }
}

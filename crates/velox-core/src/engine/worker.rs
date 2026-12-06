use futures_util::StreamExt;
use reqwest::header::{RANGE, RETRY_AFTER};
use reqwest::StatusCode;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::engine::scheduler::ChunkScheduler;
use crate::error::{CoreError, Result};
use crate::http::backoff::{compute_jittered_backoff, parse_retry_after, AdaptiveConcurrency};
use crate::http::client::build_header_map;
use crate::io::{RandomAccessFile, WorkerWriteBuffer};
use crate::limiter::CompositeLimiter;

const MAX_CHUNK_RETRIES: u32 = 8;

pub struct MultiWorkerContext {
    pub client: reqwest::Client,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub file: RandomAccessFile,
    pub scheduler: Arc<ChunkScheduler>,
    pub limiter: CompositeLimiter,
    pub concurrency: Arc<AdaptiveConcurrency>,
    pub cancel: Arc<AtomicBool>,
    pub fatal_error: Arc<Mutex<Option<CoreError>>>,
}

/// Run a single worker coroutine in the dynamic work-stealing HTTP pool.
pub async fn run_multi_worker(ctx: Arc<MultiWorkerContext>, worker_idx: u32) {
    let base_headers = build_header_map(&ctx.headers);
    let mut consecutive_failures = 0u32;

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
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };

        let Some(handle) = ctx.scheduler.acquire_work() else {
            // No unassigned chunks and no active chunk has >= min_split_size left.
            break;
        };

        let outcome = download_chunk_range(&ctx, &base_headers, handle.chunk_id).await;
        ctx.scheduler.release_chunk(handle.chunk_id);

        match outcome {
            Ok(()) => {
                consecutive_failures = 0;
                ctx.concurrency.on_success();
            }
            Err(CoreError::Cancelled) => {
                break;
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
                // Drop permit before sleeping so fewer workers remain active.
                drop(_permit);
                sleep_or_cancel(delay, &ctx.cancel).await;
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
                sleep_or_cancel(delay, &ctx.cancel).await;
            }
        }
    }
}

async fn download_chunk_range(
    ctx: &MultiWorkerContext,
    base_headers: &reqwest::header::HeaderMap,
    chunk_id: u32,
) -> Result<()> {
    let Some((start_pos, initial_end)) = ctx.scheduler.current_range(chunk_id) else {
        return Ok(());
    };
    if start_pos >= initial_end {
        return Ok(());
    }

    let range_header = format!("bytes={start_pos}-{}", initial_end - 1);
    let response = ctx
        .client
        .get(&ctx.url)
        .headers(base_headers.clone())
        .header(RANGE, range_header)
        .send()
        .await?;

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

    while let Some(item) = stream.next().await {
        if ctx.cancel.load(Ordering::Acquire) {
            stream_err = Some(CoreError::Cancelled);
            break;
        }

        let bytes = match item {
            Ok(b) => b,
            Err(e) => {
                stream_err = Some(e.into());
                break;
            }
        };

        if bytes.is_empty() {
            continue;
        }

        let Some((_offset, allowed, reached_end)) =
            ctx.scheduler.claim_bytes(chunk_id, bytes.len())
        else {
            break;
        };

        if allowed == 0 {
            // Chunk end was dynamically shrunk by a stealer; exit cleanly without dropping buffer.
            break;
        }

        ctx.limiter.acquire(allowed as u64).await;

        let flushed = write_buf.push(&bytes[..allowed]).await?;
        if flushed > 0 {
            ctx.scheduler.commit_flushed(chunk_id, flushed);
        }

        if reached_end {
            break;
        }
    }

    // Always flush any remaining buffered bytes before returning or handling errors.
    let final_flushed = write_buf.flush().await?;
    if final_flushed > 0 {
        ctx.scheduler.commit_flushed(chunk_id, final_flushed);
    }

    if let Some(err) = stream_err {
        return Err(err);
    }

    Ok(())
}

/// Download a file sequentially when the origin server does not support HTTP Range requests.
pub async fn run_single_stream_download(
    client: reqwest::Client,
    url: &str,
    headers: &BTreeMap<String, String>,
    file: RandomAccessFile,
    limiter: CompositeLimiter,
    downloaded_counter: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
) -> Result<u64> {
    let base_headers = build_header_map(headers);
    let response = client.get(url).headers(base_headers).send().await?;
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
    let mut write_buf = WorkerWriteBuffer::new(file, 0);
    let mut stream = response.bytes_stream();
    let mut total_written = 0u64;

    while let Some(item) = stream.next().await {
        if cancel.load(Ordering::Acquire) {
            let tail = write_buf.flush().await?;
            total_written += tail;
            downloaded_counter.store(total_written, Ordering::Release);
            return Err(CoreError::Cancelled);
        }

        let bytes = item?;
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

    let tail = write_buf.flush().await?;
    total_written += tail;
    downloaded_counter.store(total_written, Ordering::Release);

    Ok(total_written)
}

fn record_fatal(ctx: &MultiWorkerContext, err: CoreError) {
    if let Ok(mut guard) = ctx.fatal_error.lock() {
        if guard.is_none() {
            *guard = Some(err);
        }
    }
    ctx.cancel.store(true, Ordering::Release);
}

async fn sleep_or_cancel(duration: Duration, cancel: &AtomicBool) {
    let mut remaining = duration;
    let step = Duration::from_millis(50);
    while !remaining.is_zero() {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let s = remaining.min(step);
        tokio::time::sleep(s).await;
        remaining = remaining.saturating_sub(s);
    }
}

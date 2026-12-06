use reqwest::StatusCode;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, Semaphore};

use crate::error::{CoreError, Result};
use crate::hls::crypto::decrypt_aes128_cbc;
use crate::hls::parser::{parse_m3u8, HlsSegment, ParsedPlaylist};
use crate::http::backoff::{compute_jittered_backoff, parse_retry_after};
use crate::http::client::build_header_map;
use crate::limiter::CompositeLimiter;

pub const DEFAULT_HLS_CONCURRENCY: usize = 16;
const MAX_SEGMENT_RETRIES: u32 = 5;

#[derive(Debug, Clone)]
pub struct HlsDownloadOptions {
    pub concurrency: usize,
    pub max_retries: u32,
}

impl Default for HlsDownloadOptions {
    fn default() -> Self {
        Self {
            concurrency: DEFAULT_HLS_CONCURRENCY,
            max_retries: MAX_SEGMENT_RETRIES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HlsDownloadOutcome {
    pub output_path: PathBuf,
    pub total_segments: usize,
    pub total_bytes: u64,
}

#[derive(Clone)]
pub struct HlsProgress {
    pub downloaded_bytes: Arc<AtomicU64>,
    pub completed_segments: Arc<AtomicU64>,
    pub total_segments: Arc<AtomicU64>,
}

impl Default for HlsProgress {
    fn default() -> Self {
        Self {
            downloaded_bytes: Arc::new(AtomicU64::new(0)),
            completed_segments: Arc::new(AtomicU64::new(0)),
            total_segments: Arc::new(AtomicU64::new(0)),
        }
    }
}

/// Download an HLS stream (Master or Media `.m3u8`), concurrently fetching segments with
/// `Semaphore` throttling, per-segment exponential backoff retries, and in-memory AES-128 decryption.
/// Writes decrypted segments sequentially into `output_path`.
#[allow(clippy::too_many_arguments)]
pub async fn download_hls_stream(
    client: reqwest::Client,
    playlist_url: &str,
    headers: &BTreeMap<String, String>,
    output_path: &Path,
    limiter: CompositeLimiter,
    cancel: Arc<AtomicBool>,
    progress: HlsProgress,
    options: HlsDownloadOptions,
) -> Result<HlsDownloadOutcome> {
    let req_headers = build_header_map(headers);

    // 1. Fetch playlist (follow Master -> best Media automatically).
    let (media_url, init_map_uri, segments) =
        resolve_media_playlist(&client, playlist_url, &req_headers).await?;

    if segments.is_empty() {
        return Err(CoreError::Hls(
            "media playlist contains zero segments".into(),
        ));
    }

    progress
        .total_segments
        .store(segments.len() as u64, Ordering::Release);

    // Optional fMP4 init segment.
    let init_bytes = match init_map_uri {
        Some(uri) => {
            Some(fetch_with_retry(&client, &uri, &req_headers, options.max_retries, &cancel).await?)
        }
        None => None,
    };

    // Shared AES-128 key cache to avoid re-fetching the same key URI across segments.
    let key_cache: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
    let semaphore = Arc::new(Semaphore::new(options.concurrency.max(1)));

    // Store decrypted segments to temp files in a staging directory so huge streams do not OOM RAM.
    let stage_dir = output_path.with_extension("hls_stage");
    tokio::task::spawn_blocking({
        let stage_dir = stage_dir.clone();
        move || std::fs::create_dir_all(&stage_dir)
    })
    .await??;

    let mut handles = Vec::with_capacity(segments.len());

    for seg in segments {
        let client = client.clone();
        let req_headers = req_headers.clone();
        let key_cache = Arc::clone(&key_cache);
        let semaphore = Arc::clone(&semaphore);
        let limiter = limiter.clone();
        let cancel = Arc::clone(&cancel);
        let progress = progress.clone();
        let seg_path = stage_dir.join(format!("seg_{:06}.ts", seg.index));
        let max_retries = options.max_retries;

        handles.push(tokio::spawn(async move {
            let _permit = semaphore
                .acquire_owned()
                .await
                .map_err(|_| CoreError::Cancelled)?;

            if cancel.load(Ordering::Acquire) {
                return Err(CoreError::Cancelled);
            }

            let raw =
                fetch_with_retry(&client, &seg.uri, &req_headers, max_retries, &cancel).await?;
            limiter.acquire(raw.len() as u64).await;

            let plain = if let Some(key_spec) = &seg.key {
                let key = fetch_key_cached(
                    &client,
                    &key_spec.uri,
                    &req_headers,
                    &key_cache,
                    max_retries,
                    &cancel,
                )
                .await?;
                decrypt_aes128_cbc(&raw, &key, key_spec.iv)?
            } else {
                raw
            };

            let len = plain.len() as u64;
            let write_path = seg_path.clone();
            tokio::task::spawn_blocking(move || std::fs::write(&write_path, &plain)).await??;

            progress.downloaded_bytes.fetch_add(len, Ordering::AcqRel);
            progress.completed_segments.fetch_add(1, Ordering::AcqRel);
            Ok::<(usize, PathBuf, u64), CoreError>((seg.index, seg_path, len))
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    let mut first_err: Option<CoreError> = None;

    for handle in handles {
        match handle.await {
            Ok(Ok(item)) => results.push(item),
            Ok(Err(e)) => {
                cancel.store(true, Ordering::Release);
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(join_err) => {
                cancel.store(true, Ordering::Release);
                if first_err.is_none() {
                    first_err = Some(CoreError::Join(join_err));
                }
            }
        }
    }

    if let Some(err) = first_err {
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&stage_dir)).await;
        return Err(err);
    }

    results.sort_by_key(|(idx, _, _)| *idx);

    let out_path = output_path.to_path_buf();
    let total_segments = results.len();
    let stage_cleanup = stage_dir.clone();

    let total_bytes = tokio::task::spawn_blocking(move || -> Result<u64> {
        use std::io::Write;
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut out = std::fs::File::create(&out_path)?;
        let mut written = 0u64;

        if let Some(init) = init_bytes {
            out.write_all(&init)?;
            written += init.len() as u64;
        }

        for (_, seg_path, _) in results {
            let mut seg_file = std::fs::File::open(&seg_path)?;
            written += std::io::copy(&mut seg_file, &mut out)?;
        }
        out.sync_data()?;
        let _ = std::fs::remove_dir_all(&stage_cleanup);
        Ok(written)
    })
    .await??;

    tracing::info!(
        playlist = %velox_storage::sanitize_url(&media_url),
        segments = total_segments,
        bytes = total_bytes,
        "HLS download completed"
    );

    Ok(HlsDownloadOutcome {
        output_path: output_path.to_path_buf(),
        total_segments,
        total_bytes,
    })
}

async fn resolve_media_playlist(
    client: &reqwest::Client,
    url: &str,
    headers: &reqwest::header::HeaderMap,
) -> Result<(String, Option<String>, Vec<HlsSegment>)> {
    let mut current_url = url.to_string();
    let cancel = Arc::new(AtomicBool::new(false));

    for _depth in 0..4 {
        let body = fetch_with_retry(client, &current_url, headers, 3, &cancel).await?;
        match parse_m3u8(&current_url, &body)? {
            ParsedPlaylist::Master {
                best_variant_uri, ..
            } => {
                current_url = best_variant_uri;
            }
            ParsedPlaylist::Media {
                init_map_uri,
                segments,
                ..
            } => {
                return Ok((current_url, init_map_uri, segments));
            }
        }
    }

    Err(CoreError::Hls(
        "exceeded maximum master playlist nesting depth".into(),
    ))
}

async fn fetch_key_cached(
    client: &reqwest::Client,
    key_uri: &str,
    headers: &reqwest::header::HeaderMap,
    cache: &Mutex<HashMap<String, Vec<u8>>>,
    max_retries: u32,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    {
        let guard = cache.lock().await;
        if let Some(key) = guard.get(key_uri) {
            return Ok(key.clone());
        }
    }

    let key = fetch_with_retry(client, key_uri, headers, max_retries, cancel).await?;
    let mut guard = cache.lock().await;
    guard.insert(key_uri.to_string(), key.clone());
    Ok(key)
}

async fn fetch_with_retry(
    client: &reqwest::Client,
    url: &str,
    headers: &reqwest::header::HeaderMap,
    max_retries: u32,
    cancel: &AtomicBool,
) -> Result<Vec<u8>> {
    let mut attempt = 0u32;

    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(CoreError::Cancelled);
        }

        let resp_res = client.get(url).headers(headers.clone()).send().await;

        match resp_res {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    match resp.bytes().await {
                        Ok(bytes) => return Ok(bytes.to_vec()),
                        Err(e) => {
                            attempt += 1;
                            if attempt > max_retries {
                                return Err(e.into());
                            }
                        }
                    }
                } else if matches!(
                    status,
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::GONE
                ) {
                    return Err(CoreError::LinkExpired {
                        status: status.as_u16(),
                        message: format!(
                            "HLS resource expired (HTTP {}) for {}",
                            status.as_u16(),
                            velox_storage::sanitize_url(url)
                        ),
                    });
                } else {
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_retry_after);
                    attempt += 1;
                    if attempt > max_retries {
                        return Err(CoreError::HttpStatus {
                            status: status.as_u16(),
                            message: format!(
                                "HLS segment request failed with HTTP {} after {} retries",
                                status.as_u16(),
                                max_retries
                            ),
                        });
                    }
                    let delay = compute_jittered_backoff(attempt, retry_after);
                    tokio::time::sleep(delay).await;
                    continue;
                }
            }
            Err(e) => {
                attempt += 1;
                if attempt > max_retries {
                    return Err(e.into());
                }
            }
        }

        let delay = compute_jittered_backoff(attempt, None);
        tokio::time::sleep(delay).await;
    }
}

use aes::Aes128;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use cipher::block_padding::Pkcs7;
use cipher::{BlockEncryptMut, KeyIvInit};
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use velox_core::{
    compute_file_checksum, ChecksumAlgo, CreateTaskRequest, DownloadManager, ReplaceSourceRequest,
    ResilienceConfig, SqliteRepo, TaskKind, TaskStatus, DEFAULT_MIN_SPLIT_SIZE,
};

type Aes128CbcEnc = cbc::Encryptor<Aes128>;

fn make_deterministic_payload(size: usize) -> (Arc<Vec<u8>>, String) {
    let mut data = vec![0u8; size];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for chunk in data.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        for (dst, src) in chunk.iter_mut().zip(bytes.iter()) {
            *dst = *src;
        }
    }
    let sha = hex::encode(Sha256::digest(&data));
    (Arc::new(data), sha)
}

fn parse_range(headers: &HeaderMap, total: usize) -> Option<(usize, usize)> {
    let raw = headers.get(header::RANGE)?.to_str().ok()?;
    let range = raw.strip_prefix("bytes=")?;
    let (s, e) = range.split_once('-')?;
    let start: usize = s.parse().ok()?;
    let end: usize = if e.is_empty() {
        total.saturating_sub(1)
    } else {
        e.parse::<usize>().ok()?.min(total.saturating_sub(1))
    };
    if start > end || start >= total {
        return None;
    }
    Some((start, end))
}

async fn start_server(app: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

fn stream_slice(
    data: Arc<Vec<u8>>,
    start: usize,
    end: usize,
    delay_per_chunk: Duration,
    abort_after: Option<(Arc<AtomicU64>, u64)>,
) -> Body {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        let mut cursor = start;
        let step = 64 * 1024;
        while cursor <= end {
            if let Some((ref counter, limit)) = abort_after {
                if counter.load(Ordering::Acquire) >= limit {
                    let _ = tx
                        .send(Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "simulated link expiry mid-stream",
                        )))
                        .await;
                    return;
                }
            }

            let next_end = (cursor + step - 1).min(end);
            let slice = Bytes::copy_from_slice(&data[cursor..=next_end]);
            let len = slice.len() as u64;
            if let Some((ref counter, _)) = abort_after {
                counter.fetch_add(len, Ordering::AcqRel);
            }
            if tx.send(Ok(slice)).await.is_err() {
                return;
            }
            cursor = next_end + 1;
            if !delay_per_chunk.is_zero() {
                tokio::time::sleep(delay_per_chunk).await;
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Body::from_stream(stream)
}

#[tokio::test]
async fn test_dynamic_segmentation_work_stealing_slow_connection() {
    let (payload, expected_sha) = make_deterministic_payload(12 * 1024 * 1024); // 12 MiB
    let slow_claimed = Arc::new(AtomicBool::new(false));

    let app = Router::new().route(
        "/file.bin",
        get({
            let payload = Arc::clone(&payload);
            let slow_claimed = Arc::clone(&slow_claimed);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                let slow_claimed = Arc::clone(&slow_claimed);
                async move {
                    let total = payload.len();
                    let Some((start, end)) = parse_range(&headers, total) else {
                        return (StatusCode::OK, (*payload).clone()).into_response();
                    };
                    let is_probe = start == 0 && end == 0;
                    // First real worker connection (starting at 0) is intentionally ~15x slower.
                    let delay =
                        if !is_probe && start == 0 && !slow_claimed.swap(true, Ordering::AcqRel) {
                            Duration::from_millis(35)
                        } else {
                            Duration::ZERO
                        };

                    let body = stream_slice(payload, start, end, delay, None);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(body)
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("test.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    // 2 initial chunks of 6 MiB each, using production DEFAULT_MIN_SPLIT_SIZE (4 MiB).
    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/file.bin"),
            filename: Some("steal_test.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(2),
            speed_limit_bps: None,
            checksum_algo: Some(ChecksumAlgo::Sha256),
            checksum_expected: Some(expected_sha.clone()),
            kind_override: None,
            meta: Default::default(),
            min_split_size: Some(DEFAULT_MIN_SPLIT_SIZE),
        })
        .await
        .unwrap();

    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        manager.task_stealing_count(&task.id) > 0,
        "expected at least 1 work-stealing split from slow connection"
    );
    assert!(!finished.part_path.exists());
    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_no_range_fallback_single_stream() {
    let (payload, expected_sha) = make_deterministic_payload(4 * 1024 * 1024);

    let app = Router::new().route(
        "/no-range.bin",
        get({
            let payload = Arc::clone(&payload);
            move || {
                let payload = Arc::clone(&payload);
                async move {
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, payload.len().to_string())
                        .header(header::CONTENT_TYPE, "application/octet-stream")
                        .body(Body::from((*payload).clone()))
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("test.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/no-range.bin"),
            filename: None,
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(8),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    assert_eq!(task.kind, TaskKind::HttpSingle);
    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_no_auto_decompression_gzip() {
    // Build a real gzip payload from compressible text so auto-decompression would change size & SHA-256 dramatically.
    let raw_text = "VeloxDL gzip integrity test line 0123456789\n".repeat(50_000);
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(raw_text.as_bytes()).unwrap();
    let gz_bytes = Arc::new(encoder.finish().unwrap());
    let expected_gz_sha = hex::encode(Sha256::digest(&*gz_bytes));

    let app = Router::new().route(
        "/archive.tar.gz",
        get({
            let gz_bytes = Arc::clone(&gz_bytes);
            move |headers: HeaderMap| {
                let gz_bytes = Arc::clone(&gz_bytes);
                async move {
                    let total = gz_bytes.len();
                    if let Some((start, end)) = parse_range(&headers, total) {
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_ENCODING, "gzip")
                            .header(header::CONTENT_TYPE, "application/gzip")
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(Body::from(gz_bytes[start..=end].to_vec()))
                            .unwrap();
                    }
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_ENCODING, "gzip")
                        .header(header::CONTENT_TYPE, "application/gzip")
                        .header(header::CONTENT_LENGTH, total.to_string())
                        .body(Body::from((*gz_bytes).clone()))
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("test.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/archive.tar.gz"),
            filename: None,
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(4),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);

    let disk_bytes = std::fs::read(&finished.file_path).unwrap();
    assert_eq!(disk_bytes.len(), gz_bytes.len());
    assert_eq!(
        &disk_bytes[..2],
        &[0x1f, 0x8b],
        "must preserve raw gzip magic"
    );
    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_gz_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_crash_and_resume_from_sqlite() {
    let (payload, expected_sha) = make_deterministic_payload(8 * 1024 * 1024); // 8 MiB
    let phase_b = Arc::new(AtomicBool::new(false));
    let phase_b_bytes_served = Arc::new(AtomicU64::new(0));

    let app = Router::new().route(
        "/resumable.bin",
        get({
            let payload = Arc::clone(&payload);
            let phase_b = Arc::clone(&phase_b);
            let phase_b_bytes_served = Arc::clone(&phase_b_bytes_served);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                let phase_b = Arc::clone(&phase_b);
                let phase_b_bytes_served = Arc::clone(&phase_b_bytes_served);
                async move {
                    let total = payload.len();
                    let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                    let is_probe = start == 0 && end == 0;
                    if phase_b.load(Ordering::Acquire) && !is_probe {
                        phase_b_bytes_served.fetch_add((end - start + 1) as u64, Ordering::AcqRel);
                    }
                    let delay = if !is_probe && !phase_b.load(Ordering::Acquire) {
                        Duration::from_millis(20)
                    } else {
                        Duration::ZERO
                    };
                    let body = stream_slice(payload, start, end, delay, None);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .body(body)
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("resume.db");

    // Phase A: start download, wait until ~30-50% written, then simulate crash/shutdown.
    let task_id = {
        let repo = SqliteRepo::open(&db_path).await.unwrap();
        let manager = DownloadManager::new(repo).await.unwrap();
        let task = manager
            .create_task(CreateTaskRequest {
                url: format!("http://{addr}/resumable.bin"),
                filename: Some("resumable.bin".into()),
                save_dir: Some(dir.path().to_path_buf()),
                headers: BTreeMap::new(),
                threads: Some(4),
                speed_limit_bps: None,
                checksum_algo: None,
                checksum_expected: None,
                kind_override: None,
                meta: Default::default(),
                min_split_size: None,
            })
            .await
            .unwrap();

        loop {
            let (t, _) = manager.get_task(&task.id).await.unwrap();
            if t.downloaded_bytes >= 2 * 1024 * 1024 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        // Shutdown flushes buffers + checkpoints DB, then drop entire manager.
        manager.shutdown().await;
        task.id
    };

    // Phase B: brand-new manager opens the same SQLite DB and resumes.
    phase_b.store(true, Ordering::Release);
    let repo2 = SqliteRepo::open(&db_path).await.unwrap();
    let manager2 = DownloadManager::new(repo2).await.unwrap();
    let _ = manager2.recover_on_startup().await.unwrap();

    let (paused_task, saved_chunks) = manager2.get_task(&task_id).await.unwrap();
    assert_eq!(paused_task.status, TaskStatus::Paused);
    assert!(paused_task.downloaded_bytes >= 2 * 1024 * 1024);
    assert!(paused_task.part_path.exists());
    assert!(!saved_chunks.is_empty());

    manager2.resume_task(&task_id).await.unwrap();
    let finished = manager2.wait_for_task(&task_id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        !finished.part_path.exists(),
        ".dlpart must be removed on completion"
    );

    let resumed_requested = phase_b_bytes_served.load(Ordering::Acquire);
    assert!(
        resumed_requested < payload.len() as u64,
        "resumed phase must only request remaining ranges (requested {}, total {})",
        resumed_requested,
        payload.len()
    );

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager2.shutdown().await;
}

#[tokio::test]
async fn test_expired_link_hot_swap_resume() {
    let (payload, expected_sha) = make_deterministic_payload(8 * 1024 * 1024);
    let v1_bytes = Arc::new(AtomicU64::new(0));
    let v2_bytes = Arc::new(AtomicU64::new(0));
    let v1_expire_threshold = 3 * 1024 * 1024;

    let app = Router::new()
        .route(
            "/v1/file.bin",
            get({
                let payload = Arc::clone(&payload);
                let v1_bytes = Arc::clone(&v1_bytes);
                move |headers: HeaderMap| {
                    let payload = Arc::clone(&payload);
                    let v1_bytes = Arc::clone(&v1_bytes);
                    async move {
                        let total = payload.len();
                        let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                        let is_probe = start == 0 && end == 0;
                        if !is_probe && v1_bytes.load(Ordering::Acquire) >= v1_expire_threshold {
                            return (StatusCode::FORBIDDEN, "link expired").into_response();
                        }
                        let body = stream_slice(
                            payload,
                            start,
                            end,
                            if is_probe {
                                Duration::ZERO
                            } else {
                                Duration::from_millis(12)
                            },
                            if is_probe {
                                None
                            } else {
                                Some((Arc::clone(&v1_bytes), v1_expire_threshold))
                            },
                        );
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(body)
                            .unwrap()
                    }
                }
            }),
        )
        .route(
            "/v2/file.bin",
            get({
                let payload = Arc::clone(&payload);
                let v2_bytes = Arc::clone(&v2_bytes);
                move |headers: HeaderMap| {
                    let payload = Arc::clone(&payload);
                    let v2_bytes = Arc::clone(&v2_bytes);
                    async move {
                        let total = payload.len();
                        let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                        let is_probe = start == 0 && end == 0;
                        if !is_probe {
                            v2_bytes.fetch_add((end - start + 1) as u64, Ordering::AcqRel);
                        }
                        let body = stream_slice(payload, start, end, Duration::ZERO, None);
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(body)
                            .unwrap()
                    }
                }
            }),
        );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("hotswap.db"))
        .await
        .unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/v1/file.bin"),
            filename: Some("hotswap.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(4),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let expired = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(expired.status, TaskStatus::Expired);
    assert_eq!(expired.error_code, Some(403));
    assert!(expired.downloaded_bytes > 0);
    assert!(expired.part_path.exists());

    // Hot-swap to fresh URL `/v2/file.bin` and resume seamlessly.
    manager
        .replace_source(
            &task.id,
            ReplaceSourceRequest {
                url: format!("http://{addr}/v2/file.bin"),
                headers: None,
                force: false,
                auto_resume: true,
            },
        )
        .await
        .unwrap();

    let completed = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(completed.status, TaskStatus::Completed);
    assert!(
        v2_bytes.load(Ordering::Acquire) < payload.len() as u64,
        "v2 URL must only download remaining bytes"
    );

    let actual_sha = compute_file_checksum(&completed.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_429_adaptive_concurrency_backoff() {
    let (payload, expected_sha) = make_deterministic_payload(8 * 1024 * 1024);
    let in_flight = Arc::new(AtomicUsize::new(0));
    let rejected_429 = Arc::new(AtomicUsize::new(0));

    struct InFlightGuard(Arc<AtomicUsize>);
    impl Drop for InFlightGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }

    let app = Router::new().route(
        "/ratelimited.bin",
        get({
            let payload = Arc::clone(&payload);
            let in_flight = Arc::clone(&in_flight);
            let rejected_429 = Arc::clone(&rejected_429);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                let in_flight = Arc::clone(&in_flight);
                let rejected_429 = Arc::clone(&rejected_429);
                async move {
                    let total = payload.len();
                    let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                    let is_probe = start == 0 && end == 0;

                    if is_probe {
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, "1")
                            .header(header::CONTENT_RANGE, format!("bytes 0-0/{total}"))
                            .body(Body::from(payload[0..=0].to_vec()))
                            .unwrap();
                    }

                    let current = in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                    if current > 2 {
                        in_flight.fetch_sub(1, Ordering::AcqRel);
                        rejected_429.fetch_add(1, Ordering::AcqRel);
                        return Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .header(header::RETRY_AFTER, "0")
                            .body(Body::from("too many concurrent connections"))
                            .unwrap();
                    }

                    // Stream with slight delay while holding the in_flight slot so concurrent requests overlap.
                    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
                    let guard = InFlightGuard(Arc::clone(&in_flight));
                    tokio::spawn(async move {
                        let _guard = guard;
                        let mut cursor = start;
                        let step = 128 * 1024;
                        while cursor <= end {
                            let next_end = (cursor + step - 1).min(end);
                            let slice = Bytes::copy_from_slice(&payload[cursor..=next_end]);
                            if tx.send(Ok(slice)).await.is_err() {
                                return;
                            }
                            cursor = next_end + 1;
                            tokio::time::sleep(Duration::from_millis(8)).await;
                        }
                    });
                    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|item| (item, rx))
                    });

                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("rl.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/ratelimited.bin"),
            filename: Some("rl.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(8),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        rejected_429.load(Ordering::Acquire) > 0,
        "mock server should have triggered 429 rate limiting"
    );

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[derive(Clone)]
struct HlsMockState {
    key1: [u8; 16],
    key2: [u8; 16],
    encrypted_segments: Arc<Vec<Vec<u8>>>,
    seg3_attempts: Arc<AtomicUsize>,
    master_m3u8: String,
    media_m3u8: String,
    _seen_log: Arc<Mutex<Vec<String>>>,
}

#[tokio::test]
async fn test_hls_concurrent_aes128_and_retry() {
    let key1 = [0xA5u8; 16];
    let key2 = [0x3Cu8; 16];
    let explicit_iv: [u8; 16] = [
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
        0x10,
    ];
    let media_seq_base = 100u64;

    let mut expected_plain = Vec::new();
    let mut encrypted_segments = Vec::new();

    for idx in 0..8usize {
        // Non-multiple-of-16 lengths to thoroughly test PKCS#7 padding/unpadding.
        let seg_plain: Vec<u8> = (0..(32_768 + idx * 13 + 7))
            .map(|b| ((b * 17 + idx * 53) & 0xFF) as u8)
            .collect();
        expected_plain.extend_from_slice(&seg_plain);

        let (key, iv) = if idx < 4 {
            let mut iv = [0u8; 16];
            iv[8..16].copy_from_slice(&(media_seq_base + idx as u64).to_be_bytes());
            (&key1, iv)
        } else {
            (&key2, explicit_iv)
        };

        let ct = Aes128CbcEnc::new_from_slices(key, &iv)
            .unwrap()
            .encrypt_padded_vec_mut::<Pkcs7>(&seg_plain);
        encrypted_segments.push(ct);
    }

    let expected_sha = hex::encode(Sha256::digest(&expected_plain));

    let master_m3u8 = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4800000,RESOLUTION=1920x1080
high/index.m3u8
"
    .to_string();

    let media_m3u8 = format!(
        "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-MEDIA-SEQUENCE:{media_seq_base}\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"/keys/k1.key\"\n\
#EXTINF:6.0,\nseg_0.ts\n\
#EXTINF:6.0,\nseg_1.ts\n\
#EXTINF:6.0,\nseg_2.ts\n\
#EXTINF:6.0,\nseg_3.ts\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"/keys/k2.key\",IV=0x0102030405060708090a0b0c0d0e0f10\n\
#EXTINF:6.0,\nseg_4.ts\n\
#EXTINF:6.0,\nseg_5.ts\n\
#EXTINF:6.0,\nseg_6.ts\n\
#EXTINF:6.0,\nseg_7.ts\n\
#EXT-X-ENDLIST\n"
    );

    let state = HlsMockState {
        key1,
        key2,
        encrypted_segments: Arc::new(encrypted_segments),
        seg3_attempts: Arc::new(AtomicUsize::new(0)),
        master_m3u8,
        media_m3u8,
        _seen_log: Arc::new(Mutex::new(Vec::new())),
    };

    let app = Router::new()
        .route(
            "/master.m3u8",
            get(|State(st): State<HlsMockState>| async move { st.master_m3u8 }),
        )
        .route(
            "/high/index.m3u8",
            get(|State(st): State<HlsMockState>| async move { st.media_m3u8 }),
        )
        .route(
            "/keys/:name",
            get(
                |State(st): State<HlsMockState>, AxumPath(name): AxumPath<String>| async move {
                    if name == "k1.key" {
                        (StatusCode::OK, st.key1.to_vec()).into_response()
                    } else {
                        (StatusCode::OK, st.key2.to_vec()).into_response()
                    }
                },
            ),
        )
        .route(
            "/high/:seg",
            get(
                |State(st): State<HlsMockState>, AxumPath(seg): AxumPath<String>| async move {
                    let idx: usize = seg
                        .trim_start_matches("seg_")
                        .trim_end_matches(".ts")
                        .parse()
                        .unwrap();
                    if idx == 3 {
                        let attempt = st.seg3_attempts.fetch_add(1, Ordering::AcqRel);
                        if attempt == 0 {
                            return (StatusCode::INTERNAL_SERVER_ERROR, "transient 500")
                                .into_response();
                        }
                    }
                    (StatusCode::OK, st.encrypted_segments[idx].clone()).into_response()
                },
            ),
        )
        .with_state(state.clone());

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("hls.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/master.m3u8"),
            filename: Some("stream.ts".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(8),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    assert_eq!(task.kind, TaskKind::Hls);
    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        state.seg3_attempts.load(Ordering::Acquire) >= 2,
        "segment 3 should have failed once with 500 and retried successfully"
    );

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_l2_read_idle_timeout_evicts_blackhole_and_resumes() {
    let (payload, expected_sha) = make_deterministic_payload(6 * 1024 * 1024);
    let blackholed_once = Arc::new(AtomicBool::new(false));
    let requested_starts: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));

    let app = Router::new().route(
        "/blackhole.bin",
        get({
            let payload = Arc::clone(&payload);
            let blackholed_once = Arc::clone(&blackholed_once);
            let requested_starts = Arc::clone(&requested_starts);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                let blackholed_once = Arc::clone(&blackholed_once);
                let requested_starts = Arc::clone(&requested_starts);
                async move {
                    let total = payload.len();
                    let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                    let is_probe = start == 0 && end == 0;

                    if !is_probe {
                        requested_starts.lock().unwrap().push(start);
                    }

                    // First real worker starting at 0 sends 128 KiB and then blackholes forever (no FIN/RST).
                    if !is_probe && start == 0 && !blackholed_once.swap(true, Ordering::AcqRel) {
                        let (tx, rx) =
                            tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
                        let p = Arc::clone(&payload);
                        tokio::spawn(async move {
                            let first_part = Bytes::copy_from_slice(&p[0..128 * 1024]);
                            let _ = tx.send(Ok(first_part)).await;
                            // Simulate silent NAT/network blackhole: keep sender alive forever without closing.
                            let _hold = tx;
                            std::future::pending::<()>().await;
                        });
                        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                            rx.recv().await.map(|item| (item, rx))
                        });
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(Body::from_stream(stream))
                            .unwrap();
                    }

                    let body = stream_slice(payload, start, end, Duration::ZERO, None);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .body(body)
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("l2.db")).await.unwrap();
    let resilience = ResilienceConfig {
        read_idle_timeout: Duration::from_millis(450),
        ..ResilienceConfig::default()
    };
    let manager = DownloadManager::with_resilience(repo, resilience)
        .await
        .unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/blackhole.bin"),
            filename: Some("blackhole.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(2),
            speed_limit_bps: None,
            checksum_algo: Some(ChecksumAlgo::Sha256),
            checksum_expected: Some(expected_sha.clone()),
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        manager.task_stall_evictions(&task.id) >= 1,
        "L2 read-idle timeout must detect and evict the blackholed socket"
    );
    assert!(
        requested_starts.lock().unwrap().contains(&(128 * 1024)),
        "worker must flush buffered 128 KiB and resume from exact byte offset 131072"
    );

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

#[tokio::test]
async fn test_l3_stall_watchdog_evicts_trickle_and_skips_when_rate_limited() {
    // Part A: Unthrottled trickling connection (~4.5 KiB/s < 16 KiB/s) must be evicted & rebuilt.
    let (payload_a, expected_sha_a) = make_deterministic_payload(5 * 1024 * 1024);
    let trickled_once = Arc::new(AtomicBool::new(false));

    // Part B: Intentionally rate-limited (10 KiB/s < 16 KiB/s) task must NEVER be false-killed.
    let (payload_b, expected_sha_b) = make_deterministic_payload(24 * 1024);
    let part_b_data_requests = Arc::new(AtomicUsize::new(0));

    let app = Router::new()
        .route(
            "/trickle.bin",
            get({
                let payload = Arc::clone(&payload_a);
                let trickled_once = Arc::clone(&trickled_once);
                move |headers: HeaderMap| {
                    let payload = Arc::clone(&payload);
                    let trickled_once = Arc::clone(&trickled_once);
                    async move {
                        let total = payload.len();
                        let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                        let is_probe = start == 0 && end == 0;

                        if !is_probe && !trickled_once.swap(true, Ordering::AcqRel) {
                            let (tx, rx) =
                                tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
                            let p = Arc::clone(&payload);
                            tokio::spawn(async move {
                                let mut cur = start;
                                // Send 1 KiB every 220ms (~4.5 KiB/s) to trip L3 Stall Watchdog.
                                while cur <= end {
                                    let next = (cur + 1024 - 1).min(end);
                                    let slice = Bytes::copy_from_slice(&p[cur..=next]);
                                    if tx.send(Ok(slice)).await.is_err() {
                                        return;
                                    }
                                    cur = next + 1;
                                    tokio::time::sleep(Duration::from_millis(220)).await;
                                }
                            });
                            let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                                rx.recv().await.map(|item| (item, rx))
                            });
                            return Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                                .header(
                                    header::CONTENT_RANGE,
                                    format!("bytes {start}-{end}/{total}"),
                                )
                                .body(Body::from_stream(stream))
                                .unwrap();
                        }

                        let body = stream_slice(payload, start, end, Duration::ZERO, None);
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(body)
                            .unwrap()
                    }
                }
            }),
        )
        .route(
            "/throttled.bin",
            get({
                let payload = Arc::clone(&payload_b);
                let data_reqs = Arc::clone(&part_b_data_requests);
                move |headers: HeaderMap| {
                    let payload = Arc::clone(&payload);
                    let data_reqs = Arc::clone(&data_reqs);
                    async move {
                        let total = payload.len();
                        let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                        let is_probe = start == 0 && end == 0;
                        if !is_probe {
                            data_reqs.fetch_add(1, Ordering::AcqRel);
                        }
                        let (tx, rx) =
                            tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
                        let p = Arc::clone(&payload);
                        tokio::spawn(async move {
                            let mut cur = start;
                            while cur <= end {
                                let next = (cur + 2048 - 1).min(end);
                                if tx
                                    .send(Ok(Bytes::copy_from_slice(&p[cur..=next])))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                                cur = next + 1;
                            }
                        });
                        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
                            rx.recv().await.map(|item| (item, rx))
                        });
                        Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .body(Body::from_stream(stream))
                            .unwrap()
                    }
                }
            }),
        );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("l3.db")).await.unwrap();
    let resilience = ResilienceConfig {
        stall_window: Duration::from_millis(400),
        min_healthy_bps: 16 * 1024,
        ..ResilienceConfig::default()
    };
    let manager = DownloadManager::with_resilience(repo, resilience)
        .await
        .unwrap();

    // Part A: Trickle must trigger L3 stall watchdog and finish cleanly.
    let task_a = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/trickle.bin"),
            filename: Some("trickle.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(1),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let done_a = manager.wait_for_task(&task_a.id).await.unwrap();
    assert_eq!(done_a.status, TaskStatus::Completed);
    assert!(
        manager.task_stall_evictions(&task_a.id) >= 1,
        "L3 stall watchdog must evict unthrottled trickling connection"
    );
    assert_eq!(
        compute_file_checksum(&done_a.file_path, ChecksumAlgo::Sha256)
            .await
            .unwrap(),
        expected_sha_a
    );

    // Part B: Rate-limited task (10 KiB/s < 16 KiB/s floor) must NEVER be evicted by watchdog.
    let task_b = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/throttled.bin"),
            filename: Some("throttled.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(1),
            speed_limit_bps: Some(10 * 1024),
            checksum_algo: None,
            checksum_expected: None,
            kind_override: Some(TaskKind::HttpMulti),
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    let done_b = manager.wait_for_task(&task_b.id).await.unwrap();
    assert_eq!(done_b.status, TaskStatus::Completed);
    assert_eq!(
        manager.task_stall_evictions(&task_b.id),
        0,
        "L3 stall watchdog MUST pause when rate limiting is active"
    );
    assert_eq!(
        part_b_data_requests.load(Ordering::Acquire),
        1,
        "rate-limited transfer must complete in a single uninterrupted connection"
    );
    assert_eq!(
        compute_file_checksum(&done_b.file_path, ChecksumAlgo::Sha256)
            .await
            .unwrap(),
        expected_sha_b
    );

    manager.shutdown().await;
}

#[tokio::test]
async fn test_l4_wake_network_reset_rebuilds_client_and_resumes() {
    let (payload, expected_sha) = make_deterministic_payload(6 * 1024 * 1024);
    let post_wake = Arc::new(AtomicBool::new(false));
    let post_wake_starts: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));

    let app = Router::new().route(
        "/wake.bin",
        get({
            let payload = Arc::clone(&payload);
            let post_wake = Arc::clone(&post_wake);
            let post_wake_starts = Arc::clone(&post_wake_starts);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                let post_wake = Arc::clone(&post_wake);
                let post_wake_starts = Arc::clone(&post_wake_starts);
                async move {
                    let total = payload.len();
                    let (start, end) = parse_range(&headers, total).unwrap_or((0, total - 1));
                    let is_probe = start == 0 && end == 0;

                    if !is_probe && post_wake.load(Ordering::Acquire) {
                        post_wake_starts.lock().unwrap().push(start);
                    }

                    let delay = if is_probe || post_wake.load(Ordering::Acquire) {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(18)
                    };
                    let body = stream_slice(payload, start, end, delay, None);
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .body(body)
                        .unwrap()
                }
            }
        }),
    );

    let addr = start_server(app).await;
    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("l4.db")).await.unwrap();
    let resilience = ResilienceConfig {
        wake_reset_delay: Duration::from_millis(100),
        ..ResilienceConfig::default()
    };
    let manager = DownloadManager::with_resilience(repo, resilience)
        .await
        .unwrap();

    let task = manager
        .create_task(CreateTaskRequest {
            url: format!("http://{addr}/wake.bin"),
            filename: Some("wake.bin".into()),
            save_dir: Some(dir.path().to_path_buf()),
            headers: BTreeMap::new(),
            threads: Some(2),
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: Default::default(),
            min_split_size: None,
        })
        .await
        .unwrap();

    // Wait until real progress has been written, then simulate system sleep/wake reset.
    loop {
        let (t, _) = manager.get_task(&task.id).await.unwrap();
        if t.downloaded_bytes >= 1024 * 1024 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    post_wake.store(true, Ordering::Release);
    manager.trigger_network_reset().await.unwrap();

    let finished = manager.wait_for_task(&task.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Completed);
    assert!(
        manager.client_rebuild_count() >= 1,
        "L4 wake reset must rebuild the entire reqwest::Client connection pool"
    );

    let starts = post_wake_starts.lock().unwrap().clone();
    assert!(
        !starts.is_empty(),
        "workers must reconnect cleanly after L4 wake reset"
    );
    assert!(
        starts.iter().all(|&s| s > 0),
        "post-wake reconnects must resume from non-zero flushed offsets, got {starts:?}"
    );

    let actual_sha = compute_file_checksum(&finished.file_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    manager.shutdown().await;
}

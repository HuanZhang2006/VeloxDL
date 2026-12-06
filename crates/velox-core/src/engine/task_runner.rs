use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, Notify};
use velox_storage::{
    sanitize_text, ChunkRecord, SqliteRepo, TaskCheckpoint, TaskKind, TaskRecord, TaskStatus,
};

use crate::checksum::{compute_file_checksum, verify_file_checksum};
use crate::engine::scheduler::{decide_worker_count, ChunkScheduler};
use crate::engine::worker::{run_multi_worker, run_single_stream_download, MultiWorkerContext};
use crate::error::{CoreError, Result};
use crate::hls::{download_hls_stream, HlsDownloadOptions, HlsProgress};
use crate::http::backoff::AdaptiveConcurrency;
use crate::http::{ClientPool, ResilienceConfig};
use crate::io::{finalize_part_file, RandomAccessFile};
use crate::limiter::{CompositeLimiter, RateLimiter};

const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// Live telemetry handle held by `DownloadManager` for each active running task.
pub struct ActiveTaskState {
    pub task_id: String,
    pub cancel: Arc<AtomicBool>,
    pub cancel_notify: Arc<Notify>,
    pub task_limiter: RateLimiter,
    pub downloaded_counter: Arc<AtomicU64>,
    pub total_bytes: Arc<AtomicU64>,
    pub total_known: Arc<AtomicBool>,
    pub scheduler: Arc<Mutex<Option<Arc<ChunkScheduler>>>>,
    pub concurrency: Arc<Mutex<Option<Arc<AdaptiveConcurrency>>>>,
    pub stealing_count: Arc<AtomicU64>,
    pub stall_evictions: Arc<AtomicU64>,
}

impl ActiveTaskState {
    pub fn new(task: &TaskRecord) -> Self {
        Self {
            task_id: task.id.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
            task_limiter: RateLimiter::new(task.speed_limit_bps),
            downloaded_counter: Arc::new(AtomicU64::new(task.downloaded_bytes)),
            total_bytes: Arc::new(AtomicU64::new(task.total_bytes.unwrap_or(0))),
            total_known: Arc::new(AtomicBool::new(task.total_bytes.is_some())),
            scheduler: Arc::new(Mutex::new(None)),
            concurrency: Arc::new(Mutex::new(None)),
            stealing_count: Arc::new(AtomicU64::new(0)),
            stall_evictions: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn trigger_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        self.cancel_notify.notify_waiters();
    }

    pub fn snapshot_chunks(&self) -> Vec<ChunkRecord> {
        self.scheduler
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.snapshot()))
            .unwrap_or_default()
    }

    pub fn active_connections(&self) -> u32 {
        self.concurrency
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|c| c.active_count()))
            .unwrap_or(0)
    }

    pub fn current_downloaded(&self) -> u64 {
        if let Ok(guard) = self.scheduler.lock() {
            if let Some(sched) = guard.as_ref() {
                return sched.downloaded_bytes();
            }
        }
        self.downloaded_counter.load(Ordering::Acquire)
    }
}

pub struct TaskRunOutcome {
    pub final_status: TaskStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub stealing_count: u64,
    pub stall_evictions: u64,
    pub checksum_actual: Option<String>,
    pub error_message: Option<String>,
    pub error_code: Option<u16>,
}

/// Execute a single download task (`HttpMulti`, `HttpSingle`, or `Hls`) with 4-layer
/// network resilience, periodic 1-second SQLite WAL checkpoints, clean cancellation/pause
/// handling, atomic rename, and optional streaming checksum verification.
#[allow(clippy::too_many_arguments)]
pub async fn execute_task(
    repo: SqliteRepo,
    client_pool: ClientPool,
    global_limiter: RateLimiter,
    mut task: TaskRecord,
    existing_chunks: Vec<ChunkRecord>,
    active: Arc<ActiveTaskState>,
    min_split_size: u64,
    resilience: ResilienceConfig,
    net_reset_tx: broadcast::Sender<()>,
) -> Result<TaskRunOutcome> {
    let effective_url = task.final_url.clone().unwrap_or_else(|| task.url.clone());
    let limiter = CompositeLimiter::new(global_limiter, active.task_limiter.clone());

    repo.update_task_status(task.id.clone(), TaskStatus::Downloading, None, None)
        .await?;

    let run_result: Result<(u64, Option<u64>, u64)> = match task.kind {
        TaskKind::HttpMulti => {
            let total = task.total_bytes.ok_or_else(|| {
                CoreError::InvalidState("HttpMulti task missing total_bytes".into())
            })?;
            run_http_multi(
                &repo,
                client_pool,
                &task,
                &effective_url,
                total,
                existing_chunks,
                limiter,
                &active,
                min_split_size,
                resilience,
                net_reset_tx,
            )
            .await
        }
        TaskKind::HttpSingle => {
            let file = RandomAccessFile::open_or_create(&task.part_path, task.total_bytes).await?;
            let written = run_single_stream_download(
                client_pool,
                &effective_url,
                &task.headers,
                file.clone(),
                limiter,
                Arc::clone(&active.downloaded_counter),
                resilience,
                net_reset_tx.subscribe(),
                Arc::clone(&active.cancel),
                Arc::clone(&active.cancel_notify),
            )
            .await?;
            file.sync_data().await?;
            Ok((written, task.total_bytes.or(Some(written)), 0))
        }
        TaskKind::Hls => {
            let client = client_pool.get().await;
            let progress = HlsProgress {
                downloaded_bytes: Arc::clone(&active.downloaded_counter),
                ..HlsProgress::default()
            };
            let outcome = download_hls_stream(
                client,
                &effective_url,
                &task.headers,
                &task.part_path,
                limiter,
                Arc::clone(&active.cancel),
                progress,
                HlsDownloadOptions::default(),
            )
            .await?;
            Ok((outcome.total_bytes, Some(outcome.total_bytes), 0))
        }
        TaskKind::DashMux | TaskKind::Ytdlp => Err(CoreError::InvalidState(
            "DashMux/Ytdlp tasks are orchestrated by velox-resolver".into(),
        )),
    };

    let stall_evictions = active.stall_evictions.load(Ordering::Acquire);

    match run_result {
        Ok((downloaded, total_opt, stealing_count)) => {
            active
                .stealing_count
                .store(stealing_count, Ordering::Release);

            // Optional streaming checksum verification before final rename.
            let checksum_actual = if let Some(algo) = task.checksum_algo {
                if let Some(ref expected) = task.checksum_expected {
                    Some(verify_file_checksum(&task.part_path, algo, expected).await?)
                } else {
                    Some(compute_file_checksum(&task.part_path, algo).await?)
                }
            } else {
                None
            };

            finalize_part_file(task.part_path.clone(), task.file_path.clone()).await?;

            task.status = TaskStatus::Completed;
            task.downloaded_bytes = downloaded;
            task.total_bytes = total_opt.or(Some(downloaded));
            task.checksum_actual = checksum_actual.clone();
            task.error_message = None;
            task.error_code = None;
            repo.update_task(task.clone()).await?;

            Ok(TaskRunOutcome {
                final_status: TaskStatus::Completed,
                downloaded_bytes: downloaded,
                total_bytes: task.total_bytes,
                stealing_count,
                stall_evictions,
                checksum_actual,
                error_message: None,
                error_code: None,
            })
        }
        Err(CoreError::Cancelled) => {
            let downloaded = active.current_downloaded();
            let chunks = active.snapshot_chunks();
            let _ = repo
                .checkpoint_batch(vec![TaskCheckpoint {
                    task_id: task.id.clone(),
                    downloaded_bytes: downloaded,
                    chunks,
                }])
                .await;
            repo.update_task_status(task.id.clone(), TaskStatus::Paused, None, None)
                .await?;
            Ok(TaskRunOutcome {
                final_status: TaskStatus::Paused,
                downloaded_bytes: downloaded,
                total_bytes: task.total_bytes,
                stealing_count: active.stealing_count.load(Ordering::Acquire),
                stall_evictions,
                checksum_actual: None,
                error_message: None,
                error_code: None,
            })
        }
        Err(CoreError::LinkExpired { status, message }) => {
            let downloaded = active.current_downloaded();
            let chunks = active.snapshot_chunks();
            let _ = repo
                .checkpoint_batch(vec![TaskCheckpoint {
                    task_id: task.id.clone(),
                    downloaded_bytes: downloaded,
                    chunks,
                }])
                .await;
            let safe_msg = sanitize_text(&message);
            repo.update_task_status(
                task.id.clone(),
                TaskStatus::Expired,
                Some(safe_msg.clone()),
                Some(status),
            )
            .await?;
            Ok(TaskRunOutcome {
                final_status: TaskStatus::Expired,
                downloaded_bytes: downloaded,
                total_bytes: task.total_bytes,
                stealing_count: active.stealing_count.load(Ordering::Acquire),
                stall_evictions,
                checksum_actual: None,
                error_message: Some(safe_msg),
                error_code: Some(status),
            })
        }
        Err(err) => {
            let downloaded = active.current_downloaded();
            let chunks = active.snapshot_chunks();
            let _ = repo
                .checkpoint_batch(vec![TaskCheckpoint {
                    task_id: task.id.clone(),
                    downloaded_bytes: downloaded,
                    chunks,
                }])
                .await;
            let safe_msg = sanitize_text(&err.to_string());
            let code = match &err {
                CoreError::HttpStatus { status, .. } => Some(*status),
                CoreError::RateLimited { status, .. } => Some(*status),
                _ => None,
            };
            repo.update_task_status(
                task.id.clone(),
                TaskStatus::Error,
                Some(safe_msg.clone()),
                code,
            )
            .await?;
            Ok(TaskRunOutcome {
                final_status: TaskStatus::Error,
                downloaded_bytes: downloaded,
                total_bytes: task.total_bytes,
                stealing_count: active.stealing_count.load(Ordering::Acquire),
                stall_evictions,
                checksum_actual: None,
                error_message: Some(safe_msg),
                error_code: code,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_http_multi(
    repo: &SqliteRepo,
    client_pool: ClientPool,
    task: &TaskRecord,
    effective_url: &str,
    total_bytes: u64,
    existing_chunks: Vec<ChunkRecord>,
    limiter: CompositeLimiter,
    active: &Arc<ActiveTaskState>,
    min_split_size: u64,
    resilience: ResilienceConfig,
    net_reset_tx: broadcast::Sender<()>,
) -> Result<(u64, Option<u64>, u64)> {
    let worker_count = decide_worker_count(total_bytes, task.threads);

    let scheduler = if existing_chunks.is_empty() {
        Arc::new(ChunkScheduler::new(
            total_bytes,
            worker_count,
            min_split_size,
        ))
    } else {
        Arc::new(ChunkScheduler::from_records(
            total_bytes,
            existing_chunks,
            min_split_size,
        ))
    };

    if let Ok(mut g) = active.scheduler.lock() {
        *g = Some(Arc::clone(&scheduler));
    }

    let concurrency = Arc::new(AdaptiveConcurrency::new(worker_count));
    if let Ok(mut g) = active.concurrency.lock() {
        *g = Some(Arc::clone(&concurrency));
    }

    // Persist initial chunk layout before starting transfers.
    repo.checkpoint_batch(vec![TaskCheckpoint {
        task_id: task.id.clone(),
        downloaded_bytes: scheduler.downloaded_bytes(),
        chunks: scheduler.snapshot(),
    }])
    .await?;

    let file = RandomAccessFile::open_or_create(&task.part_path, Some(total_bytes)).await?;
    let fatal_error: Arc<Mutex<Option<CoreError>>> = Arc::new(Mutex::new(None));

    // Spawn 1-second periodic SQLite WAL checkpoint coroutine.
    let cp_stop = Arc::new(AtomicBool::new(false));
    let cp_handle = tokio::spawn({
        let repo = repo.clone();
        let task_id = task.id.clone();
        let scheduler = Arc::clone(&scheduler);
        let stop = Arc::clone(&cp_stop);
        async move {
            let mut ticker = tokio::time::interval(CHECKPOINT_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            let mut last_persisted = scheduler.downloaded_bytes();
            while !stop.load(Ordering::Acquire) {
                ticker.tick().await;
                let current = scheduler.downloaded_bytes();
                if current != last_persisted {
                    let snap = scheduler.snapshot();
                    if let Err(e) = repo
                        .checkpoint_batch(vec![TaskCheckpoint {
                            task_id: task_id.clone(),
                            downloaded_bytes: current,
                            chunks: snap,
                        }])
                        .await
                    {
                        tracing::warn!(task_id = %task_id, error = %e, "periodic checkpoint failed");
                    } else {
                        last_persisted = current;
                    }
                }
            }
        }
    });

    let worker_speeds: Arc<Vec<AtomicU64>> = Arc::new(
        (0..worker_count as usize)
            .map(|_| AtomicU64::new(0))
            .collect(),
    );

    let worker_ctx = Arc::new(MultiWorkerContext {
        client_pool,
        url: effective_url.to_string(),
        headers: task.headers.clone(),
        file: file.clone(),
        scheduler: Arc::clone(&scheduler),
        limiter,
        concurrency,
        resilience,
        net_reset_tx,
        cancel: Arc::clone(&active.cancel),
        cancel_notify: Arc::clone(&active.cancel_notify),
        fatal_error: Arc::clone(&fatal_error),
        worker_speeds,
        stall_evictions: Arc::clone(&active.stall_evictions),
    });

    let mut handles = Vec::with_capacity(worker_count as usize);
    for idx in 0..worker_count as usize {
        let ctx = Arc::clone(&worker_ctx);
        handles.push(tokio::spawn(async move {
            run_multi_worker(ctx, idx).await;
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    // Stop periodic checkpoint task and write final checkpoint.
    cp_stop.store(true, Ordering::Release);
    cp_handle.abort();

    let final_downloaded = scheduler.downloaded_bytes();
    let final_chunks = scheduler.snapshot();
    let stealing_count = scheduler.stealing_count();
    active
        .stealing_count
        .store(stealing_count, Ordering::Release);

    let _ = repo
        .checkpoint_batch(vec![TaskCheckpoint {
            task_id: task.id.clone(),
            downloaded_bytes: final_downloaded,
            chunks: final_chunks,
        }])
        .await;

    if let Ok(mut err_guard) = fatal_error.lock() {
        if let Some(err) = err_guard.take() {
            return Err(err);
        }
    }

    if active.cancel.load(Ordering::Acquire) && !scheduler.is_all_complete() {
        return Err(CoreError::Cancelled);
    }

    if !scheduler.is_all_complete() {
        return Err(CoreError::InvalidState(format!(
            "download terminated with incomplete chunks ({final_downloaded}/{total_bytes} bytes)"
        )));
    }

    file.sync_data().await?;
    Ok((final_downloaded, Some(total_bytes), stealing_count))
}

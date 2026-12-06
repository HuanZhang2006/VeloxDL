use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, RwLock};
use uuid::Uuid;
use velox_storage::{
    AppSettings, ChecksumAlgo, ChunkRecord, SqliteRepo, TaskKind, TaskMeta, TaskRecord, TaskStatus,
};

use crate::engine::scheduler::DEFAULT_MIN_SPLIT_SIZE;
use crate::engine::task_runner::{execute_task, ActiveTaskState};
use crate::error::{CoreError, Result};
use crate::filename::{deduplicate_path, part_path_for, sanitize_filename};
use crate::http::{
    probe_http_url, spawn_wake_detector, ClientPool, HttpClientConfig, HttpProbeResult,
    ResilienceConfig,
};
use crate::io::remove_file_if_exists;
use crate::limiter::RateLimiter;
use crate::protocol::{detect_protocol, ProtocolKind};

const PROGRESS_BROADCAST_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub save_dir: Option<PathBuf>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub speed_limit_bps: Option<u64>,
    #[serde(default)]
    pub checksum_algo: Option<ChecksumAlgo>,
    #[serde(default)]
    pub checksum_expected: Option<String>,
    #[serde(default)]
    pub kind_override: Option<TaskKind>,
    #[serde(default)]
    pub meta: TaskMeta,
    /// Optional override for dynamic work-stealing threshold (defaults to 4 MiB).
    #[serde(default)]
    pub min_split_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplaceSourceRequest {
    pub url: String,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
    /// Allow replacing source even if Content-Length differs from original task.
    #[serde(default)]
    pub force: bool,
    /// Immediately resume download after updating source.
    #[serde(default = "default_true")]
    pub auto_resume: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskProgressItem {
    pub task_id: String,
    pub status: TaskStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub eta_secs: Option<u64>,
    pub active_connections: u32,
    pub chunks: Vec<ChunkRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EngineEvent {
    Progress {
        total_speed_bps: u64,
        tasks: Vec<TaskProgressItem>,
    },
    TaskUpdated {
        task: Box<TaskRecord>,
        chunks: Vec<ChunkRecord>,
    },
    TaskRemoved {
        task_id: String,
    },
}

struct ActiveSnapshot {
    id: String,
    downloaded: u64,
    total: Option<u64>,
    conns: u32,
    chunks: Vec<ChunkRecord>,
}

struct RunningEntry {
    state: Arc<ActiveTaskState>,
    join_handle: tokio::task::JoinHandle<()>,
    min_split_size: u64,
}

/// Core download manager coordinating tasks, global rate limiting, SQLite persistence,
/// 4-layer network resilience (L1-L4), crash recovery, and 200ms throttled progress broadcasts.
#[derive(Clone)]
pub struct DownloadManager {
    repo: SqliteRepo,
    settings: Arc<RwLock<AppSettings>>,
    client_pool: ClientPool,
    resilience: ResilienceConfig,
    net_reset_tx: broadcast::Sender<()>,
    global_limiter: RateLimiter,
    running: Arc<Mutex<HashMap<String, RunningEntry>>>,
    last_stealing: Arc<Mutex<HashMap<String, u64>>>,
    last_stall_evictions: Arc<Mutex<HashMap<String, u64>>>,
    events: broadcast::Sender<EngineEvent>,
    ticker_cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl DownloadManager {
    pub async fn new(repo: SqliteRepo) -> Result<Self> {
        Self::with_resilience(repo, ResilienceConfig::default()).await
    }

    pub async fn with_resilience(repo: SqliteRepo, resilience: ResilienceConfig) -> Result<Self> {
        let settings = repo.load_settings().await?;
        let client_cfg = client_config_from_settings(&settings);
        let client_pool = ClientPool::new(client_cfg)?;
        let global_limiter = RateLimiter::new(settings.global_speed_limit_bps);
        let (events, _) = broadcast::channel(256);
        let (net_reset_tx, _) = broadcast::channel(32);
        let ticker_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let manager = Self {
            repo,
            settings: Arc::new(RwLock::new(settings)),
            client_pool,
            resilience,
            net_reset_tx,
            global_limiter,
            running: Arc::new(Mutex::new(HashMap::new())),
            last_stealing: Arc::new(Mutex::new(HashMap::new())),
            last_stall_evictions: Arc::new(Mutex::new(HashMap::new())),
            events,
            ticker_cancel,
        };

        manager.spawn_progress_broadcaster();
        manager.spawn_system_wake_monitor();
        Ok(manager)
    }

    pub fn repo(&self) -> &SqliteRepo {
        &self.repo
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    /// Broadcast an updated task state (used by external pipelines such as DASH FFmpeg muxing).
    pub fn emit_task_updated(&self, task: TaskRecord, chunks: Vec<ChunkRecord>) {
        let _ = self.events.send(EngineEvent::TaskUpdated {
            task: Box::new(task),
            chunks,
        });
    }

    pub async fn http_client(&self) -> reqwest::Client {
        self.client_pool.get().await
    }

    /// L4: Destroy the old `reqwest::Client` connection pool & stale DNS cache,
    /// swap in a brand-new resilient client, and notify all active workers to reconnect
    /// from their exact durable offsets.
    pub async fn trigger_network_reset(&self) -> Result<()> {
        self.client_pool.rebuild().await?;
        let _ = self.net_reset_tx.send(());
        Ok(())
    }

    /// Total number of times the HTTP client pool was rebuilt (wake/network reset/stalls/settings).
    pub fn client_rebuild_count(&self) -> u64 {
        self.client_pool.rebuild_count()
    }

    pub async fn settings(&self) -> AppSettings {
        self.settings.read().await.clone()
    }

    pub async fn update_settings(&self, new_settings: AppSettings) -> Result<AppSettings> {
        let cfg = client_config_from_settings(&new_settings);
        self.client_pool.update_config(cfg).await?;
        self.global_limiter
            .set_limit(new_settings.global_speed_limit_bps);

        *self.settings.write().await = new_settings.clone();
        self.repo.save_settings(new_settings.clone()).await?;
        Ok(new_settings)
    }

    pub fn set_global_speed_limit(&self, bps: Option<u64>) {
        self.global_limiter.set_limit(bps);
    }

    pub fn global_limiter(&self) -> RateLimiter {
        self.global_limiter.clone()
    }

    /// Recover unfinished tasks after an unclean restart.
    pub async fn recover_on_startup(&self) -> Result<Vec<String>> {
        let auto_resume = self.settings.read().await.auto_resume_on_start;
        let ids = self.repo.recover_unfinished_tasks(auto_resume).await?;
        if auto_resume {
            for id in &ids {
                let _ = self.resume_task(id).await;
            }
        }
        Ok(ids)
    }

    pub async fn probe_http(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<HttpProbeResult> {
        let _proto = detect_protocol(url)?;
        let client = self.http_client().await;
        probe_http_url(&client, url, headers).await
    }

    /// Create and immediately start a new HTTP or HLS download task.
    pub async fn create_task(&self, req: CreateTaskRequest) -> Result<TaskRecord> {
        let proto = detect_protocol(&req.url)?;
        let settings = self.settings.read().await.clone();

        let save_dir = req
            .save_dir
            .unwrap_or_else(|| settings.download_dir.clone());
        let threads = req.threads.unwrap_or(settings.default_threads).clamp(1, 16);
        let min_split = req.min_split_size.unwrap_or(DEFAULT_MIN_SPLIT_SIZE);

        let (kind, final_url, filename, total_bytes, etag, last_modified) = if req.kind_override
            == Some(TaskKind::Hls)
            || proto == ProtocolKind::Hls
        {
            let raw_name = req
                .filename
                .clone()
                .or_else(|| req.meta.title.clone().map(|t| format!("{t}.ts")))
                .unwrap_or_else(|| "stream.ts".to_string());
            (
                TaskKind::Hls,
                Some(req.url.clone()),
                sanitize_filename(&raw_name),
                None,
                None,
                None,
            )
        } else {
            let client = self.http_client().await;
            let probe = probe_http_url(&client, &req.url, &req.headers).await?;
            let resolved_name = req
                .filename
                .as_deref()
                .map(sanitize_filename)
                .filter(|s| !s.is_empty())
                .unwrap_or(probe.filename);

            let resolved_kind = match req.kind_override {
                Some(k) => k,
                None if probe.supports_range && probe.total_bytes.is_some() => TaskKind::HttpMulti,
                None => TaskKind::HttpSingle,
            };

            (
                resolved_kind,
                Some(probe.final_url),
                resolved_name,
                probe.total_bytes,
                probe.etag,
                probe.last_modified,
            )
        };

        let file_path = tokio::task::spawn_blocking({
            let save_dir = save_dir.clone();
            let filename = filename.clone();
            move || -> Result<PathBuf> {
                std::fs::create_dir_all(&save_dir)?;
                Ok(deduplicate_path(&save_dir, &filename))
            }
        })
        .await??;

        let final_filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or(filename);
        let part_path = part_path_for(&file_path);

        let now = Utc::now();
        let task = TaskRecord {
            id: Uuid::new_v4().to_string(),
            url: req.url,
            final_url,
            filename: final_filename,
            save_dir,
            file_path,
            part_path,
            kind,
            status: TaskStatus::Queued,
            total_bytes,
            downloaded_bytes: 0,
            etag,
            last_modified,
            headers: req.headers,
            threads,
            speed_limit_bps: req.speed_limit_bps,
            checksum_algo: req.checksum_algo,
            checksum_expected: req.checksum_expected,
            checksum_actual: None,
            error_message: None,
            error_code: None,
            meta: req.meta,
            created_at: now,
            updated_at: now,
        };

        self.repo.insert_task(task.clone(), Vec::new()).await?;
        let _ = self.events.send(EngineEvent::TaskUpdated {
            task: Box::new(task.clone()),
            chunks: Vec::new(),
        });

        self.spawn_task_execution(task.clone(), Vec::new(), min_split)
            .await?;

        Ok(task)
    }

    pub async fn list_tasks(&self) -> Result<Vec<(TaskRecord, Vec<ChunkRecord>)>> {
        let mut items = self.repo.list_tasks().await?;
        // Overlay live in-memory chunks/progress for actively running tasks.
        if let Ok(guard) = self.running.lock() {
            for (task, chunks) in &mut items {
                if let Some(entry) = guard.get(&task.id) {
                    let live_chunks = entry.state.snapshot_chunks();
                    if !live_chunks.is_empty() {
                        *chunks = live_chunks;
                    }
                    task.downloaded_bytes = entry.state.current_downloaded();
                }
            }
        }
        Ok(items)
    }

    pub async fn get_task(&self, task_id: &str) -> Result<(TaskRecord, Vec<ChunkRecord>)> {
        let (mut task, mut chunks) = self
            .repo
            .get_task(task_id.to_string())
            .await?
            .ok_or_else(|| CoreError::TaskNotFound(task_id.to_string()))?;

        if let Ok(guard) = self.running.lock() {
            if let Some(entry) = guard.get(task_id) {
                let live_chunks = entry.state.snapshot_chunks();
                if !live_chunks.is_empty() {
                    chunks = live_chunks;
                }
                task.downloaded_bytes = entry.state.current_downloaded();
            }
        }
        Ok((task, chunks))
    }

    pub async fn pause_task(&self, task_id: &str) -> Result<()> {
        let handle = {
            let mut guard = self
                .running
                .lock()
                .map_err(|_| CoreError::InvalidState("running table lock poisoned".into()))?;
            if let Some(entry) = guard.remove(task_id) {
                entry.state.trigger_cancel();
                Some(entry.join_handle)
            } else {
                None
            }
        };

        if let Some(h) = handle {
            let _ = h.await;
        } else {
            let (task, _) = self.get_task(task_id).await?;
            if task.status.is_active() {
                self.repo
                    .update_task_status(task_id.to_string(), TaskStatus::Paused, None, None)
                    .await?;
            }
        }

        if let Ok((task, chunks)) = self.get_task(task_id).await {
            let _ = self.events.send(EngineEvent::TaskUpdated {
                task: Box::new(task),
                chunks,
            });
        }
        Ok(())
    }

    pub async fn resume_task(&self, task_id: &str) -> Result<TaskRecord> {
        self.resume_task_with_split(task_id, DEFAULT_MIN_SPLIT_SIZE)
            .await
    }

    pub async fn resume_task_with_split(
        &self,
        task_id: &str,
        min_split_size: u64,
    ) -> Result<TaskRecord> {
        let (task, chunks) = self.get_task(task_id).await?;
        if task.status == TaskStatus::Completed {
            return Ok(task);
        }

        let already_running = self
            .running
            .lock()
            .map(|g| g.contains_key(task_id))
            .unwrap_or(false);
        if already_running {
            return Ok(task);
        }

        self.spawn_task_execution(task.clone(), chunks, min_split_size)
            .await?;
        Ok(task)
    }

    /// Hot-swap an expired or failing direct download URL while preserving `.dlpart`
    /// and all persisted chunk offsets.
    pub async fn replace_source(
        &self,
        task_id: &str,
        req: ReplaceSourceRequest,
    ) -> Result<TaskRecord> {
        // Ensure task is not actively downloading before replacing source.
        let _ = self.pause_task(task_id).await;

        let (mut task, chunks) = self.get_task(task_id).await?;
        if task.status == TaskStatus::Completed {
            return Err(CoreError::InvalidState(
                "cannot replace source of a completed task".into(),
            ));
        }

        if let Some(new_headers) = req.headers {
            task.headers = new_headers;
        }

        let client = self.http_client().await;
        let probe = probe_http_url(&client, &req.url, &task.headers).await?;

        if let (Some(expected), Some(actual)) = (task.total_bytes, probe.total_bytes) {
            if expected != actual && !req.force {
                return Err(CoreError::SourceMismatch {
                    expected_bytes: expected,
                    actual_bytes: actual,
                });
            }
        }

        task.url = req.url;
        task.final_url = Some(probe.final_url);
        task.etag = probe.etag.or(task.etag);
        task.last_modified = probe.last_modified.or(task.last_modified);
        task.error_message = None;
        task.error_code = None;
        task.status = TaskStatus::Paused;
        self.repo.update_task(task.clone()).await?;

        let _ = self.events.send(EngineEvent::TaskUpdated {
            task: Box::new(task.clone()),
            chunks,
        });

        if req.auto_resume {
            self.resume_task(task_id).await?;
        }

        let (updated, _) = self.get_task(task_id).await?;
        Ok(updated)
    }

    pub async fn delete_task(&self, task_id: &str, delete_file: bool) -> Result<()> {
        let _ = self.pause_task(task_id).await;
        let existing = self.repo.get_task(task_id.to_string()).await?;
        self.repo.delete_task(task_id.to_string()).await?;

        if let Some((task, _)) = existing {
            let _ = remove_file_if_exists(task.part_path).await;
            if delete_file {
                let _ = remove_file_if_exists(task.file_path).await;
            }
        }

        let _ = self.events.send(EngineEvent::TaskRemoved {
            task_id: task_id.to_string(),
        });
        Ok(())
    }

    pub async fn set_task_speed_limit(&self, task_id: &str, bps: Option<u64>) -> Result<()> {
        let (mut task, _) = self.get_task(task_id).await?;
        task.speed_limit_bps = bps;
        self.repo.update_task(task).await?;

        if let Ok(guard) = self.running.lock() {
            if let Some(entry) = guard.get(task_id) {
                entry.state.task_limiter.set_limit(bps);
            }
        }
        Ok(())
    }

    /// Wait until a specific task finishes its active run (used by CLI & integration tests).
    pub async fn wait_for_task(&self, task_id: &str) -> Result<TaskRecord> {
        loop {
            let is_running = self
                .running
                .lock()
                .map(|g| g.contains_key(task_id))
                .unwrap_or(false);
            if !is_running {
                let (task, _) = self.get_task(task_id).await?;
                return Ok(task);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Return the last recorded work-stealing split count for a task.
    pub fn task_stealing_count(&self, task_id: &str) -> u64 {
        if let Ok(guard) = self.running.lock() {
            if let Some(entry) = guard.get(task_id) {
                return entry.state.stealing_count.load(Ordering::Acquire);
            }
        }
        self.last_stealing
            .lock()
            .ok()
            .and_then(|m| m.get(task_id).copied())
            .unwrap_or(0)
    }

    /// Return the total number of L2/L3 dead or stalled connections evicted for a task.
    pub fn task_stall_evictions(&self, task_id: &str) -> u64 {
        if let Ok(guard) = self.running.lock() {
            if let Some(entry) = guard.get(task_id) {
                return entry.state.stall_evictions.load(Ordering::Acquire);
            }
        }
        self.last_stall_evictions
            .lock()
            .ok()
            .and_then(|m| m.get(task_id).copied())
            .unwrap_or(0)
    }

    /// Graceful shutdown: cancel all workers so they flush memory buffers, await checkpoints,
    /// and run a final SQLite WAL checkpoint.
    pub async fn shutdown(&self) {
        self.ticker_cancel.store(true, Ordering::Release);
        let handles: Vec<tokio::task::JoinHandle<()>> = {
            let Ok(mut guard) = self.running.lock() else {
                return;
            };
            guard
                .drain()
                .map(|(_, entry)| {
                    entry.state.trigger_cancel();
                    entry.join_handle
                })
                .collect()
        };

        for h in handles {
            let _ = h.await;
        }
        let _ = self.repo.wal_checkpoint_truncate().await;
    }

    async fn spawn_task_execution(
        &self,
        task: TaskRecord,
        chunks: Vec<ChunkRecord>,
        min_split_size: u64,
    ) -> Result<()> {
        let active = Arc::new(ActiveTaskState::new(&task));
        let repo = self.repo.clone();
        let client_pool = self.client_pool.clone();
        let global_limiter = self.global_limiter.clone();
        let running = Arc::clone(&self.running);
        let last_stealing = Arc::clone(&self.last_stealing);
        let last_stall_evictions = Arc::clone(&self.last_stall_evictions);
        let events = self.events.clone();
        let resilience = self.resilience.clone();
        let net_reset_tx = self.net_reset_tx.clone();
        let task_id = task.id.clone();

        let join_handle = tokio::spawn({
            let active = Arc::clone(&active);
            let task_id_inner = task_id.clone();
            async move {
                let outcome = execute_task(
                    repo.clone(),
                    client_pool,
                    global_limiter,
                    task,
                    chunks,
                    Arc::clone(&active),
                    min_split_size,
                    resilience,
                    net_reset_tx,
                )
                .await;

                let stealing = active.stealing_count.load(Ordering::Acquire);
                if let Ok(mut map) = last_stealing.lock() {
                    map.insert(task_id_inner.clone(), stealing);
                }

                let stalls = active.stall_evictions.load(Ordering::Acquire);
                if let Ok(mut map) = last_stall_evictions.lock() {
                    map.insert(task_id_inner.clone(), stalls);
                }

                if let Err(err) = outcome {
                    tracing::error!(task_id = %task_id_inner, error = %err, "task runner failed");
                }

                if let Ok(mut guard) = running.lock() {
                    guard.remove(&task_id_inner);
                }

                if let Ok(Some((updated, updated_chunks))) = repo.get_task(task_id_inner).await {
                    let _ = events.send(EngineEvent::TaskUpdated {
                        task: Box::new(updated),
                        chunks: updated_chunks,
                    });
                }
            }
        });

        let mut guard = self
            .running
            .lock()
            .map_err(|_| CoreError::InvalidState("running table lock poisoned".into()))?;
        guard.insert(
            task_id,
            RunningEntry {
                state: active,
                join_handle,
                min_split_size,
            },
        );
        let _ = guard.values().next().map(|e| e.min_split_size);

        Ok(())
    }

    fn spawn_system_wake_monitor(&self) {
        let manager = self.clone();
        let cancel = Arc::clone(&self.ticker_cancel);
        drop(spawn_wake_detector(cancel, move || {
            let mgr = manager.clone();
            async move {
                if let Err(err) = mgr.trigger_network_reset().await {
                    tracing::warn!(error = %err, "failed to rebuild HTTP client on system wake");
                }
            }
        }));
    }

    fn spawn_progress_broadcaster(&self) {
        let running = Arc::clone(&self.running);
        let events = self.events.clone();
        let cancel = Arc::clone(&self.ticker_cancel);

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(PROGRESS_BROADCAST_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut prev_bytes: HashMap<String, (u64, Instant)> = HashMap::new();

            while !cancel.load(Ordering::Acquire) {
                ticker.tick().await;
                let now = Instant::now();

                let snapshots: Vec<ActiveSnapshot> = {
                    let Ok(guard) = running.lock() else {
                        continue;
                    };
                    if guard.is_empty() {
                        prev_bytes.clear();
                        continue;
                    }
                    guard
                        .iter()
                        .map(|(id, entry)| {
                            let downloaded = entry.state.current_downloaded();
                            let total = if entry.state.total_known.load(Ordering::Acquire) {
                                Some(entry.state.total_bytes.load(Ordering::Acquire))
                            } else {
                                None
                            };
                            let conns = entry.state.active_connections();
                            let chunks = entry.state.snapshot_chunks();
                            ActiveSnapshot {
                                id: id.clone(),
                                downloaded,
                                total,
                                conns,
                                chunks,
                            }
                        })
                        .collect()
                };

                let mut total_speed_bps = 0u64;
                let mut items = Vec::with_capacity(snapshots.len());

                for ActiveSnapshot {
                    id,
                    downloaded,
                    total,
                    conns,
                    chunks,
                } in snapshots
                {
                    let speed_bps = if let Some(&(prev_dl, prev_ts)) = prev_bytes.get(&id) {
                        let dt = now.saturating_duration_since(prev_ts).as_secs_f64();
                        if dt > 0.01 {
                            ((downloaded.saturating_sub(prev_dl)) as f64 / dt) as u64
                        } else {
                            0
                        }
                    } else {
                        0
                    };
                    prev_bytes.insert(id.clone(), (downloaded, now));
                    total_speed_bps = total_speed_bps.saturating_add(speed_bps);

                    let eta_secs = match (total, speed_bps) {
                        (Some(t), s) if s > 0 && t > downloaded => Some((t - downloaded) / s),
                        _ => None,
                    };

                    items.push(TaskProgressItem {
                        task_id: id,
                        status: TaskStatus::Downloading,
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                        speed_bps,
                        eta_secs,
                        active_connections: conns,
                        chunks,
                    });
                }

                let _ = events.send(EngineEvent::Progress {
                    total_speed_bps,
                    tasks: items,
                });
            }
        });
    }
}

fn client_config_from_settings(settings: &AppSettings) -> HttpClientConfig {
    HttpClientConfig {
        proxy_mode: settings.proxy_mode,
        proxy_url: settings.proxy_url.clone(),
        ..HttpClientConfig::default()
    }
}

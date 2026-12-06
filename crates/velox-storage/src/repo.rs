use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::error::{Result, StorageError};
use crate::migrations::run_migrations;
use crate::models::{
    AppSettings, ChecksumAlgo, ChunkRecord, TaskCheckpoint, TaskKind, TaskMeta, TaskRecord,
    TaskStatus,
};
use crate::sanitize::sanitize_text;

const SETTINGS_KEY: &str = "app_settings";

/// Async-safe SQLite WAL repository.
/// All blocking SQLite operations execute inside `tokio::task::spawn_blocking`.
#[derive(Clone)]
pub struct SqliteRepo {
    conn: Arc<Mutex<Connection>>,
    db_path: Option<PathBuf>,
}

impl SqliteRepo {
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let db_path = Some(path.clone());
        let conn = tokio::task::spawn_blocking(move || -> Result<Connection> {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let mut conn = Connection::open(&path)?;
            run_migrations(&mut conn)?;
            Ok(conn)
        })
        .await??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path,
        })
    }

    pub async fn open_in_memory() -> Result<Self> {
        let conn = tokio::task::spawn_blocking(|| -> Result<Connection> {
            let mut conn = Connection::open_in_memory()?;
            run_migrations(&mut conn)?;
            Ok(conn)
        })
        .await??;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: None,
        })
    }

    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    async fn with_conn<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| StorageError::LockPoisoned)?;
            f(&mut guard)
        })
        .await?
    }

    pub async fn insert_task(&self, task: TaskRecord, chunks: Vec<ChunkRecord>) -> Result<()> {
        self.with_conn(move |conn| {
            let tx = conn.transaction()?;
            let headers_json = serde_json::to_string(&task.headers)?;
            let meta_json = serde_json::to_string(&task.meta)?;
            let safe_error = task.error_message.as_deref().map(sanitize_text);

            tx.execute(
                "INSERT INTO tasks (
                    id, url, final_url, filename, save_dir, file_path, part_path,
                    kind, status, total_bytes, downloaded_bytes, etag, last_modified,
                    headers_json, threads, speed_limit_bps, checksum_algo,
                    checksum_expected, checksum_actual, error_message, error_code,
                    meta_json, created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17,
                    ?18, ?19, ?20, ?21,
                    ?22, ?23, ?24
                )",
                params![
                    task.id,
                    task.url,
                    task.final_url,
                    task.filename,
                    task.save_dir.to_string_lossy().as_ref(),
                    task.file_path.to_string_lossy().as_ref(),
                    task.part_path.to_string_lossy().as_ref(),
                    task.kind.as_str(),
                    task.status.as_str(),
                    task.total_bytes.map(|v| v as i64),
                    task.downloaded_bytes as i64,
                    task.etag,
                    task.last_modified,
                    headers_json,
                    task.threads as i64,
                    task.speed_limit_bps.map(|v| v as i64),
                    task.checksum_algo.map(ChecksumAlgo::as_str),
                    task.checksum_expected,
                    task.checksum_actual,
                    safe_error,
                    task.error_code.map(i64::from),
                    meta_json,
                    task.created_at.timestamp_millis(),
                    task.updated_at.timestamp_millis(),
                ],
            )?;

            for c in chunks {
                tx.execute(
                    "INSERT INTO chunks (task_id, chunk_id, start_offset, current_offset, end_offset)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        task.id,
                        c.chunk_id as i64,
                        c.start as i64,
                        c.current as i64,
                        c.end as i64,
                    ],
                )?;
            }

            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn update_task(&self, task: TaskRecord) -> Result<()> {
        self.with_conn(move |conn| {
            let headers_json = serde_json::to_string(&task.headers)?;
            let meta_json = serde_json::to_string(&task.meta)?;
            let safe_error = task.error_message.as_deref().map(sanitize_text);
            let now = Utc::now().timestamp_millis();

            let changed = conn.execute(
                "UPDATE tasks SET
                    url = ?2,
                    final_url = ?3,
                    filename = ?4,
                    save_dir = ?5,
                    file_path = ?6,
                    part_path = ?7,
                    kind = ?8,
                    status = ?9,
                    total_bytes = ?10,
                    downloaded_bytes = ?11,
                    etag = ?12,
                    last_modified = ?13,
                    headers_json = ?14,
                    threads = ?15,
                    speed_limit_bps = ?16,
                    checksum_algo = ?17,
                    checksum_expected = ?18,
                    checksum_actual = ?19,
                    error_message = ?20,
                    error_code = ?21,
                    meta_json = ?22,
                    updated_at = ?23
                 WHERE id = ?1",
                params![
                    task.id,
                    task.url,
                    task.final_url,
                    task.filename,
                    task.save_dir.to_string_lossy().as_ref(),
                    task.file_path.to_string_lossy().as_ref(),
                    task.part_path.to_string_lossy().as_ref(),
                    task.kind.as_str(),
                    task.status.as_str(),
                    task.total_bytes.map(|v| v as i64),
                    task.downloaded_bytes as i64,
                    task.etag,
                    task.last_modified,
                    headers_json,
                    task.threads as i64,
                    task.speed_limit_bps.map(|v| v as i64),
                    task.checksum_algo.map(ChecksumAlgo::as_str),
                    task.checksum_expected,
                    task.checksum_actual,
                    safe_error,
                    task.error_code.map(i64::from),
                    meta_json,
                    now,
                ],
            )?;

            if changed == 0 {
                return Err(StorageError::NotFound(task.id));
            }
            Ok(())
        })
        .await
    }

    pub async fn update_task_status(
        &self,
        task_id: String,
        status: TaskStatus,
        error_message: Option<String>,
        error_code: Option<u16>,
    ) -> Result<()> {
        self.with_conn(move |conn| {
            let safe_error = error_message.as_deref().map(sanitize_text);
            let now = Utc::now().timestamp_millis();
            let changed = conn.execute(
                "UPDATE tasks SET status = ?2, error_message = ?3, error_code = ?4, updated_at = ?5
                 WHERE id = ?1",
                params![
                    task_id,
                    status.as_str(),
                    safe_error,
                    error_code.map(i64::from),
                    now,
                ],
            )?;
            if changed == 0 {
                return Err(StorageError::NotFound(task_id));
            }
            Ok(())
        })
        .await
    }

    /// Persist a batch of task chunk checkpoints in a single SQLite WAL transaction.
    pub async fn checkpoint_batch(&self, checkpoints: Vec<TaskCheckpoint>) -> Result<()> {
        if checkpoints.is_empty() {
            return Ok(());
        }

        self.with_conn(move |conn| {
            let tx = conn.transaction()?;
            let now = Utc::now().timestamp_millis();

            for cp in checkpoints {
                tx.execute(
                    "UPDATE tasks SET downloaded_bytes = ?2, updated_at = ?3 WHERE id = ?1",
                    params![cp.task_id, cp.downloaded_bytes as i64, now],
                )?;

                tx.execute("DELETE FROM chunks WHERE task_id = ?1", params![cp.task_id])?;

                let mut stmt = tx.prepare_cached(
                    "INSERT INTO chunks (task_id, chunk_id, start_offset, current_offset, end_offset)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for chunk in cp.chunks {
                    stmt.execute(params![
                        cp.task_id,
                        chunk.chunk_id as i64,
                        chunk.start as i64,
                        chunk.current as i64,
                        chunk.end as i64,
                    ])?;
                }
            }

            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn get_task(
        &self,
        task_id: String,
    ) -> Result<Option<(TaskRecord, Vec<ChunkRecord>)>> {
        self.with_conn(move |conn| {
            let task = conn
                .query_row(
                    "SELECT id, url, final_url, filename, save_dir, file_path, part_path,
                            kind, status, total_bytes, downloaded_bytes, etag, last_modified,
                            headers_json, threads, speed_limit_bps, checksum_algo,
                            checksum_expected, checksum_actual, error_message, error_code,
                            meta_json, created_at, updated_at
                     FROM tasks WHERE id = ?1",
                    params![task_id],
                    row_to_task,
                )
                .optional()?;

            let Some(task) = task else {
                return Ok(None);
            };

            let chunks = load_chunks_for_task(conn, &task.id)?;
            Ok(Some((task, chunks)))
        })
        .await
    }

    pub async fn list_tasks(&self) -> Result<Vec<(TaskRecord, Vec<ChunkRecord>)>> {
        self.with_conn(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, url, final_url, filename, save_dir, file_path, part_path,
                        kind, status, total_bytes, downloaded_bytes, etag, last_modified,
                        headers_json, threads, speed_limit_bps, checksum_algo,
                        checksum_expected, checksum_actual, error_message, error_code,
                        meta_json, created_at, updated_at
                 FROM tasks ORDER BY created_at DESC",
            )?;

            let tasks = stmt
                .query_map([], row_to_task)?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            let mut out = Vec::with_capacity(tasks.len());
            for task in tasks {
                let chunks = load_chunks_for_task(conn, &task.id)?;
                out.push((task, chunks));
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_task(&self, task_id: String) -> Result<bool> {
        self.with_conn(move |conn| {
            let changed = conn.execute("DELETE FROM tasks WHERE id = ?1", params![task_id])?;
            Ok(changed > 0)
        })
        .await
    }

    /// On startup, recover tasks that were interrupted in an active state.
    /// Marks them as `Paused` (or `Queued` if `auto_resume` is true) and returns their IDs.
    pub async fn recover_unfinished_tasks(&self, auto_resume: bool) -> Result<Vec<String>> {
        self.with_conn(move |conn| {
            let target_status = if auto_resume {
                TaskStatus::Queued
            } else {
                TaskStatus::Paused
            };
            let tx = conn.transaction()?;

            let mut stmt = tx.prepare(
                "SELECT id FROM tasks WHERE status IN ('queued', 'probing', 'downloading', 'muxing')",
            )?;
            let ids = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(stmt);

            let now = Utc::now().timestamp_millis();
            for id in &ids {
                tx.execute(
                    "UPDATE tasks SET status = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id, target_status.as_str(), now],
                )?;
            }

            tx.commit()?;
            Ok(ids)
        })
        .await
    }

    pub async fn load_settings(&self) -> Result<AppSettings> {
        self.with_conn(move |conn| {
            let raw: Option<String> = conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![SETTINGS_KEY],
                    |row| row.get(0),
                )
                .optional()?;

            match raw {
                Some(json) => Ok(serde_json::from_str(&json)?),
                None => Ok(AppSettings::default()),
            }
        })
        .await
    }

    pub async fn save_settings(&self, settings: AppSettings) -> Result<()> {
        self.with_conn(move |conn| {
            let json = serde_json::to_string(&settings)?;
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![SETTINGS_KEY, json],
            )?;
            Ok(())
        })
        .await
    }

    /// Force a WAL checkpoint on graceful shutdown.
    pub async fn wal_checkpoint_truncate(&self) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
            Ok(())
        })
        .await
    }
}

fn load_chunks_for_task(conn: &Connection, task_id: &str) -> Result<Vec<ChunkRecord>> {
    let mut stmt = conn.prepare_cached(
        "SELECT chunk_id, start_offset, current_offset, end_offset
         FROM chunks WHERE task_id = ?1 ORDER BY chunk_id ASC",
    )?;
    let rows = stmt
        .query_map(params![task_id], |row| {
            Ok(ChunkRecord {
                chunk_id: row.get::<_, i64>(0)? as u32,
                start: row.get::<_, i64>(1)? as u64,
                current: row.get::<_, i64>(2)? as u64,
                end: row.get::<_, i64>(3)? as u64,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn millis_to_utc(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
}

fn row_to_task(row: &Row<'_>) -> rusqlite::Result<TaskRecord> {
    let kind_str: String = row.get(7)?;
    let status_str: String = row.get(8)?;
    let headers_json: String = row.get(13)?;
    let checksum_algo_str: Option<String> = row.get(16)?;
    let meta_json: String = row.get(21)?;

    let kind = TaskKind::parse(&kind_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = TaskStatus::parse(&status_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let headers: BTreeMap<String, String> = serde_json::from_str(&headers_json).unwrap_or_default();
    let checksum_algo = match checksum_algo_str {
        Some(ref s) => Some(ChecksumAlgo::parse(s).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(16, rusqlite::types::Type::Text, Box::new(e))
        })?),
        None => None,
    };
    let meta: TaskMeta = serde_json::from_str(&meta_json).unwrap_or_default();

    Ok(TaskRecord {
        id: row.get(0)?,
        url: row.get(1)?,
        final_url: row.get(2)?,
        filename: row.get(3)?,
        save_dir: PathBuf::from(row.get::<_, String>(4)?),
        file_path: PathBuf::from(row.get::<_, String>(5)?),
        part_path: PathBuf::from(row.get::<_, String>(6)?),
        kind,
        status,
        total_bytes: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
        downloaded_bytes: row.get::<_, i64>(10)? as u64,
        etag: row.get(11)?,
        last_modified: row.get(12)?,
        headers,
        threads: row.get::<_, i64>(14)? as u32,
        speed_limit_bps: row.get::<_, Option<i64>>(15)?.map(|v| v as u64),
        checksum_algo,
        checksum_expected: row.get(17)?,
        checksum_actual: row.get(18)?,
        error_message: row.get(19)?,
        error_code: row.get::<_, Option<i64>>(20)?.map(|v| v as u16),
        meta,
        created_at: millis_to_utc(row.get::<_, i64>(22)?),
        updated_at: millis_to_utc(row.get::<_, i64>(23)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProxyMode, ThemeMode};

    fn sample_task(id: &str, status: TaskStatus) -> TaskRecord {
        let now = Utc::now();
        TaskRecord {
            id: id.to_string(),
            url: "https://example.com/archive.bin".to_string(),
            final_url: None,
            filename: "archive.bin".to_string(),
            save_dir: PathBuf::from("/tmp"),
            file_path: PathBuf::from("/tmp/archive.bin"),
            part_path: PathBuf::from("/tmp/archive.bin.dlpart"),
            kind: TaskKind::HttpMulti,
            status,
            total_bytes: Some(16 * 1024 * 1024),
            downloaded_bytes: 0,
            etag: Some("\"v1\"".to_string()),
            last_modified: None,
            headers: BTreeMap::new(),
            threads: 8,
            speed_limit_bps: None,
            checksum_algo: None,
            checksum_expected: None,
            checksum_actual: None,
            error_message: None,
            error_code: None,
            meta: TaskMeta::default(),
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn task_crud_checkpoint_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("velox.db");
        let repo = SqliteRepo::open(&db_path).await.unwrap();

        let task = sample_task("task-1", TaskStatus::Downloading);
        let chunks = vec![
            ChunkRecord {
                chunk_id: 0,
                start: 0,
                current: 1024,
                end: 8 * 1024 * 1024,
            },
            ChunkRecord {
                chunk_id: 1,
                start: 8 * 1024 * 1024,
                current: 8 * 1024 * 1024 + 512,
                end: 16 * 1024 * 1024,
            },
        ];

        repo.insert_task(task, chunks).await.unwrap();

        repo.checkpoint_batch(vec![TaskCheckpoint {
            task_id: "task-1".to_string(),
            downloaded_bytes: 4096,
            chunks: vec![
                ChunkRecord {
                    chunk_id: 0,
                    start: 0,
                    current: 2048,
                    end: 4 * 1024 * 1024,
                },
                ChunkRecord {
                    chunk_id: 1,
                    start: 8 * 1024 * 1024,
                    current: 8 * 1024 * 1024 + 2048,
                    end: 16 * 1024 * 1024,
                },
                ChunkRecord {
                    chunk_id: 2,
                    start: 4 * 1024 * 1024,
                    current: 4 * 1024 * 1024,
                    end: 8 * 1024 * 1024,
                },
            ],
        }])
        .await
        .unwrap();

        repo.wal_checkpoint_truncate().await.unwrap();
        drop(repo);

        // Reopen DB to simulate crash recovery
        let repo2 = SqliteRepo::open(&db_path).await.unwrap();
        let recovered = repo2.recover_unfinished_tasks(false).await.unwrap();
        assert_eq!(recovered, vec!["task-1".to_string()]);

        let (loaded_task, loaded_chunks) =
            repo2.get_task("task-1".to_string()).await.unwrap().unwrap();
        assert_eq!(loaded_task.status, TaskStatus::Paused);
        assert_eq!(loaded_task.downloaded_bytes, 4096);
        assert_eq!(loaded_chunks.len(), 3);
        assert_eq!(loaded_chunks[2].start, 4 * 1024 * 1024);

        // Settings roundtrip
        let mut settings = repo2.load_settings().await.unwrap();
        settings.default_threads = 12;
        settings.proxy_mode = ProxyMode::Custom;
        settings.proxy_url = Some("socks5://127.0.0.1:1080".into());
        settings.theme = ThemeMode::Dark;
        repo2.save_settings(settings.clone()).await.unwrap();

        let reloaded = repo2.load_settings().await.unwrap();
        assert_eq!(reloaded.default_threads, 12);
        assert_eq!(reloaded.proxy_mode, ProxyMode::Custom);
        assert_eq!(reloaded.theme, ThemeMode::Dark);
    }

    #[tokio::test]
    async fn error_messages_are_sanitized_before_storage() {
        let repo = SqliteRepo::open_in_memory().await.unwrap();
        let task = sample_task("task-sec", TaskStatus::Downloading);
        repo.insert_task(task, vec![]).await.unwrap();

        repo.update_task_status(
            "task-sec".to_string(),
            TaskStatus::Expired,
            Some("403 on https://cdn.example.com/a.mp4?token=secret999 Cookie: sid=xyz".into()),
            Some(403),
        )
        .await
        .unwrap();

        let (loaded, _) = repo.get_task("task-sec".into()).await.unwrap().unwrap();
        let msg = loaded.error_message.unwrap();
        assert!(!msg.contains("secret999"));
        assert!(!msg.contains("sid=xyz"));
    }
}

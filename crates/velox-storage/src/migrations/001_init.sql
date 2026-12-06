CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    final_url TEXT,
    filename TEXT NOT NULL,
    save_dir TEXT NOT NULL,
    file_path TEXT NOT NULL,
    part_path TEXT NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    total_bytes INTEGER,
    downloaded_bytes INTEGER NOT NULL DEFAULT 0,
    etag TEXT,
    last_modified TEXT,
    headers_json TEXT NOT NULL DEFAULT '{}',
    threads INTEGER NOT NULL DEFAULT 8,
    speed_limit_bps INTEGER,
    checksum_algo TEXT,
    checksum_expected TEXT,
    checksum_actual TEXT,
    error_message TEXT,
    error_code INTEGER,
    meta_json TEXT NOT NULL DEFAULT '{}',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
CREATE INDEX IF NOT EXISTS idx_tasks_created_at ON tasks(created_at DESC);

CREATE TABLE IF NOT EXISTS chunks (
    task_id TEXT NOT NULL,
    chunk_id INTEGER NOT NULL,
    start_offset INTEGER NOT NULL,
    current_offset INTEGER NOT NULL,
    end_offset INTEGER NOT NULL,
    PRIMARY KEY (task_id, chunk_id),
    FOREIGN KEY (task_id) REFERENCES tasks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

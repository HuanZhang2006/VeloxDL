#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use anyhow::{anyhow, Context, Result};
use clap::{Parser, Subcommand};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use tracing_subscriber::EnvFilter;
use velox_core::{
    CreateTaskRequest, DownloadManager, EngineEvent, SqliteRepo, TaskMeta, TaskStatus,
};
use velox_resolver::{
    DashMuxRequest, MediaDownloadMode, ProbeOutcome, SidecarManager, SmartRouter,
};
use velox_rpc::{default_token_path, load_or_create_token, start_rpc_server, DEFAULT_RPC_PORT};

#[derive(Debug, Parser)]
#[command(
    name = "velox",
    version,
    about = "VeloxDL — Lightweight high-performance dynamic segmented downloader"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the headless VeloxDL RPC daemon on 127.0.0.1
    Daemon {
        /// Localhost RPC port to bind (default: 16800)
        #[arg(long, default_value_t = DEFAULT_RPC_PORT)]
        port: u16,
        /// Optional custom SQLite database path
        #[arg(long)]
        db: Option<PathBuf>,
        /// Optional explicit RPC token path
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Download a URL directly from the command line with segmented progress display
    Get {
        /// Target URL (direct link, .m3u8, or video webpage with --best-video)
        url: String,
        /// Output file path or target directory
        #[arg(short = 'o', long = "output")]
        output: Option<PathBuf>,
        /// Number of parallel dynamic workers (1-16)
        #[arg(short = 'n', long = "threads", default_value_t = 8)]
        threads: u32,
        /// Speed limit (e.g. 500K, 10M, 1G)
        #[arg(long = "limit")]
        limit: Option<String>,
        /// Force yt-dlp extraction and automatically pick best video quality
        #[arg(long = "best-video")]
        best_video: bool,
        /// Extra HTTP headers ("Key: Value"), may be repeated
        #[arg(short = 'H', long = "header")]
        headers: Vec<String>,
    },
    /// List tasks from a running local VeloxDL daemon
    List {
        #[arg(long, default_value_t = DEFAULT_RPC_PORT)]
        port: u16,
        #[arg(long)]
        token: Option<String>,
    },
    /// Pause a task on the running local VeloxDL daemon
    Pause {
        id: String,
        #[arg(long, default_value_t = DEFAULT_RPC_PORT)]
        port: u16,
        #[arg(long)]
        token: Option<String>,
    },
    /// Resume a task on the running local VeloxDL daemon
    Resume {
        id: String,
        #[arg(long, default_value_t = DEFAULT_RPC_PORT)]
        port: u16,
        #[arg(long)]
        token: Option<String>,
    },
    /// Print RPC token file location (use --show to output raw token)
    Token {
        #[arg(long)]
        show: bool,
    },
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

fn default_db_path() -> PathBuf {
    directories::ProjectDirs::from("io", "veloxdl", "VeloxDL")
        .map(|p| p.data_local_dir().join("velox.db"))
        .unwrap_or_else(|| PathBuf::from("velox.db"))
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();

    match cli.command {
        Commands::Daemon {
            port,
            db,
            token_file,
        } => run_daemon(port, db, token_file).await,
        Commands::Get {
            url,
            output,
            threads,
            limit,
            best_video,
            headers,
        } => run_get(url, output, threads, limit, best_video, headers).await,
        Commands::List { port, token } => run_list(port, token).await,
        Commands::Pause { id, port, token } => run_control("pause", &id, port, token).await,
        Commands::Resume { id, port, token } => run_control("resume", &id, port, token).await,
        Commands::Token { show } => {
            let path = default_token_path();
            let token = load_or_create_token(&path)?;
            if show {
                println!("{token}");
            } else {
                println!("RPC token file: {}", path.display());
                println!(
                    "Use `velox token --show` to reveal the token for browser extension setup."
                );
            }
            Ok(())
        }
    }
}

async fn run_daemon(port: u16, db: Option<PathBuf>, token_file: Option<PathBuf>) -> Result<()> {
    let db_path = db.unwrap_or_else(default_db_path);
    let token_path = token_file.unwrap_or_else(default_token_path);
    let token = load_or_create_token(&token_path)
        .with_context(|| format!("failed to load/create token at {}", token_path.display()))?;

    let repo = SqliteRepo::open(&db_path).await?;
    let manager = DownloadManager::new(repo).await?;
    let recovered = manager.recover_on_startup().await?;
    if !recovered.is_empty() {
        tracing::info!(
            count = recovered.len(),
            "recovered unfinished tasks from SQLite"
        );
    }

    let router = SmartRouter::new(
        manager.clone(),
        SidecarManager::new(SidecarManager::default_app_bin_dir()),
    );
    let handle = start_rpc_server(router, port, token).await?;

    println!("VeloxDL daemon listening on http://{}", handle.addr);
    println!("Database: {}", db_path.display());
    println!("Token file: {}", token_path.display());

    wait_for_shutdown_signal().await;
    tracing::info!("shutdown signal received; flushing write buffers and WAL checkpoint...");

    handle.shutdown().await;
    manager.shutdown().await;
    println!("VeloxDL daemon exited cleanly.");
    Ok(())
}

async fn wait_for_shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            let _ = sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

async fn run_get(
    url: String,
    output: Option<PathBuf>,
    threads: u32,
    limit: Option<String>,
    best_video: bool,
    raw_headers: Vec<String>,
) -> Result<()> {
    let headers = parse_headers(&raw_headers)?;
    let speed_limit = match limit {
        Some(ref spec) => Some(parse_speed_limit(spec)?),
        None => None,
    };

    let (save_dir, custom_filename) = resolve_output_target(output)?;

    // Use an in-memory SQLite DB for standalone CLI invocations so we leave zero DB clutter.
    let repo = SqliteRepo::open_in_memory().await?;
    let manager = DownloadManager::new(repo).await?;
    let router = SmartRouter::new(
        manager.clone(),
        SidecarManager::new(SidecarManager::default_app_bin_dir()),
    );

    let probe = router.probe(&url, &headers, best_video).await?;
    let task = match probe {
        ProbeOutcome::Direct { .. } => {
            manager
                .create_task(CreateTaskRequest {
                    url,
                    filename: custom_filename,
                    save_dir: Some(save_dir),
                    headers,
                    threads: Some(threads.clamp(1, 16)),
                    speed_limit_bps: speed_limit,
                    checksum_algo: None,
                    checksum_expected: None,
                    kind_override: None,
                    meta: TaskMeta::default(),
                    min_split_size: None,
                })
                .await?
        }
        ProbeOutcome::Hls { filename, .. } => {
            manager
                .create_task(CreateTaskRequest {
                    url,
                    filename: custom_filename.or(Some(filename)),
                    save_dir: Some(save_dir),
                    headers,
                    threads: Some(threads.clamp(1, 16)),
                    speed_limit_bps: speed_limit,
                    checksum_algo: None,
                    checksum_expected: None,
                    kind_override: Some(velox_core::TaskKind::Hls),
                    meta: TaskMeta::default(),
                    min_split_size: None,
                })
                .await?
        }
        ProbeOutcome::Dash { .. } => {
            return Err(anyhow!(
                "Direct .mpd URL requires --best-video (yt-dlp + FFmpeg) to resolve streams"
            ));
        }
        ProbeOutcome::Media { media } => {
            let best = media
                .options
                .iter()
                .find(|o| o.recommended)
                .or_else(|| media.options.first())
                .ok_or_else(|| anyhow!("no downloadable format found for media"))?;

            println!("Selected: {} ({})", media.title, best.label);
            let default_name = format!(
                "{}.{}",
                velox_core::sanitize_filename(&media.title),
                best.ext
            );
            let target_name = custom_filename.unwrap_or(default_name);

            match &best.download {
                MediaDownloadMode::Direct { url: media_url } => {
                    manager
                        .create_task(CreateTaskRequest {
                            url: media_url.clone(),
                            filename: Some(target_name),
                            save_dir: Some(save_dir),
                            headers: best.headers.clone(),
                            threads: Some(threads.clamp(1, 16)),
                            speed_limit_bps: speed_limit,
                            checksum_algo: None,
                            checksum_expected: None,
                            kind_override: None,
                            meta: TaskMeta {
                                title: Some(media.title.clone()),
                                format_label: Some(best.label.clone()),
                                ..TaskMeta::default()
                            },
                            min_split_size: None,
                        })
                        .await?
                }
                MediaDownloadMode::Hls { manifest_url } => {
                    manager
                        .create_task(CreateTaskRequest {
                            url: manifest_url.clone(),
                            filename: Some(target_name),
                            save_dir: Some(save_dir),
                            headers: best.headers.clone(),
                            threads: Some(threads.clamp(1, 16)),
                            speed_limit_bps: speed_limit,
                            checksum_algo: None,
                            checksum_expected: None,
                            kind_override: Some(velox_core::TaskKind::Hls),
                            meta: TaskMeta {
                                title: Some(media.title.clone()),
                                format_label: Some(best.label.clone()),
                                ..TaskMeta::default()
                            },
                            min_split_size: None,
                        })
                        .await?
                }
                MediaDownloadMode::DashMux {
                    video_url,
                    audio_url,
                    ..
                } => {
                    router
                        .start_dash_mux_task(DashMuxRequest {
                            webpage_url: media.webpage_url.clone(),
                            video_url: video_url.clone(),
                            audio_url: audio_url.clone(),
                            filename: target_name,
                            save_dir: Some(save_dir),
                            headers: best.headers.clone(),
                            threads: Some(threads.clamp(1, 16)),
                            speed_limit_bps: speed_limit,
                            meta: TaskMeta {
                                title: Some(media.title.clone()),
                                format_label: Some(best.label.clone()),
                                ..TaskMeta::default()
                            },
                        })
                        .await?
                }
            }
        }
    };

    let mp = MultiProgress::new();
    let main_pb = match task.total_bytes {
        Some(total) => mp.add(ProgressBar::new(total)),
        None => mp.add(ProgressBar::new_spinner()),
    };
    if let Ok(style) = ProgressStyle::with_template(
        "{msg}\n[{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({bytes_per_sec}, ETA {eta})",
    ) {
        main_pb.set_style(style.progress_chars("█▓░"));
    }
    main_pb.set_message(format!("Downloading {} ...", task.filename));

    let seg_pb = mp.add(ProgressBar::new_spinner());
    if let Ok(style) = ProgressStyle::with_template("  Segments: {msg}") {
        seg_pb.set_style(style);
    }

    let mut rx = manager.subscribe();
    let task_id = task.id.clone();

    let render_handle = tokio::spawn(async move {
        while let Ok(evt) = rx.recv().await {
            if let EngineEvent::Progress { tasks, .. } = evt {
                if let Some(item) = tasks.into_iter().find(|t| t.task_id == task_id) {
                    if let Some(total) = item.total_bytes {
                        main_pb.set_length(total);
                    }
                    main_pb.set_position(item.downloaded_bytes);
                    let seg_bar = render_segment_bar(&item.chunks, item.total_bytes);
                    seg_pb.set_message(format!(
                        "{seg_bar} ({} active conns, {} chunks)",
                        item.active_connections,
                        item.chunks.len()
                    ));
                }
            }
        }
        main_pb.finish_and_clear();
        seg_pb.finish_and_clear();
    });

    // Wait for completion (handles both direct manager tasks and background DASH mux tasks).
    let finished = loop {
        let (t, _) = manager.get_task(&task.id).await?;
        if !t.status.is_active() {
            break t;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    render_handle.abort();
    manager.shutdown().await;

    if finished.status == TaskStatus::Completed {
        println!(
            "Saved: {} ({} bytes)",
            finished.file_path.display(),
            finished.downloaded_bytes
        );
        Ok(())
    } else {
        Err(anyhow!(
            "download ended with status {:?}: {}",
            finished.status,
            finished
                .error_message
                .unwrap_or_else(|| "unknown error".to_string())
        ))
    }
}

async fn run_list(port: u16, token_override: Option<String>) -> Result<()> {
    let token = resolve_cli_token(token_override)?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let resp = client
        .get(format!("http://127.0.0.1:{port}/api/v1/tasks"))
        .bearer_auth(&token)
        .send()
        .await
        .context("failed to connect to local VeloxDL daemon")?;

    if !resp.status().is_success() {
        return Err(anyhow!("daemon returned HTTP {}", resp.status()));
    }

    let tasks: Vec<serde_json::Value> = resp.json().await?;
    if tasks.is_empty() {
        println!("No tasks found.");
        return Ok(());
    }

    println!(
        "{:<36}  {:<12}  {:<14}  FILENAME",
        "ID", "STATUS", "PROGRESS"
    );
    for entry in tasks {
        let t = &entry["task"];
        let id = t["id"].as_str().unwrap_or("-");
        let status = t["status"].as_str().unwrap_or("-");
        let dl = t["downloaded_bytes"].as_u64().unwrap_or(0);
        let total = t["total_bytes"].as_u64();
        let pct = match total {
            Some(tot) if tot > 0 => format!("{:.1}%", (dl as f64 / tot as f64) * 100.0),
            _ => format!("{dl} B"),
        };
        let name = t["filename"].as_str().unwrap_or("-");
        println!("{id:<36}  {status:<12}  {pct:<14}  {name}");
    }
    Ok(())
}

async fn run_control(
    action: &str,
    id: &str,
    port: u16,
    token_override: Option<String>,
) -> Result<()> {
    let token = resolve_cli_token(token_override)?;
    let client = reqwest::Client::builder().no_proxy().build()?;
    let resp = client
        .post(format!(
            "http://127.0.0.1:{port}/api/v1/tasks/{id}/{action}"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .context("failed to connect to local VeloxDL daemon")?;

    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(anyhow!("failed to {action} task {id}: {body}"));
    }

    println!("Task {id}: {action}d.");
    Ok(())
}

fn resolve_cli_token(override_tok: Option<String>) -> Result<String> {
    if let Some(tok) = override_tok {
        return Ok(tok);
    }
    let path = default_token_path();
    let tok = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "failed to read RPC token from {}; start `velox daemon` first or pass --token",
            path.display()
        )
    })?;
    Ok(tok.trim().to_string())
}

fn resolve_output_target(output: Option<PathBuf>) -> Result<(PathBuf, Option<String>)> {
    let cwd = std::env::current_dir()?;
    let Some(path) = output else {
        return Ok((cwd, None));
    };

    if path.is_dir() {
        return Ok((path, None));
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or(cwd);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string);
    Ok((parent, fname))
}

fn parse_headers(items: &[String]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for item in items {
        let (k, v) = item
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid header format (expected 'Key: Value'): {item}"))?;
        map.insert(k.trim().to_string(), v.trim().to_string());
    }
    Ok(map)
}

/// Parse human-readable bandwidth limits such as `500K`, `10M`, `1.5G`, or plain byte counts.
pub fn parse_speed_limit(spec: &str) -> Result<u64> {
    let trimmed = spec.trim().to_ascii_uppercase();
    if trimmed.is_empty() {
        return Err(anyhow!("empty speed limit"));
    }

    let (num_str, multiplier): (&str, f64) = if let Some(s) = trimmed.strip_suffix("GB") {
        (s, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = trimmed.strip_suffix('G') {
        (s, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = trimmed.strip_suffix("MB") {
        (s, 1024.0 * 1024.0)
    } else if let Some(s) = trimmed.strip_suffix('M') {
        (s, 1024.0 * 1024.0)
    } else if let Some(s) = trimmed.strip_suffix("KB") {
        (s, 1024.0)
    } else if let Some(s) = trimmed.strip_suffix('K') {
        (s, 1024.0)
    } else if let Some(s) = trimmed.strip_suffix('B') {
        (s, 1.0)
    } else {
        (&trimmed, 1.0)
    };

    let val: f64 = num_str
        .trim()
        .parse()
        .map_err(|_| anyhow!("invalid speed limit value: {spec}"))?;
    if !val.is_finite() || val < 0.0 {
        return Err(anyhow!("speed limit must be non-negative: {spec}"));
    }
    Ok((val * multiplier) as u64)
}

fn render_segment_bar(chunks: &[velox_core::ChunkRecord], total: Option<u64>) -> String {
    let Some(total) = total.filter(|&t| t > 0) else {
        return "[streaming...]".to_string();
    };
    let width = 24usize;
    let mut cells = vec!['░'; width];
    for c in chunks {
        let start_col = ((c.start as f64 / total as f64) * width as f64).floor() as usize;
        let cur_col = ((c.current as f64 / total as f64) * width as f64).ceil() as usize;
        for cell in cells
            .iter_mut()
            .take(cur_col.min(width))
            .skip(start_col.min(width))
        {
            *cell = '█';
        }
    }
    let bar: String = cells.into_iter().collect();
    format!("[{bar}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_human_speed_limits() {
        assert_eq!(parse_speed_limit("10M").unwrap(), 10 * 1024 * 1024);
        assert_eq!(parse_speed_limit("500K").unwrap(), 500 * 1024);
        assert_eq!(parse_speed_limit("1.5M").unwrap(), 1_572_864);
        assert_eq!(parse_speed_limit("2048").unwrap(), 2048);
    }

    #[test]
    fn renders_segmented_bar_accurately() {
        let chunks = vec![
            velox_core::ChunkRecord {
                chunk_id: 0,
                start: 0,
                current: 50,
                end: 100,
            },
            velox_core::ChunkRecord {
                chunk_id: 1,
                start: 100,
                current: 200,
                end: 200,
            },
        ];
        let bar = render_segment_bar(&chunks, Some(200));
        assert!(bar.starts_with('[') && bar.ends_with(']'));
        assert!(bar.contains('█'));
        assert!(bar.contains('░'));
    }
}

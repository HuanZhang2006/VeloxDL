use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;
use velox_core::{
    deduplicate_path, detect_protocol, part_path_for, probe_http_url, sanitize_filename,
    CreateTaskRequest, DownloadManager, HttpProbeResult, ProtocolKind, TaskKind, TaskMeta,
    TaskRecord, TaskStatus,
};

use crate::error::{ResolverError, Result};
use crate::ffmpeg::{mux_video_audio, remux_hls_to_mp4};
use crate::sidecar::{SidecarManager, SidecarsReport};
use crate::ytdlp::{extract_media_info, MediaInfo};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProbeOutcome {
    Direct {
        probe: HttpProbeResult,
        suggested_engine: TaskKind,
    },
    Hls {
        url: String,
        filename: String,
    },
    Dash {
        url: String,
        filename: String,
    },
    Media {
        media: MediaInfo,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashMuxRequest {
    pub webpage_url: String,
    pub video_url: String,
    pub audio_url: String,
    pub filename: String,
    #[serde(default)]
    pub save_dir: Option<PathBuf>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub speed_limit_bps: Option<u64>,
    #[serde(default)]
    pub meta: TaskMeta,
}

/// Smart URL router and Sidecar orchestrator bridging `velox-core`, `yt-dlp`, and `ffmpeg`.
#[derive(Clone)]
pub struct SmartRouter {
    manager: DownloadManager,
    sidecars: SidecarManager,
}

impl SmartRouter {
    pub fn new(manager: DownloadManager, sidecars: SidecarManager) -> Self {
        Self { manager, sidecars }
    }

    pub fn manager(&self) -> &DownloadManager {
        &self.manager
    }

    pub fn sidecars(&self) -> &SidecarManager {
        &self.sidecars
    }

    pub async fn inspect_sidecars(&self) -> SidecarsReport {
        let settings = self.manager.settings().await;
        self.sidecars
            .inspect_all(
                settings.ytdlp_path.as_deref(),
                settings.ffmpeg_path.as_deref(),
            )
            .await
    }

    pub async fn update_ytdlp(
        &self,
        url_override: Option<&str>,
    ) -> Result<crate::sidecar::SidecarInfo> {
        let client = self.manager.http_client().await;
        self.sidecars.update_ytdlp(&client, url_override).await
    }

    /// Execute smart URL probe flow:
    /// 1. Direct protocol check (`.m3u8`/`.mpd`, structured `UnsupportedProtocol` for `magnet:`/`.torrent`).
    /// 2. Lightweight `Range: bytes=0-0` GET probe (never relying on `HEAD`).
    /// 3. Route `text/html` (or `force_media=true`) to `yt-dlp -J --no-playlist`.
    pub async fn probe(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        force_media: bool,
    ) -> Result<ProbeOutcome> {
        let proto = detect_protocol(url)?;

        if !force_media {
            match proto {
                ProtocolKind::Hls => {
                    let filename = velox_core::extract_filename(None, url, Some("stream.mp4"));
                    let stem = filename.trim_end_matches(".m3u8").trim_end_matches(".m3u");
                    return Ok(ProbeOutcome::Hls {
                        url: url.to_string(),
                        filename: format!("{}.mp4", sanitize_filename(stem)),
                    });
                }
                ProtocolKind::Dash => {
                    let filename = velox_core::extract_filename(None, url, Some("stream.mp4"));
                    let stem = filename.trim_end_matches(".mpd");
                    return Ok(ProbeOutcome::Dash {
                        url: url.to_string(),
                        filename: format!("{}.mp4", sanitize_filename(stem)),
                    });
                }
                _ => {}
            }
        }

        if force_media {
            let media = self.run_ytdlp_probe(url, headers).await?;
            return Ok(ProbeOutcome::Media { media });
        }

        let client = self.manager.http_client().await;
        let probe = probe_http_url(&client, url, headers).await?;

        if probe.is_html {
            let media = self.run_ytdlp_probe(url, headers).await?;
            return Ok(ProbeOutcome::Media { media });
        }

        let suggested_engine = if probe.supports_range && probe.total_bytes.is_some() {
            TaskKind::HttpMulti
        } else {
            TaskKind::HttpSingle
        };

        Ok(ProbeOutcome::Direct {
            probe,
            suggested_engine,
        })
    }

    /// Download separated DASH video and audio tracks concurrently via `velox-core`'s
    /// dynamic segmented engine, then losslessly mux them with FFmpeg (`-c copy -movflags +faststart`)
    /// and clean up intermediate track files.
    pub async fn start_dash_mux_task(&self, req: DashMuxRequest) -> Result<TaskRecord> {
        let settings = self.manager.settings().await;
        let (ffmpeg_opt, _) = self
            .sidecars
            .locate("ffmpeg", settings.ffmpeg_path.as_deref());
        let ffmpeg_path = ffmpeg_opt.ok_or_else(|| ResolverError::SidecarMissing {
            name: "ffmpeg".into(),
            guidance:
                "FFmpeg is required to losslessly merge separate DASH video and audio tracks."
                    .into(),
        })?;

        let save_dir = req
            .save_dir
            .unwrap_or_else(|| settings.download_dir.clone());
        let safe_name = sanitize_filename(&req.filename);
        let file_path = tokio::task::spawn_blocking({
            let save_dir = save_dir.clone();
            let safe_name = safe_name.clone();
            move || -> Result<PathBuf> {
                std::fs::create_dir_all(&save_dir)?;
                Ok(deduplicate_path(&save_dir, &safe_name))
            }
        })
        .await
        .map_err(|e| ResolverError::FfmpegFailed(e.to_string()))??;

        let final_filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .unwrap_or(safe_name);
        let part_path = part_path_for(&file_path);

        let mut meta = req.meta;
        meta.video_url = Some(req.video_url.clone());
        meta.audio_url = Some(req.audio_url.clone());
        meta.stage_logs
            .push("Starting parallel DASH video + audio download".to_string());

        let now = Utc::now();
        let parent_task = TaskRecord {
            id: Uuid::new_v4().to_string(),
            url: req.webpage_url,
            final_url: None,
            filename: final_filename,
            save_dir: save_dir.clone(),
            file_path: file_path.clone(),
            part_path: part_path.clone(),
            kind: TaskKind::DashMux,
            status: TaskStatus::Downloading,
            total_bytes: None,
            downloaded_bytes: 0,
            etag: None,
            last_modified: None,
            headers: req.headers.clone(),
            threads: req.threads.unwrap_or(settings.default_threads).clamp(1, 16),
            speed_limit_bps: req.speed_limit_bps,
            checksum_algo: None,
            checksum_expected: None,
            checksum_actual: None,
            error_message: None,
            error_code: None,
            meta,
            created_at: now,
            updated_at: now,
        };

        self.manager
            .repo()
            .insert_task(parent_task.clone(), Vec::new())
            .await?;
        self.manager
            .emit_task_updated(parent_task.clone(), Vec::new());

        // Orchestrate parallel video + audio downloads in background, then mux via FFmpeg.
        let manager = self.manager.clone();
        let parent_clone = parent_task.clone();
        let video_url = req.video_url;
        let audio_url = req.audio_url;
        let headers = req.headers;
        let threads = parent_task.threads;
        let speed_limit = req.speed_limit_bps;

        tokio::spawn(async move {
            let outcome = run_dash_mux_pipeline(
                manager.clone(),
                parent_clone.clone(),
                ffmpeg_path,
                video_url,
                audio_url,
                headers,
                threads,
                speed_limit,
            )
            .await;

            if let Err(err) = outcome {
                let _ = manager
                    .repo()
                    .update_task_status(
                        parent_clone.id.clone(),
                        TaskStatus::Error,
                        Some(velox_storage::sanitize_text(&err.to_string())),
                        None,
                    )
                    .await;
                if let Ok((updated, chunks)) = manager.get_task(&parent_clone.id).await {
                    manager.emit_task_updated(updated, chunks);
                }
            }
        });

        Ok(parent_task)
    }

    /// Optional helper: remux an already-downloaded HLS `.ts` file into `.mp4` if FFmpeg is available.
    pub async fn remux_hls_if_available(&self, input_ts: &Path, output_mp4: &Path) -> Result<bool> {
        let settings = self.manager.settings().await;
        let (ffmpeg_opt, _) = self
            .sidecars
            .locate("ffmpeg", settings.ffmpeg_path.as_deref());
        let Some(ffmpeg_path) = ffmpeg_opt else {
            return Ok(false);
        };
        remux_hls_to_mp4(&ffmpeg_path, input_ts, output_mp4).await?;
        Ok(true)
    }

    async fn run_ytdlp_probe(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
    ) -> Result<MediaInfo> {
        let settings = self.manager.settings().await;
        let (ytdlp_opt, _) = self
            .sidecars
            .locate("yt-dlp", settings.ytdlp_path.as_deref());
        let ytdlp_path = ytdlp_opt.ok_or_else(|| ResolverError::SidecarMissing {
            name: "yt-dlp".into(),
            guidance: "yt-dlp is required to parse video webpages. Open Settings -> Media Engines to download yt-dlp with one click.".into(),
        })?;
        extract_media_info(&ytdlp_path, url, headers).await
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_dash_mux_pipeline(
    manager: DownloadManager,
    mut parent: TaskRecord,
    ffmpeg_path: PathBuf,
    video_url: String,
    audio_url: String,
    headers: BTreeMap<String, String>,
    threads: u32,
    speed_limit: Option<u64>,
) -> Result<()> {
    let stage_dir = parent.save_dir.join(format!(".velox_mux_{}", parent.id));
    tokio::task::spawn_blocking({
        let dir = stage_dir.clone();
        move || std::fs::create_dir_all(&dir)
    })
    .await
    .map_err(|e| ResolverError::FfmpegFailed(e.to_string()))??;

    let video_threads = (threads / 2).max(1);
    let audio_threads = (threads - video_threads).max(1);

    let video_task = manager
        .create_task(CreateTaskRequest {
            url: video_url,
            filename: Some("video_track.bin".into()),
            save_dir: Some(stage_dir.clone()),
            headers: headers.clone(),
            threads: Some(video_threads),
            speed_limit_bps: speed_limit,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: TaskMeta::default(),
            min_split_size: None,
        })
        .await?;

    let audio_task = manager
        .create_task(CreateTaskRequest {
            url: audio_url,
            filename: Some("audio_track.bin".into()),
            save_dir: Some(stage_dir.clone()),
            headers,
            threads: Some(audio_threads),
            speed_limit_bps: speed_limit,
            checksum_algo: None,
            checksum_expected: None,
            kind_override: None,
            meta: TaskMeta::default(),
            min_split_size: None,
        })
        .await?;

    let combined_total = match (video_task.total_bytes, audio_task.total_bytes) {
        (Some(v), Some(a)) => Some(v + a),
        _ => None,
    };
    parent.total_bytes = combined_total;
    manager.repo().update_task(parent.clone()).await?;

    let (v_done, a_done) = tokio::join!(
        manager.wait_for_task(&video_task.id),
        manager.wait_for_task(&audio_task.id)
    );

    let v_done = v_done?;
    let a_done = a_done?;

    // Clean child DB rows once finished so they don't clutter the main task list.
    let _ = manager.delete_task(&video_task.id, false).await;
    let _ = manager.delete_task(&audio_task.id, false).await;

    if v_done.status != TaskStatus::Completed || a_done.status != TaskStatus::Completed {
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&stage_dir)).await;
        return Err(ResolverError::FfmpegFailed(
            "DASH video or audio track did not complete".into(),
        ));
    }

    parent.status = TaskStatus::Muxing;
    parent.downloaded_bytes = v_done.downloaded_bytes + a_done.downloaded_bytes;
    parent
        .meta
        .stage_logs
        .push("Muxing video + audio losslessly via FFmpeg (-c copy)".to_string());
    manager.repo().update_task(parent.clone()).await?;
    manager.emit_task_updated(parent.clone(), Vec::new());

    mux_video_audio(
        &ffmpeg_path,
        &v_done.file_path,
        &a_done.file_path,
        &parent.file_path,
    )
    .await?;

    let final_size = tokio::task::spawn_blocking({
        let path = parent.file_path.clone();
        let stage = stage_dir.clone();
        move || -> u64 {
            let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let _ = std::fs::remove_dir_all(&stage);
            len
        }
    })
    .await
    .unwrap_or(parent.downloaded_bytes);

    parent.status = TaskStatus::Completed;
    parent.total_bytes = Some(final_size);
    parent.downloaded_bytes = final_size;
    parent
        .meta
        .stage_logs
        .push("Lossless FFmpeg muxing completed".to_string());
    manager.repo().update_task(parent.clone()).await?;
    manager.emit_task_updated(parent, Vec::new());

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{header, StatusCode};
    use axum::response::Response;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;
    use velox_core::SqliteRepo;

    #[tokio::test]
    async fn smart_router_probes_direct_hls_and_rejects_magnet() {
        let app = Router::new().route(
            "/payload.bin",
            get(|| async {
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_LENGTH, "1")
                    .header(header::CONTENT_RANGE, "bytes 0-0/8388608")
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .body(axum::body::Body::from(vec![0u8]))
                    .unwrap()
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempfile::tempdir().unwrap();
        let repo = SqliteRepo::open(dir.path().join("r.db")).await.unwrap();
        let manager = DownloadManager::new(repo).await.unwrap();
        let router = SmartRouter::new(manager.clone(), SidecarManager::new(dir.path().join("bin")));

        let direct = router
            .probe(
                &format!("http://{addr}/payload.bin"),
                &BTreeMap::new(),
                false,
            )
            .await
            .unwrap();
        assert!(matches!(
            direct,
            ProbeOutcome::Direct {
                suggested_engine: TaskKind::HttpMulti,
                ..
            }
        ));

        let hls = router
            .probe(
                "https://cdn.example.com/live/master.m3u8",
                &BTreeMap::new(),
                false,
            )
            .await
            .unwrap();
        assert!(matches!(hls, ProbeOutcome::Hls { .. }));

        let magnet_err = router
            .probe("magnet:?xt=urn:btih:abcdef", &BTreeMap::new(), false)
            .await
            .unwrap_err();
        assert!(matches!(
            magnet_err,
            ResolverError::Core(velox_core::CoreError::UnsupportedProtocol { .. })
        ));

        manager.shutdown().await;
    }
}

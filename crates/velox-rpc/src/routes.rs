use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use velox_core::{
    AppSettings, ChecksumAlgo, ChunkRecord, CoreError, CreateTaskRequest, ReplaceSourceRequest,
    TaskKind, TaskMeta, TaskRecord,
};
use velox_resolver::{DashMuxRequest, ResolverError};

use crate::server::AppState;

#[derive(Debug, Serialize)]
pub struct ApiErrorBody {
    pub error: &'static str,
    pub message: String,
}

pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: velox_storage::sanitize_text(&message.into()),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ApiErrorBody {
                error: self.code,
                message: self.message,
            }),
        )
            .into_response()
    }
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        match &err {
            CoreError::TaskNotFound(_) => {
                Self::new(StatusCode::NOT_FOUND, "task_not_found", err.to_string())
            }
            CoreError::UnsupportedProtocol { .. } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsupported_protocol",
                err.to_string(),
            ),
            CoreError::InvalidUrl(_) | CoreError::InvalidState(_) => {
                Self::new(StatusCode::BAD_REQUEST, "bad_request", err.to_string())
            }
            CoreError::SourceMismatch { .. } => {
                Self::new(StatusCode::CONFLICT, "source_mismatch", err.to_string())
            }
            CoreError::LinkExpired { .. } => {
                Self::new(StatusCode::BAD_GATEWAY, "link_expired", err.to_string())
            }
            _ => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "core_error",
                err.to_string(),
            ),
        }
    }
}

impl From<ResolverError> for ApiError {
    fn from(err: ResolverError) -> Self {
        match err {
            ResolverError::Core(c) => c.into(),
            ResolverError::SidecarMissing { .. } => Self::new(
                StatusCode::FAILED_DEPENDENCY,
                "sidecar_missing",
                err.to_string(),
            ),
            ResolverError::YtdlpFailed(_) | ResolverError::FfmpegFailed(_) => {
                Self::new(StatusCode::BAD_GATEWAY, "sidecar_failed", err.to_string())
            }
            other => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "resolver_error",
                other.to_string(),
            ),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub rpc_port: u16,
    pub task_count: usize,
}

pub async fn health(State(state): State<AppState>) -> Json<HealthResponse> {
    let task_count = state
        .router
        .manager()
        .list_tasks()
        .await
        .map(|v| v.len())
        .unwrap_or(0);
    Json(HealthResponse {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
        rpc_port: state.port,
        task_count,
    })
}

#[derive(Debug, Deserialize)]
pub struct ProbeRequest {
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub force_media: bool,
}

pub async fn probe_url(
    State(state): State<AppState>,
    Json(req): Json<ProbeRequest>,
) -> Result<Json<velox_resolver::ProbeOutcome>, ApiError> {
    let outcome = state
        .router
        .probe(&req.url, &req.headers, req.force_media)
        .await?;
    Ok(Json(outcome))
}

#[derive(Debug, Serialize)]
pub struct TaskView {
    pub task: TaskRecord,
    pub chunks: Vec<ChunkRecord>,
}

pub async fn list_tasks(State(state): State<AppState>) -> Result<Json<Vec<TaskView>>, ApiError> {
    let items = state.router.manager().list_tasks().await?;
    Ok(Json(
        items
            .into_iter()
            .map(|(task, chunks)| TaskView { task, chunks })
            .collect(),
    ))
}

pub async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TaskView>, ApiError> {
    let (task, chunks) = state.router.manager().get_task(&id).await?;
    Ok(Json(TaskView { task, chunks }))
}

#[derive(Debug, Deserialize)]
pub struct CreateTaskPayload {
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
    /// When both `video_url` and `audio_url` are provided, triggers DASH dual-track + FFmpeg lossless mux.
    #[serde(default)]
    pub video_url: Option<String>,
    #[serde(default)]
    pub audio_url: Option<String>,
    /// When true, brings the desktop window to the foreground after creating the task.
    #[serde(default)]
    pub bring_to_front: bool,
}

pub async fn create_task(
    State(state): State<AppState>,
    Json(payload): Json<CreateTaskPayload>,
) -> Result<(StatusCode, Json<TaskRecord>), ApiError> {
    let bring_to_front = payload.bring_to_front;
    if let (Some(video_url), Some(audio_url)) = (payload.video_url, payload.audio_url) {
        let filename = payload
            .filename
            .or_else(|| payload.meta.title.clone().map(|t| format!("{t}.mp4")))
            .unwrap_or_else(|| "video.mp4".to_string());
        let task = state
            .router
            .start_dash_mux_task(DashMuxRequest {
                webpage_url: payload.url,
                video_url,
                audio_url,
                filename,
                save_dir: payload.save_dir,
                headers: payload.headers,
                threads: payload.threads,
                speed_limit_bps: payload.speed_limit_bps,
                meta: payload.meta,
            })
            .await?;
        if bring_to_front {
            if let Some(ref hook) = state.on_focus_window {
                hook();
            }
        }
        return Ok((StatusCode::CREATED, Json(task)));
    }

    let task = state
        .router
        .manager()
        .create_task(CreateTaskRequest {
            url: payload.url,
            filename: payload.filename,
            save_dir: payload.save_dir,
            headers: payload.headers,
            threads: payload.threads,
            speed_limit_bps: payload.speed_limit_bps,
            checksum_algo: payload.checksum_algo,
            checksum_expected: payload.checksum_expected,
            kind_override: payload.kind_override,
            meta: payload.meta,
            min_split_size: None,
        })
        .await?;

    if bring_to_front {
        if let Some(ref hook) = state.on_focus_window {
            hook();
        }
    }

    Ok((StatusCode::CREATED, Json(task)))
}

pub async fn pause_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.router.manager().pause_task(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn resume_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TaskRecord>, ApiError> {
    let task = state.router.manager().resume_task(&id).await?;
    Ok(Json(task))
}

pub async fn retry_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<TaskRecord>, ApiError> {
    let task = state.router.manager().resume_task(&id).await?;
    Ok(Json(task))
}

pub async fn pause_all_tasks(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let tasks = state.router.manager().list_tasks().await?;
    for (t, _) in tasks {
        if t.status.is_active() {
            let _ = state.router.manager().pause_task(&t.id).await;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn resume_all_tasks(State(state): State<AppState>) -> Result<StatusCode, ApiError> {
    let tasks = state.router.manager().list_tasks().await?;
    for (t, _) in tasks {
        if t.status == velox_core::TaskStatus::Paused {
            let _ = state.router.manager().resume_task(&t.id).await;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
pub struct DeleteQuery {
    #[serde(default)]
    pub delete_file: bool,
}

pub async fn delete_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> Result<StatusCode, ApiError> {
    state
        .router
        .manager()
        .delete_task(&id, query.delete_file)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn replace_task_source(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ReplaceSourceRequest>,
) -> Result<Json<TaskRecord>, ApiError> {
    let task = state.router.manager().replace_source(&id, req).await?;
    Ok(Json(task))
}

#[derive(Debug, Deserialize)]
pub struct SpeedLimitPayload {
    pub speed_limit_bps: Option<u64>,
}

pub async fn set_task_limit(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<SpeedLimitPayload>,
) -> Result<StatusCode, ApiError> {
    state
        .router
        .manager()
        .set_task_speed_limit(&id, req.speed_limit_bps)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_settings(State(state): State<AppState>) -> Json<AppSettings> {
    Json(state.router.manager().settings().await)
}

#[derive(Debug, Deserialize)]
pub struct PatchSettingsPayload {
    pub download_dir: Option<PathBuf>,
    pub default_threads: Option<u32>,
    pub max_concurrent_tasks: Option<u32>,
    #[serde(default)]
    pub global_speed_limit_bps: Option<Option<u64>>,
    pub proxy_mode: Option<velox_core::ProxyMode>,
    #[serde(default)]
    pub proxy_url: Option<Option<String>>,
    pub theme: Option<velox_core::ThemeMode>,
    pub close_to_tray: Option<bool>,
    pub auto_start: Option<bool>,
    pub auto_resume_on_start: Option<bool>,
    pub auto_open_on_complete: Option<bool>,
    pub rpc_port: Option<u16>,
    #[serde(default)]
    pub ytdlp_path: Option<Option<PathBuf>>,
    #[serde(default)]
    pub ffmpeg_path: Option<Option<PathBuf>>,
}

pub async fn patch_settings(
    State(state): State<AppState>,
    Json(patch): Json<PatchSettingsPayload>,
) -> Result<Json<AppSettings>, ApiError> {
    let mut current = state.router.manager().settings().await;
    if let Some(v) = patch.download_dir {
        current.download_dir = v;
    }
    if let Some(v) = patch.default_threads {
        current.default_threads = v.clamp(1, 16);
    }
    if let Some(v) = patch.max_concurrent_tasks {
        current.max_concurrent_tasks = v.clamp(1, 16);
    }
    if let Some(v) = patch.global_speed_limit_bps {
        current.global_speed_limit_bps = v.filter(|&bps| bps > 0);
    }
    if let Some(v) = patch.proxy_mode {
        current.proxy_mode = v;
    }
    if let Some(v) = patch.proxy_url {
        current.proxy_url = v;
    }
    if let Some(v) = patch.theme {
        current.theme = v;
    }
    if let Some(v) = patch.close_to_tray {
        current.close_to_tray = v;
    }
    if let Some(v) = patch.auto_start {
        current.auto_start = v;
    }
    if let Some(v) = patch.auto_resume_on_start {
        current.auto_resume_on_start = v;
    }
    if let Some(v) = patch.auto_open_on_complete {
        current.auto_open_on_complete = v;
    }
    if let Some(v) = patch.rpc_port {
        current.rpc_port = v;
    }
    if let Some(v) = patch.ytdlp_path {
        current.ytdlp_path = v;
    }
    if let Some(v) = patch.ffmpeg_path {
        current.ffmpeg_path = v;
    }

    let saved = state.router.manager().update_settings(current).await?;
    Ok(Json(saved))
}

pub async fn get_sidecars(State(state): State<AppState>) -> Json<velox_resolver::SidecarsReport> {
    Json(state.router.inspect_sidecars().await)
}

#[derive(Debug, Default, Deserialize)]
pub struct UpdateSidecarPayload {
    #[serde(default)]
    pub url_override: Option<String>,
}

pub async fn update_sidecar_ytdlp(
    State(state): State<AppState>,
    payload: Option<Json<UpdateSidecarPayload>>,
) -> Result<Json<velox_resolver::SidecarInfo>, ApiError> {
    let url_override = payload.and_then(|p| p.0.url_override);
    let info = state.router.update_ytdlp(url_override.as_deref()).await?;
    Ok(Json(info))
}

pub async fn focus_window(State(state): State<AppState>) -> StatusCode {
    if let Some(ref hook) = state.on_focus_window {
        hook();
    }
    StatusCode::NO_CONTENT
}

use axum::middleware;
use axum::routing::{delete, get, patch, post};
use axum::Router;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use velox_resolver::SmartRouter;

use crate::auth::auth_and_origin_middleware;
use crate::routes;
use crate::ws;

pub type FocusWindowHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
pub struct AppState {
    pub router: SmartRouter,
    pub token: String,
    pub port: u16,
    pub on_focus_window: Option<FocusWindowHook>,
}

/// Construct the authenticated Axum router for VeloxDL local RPC.
pub fn build_rpc_router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/health", get(routes::health))
        .route("/api/v1/probe", post(routes::probe_url))
        .route(
            "/api/v1/tasks",
            get(routes::list_tasks).post(routes::create_task),
        )
        .route("/api/v1/tasks/pause-all", post(routes::pause_all_tasks))
        .route("/api/v1/tasks/resume-all", post(routes::resume_all_tasks))
        .route("/api/v1/tasks/:id", get(routes::get_task))
        .route("/api/v1/tasks/:id", delete(routes::delete_task))
        .route("/api/v1/tasks/:id/pause", post(routes::pause_task))
        .route("/api/v1/tasks/:id/resume", post(routes::resume_task))
        .route("/api/v1/tasks/:id/retry", post(routes::retry_task))
        .route(
            "/api/v1/tasks/:id/source",
            patch(routes::replace_task_source),
        )
        .route("/api/v1/tasks/:id/limit", patch(routes::set_task_limit))
        .route(
            "/api/v1/settings",
            get(routes::get_settings).patch(routes::patch_settings),
        )
        .route("/api/v1/sidecars", get(routes::get_sidecars))
        .route(
            "/api/v1/sidecars/update",
            post(routes::update_sidecar_ytdlp),
        )
        .route("/api/v1/window/focus", post(routes::focus_window))
        .route("/api/v1/ws", get(ws::ws_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_and_origin_middleware,
        ))
        .with_state(state)
}

pub struct RpcServerHandle {
    pub addr: SocketAddr,
    pub token: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join_handle: tokio::task::JoinHandle<()>,
}

impl RpcServerHandle {
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let _ = self.join_handle.await;
    }
}

/// Bind and launch the local RPC server exclusively on `127.0.0.1:<port>`.
pub async fn start_rpc_server(
    router: SmartRouter,
    port: u16,
    token: String,
) -> std::io::Result<RpcServerHandle> {
    start_rpc_server_with_hooks(router, port, token, None).await
}

/// Bind and launch the local RPC server with an optional desktop window focus callback.
pub async fn start_rpc_server_with_hooks(
    router: SmartRouter,
    port: u16,
    token: String,
    on_focus_window: Option<FocusWindowHook>,
) -> std::io::Result<RpcServerHandle> {
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let listener = TcpListener::bind(bind_addr).await?;
    let actual_addr = listener.local_addr()?;

    let state = AppState {
        router,
        token: token.clone(),
        port: actual_addr.port(),
        on_focus_window,
    };
    let app = build_rpc_router(state);
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

    let join_handle = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
        });
        if let Err(err) = server.await {
            tracing::error!(error = %err, "RPC server exited with error");
        }
    });

    Ok(RpcServerHandle {
        addr: actual_addr,
        token,
        shutdown_tx: Some(shutdown_tx),
        join_handle,
    })
}

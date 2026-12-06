use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};

use crate::server::AppState;

/// WebSocket endpoint (`/api/v1/ws?token=...`) streaming 200ms-throttled progress snapshots
/// and immediate task status change events.
pub async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: AppState) {
    let (mut sender, mut receiver) = socket.split();
    let mut events_rx = state.router.manager().subscribe();

    // Send initial snapshot immediately upon connect so UI hydrates without waiting.
    if let Ok(tasks) = state.router.manager().list_tasks().await {
        let init_payload = serde_json::json!({
            "type": "snapshot",
            "tasks": tasks.into_iter().map(|(task, chunks)| serde_json::json!({
                "task": task,
                "chunks": chunks,
            })).collect::<Vec<_>>()
        });
        if let Ok(text) = serde_json::to_string(&init_payload) {
            if sender.send(Message::Text(text)).await.is_err() {
                return;
            }
        }
    }

    let send_task = tokio::spawn(async move {
        loop {
            match events_rx.recv().await {
                Ok(event) => {
                    if let Ok(text) = serde_json::to_string(&event) {
                        if sender.send(Message::Text(text)).await.is_err() {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // Consume client pings/close frames cleanly.
    while let Some(Ok(msg)) = receiver.next().await {
        if matches!(msg, Message::Close(_)) {
            break;
        }
    }

    send_task.abort();
}

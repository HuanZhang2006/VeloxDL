use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use velox_core::{compute_file_checksum, ChecksumAlgo, DownloadManager, SqliteRepo};
use velox_resolver::{SidecarManager, SmartRouter};
use velox_rpc::{generate_token, start_rpc_server};

fn make_payload(size: usize) -> (Arc<Vec<u8>>, String) {
    let data: Vec<u8> = (0..size).map(|i| ((i * 29 + 11) & 0xFF) as u8).collect();
    let sha = hex::encode(Sha256::digest(&data));
    (Arc::new(data), sha)
}

async fn start_file_server(payload: Arc<Vec<u8>>) -> std::net::SocketAddr {
    let app = Router::new().route(
        "/asset.bin",
        get({
            let payload = Arc::clone(&payload);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                async move {
                    let total = payload.len();
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.strip_prefix("bytes="))
                        .and_then(|r| r.split_once('-'))
                        .and_then(|(a, b)| {
                            let start = a.parse::<usize>().ok()?;
                            let end = if b.is_empty() {
                                total - 1
                            } else {
                                b.parse::<usize>().ok()?.min(total - 1)
                            };
                            Some((start, end))
                        });

                    if let Some((start, end)) = range {
                        let is_probe = start == 0 && end == 0;
                        let (tx, rx) = tokio::sync::mpsc::channel::<
                            Result<axum::body::Bytes, std::io::Error>,
                        >(8);
                        let payload_c = Arc::clone(&payload);
                        tokio::spawn(async move {
                            let mut cur = start;
                            while cur <= end {
                                let next = (cur + 64 * 1024 - 1).min(end);
                                let _ = tx
                                    .send(Ok(axum::body::Bytes::copy_from_slice(
                                        &payload_c[cur..=next],
                                    )))
                                    .await;
                                cur = next + 1;
                                if !is_probe {
                                    tokio::time::sleep(Duration::from_millis(8)).await;
                                }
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

                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, total.to_string())
                        .body(Body::from((*payload).clone()))
                        .unwrap()
                }
            }
        }),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

#[tokio::test]
async fn rpc_auth_origin_guard_and_full_lifecycle_with_ws() {
    let (payload, expected_sha) = make_payload(6 * 1024 * 1024); // 6 MiB
    let file_addr = start_file_server(payload).await;

    let dir = tempfile::tempdir().unwrap();
    let repo = SqliteRepo::open(dir.path().join("rpc.db")).await.unwrap();
    let manager = DownloadManager::new(repo).await.unwrap();
    let router = SmartRouter::new(manager.clone(), SidecarManager::new(dir.path().join("bin")));
    let token = generate_token();
    let server = start_rpc_server(router, 0, token.clone()).await.unwrap();
    let base = format!("http://{}", server.addr);

    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. Health endpoint works without auth
    let health = client
        .get(format!("{base}/api/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);

    // 2. Missing token -> 401 Unauthorized
    let no_auth = client
        .get(format!("{base}/api/v1/tasks"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_auth.status(), StatusCode::UNAUTHORIZED);

    // 3. Wrong token -> 401 Unauthorized
    let bad_auth = client
        .get(format!("{base}/api/v1/tasks"))
        .bearer_auth("invalid-token")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_auth.status(), StatusCode::UNAUTHORIZED);

    // 4. Disallowed Origin -> 403 Forbidden even with valid token
    let evil_origin = client
        .get(format!("{base}/api/v1/tasks"))
        .bearer_auth(&token)
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(evil_origin.status(), StatusCode::FORBIDDEN);

    // 5. Allowed browser extension Origin -> 200 OK with CORS echo
    let ext_ok = client
        .get(format!("{base}/api/v1/tasks"))
        .bearer_auth(&token)
        .header("Origin", "chrome-extension://veloxdltestextension")
        .send()
        .await
        .unwrap();
    assert_eq!(ext_ok.status(), StatusCode::OK);
    assert_eq!(
        ext_ok
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("chrome-extension://veloxdltestextension")
    );

    // 6. Connect WebSocket to verify live progress & status broadcasts
    let ws_url = format!("ws://{}/api/v1/ws?token={token}", server.addr);
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    // Read initial snapshot frame
    let first_msg = tokio::time::timeout(Duration::from_secs(3), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first_json: serde_json::Value = serde_json::from_str(first_msg.to_text().unwrap()).unwrap();
    assert_eq!(first_json["type"], "snapshot");

    // 7. Probe -> Create -> receive WS Progress -> Pause -> Resume -> Complete -> Delete
    let file_url = format!("http://{file_addr}/asset.bin");
    let probe_resp = client
        .post(format!("{base}/api/v1/probe"))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "url": file_url }))
        .send()
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), StatusCode::OK);
    let probe_body: serde_json::Value = probe_resp.json().await.unwrap();
    assert_eq!(probe_body["kind"], "direct");
    assert_eq!(probe_body["suggested_engine"], "http_multi");

    let create_resp = client
        .post(format!("{base}/api/v1/tasks"))
        .bearer_auth(&token)
        .json(&serde_json::json!({
            "url": file_url,
            "filename": "rpc_asset.bin",
            "save_dir": dir.path(),
            "threads": 4
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: serde_json::Value = create_resp.json().await.unwrap();
    let task_id = created["id"].as_str().unwrap().to_string();
    let final_path = std::path::PathBuf::from(created["file_path"].as_str().unwrap());

    // Wait for at least one throttled WS progress event
    let mut saw_progress = false;
    let ws_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < ws_deadline {
        if let Ok(Some(Ok(msg))) =
            tokio::time::timeout(Duration::from_millis(500), ws_stream.next()).await
        {
            if let Ok(txt) = msg.to_text() {
                let val: serde_json::Value = serde_json::from_str(txt).unwrap();
                if val["type"] == "progress" {
                    saw_progress = true;
                    break;
                }
            }
        }
    }
    assert!(saw_progress, "WebSocket must deliver 200ms progress events");

    // Pause -> verify paused -> Resume -> wait completed
    let pause_resp = client
        .post(format!("{base}/api/v1/tasks/{task_id}/pause"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(pause_resp.status(), StatusCode::NO_CONTENT);

    let resume_resp = client
        .post(format!("{base}/api/v1/tasks/{task_id}/resume"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);

    // Poll until completed
    let mut completed = false;
    for _ in 0..100 {
        let task_resp = client
            .get(format!("{base}/api/v1/tasks/{task_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        let body: serde_json::Value = task_resp.json().await.unwrap();
        if body["task"]["status"] == "completed" {
            completed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(completed, "task should complete after resume");

    let actual_sha = compute_file_checksum(&final_path, ChecksumAlgo::Sha256)
        .await
        .unwrap();
    assert_eq!(actual_sha, expected_sha);

    // Delete task and file
    let del_resp = client
        .delete(format!("{base}/api/v1/tasks/{task_id}?delete_file=true"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::NO_CONTENT);
    assert!(!final_path.exists());

    server.shutdown().await;
    manager.shutdown().await;
}

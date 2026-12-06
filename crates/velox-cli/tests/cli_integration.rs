use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use sha2::{Digest, Sha256};
use std::process::Command;
use std::sync::Arc;
use tokio::net::TcpListener;

#[tokio::test]
async fn velox_cli_get_downloads_file_from_local_server_with_matching_sha256() {
    let payload: Arc<Vec<u8>> = Arc::new(
        (0..(5 * 1024 * 1024))
            .map(|i| ((i * 37 + 5) & 0xFF) as u8)
            .collect(),
    );
    let expected_sha = hex::encode(Sha256::digest(&*payload));

    let app = Router::new().route(
        "/cli_test.bin",
        get({
            let payload = Arc::clone(&payload);
            move |headers: HeaderMap| {
                let payload = Arc::clone(&payload);
                async move {
                    let total = payload.len();
                    if let Some(raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                        if let Some((a, b)) =
                            raw.strip_prefix("bytes=").and_then(|r| r.split_once('-'))
                        {
                            let start: usize = a.parse().unwrap_or(0);
                            let end: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                            return Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(header::CONTENT_LENGTH, (end - start + 1).to_string())
                                .header(
                                    header::CONTENT_RANGE,
                                    format!("bytes {start}-{end}/{total}"),
                                )
                                .body(Body::from(payload[start..=end].to_vec()))
                                .unwrap();
                        }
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

    let dir = tempfile::tempdir().unwrap();
    let out_file = dir.path().join("downloaded_via_cli.bin");
    let bin = env!("CARGO_BIN_EXE_velox");
    let url = format!("http://{addr}/cli_test.bin");

    let output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args(["get", &url, "-o", out_file.to_str().unwrap(), "-n", "4"])
            .output()
            .map(|o| (o, out_file))
    })
    .await
    .unwrap()
    .unwrap();

    let (cmd_out, out_file) = output;
    assert!(
        cmd_out.status.success(),
        "velox get failed: stdout={} stderr={}",
        String::from_utf8_lossy(&cmd_out.stdout),
        String::from_utf8_lossy(&cmd_out.stderr)
    );

    let bytes = std::fs::read(&out_file).unwrap();
    assert_eq!(bytes.len(), payload.len());
    let actual_sha = hex::encode(Sha256::digest(&bytes));
    assert_eq!(actual_sha, expected_sha);
}

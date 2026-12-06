use axum::body::Body;
use axum::extract::State;
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    AUTHORIZATION, ORIGIN, VARY,
};
use axum::http::{HeaderValue, Method, Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rand::rngs::OsRng;
use rand::RngCore;
use std::path::{Path, PathBuf};
use subtle::ConstantTimeEq;

use crate::server::AppState;

/// Default local RPC port (bound exclusively to 127.0.0.1).
pub const DEFAULT_RPC_PORT: u16 = 16800;

/// Return default path where the 256-bit RPC token is persisted.
pub fn default_token_path() -> PathBuf {
    directories::ProjectDirs::from("io", "veloxdl", "VeloxDL")
        .map(|p| p.config_dir().join("rpc.token"))
        .unwrap_or_else(|| PathBuf::from("rpc.token"))
}

/// Generate a fresh 256-bit (64 lowercase hex char) CSPRNG token.
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Load an existing RPC token from `path`, or create a new 256-bit CSPRNG token
/// with restrictive `0600` file permissions on Unix.
pub fn load_or_create_token(path: &Path) -> std::io::Result<String> {
    if path.is_file() {
        let existing = std::fs::read_to_string(path)?.trim().to_string();
        if existing.len() >= 32 {
            return Ok(existing);
        }
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let token = generate_token();
    std::fs::write(path, &token)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }

    Ok(token)
}

/// Constant-time comparison preventing timing side-channel token leaks.
pub fn verify_token_constant_time(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// Strict Origin allowlist defending against browser CSRF to 127.0.0.1.
///
/// Permitted origins:
/// - `tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`
/// - `http://localhost` / `http://localhost:<port>` / `http://127.0.0.1` / `http://127.0.0.1:<port>`
/// - `chrome-extension://<id>` / `moz-extension://<id>` / `extension://<id>`
pub fn is_allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("null") {
        return false;
    }

    if trimmed == "tauri://localhost"
        || trimmed == "http://tauri.localhost"
        || trimmed == "https://tauri.localhost"
    {
        return true;
    }

    if let Some(rest) = trimmed
        .strip_prefix("chrome-extension://")
        .or_else(|| trimmed.strip_prefix("moz-extension://"))
        .or_else(|| trimmed.strip_prefix("extension://"))
    {
        return !rest.is_empty() && !rest.contains('/') && !rest.contains(' ');
    }

    if let Some(rest) = trimmed
        .strip_prefix("http://localhost")
        .or_else(|| trimmed.strip_prefix("http://127.0.0.1"))
    {
        if rest.is_empty() {
            return true;
        }
        if let Some(port_str) = rest.strip_prefix(':') {
            return !port_str.is_empty() && port_str.parse::<u16>().is_ok();
        }
    }

    false
}

/// Axum middleware enforcing strict `Origin` / CORS policy and constant-time Bearer token auth.
pub async fn auth_and_origin_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let origin_header = req
        .headers()
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if let Some(ref origin) = origin_header {
        if !is_allowed_origin(origin) {
            tracing::warn!(origin = %origin, "blocked RPC request from disallowed Origin");
            return (
                StatusCode::FORBIDDEN,
                axum::Json(serde_json::json!({
                    "error": "origin_not_allowed",
                    "message": "Origin is not permitted to access VeloxDL local RPC"
                })),
            )
                .into_response();
        }
    }

    // Handle CORS preflight cleanly for allowed origins.
    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        attach_cors_headers(&mut resp, origin_header.as_deref());
        return resp;
    }

    let path = req.uri().path();
    let is_public_health = path == "/api/v1/health";
    let is_ws = path == "/api/v1/ws";

    if !is_public_health {
        let provided = extract_token(&req, is_ws);
        let authorized = provided
            .as_deref()
            .is_some_and(|tok| verify_token_constant_time(&state.token, tok));

        if !authorized {
            let mut resp = (
                StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({
                    "error": "unauthorized",
                    "message": "Missing or invalid Bearer token"
                })),
            )
                .into_response();
            attach_cors_headers(&mut resp, origin_header.as_deref());
            return resp;
        }
    }

    let mut resp = next.run(req).await;
    attach_cors_headers(&mut resp, origin_header.as_deref());
    resp
}

fn extract_token(req: &Request<Body>, allow_query_token: bool) -> Option<String> {
    if let Some(auth_val) = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth_val
            .strip_prefix("Bearer ")
            .or_else(|| auth_val.strip_prefix("bearer "))
        {
            return Some(token.trim().to_string());
        }
    }

    if allow_query_token {
        if let Some(query) = req.uri().query() {
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "token" {
                        return Some(v.to_string());
                    }
                }
            }
        }
    }

    None
}

fn attach_cors_headers(resp: &mut Response, origin: Option<&str>) {
    let Some(origin) = origin else {
        return;
    };
    if let Ok(origin_val) = HeaderValue::from_str(origin) {
        let headers = resp.headers_mut();
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin_val);
        headers.insert(
            ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, PATCH, DELETE, OPTIONS"),
        );
        headers.insert(
            ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Authorization, Content-Type"),
        );
        headers.insert(VARY, HeaderValue::from_static("Origin"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_origin_allowlist_strictly() {
        assert!(is_allowed_origin("tauri://localhost"));
        assert!(is_allowed_origin("http://tauri.localhost"));
        assert!(is_allowed_origin("http://localhost:5173"));
        assert!(is_allowed_origin("http://127.0.0.1:1420"));
        assert!(is_allowed_origin("chrome-extension://abcdefghijklmnop"));

        assert!(!is_allowed_origin("https://evil.example"));
        assert!(!is_allowed_origin("http://localhost.evil.com"));
        assert!(!is_allowed_origin("http://127.0.0.1.evil.com:16800"));
        assert!(!is_allowed_origin("null"));
        assert!(!is_allowed_origin(""));
    }

    #[test]
    fn constant_time_token_check_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let token_path = dir.path().join("rpc.token");
        let t1 = load_or_create_token(&token_path).unwrap();
        assert_eq!(t1.len(), 64);
        let t2 = load_or_create_token(&token_path).unwrap();
        assert_eq!(t1, t2);

        assert!(verify_token_constant_time(&t1, &t2));
        assert!(!verify_token_constant_time(&t1, "wrong-token"));
    }
}

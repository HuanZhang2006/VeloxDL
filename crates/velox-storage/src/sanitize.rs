use std::collections::BTreeMap;
use url::Url;

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "sig",
    "signature",
    "auth",
    "key",
    "api_key",
    "apikey",
    "expires",
    "access_token",
    "refresh_token",
    "secret",
    "password",
    "passwd",
    "jwt",
    "session",
    "cookie",
];

const SENSITIVE_HEADER_KEYS: &[&str] = &[
    "cookie",
    "set-cookie",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-auth-token",
    "x-access-token",
];

pub const REDACTED: &str = "[REDACTED]";

/// Sanitize a URL by redacting sensitive query parameter values and userinfo credentials.
pub fn sanitize_url(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return sanitize_text(raw);
    };

    if parsed.password().is_some() {
        let _ = parsed.set_password(Some(REDACTED));
    }

    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| {
            let k_lower = k.to_ascii_lowercase();
            let is_sensitive = SENSITIVE_QUERY_KEYS
                .iter()
                .any(|s| k_lower == *s || k_lower.ends_with(&format!("_{s}")));
            if is_sensitive {
                (k.into_owned(), REDACTED.to_string())
            } else {
                (k.into_owned(), v.into_owned())
            }
        })
        .collect();

    if !pairs.is_empty() {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in pairs {
            serializer.append_pair(&k, &v);
        }
        let encoded = serializer.finish();
        parsed.set_query(Some(&encoded));
    }

    parsed.into()
}

/// Sanitize a header map so sensitive headers are redacted before logging.
pub fn sanitize_headers(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            if SENSITIVE_HEADER_KEYS.contains(&lower.as_str()) {
                (k.clone(), REDACTED.to_string())
            } else if lower == "referer" {
                (k.clone(), sanitize_url(v))
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

/// Sanitize arbitrary text (such as error messages or logs) to strip Bearer tokens,
/// Cookie/Authorization snippets, and sensitive query parameters inside embedded URLs.
pub fn sanitize_text(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let words = input.split_inclusive(char::is_whitespace);
    let mut redact_next = false;

    for piece in words {
        let trimmed = piece.trim_end_matches(char::is_whitespace);
        let ws = &piece[trimmed.len()..];

        let lower = trimmed.to_ascii_lowercase();
        if redact_next {
            if lower == "bearer" || lower == "basic" {
                result.push_str(trimmed);
                result.push_str(ws);
                continue;
            }
            result.push_str(REDACTED);
            result.push_str(ws);
            redact_next = false;
            continue;
        }

        if lower == "bearer" || lower == "basic" {
            result.push_str(trimmed);
            result.push_str(ws);
            redact_next = true;
            continue;
        }

        if let Some(colon_idx) = trimmed.find(':') {
            let header_name = trimmed[..colon_idx].trim().to_ascii_lowercase();
            if SENSITIVE_HEADER_KEYS.contains(&header_name.as_str()) {
                if trimmed[colon_idx + 1..].trim().is_empty() {
                    result.push_str(trimmed);
                    result.push_str(ws);
                    redact_next = true;
                } else {
                    result.push_str(&trimmed[..=colon_idx]);
                    result.push(' ');
                    result.push_str(REDACTED);
                    result.push_str(ws);
                }
                continue;
            }
        }

        if let Some(eq_idx) = trimmed.find('=') {
            let key = trimmed[..eq_idx]
                .trim_start_matches(['?', '&', '"', '\'', '(', '['])
                .to_ascii_lowercase();
            if !lower.starts_with("http://")
                && !lower.starts_with("https://")
                && SENSITIVE_QUERY_KEYS.contains(&key.as_str())
            {
                result.push_str(&trimmed[..=eq_idx]);
                result.push_str(REDACTED);
                result.push_str(ws);
                continue;
            }
        }

        if lower.starts_with("http://") || lower.starts_with("https://") {
            let clean_url = trimmed.trim_end_matches([',', '.', ')', ']', ';', '"', '\'']);
            let suffix = &trimmed[clean_url.len()..];
            result.push_str(&sanitize_url(clean_url));
            result.push_str(suffix);
            result.push_str(ws);
            continue;
        }

        result.push_str(piece);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_sensitive_query_params_and_preserves_safe_ones() {
        let url = "https://cdn.example.com/video.mp4?id=42&token=supersecret&sig=abc123&expires=999999&key=mykey&auth=xyz";
        let sanitized = sanitize_url(url);
        assert!(sanitized.contains("id=42"));
        assert!(!sanitized.contains("supersecret"));
        assert!(!sanitized.contains("abc123"));
        assert!(!sanitized.contains("999999"));
        assert!(!sanitized.contains("mykey"));
        assert!(!sanitized.contains("xyz"));
    }

    #[test]
    fn redacts_sensitive_headers() {
        let mut headers = BTreeMap::new();
        headers.insert("Cookie".into(), "sid=secret_session_cookie".into());
        headers.insert("Authorization".into(), "Bearer super_secret_token".into());
        headers.insert("User-Agent".into(), "VeloxDL/0.1".into());
        headers.insert(
            "Referer".into(),
            "https://site.example/watch?token=abc".into(),
        );

        let sanitized = sanitize_headers(&headers);
        assert_eq!(sanitized.get("Cookie").map(String::as_str), Some(REDACTED));
        assert_eq!(
            sanitized.get("Authorization").map(String::as_str),
            Some(REDACTED)
        );
        assert_eq!(
            sanitized.get("User-Agent").map(String::as_str),
            Some("VeloxDL/0.1")
        );
        assert!(!sanitized
            .get("Referer")
            .map(|v| v.contains("abc"))
            .unwrap_or(true));
    }

    #[test]
    fn redacts_text_with_embedded_urls_and_tokens() {
        let msg = "HTTP 403 for https://dl.example.com/f.zip?token=topsecret123 with Authorization: Bearer myjwt999 Cookie: sid=aaa";
        let clean = sanitize_text(msg);
        assert!(!clean.contains("topsecret123"));
        assert!(!clean.contains("myjwt999"));
        assert!(!clean.contains("sid=aaa"));
    }
}

use percent_encoding::percent_decode_str;
use std::path::{Path, PathBuf};
use url::Url;

const FALLBACK_FILENAME: &str = "download.bin";
const MAX_FILENAME_BYTES: usize = 200;

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Extract and sanitize a download filename using strict precedence:
/// 1. RFC 5987 `filename*=charset'lang'percent-encoded`
/// 2. Quoted/unquoted `filename="..."`
/// 3. URL path last segment (percent-decoded)
/// 4. Fallback filename
pub fn extract_filename(
    content_disposition: Option<&str>,
    raw_url: &str,
    fallback: Option<&str>,
) -> String {
    if let Some(cd) = content_disposition {
        if let Some(name) = parse_content_disposition(cd) {
            let clean = sanitize_filename(&name);
            if !clean.is_empty() && clean != FALLBACK_FILENAME {
                return clean;
            }
        }
    }

    if let Ok(parsed) = Url::parse(raw_url) {
        if let Some(segments) = parsed.path_segments() {
            if let Some(last) = segments.rev().find(|s| !s.is_empty()) {
                let decoded = percent_decode_str(last).decode_utf8_lossy();
                let clean = sanitize_filename(&decoded);
                if !clean.is_empty() && clean != FALLBACK_FILENAME {
                    return clean;
                }
            }
        }
    }

    let fb = fallback.unwrap_or(FALLBACK_FILENAME);
    sanitize_filename(fb)
}

/// Parse `Content-Disposition` header prioritizing RFC 5987 `filename*=` over `filename=`.
pub fn parse_content_disposition(header: &str) -> Option<String> {
    let mut rfc5987_name: Option<String> = None;
    let mut plain_name: Option<String> = None;

    for param in split_cd_params(header) {
        let trimmed = param.trim();
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();

        if key_lower == "filename*" {
            if let Some(decoded) = decode_rfc5987_value(val_trimmed) {
                if !decoded.is_empty() {
                    rfc5987_name = Some(decoded);
                }
            }
        } else if key_lower == "filename" && plain_name.is_none() {
            let unquoted = unquote_cd_value(val_trimmed);
            let decoded = percent_decode_str(&unquoted)
                .decode_utf8_lossy()
                .into_owned();
            if !decoded.is_empty() {
                plain_name = Some(decoded);
            }
        }
    }

    rfc5987_name.or(plain_name)
}

fn split_cd_params(header: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut start = 0;

    for (idx, ch) in header.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&header[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= header.len() {
        parts.push(&header[start..]);
    }
    parts
}

fn unquote_cd_value(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        out
    } else {
        trimmed.to_string()
    }
}

fn decode_rfc5987_value(val: &str) -> Option<String> {
    let unquoted = unquote_cd_value(val);
    let mut parts = unquoted.splitn(3, '\'');
    let _charset = parts.next()?;
    let _lang = parts.next()?;
    let encoded = parts.next()?;
    let decoded = percent_decode_str(encoded).decode_utf8_lossy().into_owned();
    Some(decoded)
}

/// Sanitize a filename to defend against path traversal, control characters,
/// Windows illegal characters, Windows reserved device names, and excessive byte lengths.
pub fn sanitize_filename(raw: &str) -> String {
    // Take only the final path component across both Unix and Windows separators.
    let leaf = raw
        .split(['/', '\\'])
        .rev()
        .find(|seg| {
            let t = seg.trim();
            !t.is_empty() && t != "." && t != ".."
        })
        .unwrap_or("");

    // Strip control chars and Windows forbidden characters.
    let mut cleaned = String::with_capacity(leaf.len());
    for ch in leaf.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }

    // Eliminate any remaining `..` traversal sequences.
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }

    // Windows forbids trailing dots and spaces; trim leading/trailing whitespace.
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() || trimmed.chars().all(|c| c == '_') {
        return FALLBACK_FILENAME.to_string();
    }

    // Guard against Windows reserved device names (e.g., CON, NUL, CON.txt, lpt1.log).
    let stem_before_dot = trimmed.split('.').next().unwrap_or(trimmed);
    let mut safe = if WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| stem_before_dot.eq_ignore_ascii_case(reserved))
    {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };

    // Enforce maximum UTF-8 byte length while preserving extension.
    if safe.len() > MAX_FILENAME_BYTES {
        safe = truncate_preserving_ext(&safe, MAX_FILENAME_BYTES);
    }

    if safe.is_empty() {
        FALLBACK_FILENAME.to_string()
    } else {
        safe
    }
}

fn truncate_preserving_ext(name: &str, max_bytes: usize) -> String {
    if name.len() <= max_bytes {
        return name.to_string();
    }

    if let Some(dot_idx) = name.rfind('.') {
        let ext = &name[dot_idx..];
        // Only preserve reasonably sized extensions (<= 24 bytes).
        if dot_idx > 0 && ext.len() <= 24 && ext.len() < max_bytes {
            let stem = &name[..dot_idx];
            let stem_budget = max_bytes - ext.len();
            let truncated_stem = truncate_utf8_bytes(stem, stem_budget);
            let truncated_stem = truncated_stem.trim_end_matches(['.', ' ']);
            if !truncated_stem.is_empty() {
                return format!("{truncated_stem}{ext}");
            }
        }
    }

    truncate_utf8_bytes(name, max_bytes)
        .trim_end_matches(['.', ' '])
        .to_string()
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Produce a non-colliding file path in `dir`, generating `name (1).ext`, `name (2).ext`, ...
/// when either `target` or `target.dlpart` already exists.
pub fn deduplicate_path(dir: &Path, filename: &str) -> PathBuf {
    let safe_name = sanitize_filename(filename);
    let candidate = dir.join(&safe_name);
    if !path_or_part_exists(&candidate) {
        return candidate;
    }

    let (stem, ext) = split_stem_ext(&safe_name);
    for idx in 1u32..=10_000 {
        let next_name = if ext.is_empty() {
            format!("{stem} ({idx})")
        } else {
            format!("{stem} ({idx}).{ext}")
        };
        let next_path = dir.join(next_name);
        if !path_or_part_exists(&next_path) {
            return next_path;
        }
    }

    let fallback_id = uuid::Uuid::new_v4().simple().to_string();
    if ext.is_empty() {
        dir.join(format!("{stem}-{fallback_id}"))
    } else {
        dir.join(format!("{stem}-{fallback_id}.{ext}"))
    }
}

pub fn part_path_for(final_path: &Path) -> PathBuf {
    let mut os = final_path.as_os_str().to_os_string();
    os.push(".dlpart");
    PathBuf::from(os)
}

fn path_or_part_exists(path: &Path) -> bool {
    path.exists() || part_path_for(path).exists()
}

fn split_stem_ext(filename: &str) -> (&str, &str) {
    match filename.rfind('.') {
        Some(idx) if idx > 0 && idx < filename.len() - 1 => {
            (&filename[..idx], &filename[idx + 1..])
        }
        _ => (filename, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc5987_unicode_emoji_over_plain_filename() {
        let cd = r#"attachment; filename="fallback.mp4"; filename*=UTF-8''%E6%B5%8B%E8%AF%95_%E3%83%86%E3%82%B9%E3%83%88_%F0%9F%9A%80.mp4"#;
        let name = extract_filename(Some(cd), "https://example.com/raw", None);
        assert_eq!(name, "测试_テスト_🚀.mp4");
    }

    #[test]
    fn parses_quoted_plain_filename() {
        let cd = r#"attachment; filename="my report (final).pdf""#;
        let name = extract_filename(Some(cd), "https://example.com/download?id=1", None);
        assert_eq!(name, "my report (final).pdf");
    }

    #[test]
    fn blocks_path_traversal_and_windows_paths() {
        let unix_attack = sanitize_filename("../../etc/passwd");
        assert_eq!(unix_attack, "passwd");
        assert!(!unix_attack.contains(".."));
        assert!(!unix_attack.contains('/'));

        let win_attack = sanitize_filename(r"C:\Windows\System32\evil.exe");
        assert_eq!(win_attack, "evil.exe");
        assert!(!win_attack.contains('\\'));
        assert!(!win_attack.contains(':'));

        let pure_dots = sanitize_filename("../../..");
        assert_eq!(pure_dots, FALLBACK_FILENAME);
    }

    #[test]
    fn intercepts_windows_reserved_names() {
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("nul"), "_nul");
        assert_eq!(sanitize_filename("Com1.log"), "_Com1.log");
        assert_eq!(sanitize_filename("LPT9"), "_LPT9");
    }

    #[test]
    fn truncates_overlong_filenames_preserving_extension_and_utf8() {
        let long_cjk = format!("{}.mkv", "中".repeat(120));
        assert!(long_cjk.len() > 255);
        let safe = sanitize_filename(&long_cjk);
        assert!(safe.len() <= MAX_FILENAME_BYTES);
        assert!(safe.ends_with(".mkv"));
    }

    #[test]
    fn deduplicates_existing_and_part_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("video.mp4"), b"existing").unwrap();
        std::fs::write(dir.path().join("video (1).mp4.dlpart"), b"in-progress").unwrap();

        let resolved = deduplicate_path(dir.path(), "video.mp4");
        assert_eq!(
            resolved.file_name().and_then(|n| n.to_str()),
            Some("video (2).mp4")
        );
    }
}

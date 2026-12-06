use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use crate::error::{ResolverError, Result};
use crate::process_guard::ProcessGuard;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MediaDownloadMode {
    Direct {
        url: String,
    },
    DashMux {
        video_url: String,
        audio_url: String,
        video_ext: String,
        audio_ext: String,
    },
    Hls {
        manifest_url: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaFormatOption {
    pub id: String,
    pub label: String,
    pub ext: String,
    pub resolution: Option<String>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub vcodec: Option<String>,
    pub acodec: Option<String>,
    pub filesize_approx: Option<u64>,
    pub is_audio_only: bool,
    pub recommended: bool,
    pub download: MediaDownloadMode,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInfo {
    pub title: String,
    pub webpage_url: String,
    pub thumbnail: Option<String>,
    pub duration_secs: Option<f64>,
    pub uploader: Option<String>,
    pub extractor: Option<String>,
    pub options: Vec<MediaFormatOption>,
    pub recommended_option_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawYtdlpOutput {
    title: Option<String>,
    webpage_url: Option<String>,
    thumbnail: Option<String>,
    duration: Option<f64>,
    uploader: Option<String>,
    extractor_key: Option<String>,
    url: Option<String>,
    ext: Option<String>,
    #[serde(default)]
    formats: Vec<RawYtdlpFormat>,
    #[serde(default)]
    http_headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawYtdlpFormat {
    format_id: String,
    url: Option<String>,
    ext: Option<String>,
    protocol: Option<String>,
    vcodec: Option<String>,
    acodec: Option<String>,
    height: Option<u32>,
    width: Option<u32>,
    fps: Option<f64>,
    tbr: Option<f64>,
    abr: Option<f64>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    #[serde(default)]
    http_headers: BTreeMap<String, String>,
}

impl RawYtdlpFormat {
    fn has_video(&self) -> bool {
        self.vcodec
            .as_deref()
            .map(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
            .unwrap_or(false)
    }

    fn has_audio(&self) -> bool {
        self.acodec
            .as_deref()
            .map(|a| !a.is_empty() && !a.eq_ignore_ascii_case("none"))
            .unwrap_or(false)
    }

    fn is_hls(&self) -> bool {
        self.protocol
            .as_deref()
            .map(|p| p.contains("m3u8"))
            .unwrap_or(false)
    }

    fn size(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx)
    }

    fn is_h264(&self) -> bool {
        self.vcodec
            .as_deref()
            .map(|v| {
                let lower = v.to_ascii_lowercase();
                lower.starts_with("avc") || lower.contains("h264")
            })
            .unwrap_or(false)
    }
}

/// RAII temporary Netscape cookie jar deleted automatically once `yt-dlp` completes.
struct TempCookieFile {
    path: PathBuf,
}

impl TempCookieFile {
    fn create_from_header(url: &str, cookie_header: &str) -> Option<Self> {
        let content = format_netscape_cookies(url, cookie_header)?;
        let path = std::env::temp_dir().join(format!(
            "veloxdl_cookies_{}.txt",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, content).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Some(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCookieFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Convert a browser `Cookie` header string into Netscape HTTP Cookie File format
/// accepted by `yt-dlp --cookies <file>` (never using deprecated `--add-header Cookie:...`).
pub fn format_netscape_cookies(url: &str, cookie_header: &str) -> Option<String> {
    let host = extract_host(url)?;
    let domain = root_cookie_domain(&host);
    let secure = if url.trim().to_ascii_lowercase().starts_with("https://") {
        "TRUE"
    } else {
        "FALSE"
    };

    let mut lines = String::from("# Netscape HTTP Cookie File\n");
    let mut count = 0usize;
    for pair in cookie_header.split(';') {
        let trimmed = pair.trim();
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || name.contains('\t') || value.contains('\n') || value.contains('\r') {
            continue;
        }
        lines.push_str(&format!(
            "{domain}\tTRUE\t/\t{secure}\t0\t{name}\t{value}\n"
        ));
        count += 1;
    }

    if count == 0 {
        None
    } else {
        Some(lines)
    }
}

fn extract_host(raw_url: &str) -> Option<String> {
    let without_scheme = raw_url
        .trim()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(raw_url.trim());
    let authority = without_scheme.split('/').next()?;
    let host = authority.split('@').next_back()?.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

fn root_cookie_domain(host: &str) -> String {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() >= 2 {
        format!(".{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        host.to_string()
    }
}

fn is_youtube_url(url: &str) -> bool {
    let Some(host) = extract_host(url) else {
        return false;
    };
    host == "youtu.be"
        || host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host.ends_with(".youtube-nocookie.com")
}

/// Detect an installed JavaScript runtime (`deno`, `node`, or `bun`) for `yt-dlp --js-runtimes`
/// so YouTube EJS signature/n-challenge extraction unlocks full 4K/2K/1080p streams.
fn detect_js_runtime() -> Option<String> {
    let candidates: &[(&str, &str)] = &[("deno", "deno"), ("node", "node"), ("bun", "bun")];

    if let Some(path_var) = std::env::var_os("PATH") {
        for &(runtime_name, bin_base) in candidates {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(exe_name(bin_base));
                if candidate.is_file() {
                    return Some(format!("{runtime_name}:{}", candidate.display()));
                }
            }
        }
    }

    // Fallback to common default installation locations when GUI process PATH is minimal.
    #[cfg(windows)]
    let fallback_paths: &[(&str, &str)] = &[
        ("node", r"C:\Program Files\nodejs\node.exe"),
        ("node", r"C:\Program Files (x86)\nodejs\node.exe"),
    ];
    #[cfg(target_os = "macos")]
    let fallback_paths: &[(&str, &str)] = &[
        ("deno", "/opt/homebrew/bin/deno"),
        ("node", "/opt/homebrew/bin/node"),
        ("node", "/usr/local/bin/node"),
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let fallback_paths: &[(&str, &str)] = &[
        ("deno", "/usr/local/bin/deno"),
        ("node", "/usr/bin/node"),
        ("node", "/usr/local/bin/node"),
    ];

    for &(runtime_name, raw_path) in fallback_paths {
        let p = Path::new(raw_path);
        if p.is_file() {
            return Some(format!("{runtime_name}:{}", p.display()));
        }
    }

    None
}

fn exe_name(base: &str) -> String {
    #[cfg(windows)]
    {
        format!("{base}.exe")
    }
    #[cfg(not(windows))]
    {
        base.to_string()
    }
}

/// Run `yt-dlp -J --no-playlist` under `ProcessGuard` and parse its JSON metadata.
///
/// Key protections:
/// - Automatically wires `--js-runtimes` (`deno`/`node`/`bun`) when available so YouTube EJS unlocks all formats.
/// - Passes `--ignore-no-formats-error` so `-J` never fails on default format selection when dumping metadata.
/// - Never passes deprecated `--add-header Cookie:...` or overrides `yt-dlp`'s own internal `User-Agent`.
/// - On YouTube, runs cleanly without browser cookies first and falls back to a temporary Netscape `--cookies`
///   file only when authentication/age verification is required; on other sites with cookies, passes Netscape `--cookies`.
pub async fn extract_media_info(
    ytdlp_path: &Path,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<MediaInfo> {
    let cookie_header = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.trim().is_empty());

    let youtube = is_youtube_url(url);

    // On YouTube, try unauthenticated extraction first so Chrome session cookies don't trigger PO-token/format loss.
    if youtube {
        match run_ytdlp_once(ytdlp_path, url, headers, None).await {
            Ok(info) if !info.options.is_empty() => return Ok(info),
            Ok(empty_info) => {
                if let Some(cookie) = cookie_header {
                    if let Ok(authed) = run_ytdlp_once(ytdlp_path, url, headers, Some(cookie)).await
                    {
                        if !authed.options.is_empty() {
                            return Ok(authed);
                        }
                    }
                }
                return Ok(empty_info);
            }
            Err(first_err) => {
                if let Some(cookie) = cookie_header {
                    if let Ok(authed) = run_ytdlp_once(ytdlp_path, url, headers, Some(cookie)).await
                    {
                        if !authed.options.is_empty() {
                            return Ok(authed);
                        }
                    }
                }
                return Err(first_err);
            }
        }
    }

    // Non-YouTube sites (e.g. Bilibili 1080p/4K, member sites): pass clean Netscape cookie file if cookies exist.
    match run_ytdlp_once(ytdlp_path, url, headers, cookie_header).await {
        Ok(info) => Ok(info),
        Err(err) if cookie_header.is_some() => {
            // Retry without cookies in case site cookies are stale.
            run_ytdlp_once(ytdlp_path, url, headers, None)
                .await
                .or(Err(err))
        }
        Err(err) => Err(err),
    }
}

async fn run_ytdlp_once(
    ytdlp_path: &Path,
    url: &str,
    headers: &BTreeMap<String, String>,
    cookie_header: Option<&str>,
) -> Result<MediaInfo> {
    let mut cmd = Command::new(ytdlp_path);
    cmd.args([
        "-J",
        "--no-playlist",
        "--no-warnings",
        "--ignore-no-formats-error",
    ]);

    if let Some(js_rt) = detect_js_runtime() {
        cmd.arg("--js-runtimes").arg(js_rt);
    }

    // Keep temporary Netscape cookie file alive only for the duration of this yt-dlp invocation.
    let _cookie_guard = match cookie_header {
        Some(raw_cookie) => {
            let file = TempCookieFile::create_from_header(url, raw_cookie);
            if let Some(ref f) = file {
                cmd.arg("--cookies").arg(f.path());
            }
            file
        }
        None => None,
    };

    // Forward safe non-auth headers (never raw Cookie header, and never override yt-dlp's own User-Agent).
    let youtube = is_youtube_url(url);
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "cookie" || lower == "user-agent" || lower == "host" || lower == "range" {
            continue;
        }
        if lower == "referer" {
            if !youtube {
                cmd.arg("--referer").arg(v);
            }
        } else {
            cmd.arg("--add-header").arg(format!("{k}:{v}"));
        }
    }

    cmd.arg(url).stdout(Stdio::piped()).stderr(Stdio::piped());

    let guard = ProcessGuard::spawn(cmd)?;
    let output = guard
        .wait_with_output_timeout(Duration::from_secs(60))
        .await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let safe_err = velox_storage::sanitize_text(stderr.trim());
        return Err(ResolverError::YtdlpFailed(if safe_err.is_empty() {
            format!("yt-dlp exited with {}", output.status)
        } else {
            safe_err
        }));
    }

    parse_ytdlp_json(&output.stdout, url, headers)
}

/// Parse raw `yt-dlp -J` JSON bytes into ranked downloadable options (combined, DASH mux, HLS, audio-only).
pub fn parse_ytdlp_json(
    json_bytes: &[u8],
    fallback_url: &str,
    user_headers: &BTreeMap<String, String>,
) -> Result<MediaInfo> {
    let raw: RawYtdlpOutput = serde_json::from_slice(json_bytes)?;

    let title = raw
        .title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "Untitled Media".to_string());
    let webpage_url = raw.webpage_url.unwrap_or_else(|| fallback_url.to_string());

    // Start from yt-dlp's own stream headers; only inherit Referer if yt-dlp omitted it
    // (never copy webpage Cookie or desktop User-Agent onto signed cross-domain CDN URLs).
    let mut base_headers = raw.http_headers.clone();
    if !base_headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("referer"))
        && !is_youtube_url(&webpage_url)
    {
        if let Some((_, ref_val)) = user_headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("referer"))
        {
            base_headers.insert("Referer".to_string(), ref_val.clone());
        }
    }

    let valid_formats: Vec<&RawYtdlpFormat> = raw
        .formats
        .iter()
        .filter(|f| f.url.as_deref().is_some_and(|u| !u.is_empty()))
        .collect();

    // Find best M4A/AAC audio and overall best audio for DASH pairing.
    let audio_only: Vec<&RawYtdlpFormat> = valid_formats
        .iter()
        .copied()
        .filter(|f| !f.has_video() && f.has_audio() && !f.is_hls())
        .collect();

    let best_m4a_audio = audio_only
        .iter()
        .copied()
        .filter(|f| {
            f.ext.as_deref() == Some("m4a")
                || f.acodec
                    .as_deref()
                    .is_some_and(|a| a.to_ascii_lowercase().contains("mp4a"))
        })
        .max_by(|a, b| compare_audio(a, b));

    let best_any_audio = audio_only
        .iter()
        .copied()
        .max_by(|a, b| compare_audio(a, b));

    let mut options: Vec<MediaFormatOption> = Vec::new();
    let mut seen_res_codec: HashSet<(Option<u32>, String, bool)> = HashSet::new();

    // 1. Collect DASH video-only tracks paired with best compatible audio track.
    let mut video_only: Vec<&RawYtdlpFormat> = valid_formats
        .iter()
        .copied()
        .filter(|f| f.has_video() && !f.has_audio() && !f.is_hls())
        .collect();
    video_only.sort_by(|a, b| compare_video(b, a));

    for v in video_only {
        let Some(v_url) = v.url.clone() else {
            continue;
        };
        let v_ext = v.ext.clone().unwrap_or_else(|| "mp4".to_string());
        let paired_audio = if v_ext == "mp4" {
            best_m4a_audio.or(best_any_audio)
        } else {
            best_any_audio.or(best_m4a_audio)
        };

        let Some(a) = paired_audio else {
            continue;
        };
        let Some(a_url) = a.url.clone() else {
            continue;
        };

        let a_ext = a.ext.clone().unwrap_or_else(|| "m4a".to_string());
        let out_ext = if v_ext == "mp4" && a_ext == "m4a" {
            "mp4".to_string()
        } else {
            "mkv".to_string()
        };

        let codec_tag = short_codec(v.vcodec.as_deref());
        let dedup_key = (v.height, out_ext.clone(), v.is_h264());
        if !seen_res_codec.insert(dedup_key) {
            continue;
        }

        let res_str = format_resolution(v.width, v.height);
        let quality = quality_badge(v.height);
        let label = format!(
            "{quality} {} ({codec_tag} · DASH)",
            out_ext.to_ascii_uppercase()
        );

        let mut merged_headers = base_headers.clone();
        for (k, val) in &v.http_headers {
            merged_headers.insert(k.clone(), val.clone());
        }

        let combined_size = match (v.size(), a.size()) {
            (Some(vs), Some(asize)) => Some(vs + asize),
            (Some(vs), None) => Some(vs),
            _ => None,
        };

        options.push(MediaFormatOption {
            id: format!("dash:{}+{}", v.format_id, a.format_id),
            label,
            ext: out_ext,
            resolution: res_str,
            height: v.height,
            fps: v.fps,
            vcodec: v.vcodec.clone(),
            acodec: a.acodec.clone(),
            filesize_approx: combined_size,
            is_audio_only: false,
            recommended: false,
            download: MediaDownloadMode::DashMux {
                video_url: v_url,
                audio_url: a_url,
                video_ext: v_ext,
                audio_ext: a_ext,
            },
            headers: merged_headers,
        });
    }

    // 2. Collect combined (muxed) video+audio streams.
    let mut muxed: Vec<&RawYtdlpFormat> = valid_formats
        .iter()
        .copied()
        .filter(|f| f.has_video() && f.has_audio())
        .collect();
    muxed.sort_by(|a, b| compare_video(b, a));

    for m in muxed {
        let Some(m_url) = m.url.clone() else {
            continue;
        };
        let ext = m.ext.clone().unwrap_or_else(|| "mp4".to_string());
        let dedup_key = (m.height, format!("muxed:{ext}"), m.is_h264());
        if !seen_res_codec.insert(dedup_key) {
            continue;
        }

        let quality = quality_badge(m.height);
        let codec_tag = short_codec(m.vcodec.as_deref());
        let download = if m.is_hls() {
            MediaDownloadMode::Hls {
                manifest_url: m_url,
            }
        } else {
            MediaDownloadMode::Direct { url: m_url }
        };

        let mut merged_headers = base_headers.clone();
        for (k, val) in &m.http_headers {
            merged_headers.insert(k.clone(), val.clone());
        }

        options.push(MediaFormatOption {
            id: format!("direct:{}", m.format_id),
            label: format!("{quality} {} ({codec_tag})", ext.to_ascii_uppercase()),
            ext,
            resolution: format_resolution(m.width, m.height),
            height: m.height,
            fps: m.fps,
            vcodec: m.vcodec.clone(),
            acodec: m.acodec.clone(),
            filesize_approx: m.size(),
            is_audio_only: false,
            recommended: false,
            download,
            headers: merged_headers,
        });
    }

    // 3. Fallback when top-level `url` exists without a `formats` array.
    if options.is_empty() {
        if let Some(direct_url) = raw.url {
            let ext = raw.ext.unwrap_or_else(|| "mp4".to_string());
            let download = if direct_url.contains(".m3u8") {
                MediaDownloadMode::Hls {
                    manifest_url: direct_url,
                }
            } else {
                MediaDownloadMode::Direct { url: direct_url }
            };
            options.push(MediaFormatOption {
                id: "direct:best".to_string(),
                label: format!("Best {}", ext.to_ascii_uppercase()),
                ext,
                resolution: None,
                height: None,
                fps: None,
                vcodec: None,
                acodec: None,
                filesize_approx: None,
                is_audio_only: false,
                recommended: false,
                download,
                headers: base_headers.clone(),
            });
        }
    }

    // Sort video options: highest height -> MP4 preference -> H.264 preference -> larger size.
    options.sort_by(|a, b| {
        b.height
            .unwrap_or(0)
            .cmp(&a.height.unwrap_or(0))
            .then_with(|| (b.ext == "mp4").cmp(&(a.ext == "mp4")))
            .then_with(|| is_h264_opt(b).cmp(&is_h264_opt(a)))
            .then_with(|| {
                b.filesize_approx
                    .unwrap_or(0)
                    .cmp(&a.filesize_approx.unwrap_or(0))
            })
    });

    // 4. Add best audio-only option at the end.
    if let Some(audio) = best_m4a_audio.or(best_any_audio) {
        if let Some(a_url) = audio.url.clone() {
            let ext = audio.ext.clone().unwrap_or_else(|| "m4a".to_string());
            let abr_label = audio
                .abr
                .or(audio.tbr)
                .map(|b| format!(" {:.0}kbps", b))
                .unwrap_or_default();
            let mut merged_headers = base_headers;
            for (k, val) in &audio.http_headers {
                merged_headers.insert(k.clone(), val.clone());
            }
            options.push(MediaFormatOption {
                id: format!("audio:{}", audio.format_id),
                label: format!("Audio Only · {}{abr_label}", ext.to_ascii_uppercase()),
                ext,
                resolution: None,
                height: None,
                fps: None,
                vcodec: None,
                acodec: audio.acodec.clone(),
                filesize_approx: audio.size(),
                is_audio_only: true,
                recommended: false,
                download: MediaDownloadMode::Direct { url: a_url },
                headers: merged_headers,
            });
        }
    }

    // Mark recommended option: best video option (preferring MP4/H.264 at highest quality).
    let recommended_option_id = if let Some(first) = options.first_mut() {
        first.recommended = true;
        Some(first.id.clone())
    } else {
        None
    };

    Ok(MediaInfo {
        title,
        webpage_url,
        thumbnail: raw.thumbnail,
        duration_secs: raw.duration,
        uploader: raw.uploader,
        extractor: raw.extractor_key,
        options,
        recommended_option_id,
    })
}

fn is_h264_opt(opt: &MediaFormatOption) -> bool {
    opt.vcodec
        .as_deref()
        .map(|v| {
            let l = v.to_ascii_lowercase();
            l.starts_with("avc") || l.contains("h264")
        })
        .unwrap_or(false)
}

fn compare_video(a: &RawYtdlpFormat, b: &RawYtdlpFormat) -> std::cmp::Ordering {
    a.height
        .unwrap_or(0)
        .cmp(&b.height.unwrap_or(0))
        .then_with(|| (a.ext.as_deref() == Some("mp4")).cmp(&(b.ext.as_deref() == Some("mp4"))))
        .then_with(|| a.is_h264().cmp(&b.is_h264()))
        .then_with(|| {
            a.tbr
                .unwrap_or(0.0)
                .partial_cmp(&b.tbr.unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

fn compare_audio(a: &RawYtdlpFormat, b: &RawYtdlpFormat) -> std::cmp::Ordering {
    a.abr
        .or(a.tbr)
        .unwrap_or(0.0)
        .partial_cmp(&b.abr.or(b.tbr).unwrap_or(0.0))
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn format_resolution(width: Option<u32>, height: Option<u32>) -> Option<String> {
    match (width, height) {
        (Some(w), Some(h)) => Some(format!("{w}x{h}")),
        (None, Some(h)) => Some(format!("{h}p")),
        _ => None,
    }
}

fn quality_badge(height: Option<u32>) -> String {
    match height {
        Some(h) if h >= 2160 => "4K 2160p".to_string(),
        Some(h) if h >= 1440 => "2K 1440p".to_string(),
        Some(h) => format!("{h}p"),
        None => "Video".to_string(),
    }
}

fn short_codec(codec: Option<&str>) -> &'static str {
    let Some(c) = codec else {
        return "Auto";
    };
    let lower = c.to_ascii_lowercase();
    if lower.starts_with("avc") || lower.contains("h264") {
        "H.264"
    } else if lower.starts_with("hev") || lower.starts_with("hvc") || lower.contains("h265") {
        "HEVC"
    } else if lower.starts_with("av01") {
        "AV1"
    } else if lower.contains("vp9") || lower.contains("vp09") {
        "VP9"
    } else {
        "Video"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_cookie_header_into_netscape_cookie_jar() {
        let jar = format_netscape_cookies(
            "https://www.bilibili.com/video/BV1xx",
            "SESSDATA=abc123; buvid3=xyz",
        )
        .unwrap();
        assert!(jar.starts_with("# Netscape HTTP Cookie File\n"));
        assert!(jar.contains(".bilibili.com\tTRUE\t/\tTRUE\t0\tSESSDATA\tabc123\n"));
        assert!(jar.contains(".bilibili.com\tTRUE\t/\tTRUE\t0\tbuvid3\txyz\n"));

        assert!(is_youtube_url(
            "https://www.youtube.com/watch?v=wdeyPau3sos"
        ));
        assert!(is_youtube_url("https://youtu.be/wdeyPau3sos"));
        assert!(!is_youtube_url("https://www.bilibili.com/video/BV1xx"));
    }

    #[test]
    fn parses_single_stream_ytdlp_fixture() {
        let fixture = r#"{
            "title": "Sample Single Stream Talk",
            "webpage_url": "https://video.example.com/watch/123",
            "thumbnail": "https://img.example.com/123.jpg",
            "duration": 312.5,
            "uploader": "VeloxChannel",
            "extractor_key": "Generic",
            "formats": [
                {
                    "format_id": "18",
                    "url": "https://cdn.example.com/video_360p.mp4",
                    "ext": "mp4",
                    "vcodec": "avc1.42001E",
                    "acodec": "mp4a.40.2",
                    "width": 640,
                    "height": 360,
                    "tbr": 650.0,
                    "filesize": 12000000
                },
                {
                    "format_id": "22",
                    "url": "https://cdn.example.com/video_720p.mp4",
                    "ext": "mp4",
                    "vcodec": "avc1.64001F",
                    "acodec": "mp4a.40.2",
                    "width": 1280,
                    "height": 720,
                    "tbr": 2100.0,
                    "filesize": 45000000
                }
            ]
        }"#;

        let info = parse_ytdlp_json(
            fixture.as_bytes(),
            "https://video.example.com/watch/123",
            &BTreeMap::new(),
        )
        .unwrap();

        assert_eq!(info.title, "Sample Single Stream Talk");
        assert_eq!(info.duration_secs, Some(312.5));
        assert_eq!(info.options.len(), 2);
        assert_eq!(info.recommended_option_id.as_deref(), Some("direct:22"));
        assert!(info.options[0].recommended);
        assert_eq!(info.options[0].height, Some(720));
        assert_eq!(
            info.options[0].download,
            MediaDownloadMode::Direct {
                url: "https://cdn.example.com/video_720p.mp4".to_string()
            }
        );
    }

    #[test]
    fn parses_dash_separated_video_audio_fixture_and_ranks_best_combination() {
        let fixture = r#"{
            "title": "4K Nature Documentary",
            "webpage_url": "https://video.example.com/watch/4k",
            "duration": 1800.0,
            "extractor_key": "YouTube",
            "formats": [
                {
                    "format_id": "140",
                    "url": "https://cdn.example.com/audio_aac.m4a",
                    "ext": "m4a",
                    "vcodec": "none",
                    "acodec": "mp4a.40.2",
                    "abr": 128.0,
                    "filesize": 28000000
                },
                {
                    "format_id": "251",
                    "url": "https://cdn.example.com/audio_opus.webm",
                    "ext": "webm",
                    "vcodec": "none",
                    "acodec": "opus",
                    "abr": 160.0,
                    "filesize": 32000000
                },
                {
                    "format_id": "137",
                    "url": "https://cdn.example.com/video_1080p_h264.mp4",
                    "ext": "mp4",
                    "vcodec": "avc1.640028",
                    "acodec": "none",
                    "width": 1920,
                    "height": 1080,
                    "fps": 60.0,
                    "tbr": 4500.0,
                    "filesize": 350000000
                },
                {
                    "format_id": "313",
                    "url": "https://cdn.example.com/video_2160p_vp9.webm",
                    "ext": "webm",
                    "vcodec": "vp9",
                    "acodec": "none",
                    "width": 3840,
                    "height": 2160,
                    "fps": 60.0,
                    "tbr": 16000.0,
                    "filesize": 1200000000
                },
                {
                    "format_id": "401",
                    "url": "https://cdn.example.com/video_2160p_mp4.mp4",
                    "ext": "mp4",
                    "vcodec": "avc1.640033",
                    "acodec": "none",
                    "width": 3840,
                    "height": 2160,
                    "fps": 60.0,
                    "tbr": 15000.0,
                    "filesize": 1100000000
                }
            ]
        }"#;

        let info = parse_ytdlp_json(
            fixture.as_bytes(),
            "https://video.example.com/watch/4k",
            &BTreeMap::new(),
        )
        .unwrap();

        assert_eq!(info.title, "4K Nature Documentary");
        assert_eq!(info.recommended_option_id.as_deref(), Some("dash:401+140"));
        assert_eq!(info.options[0].ext, "mp4");
        assert_eq!(info.options[0].height, Some(2160));
        assert_eq!(info.options[0].filesize_approx, Some(1_128_000_000));
        assert!(matches!(
            info.options[0].download,
            MediaDownloadMode::DashMux {
                ref video_url,
                ref audio_url,
                ..
            } if video_url.contains("2160p_mp4") && audio_url.contains("audio_aac")
        ));

        let audio_opt = info.options.last().unwrap();
        assert!(audio_opt.is_audio_only);
        assert_eq!(audio_opt.id, "audio:140");
    }
}

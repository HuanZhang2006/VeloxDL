use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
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

/// Run `yt-dlp -J --no-playlist` under `ProcessGuard` and parse its JSON metadata.
pub async fn extract_media_info(
    ytdlp_path: &Path,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<MediaInfo> {
    let mut cmd = Command::new(ytdlp_path);
    cmd.args(["-J", "--no-playlist", "--no-warnings"]);

    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if lower == "referer" {
            cmd.arg("--referer").arg(v);
        } else if lower == "user-agent" {
            cmd.arg("--user-agent").arg(v);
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

    let mut base_headers = raw.http_headers.clone();
    for (k, v) in user_headers {
        base_headers.insert(k.clone(), v.clone());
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

    // Sort video options: highest height -> MP4 preference -> H.264 preference -> larger bitrate/size.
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
        // Best option should be 4K MP4 (H.264) paired with M4A (140)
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

        // Audio-only option must be present at the end.
        let audio_opt = info.options.last().unwrap();
        assert!(audio_opt.is_audio_only);
        assert_eq!(audio_opt.id, "audio:140");
    }
}

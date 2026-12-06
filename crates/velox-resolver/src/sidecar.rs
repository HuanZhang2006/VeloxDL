use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use crate::error::{ResolverError, Result};
use crate::process_guard::ProcessGuard;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarSource {
    Configured,
    AppBin,
    SystemPath,
    Missing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarInfo {
    pub name: String,
    pub available: bool,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub source: SidecarSource,
    pub guidance: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidecarsReport {
    pub app_bin_dir: PathBuf,
    pub ytdlp: SidecarInfo,
    pub ffmpeg: SidecarInfo,
}

#[derive(Debug, Clone)]
pub struct SidecarManager {
    app_bin_dir: PathBuf,
}

impl SidecarManager {
    pub fn new(app_bin_dir: PathBuf) -> Self {
        Self { app_bin_dir }
    }

    pub fn default_app_bin_dir() -> PathBuf {
        directories::ProjectDirs::from("io", "veloxdl", "VeloxDL")
            .map(|p| p.data_local_dir().join("bin"))
            .unwrap_or_else(|| PathBuf::from("bin"))
    }

    pub fn app_bin_dir(&self) -> &Path {
        &self.app_bin_dir
    }

    /// Locate a binary with priority: configured path -> app `bin/` -> system `PATH`.
    pub fn locate(
        &self,
        binary_base: &str,
        configured: Option<&Path>,
    ) -> (Option<PathBuf>, SidecarSource) {
        if let Some(cfg) = configured {
            if cfg.is_file() {
                return (Some(cfg.to_path_buf()), SidecarSource::Configured);
            }
        }

        let app_candidate = self.app_bin_dir.join(executable_name(binary_base));
        if app_candidate.is_file() {
            return (Some(app_candidate), SidecarSource::AppBin);
        }

        if let Some(found) = find_in_system_path(binary_base) {
            return (Some(found), SidecarSource::SystemPath);
        }

        (None, SidecarSource::Missing)
    }

    pub async fn inspect_all(
        &self,
        ytdlp_override: Option<&Path>,
        ffmpeg_override: Option<&Path>,
    ) -> SidecarsReport {
        let ytdlp = self.inspect_ytdlp(ytdlp_override).await;
        let ffmpeg = self.inspect_ffmpeg(ffmpeg_override).await;
        SidecarsReport {
            app_bin_dir: self.app_bin_dir.clone(),
            ytdlp,
            ffmpeg,
        }
    }

    pub async fn inspect_ytdlp(&self, configured: Option<&Path>) -> SidecarInfo {
        let (path, source) = self.locate("yt-dlp", configured);
        let Some(bin_path) = path else {
            return SidecarInfo {
                name: "yt-dlp".to_string(),
                available: false,
                path: None,
                version: None,
                source,
                guidance: Some(
                    "yt-dlp not found. Click 'Check & Update yt-dlp' in Settings or place yt-dlp in the VeloxDL bin directory / system PATH.".to_string(),
                ),
            };
        };

        let version = probe_binary_version(&bin_path, &["--version"]).await.ok();
        let available = version.is_some();
        SidecarInfo {
            name: "yt-dlp".to_string(),
            available,
            path: Some(bin_path),
            version,
            source,
            guidance: if available {
                None
            } else {
                Some("yt-dlp binary exists but failed version verification.".to_string())
            },
        }
    }

    pub async fn inspect_ffmpeg(&self, configured: Option<&Path>) -> SidecarInfo {
        let (path, source) = self.locate("ffmpeg", configured);
        let Some(bin_path) = path else {
            return SidecarInfo {
                name: "ffmpeg".to_string(),
                available: false,
                path: None,
                version: None,
                source,
                guidance: Some(
                    "FFmpeg not found. Install FFmpeg (e.g. `winget install Gyan.FFmpeg`, `brew install ffmpeg`, or `apt install ffmpeg`) for lossless DASH/HLS muxing.".to_string(),
                ),
            };
        };

        let version = probe_binary_version(&bin_path, &["-version"]).await.ok();
        let available = version.is_some();
        SidecarInfo {
            name: "ffmpeg".to_string(),
            available,
            path: Some(bin_path),
            version,
            source,
            guidance: if available {
                None
            } else {
                Some("FFmpeg binary exists but failed version verification.".to_string())
            },
        }
    }

    /// Download/update `yt-dlp` from official GitHub Releases (or a custom test URL),
    /// verify executability & `--version` output before atomically replacing the binary.
    pub async fn update_ytdlp(
        &self,
        client: &reqwest::Client,
        url_override: Option<&str>,
    ) -> Result<SidecarInfo> {
        let download_url = url_override.unwrap_or(official_ytdlp_release_url());
        let target_dir = self.app_bin_dir.clone();
        let target_path = target_dir.join(executable_name("yt-dlp"));
        let tmp_path = target_dir.join(format!("{}.tmp", executable_name("yt-dlp")));

        tokio::task::spawn_blocking({
            let dir = target_dir.clone();
            move || std::fs::create_dir_all(&dir)
        })
        .await
        .map_err(|e| ResolverError::SidecarUpdateFailed(e.to_string()))??;

        let resp = client.get(download_url).send().await.map_err(|e| {
            ResolverError::SidecarUpdateFailed(velox_storage::sanitize_text(&e.to_string()))
        })?;

        if !resp.status().is_success() {
            return Err(ResolverError::SidecarUpdateFailed(format!(
                "download failed with HTTP {}",
                resp.status().as_u16()
            )));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ResolverError::SidecarUpdateFailed(e.to_string()))?;

        if bytes.is_empty() {
            return Err(ResolverError::SidecarUpdateFailed(
                "downloaded yt-dlp binary is empty".into(),
            ));
        }

        tokio::task::spawn_blocking({
            let tmp_path = tmp_path.clone();
            move || -> Result<()> {
                std::fs::write(&tmp_path, &bytes)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perms = std::fs::metadata(&tmp_path)?.permissions();
                    perms.set_mode(0o755);
                    std::fs::set_permissions(&tmp_path, perms)?;
                }
                Ok(())
            }
        })
        .await
        .map_err(|e| ResolverError::SidecarUpdateFailed(e.to_string()))??;

        // Verify downloaded binary executes cleanly and reports a version before swapping in.
        let version = match probe_binary_version(&tmp_path, &["--version"]).await {
            Ok(v) => v,
            Err(err) => {
                let _ = tokio::task::spawn_blocking({
                    let tmp = tmp_path.clone();
                    move || std::fs::remove_file(&tmp)
                })
                .await;
                return Err(ResolverError::SidecarUpdateFailed(format!(
                    "downloaded yt-dlp failed executable verification: {err}"
                )));
            }
        };

        tokio::task::spawn_blocking({
            let tmp = tmp_path.clone();
            let dst = target_path.clone();
            move || -> Result<()> {
                #[cfg(windows)]
                {
                    if dst.exists() {
                        let _ = std::fs::remove_file(&dst);
                    }
                }
                std::fs::rename(&tmp, &dst)?;
                Ok(())
            }
        })
        .await
        .map_err(|e| ResolverError::SidecarUpdateFailed(e.to_string()))??;

        Ok(SidecarInfo {
            name: "yt-dlp".to_string(),
            available: true,
            path: Some(target_path),
            version: Some(version),
            source: SidecarSource::AppBin,
            guidance: None,
        })
    }
}

pub fn official_ytdlp_release_url() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
    }
    #[cfg(target_os = "macos")]
    {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux"
    }
}

fn executable_name(base: &str) -> String {
    #[cfg(windows)]
    {
        if base.ends_with(".exe") {
            base.to_string()
        } else {
            format!("{base}.exe")
        }
    }
    #[cfg(not(windows))]
    {
        base.to_string()
    }
}

fn find_in_system_path(binary_base: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let candidate_name = executable_name(binary_base);

    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&candidate_name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let plain = dir.join(binary_base);
            if plain.is_file() {
                return Some(plain);
            }
        }
    }
    None
}

async fn probe_binary_version(path: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new(path);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

    let guard = ProcessGuard::spawn(cmd)?;
    let output = guard
        .wait_with_output_timeout(Duration::from_secs(10))
        .await?;

    if !output.status.success() {
        return Err(ResolverError::SidecarUpdateFailed(format!(
            "version probe exited with {}",
            output.status
        )));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| {
            ResolverError::SidecarUpdateFailed("version probe produced empty output".into())
        })?;

    Ok(first_line.to_string())
}

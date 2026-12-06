use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

use crate::error::{ResolverError, Result};
use crate::process_guard::ProcessGuard;

/// Losslessly mux separate video and audio tracks into an MP4/MKV container using stream copy.
/// Executes: `ffmpeg -y -i <video> -i <audio> -c copy -movflags +faststart <output>`
pub async fn mux_video_audio(
    ffmpeg_path: &Path,
    video_path: &Path,
    audio_path: &Path,
    output_path: &Path,
) -> Result<()> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(video_path)
        .arg("-i")
        .arg(audio_path)
        .arg("-c")
        .arg("copy");

    if output_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
    {
        cmd.arg("-movflags").arg("+faststart");
    }

    cmd.arg(output_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let guard = ProcessGuard::spawn(cmd)?;
    let output = guard
        .wait_with_output_timeout(Duration::from_secs(600))
        .await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ResolverError::FfmpegFailed(velox_storage::sanitize_text(
            stderr.trim(),
        )));
    }

    Ok(())
}

/// Losslessly remux an assembled MPEG-TS HLS stream into an MP4 container.
pub async fn remux_hls_to_mp4(
    ffmpeg_path: &Path,
    input_ts: &Path,
    output_mp4: &Path,
) -> Result<()> {
    // First attempt with AAC ADTS-to-ASC bitstream filter for MPEG-TS -> MP4 compatibility.
    let first = run_remux(ffmpeg_path, input_ts, output_mp4, true).await;
    if first.is_ok() {
        return Ok(());
    }
    // Fallback without bitstream filter when audio is non-ADTS or absent.
    run_remux(ffmpeg_path, input_ts, output_mp4, false).await
}

async fn run_remux(
    ffmpeg_path: &Path,
    input_ts: &Path,
    output_mp4: &Path,
    use_aac_bsf: bool,
) -> Result<()> {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.arg("-y")
        .arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(input_ts)
        .arg("-c")
        .arg("copy");

    if use_aac_bsf {
        cmd.arg("-bsf:a").arg("aac_adtstoasc");
    }

    cmd.arg("-movflags")
        .arg("+faststart")
        .arg(output_mp4)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let guard = ProcessGuard::spawn(cmd)?;
    let output = guard
        .wait_with_output_timeout(Duration::from_secs(600))
        .await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ResolverError::FfmpegFailed(velox_storage::sanitize_text(
            stderr.trim(),
        )));
    }

    Ok(())
}

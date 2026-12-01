//! Fast FFprobe media metadata inspector.

use anyhow::{Context, Result, bail};
use recordly_core::hardware::{configure_background_command, find_binary};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    pub path: String,
    pub file_size_bytes: u64,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    pub pixel_format: String,
    pub bitrate_kbps: u32,
    pub has_audio: bool,
    pub audio_codec: Option<String>,
    pub audio_sample_rate: Option<u32>,
    pub audio_channels: Option<u8>,
}

#[derive(Deserialize)]
struct FfprobeOutput {
    format: Option<FfprobeFormat>,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    avg_frame_rate: Option<String>,
    r_frame_rate: Option<String>,
    sample_rate: Option<String>,
    channels: Option<u8>,
}

fn parse_fraction(raw: &str) -> Option<f64> {
    if let Some((num, den)) = raw.split_once('/') {
        let n: f64 = num.parse().ok()?;
        let d: f64 = den.parse().ok()?;
        if d > 0.0 && n > 0.0 {
            return Some(n / d);
        }
    }
    raw.parse::<f64>().ok().filter(|&v| v > 0.0)
}

pub fn probe_media(path: impl AsRef<Path>) -> Result<MediaMetadata> {
    let path = path.as_ref();
    if !path.is_file() {
        bail!("media file does not exist: {}", path.display());
    }
    let ffprobe = find_binary("ffprobe", "RECORDLY_FFPROBE_PATH")
        .context("ffprobe binary not found in PATH or RECORDLY_FFPROBE_PATH")?;

    let mut cmd = Command::new(&ffprobe);
    configure_background_command(&mut cmd)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path);
    let output = cmd
        .output()
        .with_context(|| format!("failed to execute ffprobe on {}", path.display()))?;

    if !output.status.success() {
        bail!(
            "ffprobe failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&output.stdout)
        .context("failed to parse ffprobe JSON output")?;

    let video = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("video"));
    let audio = parsed
        .streams
        .iter()
        .find(|s| s.codec_type.as_deref() == Some("audio"));

    let duration_sec = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .and_then(|d| d.parse::<f64>().ok())
        .unwrap_or(0.0);

    let file_size_bytes = parsed
        .format
        .as_ref()
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| std::fs::metadata(path).ok().map(|m| m.len()))
        .unwrap_or(0);

    let bitrate_kbps = parsed
        .format
        .as_ref()
        .and_then(|f| f.bit_rate.as_deref())
        .and_then(|b| b.parse::<u64>().ok())
        .map(|bps| (bps / 1000) as u32)
        .unwrap_or_else(|| {
            if duration_sec > 0.0 {
                ((file_size_bytes as f64 * 8.0) / (duration_sec * 1000.0)).round() as u32
            } else {
                0
            }
        });

    let fps = video
        .and_then(|v| {
            v.avg_frame_rate
                .as_deref()
                .and_then(parse_fraction)
                .or_else(|| v.r_frame_rate.as_deref().and_then(parse_fraction))
        })
        .unwrap_or(30.0);

    Ok(MediaMetadata {
        path: path.to_string_lossy().to_string(),
        file_size_bytes,
        duration_ms: (duration_sec * 1000.0).round() as u64,
        width: video.and_then(|v| v.width).unwrap_or(0),
        height: video.and_then(|v| v.height).unwrap_or(0),
        fps,
        video_codec: video
            .and_then(|v| v.codec_name.clone())
            .unwrap_or_else(|| "unknown".into()),
        pixel_format: video
            .and_then(|v| v.pix_fmt.clone())
            .unwrap_or_else(|| "yuv420p".into()),
        bitrate_kbps,
        has_audio: audio.is_some(),
        audio_codec: audio.and_then(|a| a.codec_name.clone()),
        audio_sample_rate: audio
            .and_then(|a| a.sample_rate.as_deref())
            .and_then(|s| s.parse::<u32>().ok()),
        audio_channels: audio.and_then(|a| a.channels),
    })
}

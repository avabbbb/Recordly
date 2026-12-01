//! GPU-accelerated proxy transcoder, audio peak waveform extractor, and timeline filmstrip builder.

use crate::config::{ProxyCodec, ProxyOptions};
use crate::probe::{MediaMetadata, probe_media};
use anyhow::{Context, Result, bail};
use recordly_core::hardware::{configure_background_command, detect_hardware};
use recordly_core::specs::{ColorSpace, VideoCodec};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct GeneratedProxyFiles {
    pub proxy_video_path: PathBuf,
    pub waveform_peaks: Vec<f32>,
    pub thumbnail_paths: Vec<PathBuf>,
    pub source_meta: MediaMetadata,
    pub proxy_meta: MediaMetadata,
    pub encoder_used: String,
    pub elapsed_ms: f64,
}

/// Computes a fast deterministic source fingerprint from file size + modified timestamp + head/tail BLAKE3 sample.
pub fn fingerprint_media_file(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("failed to stat {}", path.display()))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&meta.len().to_le_bytes());
    if let Ok(modified) = meta.modified() {
        if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
            hasher.update(&dur.as_nanos().to_le_bytes());
        }
    }
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    use std::io::{Read, Seek, SeekFrom};
    let n = file.read(&mut buf)?;
    hasher.update(&buf[..n]);
    if meta.len() > 128 * 1024 {
        file.seek(SeekFrom::End(-(64 * 1024)))?;
        let m = file.read(&mut buf)?;
        hasher.update(&buf[..m]);
    }
    Ok(hasher.finalize().to_hex()[..24].to_string())
}

pub fn transcode_proxy(
    source_path: &Path,
    dest_video_path: &Path,
    thumb_dir: Option<&Path>,
    opts: &ProxyOptions,
) -> Result<GeneratedProxyFiles> {
    let timer = recordly_core::PerfTimer::start();
    let source_meta = probe_media(source_path)?;
    let hw = detect_hardware();
    let ffmpeg = hw
        .ffmpeg_path
        .as_ref()
        .context("ffmpeg binary not found for proxy generation")?;

    if let Some(parent) = dest_video_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let max_h = opts.quality.max_height();
    // Preserve aspect ratio, never upscale, guarantee even dimensions
    let scale_filter = format!("scale=-2:'min({max_h},ih)':flags=fast_bilinear");
    let gop = if opts.all_intra { "1" } else { "15" };
    let bitrate = format!("{}k", opts.quality.bitrate_kbps());
    let maxrate = format!("{}k", (opts.quality.bitrate_kbps() as f64 * 1.35) as u32);
    let bufsize = format!("{}k", opts.quality.bitrate_kbps() * 2);

    let (encoder_used, extra_v_args): (String, Vec<String>) = match opts.codec {
        ProxyCodec::H264Fast => {
            let resolved =
                hw.resolve_encoder(VideoCodec::H264, opts.hardware_accel, ColorSpace::SdrRec709);
            let mut args = vec!["-c:v".into(), resolved.ffmpeg_encoder.clone()];
            if resolved.ffmpeg_encoder == "h264_nvenc" {
                args.extend([
                    "-preset".into(),
                    "p1".into(),
                    "-tune".into(),
                    "ull".into(),
                    "-bf".into(),
                    "0".into(),
                    "-b:v".into(),
                    bitrate.clone(),
                    "-maxrate".into(),
                    maxrate.clone(),
                    "-bufsize".into(),
                    bufsize.clone(),
                ]);
            } else if resolved.ffmpeg_encoder == "libx264" {
                args.extend([
                    "-preset".into(),
                    "ultrafast".into(),
                    "-tune".into(),
                    "fastdecode,zerolatency".into(),
                    "-bf".into(),
                    "0".into(),
                    "-b:v".into(),
                    bitrate.clone(),
                    "-maxrate".into(),
                    maxrate.clone(),
                    "-bufsize".into(),
                    bufsize.clone(),
                ]);
            } else {
                args.extend([
                    "-bf".into(),
                    "0".into(),
                    "-b:v".into(),
                    bitrate.clone(),
                ]);
            }
            (resolved.ffmpeg_encoder, args)
        }
        ProxyCodec::MjpegIntra => (
            "mjpeg".into(),
            vec!["-c:v".into(), "mjpeg".into(), "-q:v".into(), "6".into()],
        ),
        ProxyCodec::ProResProxy => (
            "prores_ks".into(),
            vec![
                "-c:v".into(),
                "prores_ks".into(),
                "-profile:v".into(),
                "0".into(),
            ],
        ),
    };

    let tmp_out = dest_video_path.with_extension(format!(
        "tmp.{}",
        opts.codec.container_ext()
    ));

    let run_encode = |v_args: &[String]| -> Result<()> {
        let mut cmd = Command::new(ffmpeg);
        configure_background_command(&mut cmd);
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(source_path)
            .args(["-vf", &scale_filter, "-g", gop, "-keyint_min", gop, "-sc_threshold", "0"])
            .args(v_args)
            .args(["-pix_fmt", "yuv420p"]);

        if source_meta.has_audio {
            cmd.args(["-c:a", "aac", "-b:a", "96k", "-ac", "2", "-ar", "48000"]);
        } else {
            cmd.arg("-an");
        }
        if opts.codec == ProxyCodec::H264Fast {
            cmd.args(["-movflags", "+faststart"]);
        }
        cmd.arg(&tmp_out);

        let out = cmd.output().context("failed to execute ffmpeg for proxy")?;
        if !out.status.success() {
            bail!(
                "ffmpeg proxy transcode failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Ok(())
    };

    // Attempt resolved encoder (e.g. NVENC); automatically fall back to libx264 ultrafast on GPU driver rejection
    let final_encoder = match run_encode(&extra_v_args) {
        Ok(()) => encoder_used,
        Err(_hw_err) if opts.codec == ProxyCodec::H264Fast && encoder_used != "libx264" => {
            let sw_args = vec![
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "ultrafast".into(),
                "-tune".into(),
                "fastdecode".into(),
                "-bf".into(),
                "0".into(),
                "-b:v".into(),
                bitrate,
                "-maxrate".into(),
                maxrate,
                "-bufsize".into(),
                bufsize,
            ];
            run_encode(&sw_args)?;
            "libx264 (fallback)".into()
        }
        Err(e) => return Err(e),
    };

    std::fs::rename(&tmp_out, dest_video_path)?;
    let proxy_meta = probe_media(dest_video_path)?;

    let waveform_peaks = if opts.generate_waveform && source_meta.has_audio {
        extract_waveform_peaks(ffmpeg, source_path, 200).unwrap_or_default()
    } else {
        Vec::new()
    };

    let thumbnail_paths = if opts.generate_filmstrip_count > 0 {
        if let Some(dir) = thumb_dir {
            extract_filmstrip_thumbnails(
                ffmpeg,
                dest_video_path,
                dir,
                opts.generate_filmstrip_count,
                proxy_meta.duration_ms,
            )
            .unwrap_or_default()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Ok(GeneratedProxyFiles {
        proxy_video_path: dest_video_path.to_path_buf(),
        waveform_peaks,
        thumbnail_paths,
        source_meta,
        proxy_meta,
        encoder_used: final_encoder,
        elapsed_ms: timer.elapsed_ms(),
    })
}

/// Extracts compact normalized `[0.0..=1.0]` audio waveform peak buckets directly via FFmpeg pipe
/// (zero intermediate WAV file, ~800 bytes total for an entire video!).
pub fn extract_waveform_peaks(
    ffmpeg: &Path,
    media_path: &Path,
    bucket_count: usize,
) -> Result<Vec<f32>> {
    let bucket_count = bucket_count.clamp(16, 4096);
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(media_path)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            "4000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .output()?;

    if !out.status.success() || out.stdout.len() < 2 {
        return Ok(Vec::new());
    }

    let sample_count = out.stdout.len() / 2;
    let step = (sample_count / bucket_count).max(1);
    let mut peaks = Vec::with_capacity(bucket_count);

    for chunk in out.stdout.chunks(step * 2).take(bucket_count) {
        let mut max_abs = 0i32;
        for pair in chunk.chunks_exact(2) {
            let s = i16::from_le_bytes([pair[0], pair[1]]) as i32;
            max_abs = max_abs.max(s.abs());
        }
        peaks.push((max_abs as f32 / 32768.0).clamp(0.0, 1.0));
    }
    Ok(peaks)
}

/// Extracts lightweight JPEG timeline thumbnails from the proxy video.
pub fn extract_filmstrip_thumbnails(
    ffmpeg: &Path,
    proxy_path: &Path,
    out_dir: &Path,
    count: u32,
    duration_ms: u64,
) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir)?;
    let count = count.clamp(1, 32);
    let dur_sec = (duration_ms as f64 / 1000.0).max(0.5);
    let fps_expr = (count as f64 / dur_sec).max(0.05);
    let pattern = out_dir.join("thumb_%03d.jpg");

    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(proxy_path)
        .args([
            "-vf",
            &format!("fps={fps_expr:.4},scale=160:-2:flags=fast_bilinear"),
            "-frames:v",
            &count.to_string(),
            "-q:v",
            "8",
        ])
        .arg(&pattern)
        .output()?;

    if !out.status.success() {
        return Ok(Vec::new());
    }

    let mut paths = Vec::new();
    for entry in std::fs::read_dir(out_dir)? {
        let entry = entry?;
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("jpg") {
            paths.push(p);
        }
    }
    paths.sort();
    Ok(paths)
}

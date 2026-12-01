//! Bounded-memory preview frame decoder backed by L1 RAM + L2 zero-copy mmap disk cache.

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use recordly_cache::TieredCacheManager;
use recordly_core::hardware::{configure_background_command, find_binary};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct DecodedPreviewFrame {
    pub source_ms: u64,
    pub jpeg_bytes: Bytes,
    pub from_cache: bool,
    pub decode_ms: f64,
}

/// Decodes single seek frames into compact JPEG bytes stored in `TieredCacheManager` (L1/L2),
/// keeping editor memory strictly bounded regardless of source video length or 4K resolution.
pub fn decode_preview_frame_cached(
    media_path: &Path,
    source_ms: u64,
    max_width: u32,
    cache: &TieredCacheManager,
) -> Result<DecodedPreviewFrame> {
    let timer = recordly_core::PerfTimer::start();
    // Quantize seek key to 33ms (~30fps frame grid) for high cache hit rates during scrubbing
    let bucket_ms = (source_ms / 33) * 33;
    let key = format!(
        "frame:{}:{}:{bucket_ms}",
        blake3::hash(media_path.to_string_lossy().as_bytes()).to_hex()[..16].to_string(),
        max_width
    );

    if let Some(hit) = cache.get(&key)? {
        return Ok(DecodedPreviewFrame {
            source_ms,
            jpeg_bytes: hit,
            from_cache: true,
            decode_ms: timer.elapsed_ms(),
        });
    }

    let ffmpeg = find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH")
        .context("ffmpeg binary not found for preview frame decode")?;
    let sec = format!("{:.3}", (source_ms as f64) / 1000.0);
    let scale = format!("scale='min({max_width},iw)':-2:flags=fast_bilinear");

    let mut cmd = Command::new(&ffmpeg);
    configure_background_command(&mut cmd)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-ss",
            &sec,
            "-i",
        ])
        .arg(media_path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &scale,
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "-q:v",
            "6",
            "pipe:1",
        ]);
    let out = cmd
        .output()
        .with_context(|| format!("failed to decode frame at {sec}s"))?;

    if !out.status.success() || out.stdout.is_empty() {
        bail!(
            "ffmpeg frame decode returned empty output at {sec}s: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let jpeg_bytes = Bytes::from(out.stdout);
    let _ = cache.put(&key, jpeg_bytes.clone());

    Ok(DecodedPreviewFrame {
        source_ms,
        jpeg_bytes,
        from_cache: false,
        decode_ms: timer.elapsed_ms(),
    })
}

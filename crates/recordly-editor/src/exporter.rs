//! CapCut / 剪映-aligned high-speed Exporter with automatic Proxy -> Original swap,
//! Smart Stream Copy fast path (zero re-encode), GPU hardware filtergraph (NVENC/QSV/AMF),
//! optimized 2-pass palette GIF, and SRT caption sidecar export.

use anyhow::{Context, Result, bail};
use recordly_core::hardware::{configure_background_command, detect_hardware};
use recordly_core::project::{CaptionSegment, RecordlyProject};
use recordly_core::specs::{
    ContainerFormat, ExportSpec, HardwareAccelPreference, resolve_dimensions,
    resolve_video_bitrate_kbps,
};
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_core::timeline::{EffectiveSegment, TimelineIndex};
use recordly_proxy::{ProxyManager, probe_media};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReport {
    pub output_path: String,
    pub source_used: String,
    pub swapped_from_proxy: bool,
    pub route_used: String,
    pub encoder_used: String,
    pub is_hardware_encoded: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_bitrate_kbps: u32,
    pub file_size_bytes: u64,
    pub file_size_mb: f64,
    pub effective_duration_ms: u64,
    pub elapsed_ms: f64,
    pub realtime_speedup_x: f64,
    pub caption_sidecar_path: Option<String>,
    pub process_memory: MemorySnapshot,
}

fn format_srt_time(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let mins = (ms % 3_600_000) / 60_000;
    let secs = (ms % 60_000) / 1_000;
    let millis = ms % 1_000;
    format!("{hours:02}:{mins:02}:{secs:02},{millis:03}")
}

pub fn write_srt_sidecar(captions: &[CaptionSegment], path: &Path) -> Result<()> {
    let mut out = String::new();
    for (idx, cap) in captions.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n\n",
            idx + 1,
            format_srt_time(cap.start_ms),
            format_srt_time(cap.end_ms),
            cap.text.trim()
        ));
    }
    std::fs::write(path, out)?;
    Ok(())
}

/// Chains FFmpeg `atempo` filters cleanly for any speed in `[0.1..=16.0]`.
fn build_atempo_chain(speed: f32) -> String {
    let mut rem = speed.clamp(0.1, 16.0) as f64;
    let mut filters = Vec::new();
    while rem > 2.0 {
        filters.push("atempo=2.0".to_string());
        rem /= 2.0;
    }
    while rem < 0.5 {
        filters.push("atempo=0.5".to_string());
        rem /= 0.5;
    }
    filters.push(format!("atempo={rem:.4}"));
    filters.join(",")
}

fn has_visual_transforms(project: &RecordlyProject) -> bool {
    let e = &project.editor;
    let cropped = e.crop.x > 1e-4
        || e.crop.y > 1e-4
        || (e.crop.width - 1.0).abs() > 1e-4
        || (e.crop.height - 1.0).abs() > 1e-4;
    cropped || !e.zoom_regions.is_empty() || !e.annotation_regions.is_empty()
}

fn can_use_smart_copy(
    project: &RecordlyProject,
    spec: &ExportSpec,
    index: &TimelineIndex,
    src_w: u32,
    src_h: u32,
    out_w: u32,
    out_h: u32,
) -> bool {
    if !spec.smart_copy || spec.container == ContainerFormat::Gif {
        return false;
    }
    if has_visual_transforms(project) {
        return false;
    }
    if src_w != out_w || src_h != out_h {
        return false;
    }
    if spec.color_space.is_hdr() {
        return false;
    }
    // Smart copy works cleanly for single-segment identity or single contiguous trim at 1.0x speed
    index.segments().len() == 1 && (index.segments()[0].speed - 1.0).abs() < 1e-4
}

fn sanitize_bg_color(wallpaper: &str) -> String {
    let trimmed = wallpaper.trim();
    if trimmed.starts_with('#') && (trimmed.len() == 7 || trimmed.len() == 9) {
        return format!("0x{}", &trimmed[1..7]);
    }
    "0x0f172a".into()
}

/// Exports a `RecordlyProject` using CapCut/剪映-aligned specs, automatically swapping proxy -> full-res original.
pub fn export_project(
    project: &RecordlyProject,
    output_path: impl AsRef<Path>,
    spec_override: Option<&ExportSpec>,
) -> Result<ExportReport> {
    let timer = recordly_core::PerfTimer::start();
    let output_path = output_path.as_ref();
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // ALWAYS swap back to full-res original media for export!
    let (source_path, _is_proxy) = ProxyManager::resolve_playback_path(project, true);
    let swapped_from_proxy = project.use_proxy_in_editor && project.proxy_path.is_some();

    let source_meta = probe_media(&source_path)?;
    let duration_ms = if project.editor.source_duration_ms > 0 {
        project.editor.source_duration_ms
    } else {
        source_meta.duration_ms
    };

    let spec = spec_override.unwrap_or(&project.export_spec);
    let index = TimelineIndex::compile(
        duration_ms,
        &project.editor.trim_regions,
        &project.editor.speed_regions,
    );
    if index.segments().is_empty() {
        bail!("cannot export: entire timeline has been trimmed out");
    }

    let (out_w, out_h) = resolve_dimensions(
        spec.resolution,
        spec.aspect_ratio,
        source_meta.width.max(2),
        source_meta.height.max(2),
    );
    let fps = spec.frame_rate.as_u32();
    let video_bitrate_kbps = resolve_video_bitrate_kbps(
        out_w,
        out_h,
        fps,
        spec.video_codec,
        spec.bitrate_tier,
        spec.audio.bitrate_kbps,
    );

    let hw = detect_hardware();
    let ffmpeg = hw
        .ffmpeg_path
        .as_ref()
        .context("ffmpeg binary not found for export")?;

    let (route_used, encoder_used, is_hw) = if spec.container == ContainerFormat::Gif {
        export_gif(ffmpeg, &source_path, output_path, &index, out_w, out_h, spec.gif_fps)?;
        ("gif-palette".to_string(), "gif".to_string(), false)
    } else if can_use_smart_copy(
        project,
        spec,
        &index,
        source_meta.width,
        source_meta.height,
        out_w,
        out_h,
    ) {
        let seg = index.segments()[0];
        export_smart_copy(ffmpeg, &source_path, output_path, seg, spec.container)?;
        ("smart-stream-copy".to_string(), "copy".to_string(), false)
    } else {
        let primary = hw.resolve_encoder(spec.video_codec, spec.hardware_accel, spec.color_space);
        let run = export_filtergraph(
            ffmpeg,
            &source_path,
            output_path,
            project,
            &source_meta,
            &index,
            spec,
            out_w,
            out_h,
            fps,
            video_bitrate_kbps,
            &primary.ffmpeg_encoder,
            &primary.pixel_format,
            &primary.extra_args,
        );
        match run {
            Ok(()) => (
                if primary.is_hardware {
                    "hardware-filtergraph"
                } else {
                    "software-filtergraph"
                }
                .to_string(),
                primary.ffmpeg_encoder,
                primary.is_hardware,
            ),
            Err(_) if primary.is_hardware => {
                let sw = hw.resolve_encoder(
                    spec.video_codec,
                    HardwareAccelPreference::Software,
                    spec.color_space,
                );
                export_filtergraph(
                    ffmpeg,
                    &source_path,
                    output_path,
                    project,
                    &source_meta,
                    &index,
                    spec,
                    out_w,
                    out_h,
                    fps,
                    video_bitrate_kbps,
                    &sw.ffmpeg_encoder,
                    &sw.pixel_format,
                    &sw.extra_args,
                )?;
                (
                    "software-filtergraph-fallback".to_string(),
                    sw.ffmpeg_encoder,
                    false,
                )
            }
            Err(e) => return Err(e),
        }
    };

    let caption_sidecar_path =
        if spec.export_captions_sidecar && !project.editor.auto_captions.is_empty() {
            let srt_path = output_path.with_extension("srt");
            write_srt_sidecar(&project.editor.auto_captions, &srt_path)?;
            Some(srt_path.to_string_lossy().to_string())
        } else {
            None
        };

    let file_size_bytes = std::fs::metadata(output_path)?.len();
    let elapsed_ms = timer.elapsed_ms();
    let effective_duration_ms = index.effective_duration_ms();
    let realtime_speedup_x = if elapsed_ms > 0.0 {
        (effective_duration_ms as f64) / elapsed_ms
    } else {
        0.0
    };

    Ok(ExportReport {
        output_path: output_path.to_string_lossy().to_string(),
        source_used: source_path.to_string_lossy().to_string(),
        swapped_from_proxy,
        route_used,
        encoder_used,
        is_hardware_encoded: is_hw,
        width: out_w,
        height: out_h,
        fps,
        video_bitrate_kbps,
        file_size_bytes,
        file_size_mb: (file_size_bytes as f64) / (1024.0 * 1024.0),
        effective_duration_ms,
        elapsed_ms,
        realtime_speedup_x,
        caption_sidecar_path,
        process_memory: sample_process_memory(),
    })
}

fn export_smart_copy(
    ffmpeg: &Path,
    source: &Path,
    output: &Path,
    seg: EffectiveSegment,
    container: ContainerFormat,
) -> Result<()> {
    let mut cmd = Command::new(ffmpeg);
    configure_background_command(&mut cmd);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
    if seg.source_start_ms > 0 {
        cmd.args(["-ss", &format!("{:.3}", seg.source_start_ms as f64 / 1000.0)]);
    }
    cmd.arg("-i").arg(source);
    let len_ms = seg.source_end_ms.saturating_sub(seg.source_start_ms);
    if len_ms > 0 {
        cmd.args(["-t", &format!("{:.3}", len_ms as f64 / 1000.0)]);
    }
    cmd.args(["-c", "copy"]);
    if matches!(container, ContainerFormat::Mp4 | ContainerFormat::Mov) {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(output);

    let out = cmd.output()?;
    if !out.status.success() {
        bail!(
            "smart-copy export failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

fn export_gif(
    ffmpeg: &Path,
    source: &Path,
    output: &Path,
    index: &TimelineIndex,
    out_w: u32,
    out_h: u32,
    gif_fps: u32,
) -> Result<()> {
    let fps = gif_fps.clamp(8, 30);
    let seg = index.segments()[0];
    let vf = format!(
        "fps={fps},scale={out_w}:{out_h}:force_original_aspect_ratio=decrease:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3"
    );
    let mut cmd = Command::new(ffmpeg);
    configure_background_command(&mut cmd);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
    if seg.source_start_ms > 0 {
        cmd.args(["-ss", &format!("{:.3}", seg.source_start_ms as f64 / 1000.0)]);
    }
    cmd.arg("-i").arg(source);
    let len_ms = seg.source_end_ms.saturating_sub(seg.source_start_ms);
    if len_ms > 0 {
        cmd.args(["-t", &format!("{:.3}", len_ms as f64 / 1000.0)]);
    }
    cmd.args(["-vf", &vf, "-loop", "0"]).arg(output);
    let out = cmd.output()?;
    if !out.status.success() {
        bail!("GIF export failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn export_filtergraph(
    ffmpeg: &Path,
    source: &Path,
    output: &Path,
    project: &RecordlyProject,
    source_meta: &recordly_proxy::MediaMetadata,
    index: &TimelineIndex,
    spec: &ExportSpec,
    out_w: u32,
    out_h: u32,
    fps: u32,
    video_bitrate_kbps: u32,
    encoder: &str,
    pix_fmt: &str,
    extra_args: &[String],
) -> Result<()> {
    let mut filters: Vec<String> = Vec::new();
    let mut concat_inputs = String::new();
    let segs = index.segments();
    let has_audio = source_meta.has_audio;

    for (i, seg) in segs.iter().enumerate() {
        let s = seg.source_start_ms as f64 / 1000.0;
        let e = seg.source_end_ms as f64 / 1000.0;
        let v_pts = if (seg.speed - 1.0).abs() > 1e-4 {
            format!("(PTS-STARTPTS)/{:.4}", seg.speed)
        } else {
            "PTS-STARTPTS".to_string()
        };
        filters.push(format!(
            "[0:v]trim=start={s:.3}:end={e:.3},setpts={v_pts}[v{i}]"
        ));
        concat_inputs.push_str(&format!("[v{i}]"));

        if has_audio {
            let atempo = if (seg.speed - 1.0).abs() > 1e-4 {
                format!(",{}", build_atempo_chain(seg.speed))
            } else {
                String::new()
            };
            filters.push(format!(
                "[0:a]atrim=start={s:.3}:end={e:.3},asetpts=PTS-STARTPTS{atempo}[a{i}]"
            ));
            concat_inputs.push_str(&format!("[a{i}]"));
        }
    }

    let n = segs.len();
    if n > 1 {
        if has_audio {
            filters.push(format!(
                "{concat_inputs}concat=n={n}:v=1:a=1[vcat][acat]"
            ));
        } else {
            filters.push(format!("{concat_inputs}concat=n={n}:v=1:a=0[vcat]"));
        }
    } else {
        filters.push("[v0]null[vcat]".into());
        if has_audio {
            filters.push("[a0]anull[acat]".into());
        }
    }

    // Visual chain: crop -> CapCut resolution + aspect pad/wallpaper -> target pixel format
    let mut v_post: Vec<String> = Vec::new();
    let c = project.editor.crop;
    if c.x > 1e-4 || c.y > 1e-4 || (c.width - 1.0).abs() > 1e-4 || (c.height - 1.0).abs() > 1e-4 {
        v_post.push(format!(
            "crop=iw*{:.4}:ih*{:.4}:iw*{:.4}:ih*{:.4}",
            c.width.clamp(0.05, 1.0),
            c.height.clamp(0.05, 1.0),
            c.x.clamp(0.0, 0.95),
            c.y.clamp(0.0, 0.95)
        ));
    }
    let bg = sanitize_bg_color(&project.editor.wallpaper);
    v_post.push(format!(
        "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease:flags=bicubic,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2:color={bg},fps={fps},format={pix_fmt}"
    ));
    filters.push(format!("[vcat]{}[vout]", v_post.join(",")));

    let filter_complex = filters.join(";");
    let gop = ((fps as f32) * spec.keyframe_interval_sec.clamp(0.25, 10.0))
        .round()
        .max(1.0) as u32;
    let maxrate = ((video_bitrate_kbps as f64) * 1.35).round() as u32;
    let bufsize = maxrate * 2;

    let mut cmd = Command::new(ffmpeg);
    configure_background_command(&mut cmd);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(source)
        .args(["-filter_complex", &filter_complex, "-map", "[vout]"]);

    if has_audio {
        cmd.args([
            "-map",
            "[acat]",
            "-c:a",
            spec.audio.codec.ffmpeg_name(),
            "-b:a",
            &format!("{}k", spec.audio.bitrate_kbps),
            "-ar",
            &spec.audio.sample_rate.as_u32().to_string(),
            "-ac",
            &spec.audio.channels.to_string(),
        ]);
    } else {
        cmd.arg("-an");
    }

    cmd.args([
        "-c:v",
        encoder,
        "-g",
        &gop.to_string(),
        "-b:v",
        &format!("{video_bitrate_kbps}k"),
        "-maxrate",
        &format!("{maxrate}k"),
        "-bufsize",
        &format!("{bufsize}k"),
    ]);
    cmd.args(extra_args);
    for c_arg in spec.color_space.ffmpeg_color_args() {
        cmd.arg(c_arg);
    }
    if matches!(spec.container, ContainerFormat::Mp4 | ContainerFormat::Mov) {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(output);

    let out = cmd.output()?;
    if !out.status.success() {
        bail!(
            "ffmpeg filtergraph export failed ({encoder}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

//! Hardware-accelerated, memory-bounded, CapCut/剪映-spec native screen recorder.

use crate::cursor::CursorTelemetryRecorder;
use anyhow::{Context, Result, bail};
use recordly_core::hardware::detect_hardware;
use recordly_core::recording_budget::{RecordingBudgetConfig, ResolvedRecordingPlan};
use recordly_core::specs::{ContainerFormat, RecordingSpec};
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_proxy::{MediaMetadata, probe_media};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CaptureTarget {
    /// Primary desktop display (uses DXGI ddagrab or gdigrab on Windows).
    PrimaryScreen,
    /// Specific screen region in physical pixels.
    Region {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// Specific top-level window by title.
    WindowTitle { title: String },
    /// Deterministic testsrc2 synthetic source (used for automated tests & benchmarks).
    SyntheticTestPattern { width: u32, height: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingStartOptions {
    pub target: CaptureTarget,
    pub output_path: PathBuf,
    pub spec: RecordingSpec,
    #[serde(default)]
    pub budget: Option<RecordingBudgetConfig>,
    /// Optional auto-stop duration in seconds (ideal for CLI & AI agent tool calls).
    #[serde(default)]
    pub duration_sec: Option<f64>,
    #[serde(default = "default_true")]
    pub capture_cursor_telemetry: bool,
    #[serde(default = "default_true")]
    pub draw_mouse: bool,
    /// Optional Windows DirectShow audio device name (e.g. microphone / stereo mix).
    #[serde(default)]
    pub audio_device: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingResult {
    pub output_path: String,
    pub cursor_telemetry_path: Option<String>,
    pub cursor_sample_count: usize,
    pub plan: ResolvedRecordingPlan,
    pub encoder_used: String,
    pub is_hardware_encoded: bool,
    pub metadata: MediaMetadata,
    pub actual_size_mb: f64,
    pub actual_mb_per_min: f64,
    pub elapsed_ms: f64,
    pub process_memory: MemorySnapshot,
}

/// Active interactive recording session handle (supports graceful stop + moov finalization).
pub struct ActiveRecordingSession {
    child: Child,
    output_path: PathBuf,
    cursor_recorder: Option<CursorTelemetryRecorder>,
    cursor_path: Option<PathBuf>,
    plan: ResolvedRecordingPlan,
    encoder_used: String,
    is_hardware: bool,
    started_at: std::time::Instant,
}

impl ActiveRecordingSession {
    pub fn plan(&self) -> &ResolvedRecordingPlan {
        &self.plan
    }

    pub fn encoder_used(&self) -> &str {
        &self.encoder_used
    }

    /// Gracefully stops FFmpeg by sending `'q'` on stdin so MP4/MOV/MKV headers finalize cleanly.
    pub fn stop(mut self) -> Result<RecordingResult> {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }
        let status = self.child.wait().context("failed waiting for recorder exit")?;
        let elapsed_ms = self.started_at.elapsed().as_secs_f64() * 1000.0;

        let (cursor_path_str, sample_count) = if let Some(cr) = self.cursor_recorder.take() {
            let samples = cr.stop_and_collect();
            let count = samples.len();
            if let Some(cp) = &self.cursor_path {
                let _ = CursorTelemetryRecorder::save_json(&samples, cp);
                (Some(cp.to_string_lossy().to_string()), count)
            } else {
                (None, count)
            }
        } else {
            (None, 0)
        };

        if !status.success() && !self.output_path.is_file() {
            bail!("recording process failed with exit status {status}");
        }

        finalize_result(
            &self.output_path,
            cursor_path_str,
            sample_count,
            self.plan,
            self.encoder_used,
            self.is_hardware,
            elapsed_ms,
        )
    }
}

/// Detects primary monitor dimensions on Windows (falls back to 1920x1080 on headless/other OS).
pub fn primary_screen_dimensions() -> (u32, u32) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
        };
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        if w > 0 && h > 0 {
            return (w as u32, h as u32);
        }
    }
    (1920, 1080)
}

pub fn build_recording_ffmpeg_args(
    opts: &RecordingStartOptions,
    plan: &ResolvedRecordingPlan,
    ffmpeg_encoder: &str,
    encoder_pix_fmt: &str,
    encoder_extra_args: &[String],
    use_ddagrab: bool,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
    ];

    let fps_str = plan.fps.to_string();
    let rtbuf = format!("{}M", plan.ffmpeg_rtbufsize_mb);
    let qsize = plan.ffmpeg_thread_queue_size.to_string();

    // Input video capture source with strict memory cap!
    match &opts.target {
        CaptureTarget::SyntheticTestPattern { width, height } => {
            args.extend([
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                format!("testsrc2=size={width}x{height}:rate={fps_str}"),
            ]);
        }
        CaptureTarget::PrimaryScreen => {
            if cfg!(windows) {
                if use_ddagrab {
                    args.extend([
                        "-thread_queue_size".into(),
                        qsize.clone(),
                        "-filter_complex".into(),
                        format!(
                            "ddagrab=framerate={fps_str}:draw_mouse={},hwdownload,format=bgra,scale={}:{}:flags=fast_bilinear,format={encoder_pix_fmt}",
                            if opts.draw_mouse { 1 } else { 0 },
                            plan.width,
                            plan.height
                        ),
                    ]);
                } else {
                    args.extend([
                        "-thread_queue_size".into(),
                        qsize.clone(),
                        "-rtbufsize".into(),
                        rtbuf.clone(),
                        "-f".into(),
                        "gdigrab".into(),
                        "-framerate".into(),
                        fps_str.clone(),
                        "-draw_mouse".into(),
                        if opts.draw_mouse { "1" } else { "0" }.into(),
                        "-i".into(),
                        "desktop".into(),
                    ]);
                }
            } else {
                args.extend([
                    "-f".into(),
                    "lavfi".into(),
                    "-i".into(),
                    format!("testsrc2=size={}x{}:rate={fps_str}", plan.width, plan.height),
                ]);
            }
        }
        CaptureTarget::Region {
            x,
            y,
            width,
            height,
        } => {
            args.extend([
                "-thread_queue_size".into(),
                qsize.clone(),
                "-rtbufsize".into(),
                rtbuf.clone(),
                "-f".into(),
                "gdigrab".into(),
                "-framerate".into(),
                fps_str.clone(),
                "-draw_mouse".into(),
                if opts.draw_mouse { "1" } else { "0" }.into(),
                "-offset_x".into(),
                x.to_string(),
                "-offset_y".into(),
                y.to_string(),
                "-video_size".into(),
                format!("{width}x{height}"),
                "-i".into(),
                "desktop".into(),
            ]);
        }
        CaptureTarget::WindowTitle { title } => {
            args.extend([
                "-thread_queue_size".into(),
                qsize.clone(),
                "-rtbufsize".into(),
                rtbuf.clone(),
                "-f".into(),
                "gdigrab".into(),
                "-framerate".into(),
                fps_str.clone(),
                "-draw_mouse".into(),
                if opts.draw_mouse { "1" } else { "0" }.into(),
                "-i".into(),
                format!("title={title}"),
            ]);
        }
    }

    // Optional DirectShow audio input
    let has_audio = opts.audio_device.is_some();
    if let Some(device) = &opts.audio_device {
        args.extend([
            "-thread_queue_size".into(),
            qsize,
            "-rtbufsize".into(),
            "16M".into(),
            "-f".into(),
            "dshow".into(),
            "-i".into(),
            format!("audio={device}"),
        ]);
    }

    if let Some(dur) = opts.duration_sec {
        args.extend(["-t".into(), format!("{dur:.3}")]);
    }

    // Scaling + color space alignment (when not already handled by ddagrab filter_complex)
    let using_ddagrab_fc = matches!(opts.target, CaptureTarget::PrimaryScreen)
        && cfg!(windows)
        && use_ddagrab;
    if !using_ddagrab_fc {
        args.extend([
            "-vf".into(),
            format!(
                "scale={}:{}:force_original_aspect_ratio=decrease,pad={}:{}:(ow-iw)/2:(oh-ih)/2:color=black",
                plan.width, plan.height, plan.width, plan.height
            ),
            "-pix_fmt".into(),
            encoder_pix_fmt.into(),
        ]);
    }

    // Video codec + CapCut bitrate/VBV/GOP budget enforcement!
    let gop_str = plan.gop_frames.to_string();
    args.extend([
        "-c:v".into(),
        ffmpeg_encoder.into(),
        "-r".into(),
        fps_str,
        "-g".into(),
        gop_str.clone(),
        "-keyint_min".into(),
        gop_str,
        "-sc_threshold".into(),
        "0".into(),
        "-b:v".into(),
        format!("{}k", plan.video_bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", plan.vbv_maxrate_kbps),
        "-bufsize".into(),
        format!("{}k", plan.vbv_bufsize_kbps),
    ]);

    args.extend(encoder_extra_args.iter().cloned());
    for c_arg in opts.spec.color_space.ffmpeg_color_args() {
        args.push(c_arg.into());
    }

    if has_audio {
        args.extend([
            "-c:a".into(),
            opts.spec.audio.codec.ffmpeg_name().into(),
            "-b:a".into(),
            format!("{}k", opts.spec.audio.bitrate_kbps),
            "-ar".into(),
            opts.spec.audio.sample_rate.as_u32().to_string(),
            "-ac".into(),
            opts.spec.audio.channels.to_string(),
        ]);
    } else {
        args.push("-an".into());
    }

    if opts.spec.faststart && matches!(opts.spec.container, ContainerFormat::Mp4 | ContainerFormat::Mov) {
        args.extend(["-movflags".into(), "+faststart".into()]);
    }

    if let Some(seg_sec) = opts.spec.segment_duration_sec {
        args.extend([
            "-f".into(),
            "segment".into(),
            "-segment_time".into(),
            seg_sec.max(5).to_string(),
            "-reset_timestamps".into(),
            "1".into(),
        ]);
    }

    args.push(opts.output_path.to_string_lossy().to_string());
    args
}

/// Starts an interactive recording session that can be stopped via `ActiveRecordingSession::stop()`.
pub fn start_recording(opts: RecordingStartOptions) -> Result<ActiveRecordingSession> {
    let hw = detect_hardware();
    let ffmpeg = hw
        .ffmpeg_path
        .as_ref()
        .context("ffmpeg binary not found")?;

    if let Some(parent) = opts.output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let (src_w, src_h, ox, oy) = match &opts.target {
        CaptureTarget::Region {
            x,
            y,
            width,
            height,
        } => (*width, *height, *x, *y),
        CaptureTarget::SyntheticTestPattern { width, height } => (*width, *height, 0, 0),
        _ => {
            let (w, h) = primary_screen_dimensions();
            (w, h, 0, 0)
        }
    };

    let plan = ResolvedRecordingPlan::solve(&opts.spec, opts.budget.as_ref(), src_w, src_h);
    let enc = hw.resolve_encoder(
        opts.spec.video_codec,
        opts.spec.hardware_accel,
        opts.spec.color_space,
    );

    // Prefer reliable gdigrab by default on multi-GPU laptops where ddagrab adapter mismatch can occur
    let args = build_recording_ffmpeg_args(
        &opts,
        &plan,
        &enc.ffmpeg_encoder,
        &enc.pixel_format,
        &enc.extra_args,
        false,
    );

    let child = Command::new(ffmpeg)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn ffmpeg recorder ({})", enc.ffmpeg_encoder))?;

    let (cursor_recorder, cursor_path) = if opts.capture_cursor_telemetry {
        let cp = opts.output_path.with_extension("cursor.json");
        (
            Some(CursorTelemetryRecorder::start(ox, oy, src_w, src_h, 60)),
            Some(cp),
        )
    } else {
        (None, None)
    };

    Ok(ActiveRecordingSession {
        child,
        output_path: opts.output_path,
        cursor_recorder,
        cursor_path,
        plan,
        encoder_used: enc.ffmpeg_encoder,
        is_hardware: enc.is_hardware,
        started_at: std::time::Instant::now(),
    })
}

/// Runs a fixed-duration recording to completion with automatic hardware -> software fallback.
pub fn record_fixed_duration(mut opts: RecordingStartOptions) -> Result<RecordingResult> {
    if opts.duration_sec.is_none() {
        opts.duration_sec = Some(5.0);
    }
    let hw = detect_hardware();
    let ffmpeg = hw
        .ffmpeg_path
        .as_ref()
        .context("ffmpeg binary not found")?;

    if let Some(parent) = opts.output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let (src_w, src_h, ox, oy) = match &opts.target {
        CaptureTarget::Region {
            x,
            y,
            width,
            height,
        } => (*width, *height, *x, *y),
        CaptureTarget::SyntheticTestPattern { width, height } => (*width, *height, 0, 0),
        _ => {
            let (w, h) = primary_screen_dimensions();
            (w, h, 0, 0)
        }
    };

    let plan = ResolvedRecordingPlan::solve(&opts.spec, opts.budget.as_ref(), src_w, src_h);
    let primary_enc = hw.resolve_encoder(
        opts.spec.video_codec,
        opts.spec.hardware_accel,
        opts.spec.color_space,
    );

    let cursor_recorder = if opts.capture_cursor_telemetry {
        Some(CursorTelemetryRecorder::start(ox, oy, src_w, src_h, 60))
    } else {
        None
    };

    let timer = recordly_core::PerfTimer::start();
    let primary_args = build_recording_ffmpeg_args(
        &opts,
        &plan,
        &primary_enc.ffmpeg_encoder,
        &primary_enc.pixel_format,
        &primary_enc.extra_args,
        false,
    );

    let out = Command::new(ffmpeg).args(&primary_args).output()?;
    let (encoder_used, is_hardware) = if out.status.success() {
        (primary_enc.ffmpeg_encoder, primary_enc.is_hardware)
    } else if primary_enc.is_hardware {
        // Automatic fallback to software encoder if GPU encoder session fails (e.g. driver limit / headless)
        let sw = hw.resolve_encoder(
            opts.spec.video_codec,
            recordly_core::specs::HardwareAccelPreference::Software,
            opts.spec.color_space,
        );
        let sw_args = build_recording_ffmpeg_args(
            &opts,
            &plan,
            &sw.ffmpeg_encoder,
            &sw.pixel_format,
            &sw.extra_args,
            false,
        );
        let sw_out = Command::new(ffmpeg).args(&sw_args).output()?;
        if !sw_out.status.success() {
            bail!(
                "recording failed (hw: {}; sw: {})",
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&sw_out.stderr)
            );
        }
        (format!("{} (fallback)", sw.ffmpeg_encoder), false)
    } else {
        bail!(
            "recording failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let elapsed_ms = timer.elapsed_ms();
    let (cursor_path_str, sample_count) = if let Some(cr) = cursor_recorder {
        let samples = cr.stop_and_collect();
        let count = samples.len();
        let cp = opts.output_path.with_extension("cursor.json");
        let _ = CursorTelemetryRecorder::save_json(&samples, &cp);
        (Some(cp.to_string_lossy().to_string()), count)
    } else {
        (None, 0)
    };

    finalize_result(
        &opts.output_path,
        cursor_path_str,
        sample_count,
        plan,
        encoder_used,
        is_hardware,
        elapsed_ms,
    )
}

fn finalize_result(
    output_path: &Path,
    cursor_telemetry_path: Option<String>,
    cursor_sample_count: usize,
    plan: ResolvedRecordingPlan,
    encoder_used: String,
    is_hardware_encoded: bool,
    elapsed_ms: f64,
) -> Result<RecordingResult> {
    let metadata = probe_media(output_path)?;
    let actual_size_mb = (metadata.file_size_bytes as f64) / (1024.0 * 1024.0);
    let dur_min = (metadata.duration_ms as f64 / 60_000.0).max(1.0 / 60.0);
    let actual_mb_per_min = actual_size_mb / dur_min;

    Ok(RecordingResult {
        output_path: output_path.to_string_lossy().to_string(),
        cursor_telemetry_path,
        cursor_sample_count,
        plan,
        encoder_used,
        is_hardware_encoded,
        metadata,
        actual_size_mb,
        actual_mb_per_min,
        elapsed_ms,
        process_memory: sample_process_memory(),
    })
}

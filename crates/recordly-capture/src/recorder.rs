//! Hardware-accelerated, memory-bounded, CapCut/剪映-spec native screen recorder.
//!
//! Uses a resilient capture & encoder cascade on Windows:
//! 1. DXGI Desktop Duplication GPU capture (`ddagrab`) + hardware GPU encoder (NVENC/QSV/AMF)
//! 2. Wallclock-paced GDI capture (`gdigrab` with `-use_wallclock_as_timestamps 1 -fps_mode cfr`
//!    and safe >=128M raw BGRA input queue) + hardware GPU encoder
//! 3. Wallclock-paced GDI capture + software encoder (`libx264` ultrafast)
//!
//! Includes live startup verification (450ms liveness check + stderr capture) and zero-console-flash
//! process creation (`CREATE_NO_WINDOW`) on Windows.

use crate::cursor::CursorTelemetryRecorder;
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use recordly_core::hardware::{configure_background_command, detect_hardware};
use recordly_core::recording_budget::{RecordingBudgetConfig, ResolvedRecordingPlan};
use recordly_core::specs::{ContainerFormat, HardwareAccelPreference, RecordingSpec};
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_proxy::{MediaMetadata, probe_media};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum CaptureTarget {
    /// Primary desktop display (prefers DXGI GPU `ddagrab`, falls back to wallclock `gdigrab`).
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
    pub capture_backend: String,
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
    stderr_buf: Arc<Mutex<String>>,
    output_path: PathBuf,
    cursor_recorder: Option<CursorTelemetryRecorder>,
    cursor_path: Option<PathBuf>,
    plan: ResolvedRecordingPlan,
    capture_backend: String,
    encoder_used: String,
    is_hardware: bool,
    started_at: Instant,
}

impl ActiveRecordingSession {
    pub fn plan(&self) -> &ResolvedRecordingPlan {
        &self.plan
    }

    pub fn encoder_used(&self) -> &str {
        &self.encoder_used
    }

    pub fn capture_backend(&self) -> &str {
        &self.capture_backend
    }

    pub fn elapsed_sec(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64()
    }

    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Gracefully stops FFmpeg by sending `'q'` on stdin so MP4/MOV/MKV headers finalize cleanly.
    pub fn stop(mut self) -> Result<RecordingResult> {
        if let Some(mut stdin) = self.child.stdin.take() {
            let _ = stdin.write_all(b"q\n");
            let _ = stdin.flush();
        }

        // Wait up to 10 seconds for FFmpeg to flush encoder and write MP4 faststart moov atom
        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            match self.child.try_wait()? {
                Some(st) => break st,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    break self.child.wait()?;
                }
                None => std::thread::sleep(Duration::from_millis(40)),
            }
        };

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

        let file_len = std::fs::metadata(&self.output_path)
            .map(|m| m.len())
            .unwrap_or(0);
        if file_len == 0 {
            let err_log = self.stderr_buf.lock().clone();
            bail!(
                "recording produced an empty/missing file (exit={status}): {}",
                err_log.trim()
            );
        }

        finalize_result(
            &self.output_path,
            cursor_path_str,
            sample_count,
            self.plan,
            self.capture_backend,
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
        "warning".into(),
        "-y".into(),
    ];

    let fps_str = plan.fps.to_string();
    // Raw 1080p BGRA frames from gdigrab are ~8.3 MB each; guarantee >= 128M rtbufsize so frames
    // aren't immediately dropped under CPU load while keeping overall RAM tightly bounded.
    let gdi_rtbuf = format!("{}M", plan.ffmpeg_rtbufsize_mb.max(128));
    let qsize = plan.ffmpeg_thread_queue_size.max(128).to_string();

    let mut using_ddagrab = false;

    // Input video capture source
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
                    using_ddagrab = true;
                    // DXGI Desktop Duplication on GPU with dup_frames=1 keeps exact real-time CFR pacing!
                    args.extend([
                        "-init_hw_device".into(),
                        "d3d11va=d3d11".into(),
                        "-filter_hw_device".into(),
                        "d3d11".into(),
                        "-f".into(),
                        "lavfi".into(),
                        "-i".into(),
                        format!(
                            "ddagrab=framerate={fps_str}:draw_mouse={}:dup_frames=1,hwdownload,format=bgra",
                            if opts.draw_mouse { 1 } else { 0 }
                        ),
                    ]);
                } else {
                    // Wallclock timestamps + CFR pacing ensures 12s recorded = exact 12.0s output!
                    args.extend([
                        "-thread_queue_size".into(),
                        qsize.clone(),
                        "-rtbufsize".into(),
                        gdi_rtbuf.clone(),
                        "-use_wallclock_as_timestamps".into(),
                        "1".into(),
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
                gdi_rtbuf.clone(),
                "-use_wallclock_as_timestamps".into(),
                "1".into(),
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
                gdi_rtbuf.clone(),
                "-use_wallclock_as_timestamps".into(),
                "1".into(),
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
            "32M".into(),
            "-f".into(),
            "dshow".into(),
            "-i".into(),
            format!("audio={device}"),
        ]);
    }

    if let Some(dur) = opts.duration_sec {
        args.extend(["-t".into(), format!("{dur:.3}")]);
    }

    // Scaling + pixel format conversion
    args.extend([
        "-vf".into(),
        format!(
            "scale={}:{}:force_original_aspect_ratio=decrease:flags=fast_bilinear,pad={}:{}:(ow-iw)/2:(oh-ih)/2:color=black,format={encoder_pix_fmt}",
            plan.width, plan.height, plan.width, plan.height
        ),
    ]);

    // Constant frame rate pacing guarantees recorded duration matches real wall-clock time!
    if !matches!(opts.target, CaptureTarget::SyntheticTestPattern { .. }) {
        args.extend(["-fps_mode".into(), "cfr".into()]);
    }
    let _ = using_ddagrab;

    // Video codec + CapCut bitrate/VBV/GOP budget enforcement with zero B-frame lag!
    let gop_str = plan.gop_frames.to_string();
    let is_nvenc = ffmpeg_encoder.ends_with("_nvenc");
    let is_sw_x26x = ffmpeg_encoder == "libx264" || ffmpeg_encoder == "libx265";

    args.extend([
        "-c:v".into(),
        ffmpeg_encoder.into(),
        "-r".into(),
        fps_str,
        "-g".into(),
        gop_str.clone(),
        "-bf".into(),
        "0".into(),
        "-b:v".into(),
        format!("{}k", plan.video_bitrate_kbps),
        "-maxrate".into(),
        format!("{}k", plan.vbv_maxrate_kbps),
        "-bufsize".into(),
        format!("{}k", plan.vbv_bufsize_kbps),
    ]);

    if is_sw_x26x {
        args.extend([
            "-keyint_min".into(),
            gop_str,
            "-sc_threshold".into(),
            "0".into(),
        ]);
    } else if is_nvenc {
        args.extend(["-rc".into(), "vbr".into(), "-zerolatency".into(), "1".into()]);
    }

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

/// Spawns FFmpeg with a background stderr drainer and verifies it stays alive for 450ms.
fn spawn_verified_ffmpeg(
    ffmpeg: &Path,
    args: &[String],
) -> Result<(Child, Arc<Mutex<String>>)> {
    let mut cmd = Command::new(ffmpeg);
    configure_background_command(&mut cmd)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().context("failed to spawn ffmpeg recorder")?;
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let sink = stderr_buf.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let text = String::from_utf8_lossy(&chunk[..n]);
                let mut g = sink.lock();
                if g.len() < 16_384 {
                    g.push_str(&text);
                }
            }
        });
    }

    // Verify FFmpeg did not immediately crash (e.g. ddagrab adapter mismatch or NVENC reject)
    for _ in 0..9 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(status) = child.try_wait()? {
            std::thread::sleep(Duration::from_millis(30));
            let err = stderr_buf.lock().clone();
            bail!("ffmpeg exited immediately ({status}): {}", err.trim());
        }
    }

    Ok((child, stderr_buf))
}

/// Starts an interactive recording session with automatic GPU (`ddagrab` -> `gdigrab`) and
/// encoder (`NVENC/QSV` -> `libx264`) fallback + 450ms live startup verification!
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
    let primary_enc = hw.resolve_encoder(
        opts.spec.video_codec,
        opts.spec.hardware_accel,
        opts.spec.color_space,
    );
    let sw_enc = hw.resolve_encoder(
        opts.spec.video_codec,
        HardwareAccelPreference::Software,
        opts.spec.color_space,
    );

    let can_ddagrab = cfg!(windows)
        && hw.has_ddagrab
        && matches!(opts.target, CaptureTarget::PrimaryScreen);

    let mut attempts: Vec<(&str, bool, &recordly_core::ResolvedEncoder)> = Vec::new();
    if can_ddagrab {
        attempts.push(("ddagrab-dxgi", true, &primary_enc));
    }
    attempts.push(("gdigrab-wallclock", false, &primary_enc));
    if primary_enc.is_hardware {
        if can_ddagrab {
            attempts.push(("ddagrab-dxgi-sw", true, &sw_enc));
        }
        attempts.push(("gdigrab-wallclock-sw", false, &sw_enc));
    }

    let mut errors = Vec::new();
    for (backend_name, use_dda, enc) in attempts {
        let args = build_recording_ffmpeg_args(
            &opts,
            &plan,
            &enc.ffmpeg_encoder,
            &enc.pixel_format,
            &enc.extra_args,
            use_dda,
        );
        match spawn_verified_ffmpeg(ffmpeg, &args) {
            Ok((child, stderr_buf)) => {
                let (cursor_recorder, cursor_path) = if opts.capture_cursor_telemetry {
                    let cp = opts.output_path.with_extension("cursor.json");
                    (
                        Some(CursorTelemetryRecorder::start(ox, oy, src_w, src_h, 60)),
                        Some(cp),
                    )
                } else {
                    (None, None)
                };
                return Ok(ActiveRecordingSession {
                    child,
                    stderr_buf,
                    output_path: opts.output_path,
                    cursor_recorder,
                    cursor_path,
                    plan,
                    capture_backend: backend_name.to_string(),
                    encoder_used: enc.ffmpeg_encoder.clone(),
                    is_hardware: enc.is_hardware,
                    started_at: Instant::now(),
                });
            }
            Err(e) => {
                errors.push(format!("[{backend_name}/{}] {e}", enc.ffmpeg_encoder));
            }
        }
    }

    bail!("All recording backends failed:\n{}", errors.join("\n"))
}

/// Runs a fixed-duration recording to completion with automatic capture & hardware -> software fallback.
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
    let sw_enc = hw.resolve_encoder(
        opts.spec.video_codec,
        HardwareAccelPreference::Software,
        opts.spec.color_space,
    );

    let cursor_recorder = if opts.capture_cursor_telemetry {
        Some(CursorTelemetryRecorder::start(ox, oy, src_w, src_h, 60))
    } else {
        None
    };

    let timer = recordly_core::PerfTimer::start();
    let can_ddagrab = cfg!(windows)
        && hw.has_ddagrab
        && matches!(opts.target, CaptureTarget::PrimaryScreen);

    let mut attempts: Vec<(&str, bool, &recordly_core::ResolvedEncoder)> = Vec::new();
    if can_ddagrab {
        attempts.push(("ddagrab-dxgi", true, &primary_enc));
    }
    attempts.push(("gdigrab-wallclock", false, &primary_enc));
    if primary_enc.is_hardware {
        attempts.push(("gdigrab-wallclock-sw", false, &sw_enc));
    }

    let mut last_err = String::new();
    let mut succeeded: Option<(String, String, bool)> = None;

    for (backend_name, use_dda, enc) in attempts {
        let args = build_recording_ffmpeg_args(
            &opts,
            &plan,
            &enc.ffmpeg_encoder,
            &enc.pixel_format,
            &enc.extra_args,
            use_dda,
        );
        let mut cmd = Command::new(ffmpeg);
        configure_background_command(&mut cmd).args(&args);
        let out = cmd.output()?;
        if out.status.success()
            && std::fs::metadata(&opts.output_path)
                .map(|m| m.len() > 0)
                .unwrap_or(false)
        {
            succeeded = Some((
                backend_name.to_string(),
                enc.ffmpeg_encoder.clone(),
                enc.is_hardware,
            ));
            break;
        }
        last_err.push_str(&format!(
            "[{backend_name}/{}] {}\n",
            enc.ffmpeg_encoder,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    let Some((capture_backend, encoder_used, is_hardware)) = succeeded else {
        if let Some(cr) = cursor_recorder {
            let _ = cr.stop_and_collect();
        }
        bail!("recording failed across all backends:\n{last_err}");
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
        capture_backend,
        encoder_used,
        is_hardware,
        elapsed_ms,
    )
}

#[allow(clippy::too_many_arguments)]
fn finalize_result(
    output_path: &Path,
    cursor_telemetry_path: Option<String>,
    cursor_sample_count: usize,
    plan: ResolvedRecordingPlan,
    capture_backend: String,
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
        capture_backend,
        encoder_used,
        is_hardware_encoded,
        metadata,
        actual_size_mb,
        actual_mb_per_min,
        elapsed_ms,
        process_memory: sample_process_memory(),
    })
}

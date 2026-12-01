//! Tauri v2 backend exposing all Recordly-RS Rust engines to the lightweight Studio WebView.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{ImageFormat, RgbaImage};
use parking_lot::Mutex;
use recordly_cache::{
    DistributedStorageEngine, LanPeerBackend, LanPeerServer, LocalFsBackend, StorageBackend,
    TieredCacheManager,
};
use recordly_capture::{
    ActiveRecordingSession, CaptureTarget, RecordingResult, RecordingStartOptions,
    primary_screen_dimensions, start_recording,
};
use recordly_core::hardware::{HardwareCapabilities, detect_hardware};
use recordly_core::recording_budget::{RecordingBudgetConfig, ResolvedRecordingPlan};
use recordly_core::specs::{
    AspectRatioPreset, BitrateTier, CapCutPreset, CapCutPresetCatalog, ColorSpace, ContainerFormat,
    FrameRate, HardwareAccelPreference, RecordingSpec, ResolutionPreset, VideoCodec,
};
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_core::timeline::TimelineCommand;
use recordly_editor::{
    BenchmarkReport, EditorSession, EditorStatusSnapshot, ExportReport, run_benchmark_suite,
};
use recordly_proxy::{ProxyCodec, ProxyManager, ProxyOptions, ProxyQualityPreset, ProxyRecord};
use recordly_snip::{
    AnnotationCanvas, AnnotationShape, DetectedWindow, PickedColor, PinManager, PinTransform,
    ScreenRect, SnipHistory, capture_display, capture_full_desktop, capture_screen_rect,
    detect_windows, enumerate_displays, pick_color_from_image, run_native_pin_window,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;

pub struct AppState {
    workspace_dir: PathBuf,
    hw: HardwareCapabilities,
    active_recording: Mutex<Option<ActiveRecordingSession>>,
    snip_base: Mutex<Option<RgbaImage>>,
    snip_canvas: Mutex<AnnotationCanvas>,
    snip_history: Mutex<SnipHistory>,
    pin_manager: Mutex<PinManager>,
    editor: Mutex<Option<EditorSession>>,
    lan_server: Mutex<Option<LanPeerServer>>,
}

impl AppState {
    fn new() -> Self {
        let workspace_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("RecordlyRS");
        let _ = std::fs::create_dir_all(&workspace_dir);
        Self {
            workspace_dir,
            hw: detect_hardware(),
            active_recording: Mutex::new(None),
            snip_base: Mutex::new(None),
            snip_canvas: Mutex::new(AnnotationCanvas::new()),
            snip_history: Mutex::new(SnipHistory::new(24, 32 * 1024 * 1024)),
            pin_manager: Mutex::new(PinManager::new(24)),
            editor: Mutex::new(None),
            lan_server: Mutex::new(None),
        }
    }
}

fn encode_rgba_data_url(img: &RgbaImage) -> Result<String, String> {
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", BASE64.encode(&buf)))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemStatus {
    version: String,
    workspace_dir: String,
    hardware: HardwareCapabilities,
    displays: Vec<recordly_snip::DisplayInfo>,
    memory: MemorySnapshot,
    recording_active: bool,
    lan_peer_url: Option<String>,
}

#[tauri::command]
fn get_system_status(state: State<'_, AppState>) -> SystemStatus {
    SystemStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        workspace_dir: state.workspace_dir.to_string_lossy().to_string(),
        hardware: state.hw.clone(),
        displays: enumerate_displays(),
        memory: sample_process_memory(),
        recording_active: state.active_recording.lock().is_some(),
        lan_peer_url: state.lan_server.lock().as_ref().map(|s| s.base_url()),
    }
}

#[tauri::command]
fn list_capcut_presets() -> Vec<CapCutPreset> {
    CapCutPresetCatalog::all()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordingPlanRequest {
    preset_id: String,
    resolution: Option<ResolutionPreset>,
    aspect_ratio: Option<AspectRatioPreset>,
    fps: Option<u32>,
    codec: Option<VideoCodec>,
    color_space: Option<ColorSpace>,
    container: Option<ContainerFormat>,
    hardware_accel: Option<HardwareAccelPreference>,
    memory_limit_mb: u32,
    video_bitrate_kbps: Option<u32>,
    target_mb_per_min: Option<f64>,
    keyframe_interval_sec: f32,
}

fn build_spec_from_req(req: &RecordingPlanRequest) -> (RecordingSpec, RecordingBudgetConfig) {
    let mut spec = CapCutPresetCatalog::by_id(&req.preset_id)
        .map(|p| p.recording)
        .unwrap_or_default();
    if let Some(r) = req.resolution {
        spec.resolution = r;
    }
    if let Some(ar) = req.aspect_ratio {
        spec.aspect_ratio = ar;
    }
    if let Some(fps) = req.fps {
        spec.frame_rate = FrameRate::from_u32(fps);
    }
    if let Some(c) = req.codec {
        spec.video_codec = c;
    }
    if let Some(cs) = req.color_space {
        spec.color_space = cs;
    }
    if let Some(ct) = req.container {
        spec.container = ct;
    }
    if let Some(hw) = req.hardware_accel {
        spec.hardware_accel = hw;
    }
    if let Some(kbps) = req.video_bitrate_kbps {
        spec.bitrate_tier = BitrateTier::CustomKbps(kbps);
    } else if let Some(mb) = req.target_mb_per_min {
        spec.bitrate_tier = BitrateTier::TargetMbPerMin(mb);
    }
    spec.memory_limit_mb = req.memory_limit_mb;
    spec.keyframe_interval_sec = req.keyframe_interval_sec;

    let budget = RecordingBudgetConfig {
        memory_limit_mb: req.memory_limit_mb,
        video_bitrate_kbps: req.video_bitrate_kbps,
        target_mb_per_min: req.target_mb_per_min,
        max_file_size_mb: None,
        keyframe_interval_sec: req.keyframe_interval_sec,
        vbv_headroom: 1.25,
    };
    (spec, budget)
}

#[tauri::command]
fn solve_recording_plan(req: RecordingPlanRequest) -> ResolvedRecordingPlan {
    let (spec, budget) = build_spec_from_req(&req);
    let (w, h) = primary_screen_dimensions();
    ResolvedRecordingPlan::solve(&spec, Some(&budget), w, h)
}

#[tauri::command]
fn start_screen_recording(
    state: State<'_, AppState>,
    req: RecordingPlanRequest,
) -> Result<Value, String> {
    let mut guard = state.active_recording.lock();
    if guard.is_some() {
        return Err("录制已在进行中".into());
    }
    let (spec, budget) = build_spec_from_req(&req);
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let out_dir = state.workspace_dir.join("recordings");
    let _ = std::fs::create_dir_all(&out_dir);
    let out_path = out_dir.join(format!("recordly_{ts}.{}", spec.container.extension()));

    let sess = start_recording(RecordingStartOptions {
        target: CaptureTarget::PrimaryScreen,
        output_path: out_path.clone(),
        spec,
        budget: Some(budget),
        duration_sec: None,
        capture_cursor_telemetry: true,
        draw_mouse: true,
        audio_device: None,
    })
    .map_err(|e| format!("{e:#}"))?;

    let info = json!({
        "outputPath": out_path,
        "encoder": sess.encoder_used(),
        "plan": sess.plan(),
    });
    *guard = Some(sess);
    Ok(info)
}

#[tauri::command]
fn stop_screen_recording(state: State<'_, AppState>) -> Result<RecordingResult, String> {
    let sess = state
        .active_recording
        .lock()
        .take()
        .ok_or_else(|| "当前没有正在进行的录制".to_string())?;
    sess.stop().map_err(|e| format!("{e:#}"))
}

// ============================================================================
// Snipaste Full Screenshot, Window Detect, Color Picker, Annotations & Pin IPC
// ============================================================================

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SnipSnapshot {
    width: u32,
    height: u32,
    annotation_count: usize,
    history_bytes: usize,
    data_url: String,
}

#[tauri::command]
fn snip_list_windows(include_children: bool) -> Vec<DetectedWindow> {
    detect_windows(include_children)
}

#[tauri::command]
fn snip_capture(
    state: State<'_, AppState>,
    mode: String,
    region: Option<ScreenRect>,
) -> Result<SnipSnapshot, String> {
    let (rect, img) = match mode.as_str() {
        "full" => capture_full_desktop().map_err(|e| format!("{e:#}"))?,
        "region" => {
            let r = region.ok_or_else(|| "missing region".to_string())?;
            (r, capture_screen_rect(r).map_err(|e| format!("{e:#}"))?)
        }
        _ => {
            let (disp, img) = capture_display(0).map_err(|e| format!("{e:#}"))?;
            (disp.bounds, img)
        }
    };

    let _ = state.snip_history.lock().push(rect, &img, Vec::new());
    let data_url = encode_rgba_data_url(&img)?;
    let w = img.width();
    let h = img.height();
    *state.snip_base.lock() = Some(img);
    *state.snip_canvas.lock() = AnnotationCanvas::new();
    let history_bytes = state.snip_history.lock().total_bytes();

    Ok(SnipSnapshot {
        width: w,
        height: h,
        annotation_count: 0,
        history_bytes,
        data_url,
    })
}

#[tauri::command]
fn snip_add_annotation(
    state: State<'_, AppState>,
    shape: AnnotationShape,
) -> Result<SnipSnapshot, String> {
    let base = state
        .snip_base
        .lock()
        .clone()
        .ok_or_else(|| "请先截图后再进行标注".to_string())?;
    let mut canvas = state.snip_canvas.lock();
    canvas.add(shape);
    let flat = canvas.flatten(&base);
    let count = canvas.items().len();
    drop(canvas);

    Ok(SnipSnapshot {
        width: flat.width(),
        height: flat.height(),
        annotation_count: count,
        history_bytes: state.snip_history.lock().total_bytes(),
        data_url: encode_rgba_data_url(&flat)?,
    })
}

#[tauri::command]
fn snip_undo_redo(state: State<'_, AppState>, is_redo: bool) -> Result<SnipSnapshot, String> {
    let base = state
        .snip_base
        .lock()
        .clone()
        .ok_or_else(|| "当前无截图画布".to_string())?;
    let mut canvas = state.snip_canvas.lock();
    if is_redo {
        canvas.redo();
    } else {
        canvas.undo();
    }
    let flat = canvas.flatten(&base);
    let count = canvas.items().len();
    drop(canvas);

    Ok(SnipSnapshot {
        width: flat.width(),
        height: flat.height(),
        annotation_count: count,
        history_bytes: state.snip_history.lock().total_bytes(),
        data_url: encode_rgba_data_url(&flat)?,
    })
}

#[tauri::command]
fn snip_pick_color(state: State<'_, AppState>, x: u32, y: u32) -> Result<PickedColor, String> {
    let base = state
        .snip_base
        .lock()
        .clone()
        .ok_or_else(|| "请先截图再取色".to_string())?;
    let flat = state.snip_canvas.lock().flatten(&base);
    Ok(pick_color_from_image(&flat, x, y))
}

#[tauri::command]
fn snip_copy_or_save(
    state: State<'_, AppState>,
    action: String,
    opacity: Option<f32>,
    click_through: Option<bool>,
) -> Result<Value, String> {
    if action == "pin-clipboard" {
        let mut mgr = state.pin_manager.lock();
        let meta = mgr
            .pin_from_clipboard("default")
            .map_err(|e| format!("{e:#}"))?;
        let img = mgr
            .get(&meta.id)
            .unwrap()
            .decode_transformed_image()
            .map_err(|e| format!("{e:#}"))?;
        let t = PinTransform {
            opacity: opacity.unwrap_or(1.0),
            click_through: click_through.unwrap_or(false),
            ..meta.transform
        };
        std::thread::spawn(move || {
            let _ = run_native_pin_window(img, t, "Recordly Clipboard Pin");
        });
        return Ok(json!({ "ok": true, "pin": meta }));
    }

    let base = state
        .snip_base
        .lock()
        .clone()
        .ok_or_else(|| "当前无截图".to_string())?;
    let flat = state.snip_canvas.lock().flatten(&base);

    match action.as_str() {
        "copy" => {
            PinManager::copy_image_to_clipboard(&flat).map_err(|e| format!("{e:#}"))?;
            Ok(json!({ "ok": true, "message": "已复制高清标注图到系统剪贴板" }))
        }
        "save" => {
            let dir = state.workspace_dir.join("screenshots");
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!(
                "snip_{}.png",
                chrono::Local::now().format("%Y%m%d_%H%M%S")
            ));
            flat.save(&path).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "path": path }))
        }
        "pin" => {
            let t = PinTransform {
                opacity: opacity.unwrap_or(1.0),
                click_through: click_through.unwrap_or(false),
                ..Default::default()
            };
            let meta = state
                .pin_manager
                .lock()
                .add_image_pin(&flat, "default", t)
                .map_err(|e| format!("{e:#}"))?;
            std::thread::spawn(move || {
                let _ = run_native_pin_window(flat, t, "Recordly Native Pin");
            });
            Ok(json!({ "ok": true, "pin": meta }))
        }
        other => Err(format!("unknown snip action: {other}")),
    }
}

// ============================================================================
// Ultra-Low-Memory Editor, Proxy Media & CapCut Export IPC
// ============================================================================

#[tauri::command]
fn editor_open_video(
    state: State<'_, AppState>,
    video_path: String,
) -> Result<EditorStatusSnapshot, String> {
    let sess = EditorSession::open_video(&video_path, &state.workspace_dir, 16, 1024)
        .map_err(|e| format!("{e:#}"))?;
    let st = sess.status();
    *state.editor.lock() = Some(sess);
    Ok(st)
}

#[tauri::command]
fn editor_ensure_proxy(
    state: State<'_, AppState>,
    quality: String,
    all_intra: bool,
) -> Result<Value, String> {
    let mut guard = state.editor.lock();
    let sess = guard.as_mut().ok_or_else(|| "请先打开视频".to_string())?;
    let q = match quality.as_str() {
        "360p" => ProxyQualityPreset::UltraLight360p,
        "720p" => ProxyQualityPreset::Balanced720p,
        "1080p" => ProxyQualityPreset::Sharp1080p,
        _ => ProxyQualityPreset::FastEdit540p,
    };
    let rec: ProxyRecord = sess
        .ensure_proxy(&ProxyOptions {
            quality: q,
            codec: ProxyCodec::H264Fast,
            all_intra,
            ..Default::default()
        })
        .map_err(|e| format!("{e:#}"))?;
    Ok(json!({ "proxy": rec, "status": sess.status() }))
}

#[tauri::command]
fn editor_toggle_proxy(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<EditorStatusSnapshot, String> {
    let mut guard = state.editor.lock();
    let sess = guard.as_mut().ok_or_else(|| "请先打开视频".to_string())?;
    sess.set_use_proxy(enabled);
    Ok(sess.status())
}

#[tauri::command]
fn editor_preview_frame(
    state: State<'_, AppState>,
    output_ms: u64,
    max_width: u32,
) -> Result<Value, String> {
    let guard = state.editor.lock();
    let sess = guard.as_ref().ok_or_else(|| "请先打开视频".to_string())?;
    let (frame, zoom) = sess
        .preview_frame_at(output_ms, max_width.clamp(320, 1280))
        .map_err(|e| format!("{e:#}"))?;
    Ok(json!({
        "sourceMs": frame.source_ms,
        "fromCache": frame.from_cache,
        "decodeMs": frame.decode_ms,
        "zoom": zoom,
        "dataUrl": format!("data:image/jpeg;base64,{}", BASE64.encode(&frame.jpeg_bytes)),
        "status": sess.status(),
    }))
}

#[tauri::command]
fn editor_apply_command(
    state: State<'_, AppState>,
    command: TimelineCommand,
) -> Result<EditorStatusSnapshot, String> {
    let mut guard = state.editor.lock();
    let sess = guard.as_mut().ok_or_else(|| "请先打开视频".to_string())?;
    sess.apply(command);
    Ok(sess.status())
}

#[tauri::command]
fn editor_undo_redo(
    state: State<'_, AppState>,
    is_redo: bool,
) -> Result<EditorStatusSnapshot, String> {
    let mut guard = state.editor.lock();
    let sess = guard.as_mut().ok_or_else(|| "请先打开视频".to_string())?;
    if is_redo {
        sess.redo();
    } else {
        sess.undo();
    }
    Ok(sess.status())
}

#[tauri::command]
fn editor_export(
    state: State<'_, AppState>,
    preset_id: String,
    export_srt: bool,
) -> Result<ExportReport, String> {
    let guard = state.editor.lock();
    let sess = guard.as_ref().ok_or_else(|| "请先打开视频".to_string())?;
    let mut spec = CapCutPresetCatalog::by_id(&preset_id)
        .map(|p| p.export)
        .ok_or_else(|| format!("未知预设: {preset_id}"))?;
    spec.export_captions_sidecar = export_srt;

    let out_dir = state.workspace_dir.join("exports");
    let _ = std::fs::create_dir_all(&out_dir);
    let out_path = out_dir.join(format!(
        "export_{}.{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        spec.container.extension()
    ));
    sess.export(&out_path, Some(&spec))
        .map_err(|e| format!("{e:#}"))
}

// ============================================================================
// Multi-tier Cache, Distributed Storage & Benchmark IPC
// ============================================================================

#[tauri::command]
fn storage_overview(state: State<'_, AppState>, clear_cache: bool) -> Result<Value, String> {
    let cache = TieredCacheManager::open(
        state.workspace_dir.join("frame-cache"),
        16 * 1024 * 1024,
        1024 * 1024 * 1024,
    )
    .map_err(|e| format!("{e:#}"))?;
    let mut proxies = ProxyManager::open(state.workspace_dir.join("proxies"))
        .map_err(|e| format!("{e:#}"))?;
    if clear_cache {
        cache.clear_all().map_err(|e| format!("{e:#}"))?;
        proxies.clear_all().map_err(|e| format!("{e:#}"))?;
    }
    let local = LocalFsBackend::open(
        "local-primary",
        state.workspace_dir.join("distributed-store"),
    )
    .map_err(|e| format!("{e:#}"))?;
    let manifests = local.list_manifests().unwrap_or_default();
    let lan_url = state.lan_server.lock().as_ref().map(|s| s.base_url());

    Ok(json!({
        "frameCache": cache.stats(),
        "proxyCache": proxies.stats(),
        "manifests": manifests,
        "lanPeerUrl": lan_url,
        "memory": sample_process_memory(),
    }))
}

#[tauri::command]
fn storage_toggle_lan_node(
    state: State<'_, AppState>,
    bind_addr: String,
    start: bool,
) -> Result<Value, String> {
    let mut guard = state.lan_server.lock();
    if start {
        let srv = LanPeerServer::start(&bind_addr, state.workspace_dir.join("lan-peer-node"))
            .map_err(|e| format!("{e:#}"))?;
        let url = srv.base_url();
        *guard = Some(srv);
        Ok(json!({ "running": true, "url": url }))
    } else {
        *guard = None;
        Ok(json!({ "running": false, "url": null }))
    }
}

#[tauri::command]
fn storage_sync_file(
    state: State<'_, AppState>,
    file_path: String,
    peer_url: Option<String>,
) -> Result<Value, String> {
    let local = Arc::new(
        LocalFsBackend::open(
            "local-primary",
            state.workspace_dir.join("distributed-store"),
        )
        .map_err(|e| format!("{e:#}"))?,
    );
    let mut eng = DistributedStorageEngine::new(local);
    if let Some(url) = peer_url.filter(|u| !u.trim().is_empty()) {
        let peer = LanPeerBackend::new("lan-peer", url.trim()).map_err(|e| format!("{e:#}"))?;
        eng.add_remote(Arc::new(peer));
    }
    let (manifest, sync) = eng
        .put_file(&file_path, "video", true, vec!["studio".into()])
        .map_err(|e| format!("{e:#}"))?;
    Ok(json!({ "manifest": manifest, "syncReport": sync }))
}

#[tauri::command]
fn storage_gc(state: State<'_, AppState>) -> Result<Value, String> {
    let local = Arc::new(
        LocalFsBackend::open(
            "local-primary",
            state.workspace_dir.join("distributed-store"),
        )
        .map_err(|e| format!("{e:#}"))?,
    );
    let eng = DistributedStorageEngine::new(local);
    let rep = eng.garbage_collect_local().map_err(|e| format!("{e:#}"))?;
    Ok(serde_json::to_value(rep).map_err(|e| e.to_string())?)
}

#[tauri::command]
fn run_studio_benchmark(state: State<'_, AppState>) -> Result<BenchmarkReport, String> {
    let dir = state.workspace_dir.join("bench-run");
    let res = run_benchmark_suite(&dir).map_err(|e| format!("{e:#}"));
    let _ = std::fs::remove_dir_all(&dir);
    res
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            get_system_status,
            list_capcut_presets,
            solve_recording_plan,
            start_screen_recording,
            stop_screen_recording,
            snip_list_windows,
            snip_capture,
            snip_add_annotation,
            snip_undo_redo,
            snip_pick_color,
            snip_copy_or_save,
            editor_open_video,
            editor_ensure_proxy,
            editor_toggle_proxy,
            editor_preview_frame,
            editor_apply_command,
            editor_undo_redo,
            editor_export,
            storage_overview,
            storage_toggle_lan_node,
            storage_sync_file,
            storage_gc,
            run_studio_benchmark,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Recordly-RS Tauri application");
}

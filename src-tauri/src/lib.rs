//! Tauri v2 Rust backend for Recordly-RS.
//!
//! Powers BOTH:
//! 1. Recordly 2.0's complete native React UI (via `src/lib/tauriBridge.ts` -> `window.electronAPI`),
//!    including zero-copy local HTTP Range media streaming, project library CRUD, recording library,
//!    thumbnails, cursor telemetry, capture sources, native file picker, and persistent settings.
//! 2. Recordly-RS Rust Pro features: GPU-accelerated CapCut/剪映 screen recording with memory &
//!    bitrate budgets, Snipaste full screenshot/annotation/color-picker/native-pin suite, GPU edit
//!    proxy generator + auto original-swap export, multi-tier L1/L2 mmap cache, and content-addressed
//!    distributed storage.

mod media_server;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use image::{ImageFormat, RgbaImage};
use media_server::LocalMediaServer;
use parking_lot::Mutex;
use recordly_cache::{
    DistributedStorageEngine, LanPeerBackend, LanPeerServer, LocalFsBackend, StorageBackend,
    TieredCacheManager,
};
use recordly_capture::{
    ActiveRecordingSession, CaptureTarget, RecordingResult, RecordingStartOptions,
    primary_screen_dimensions, start_recording,
};
use recordly_core::hardware::{
    HardwareCapabilities, configure_background_command, detect_hardware,
};
use recordly_core::project::{CursorSample, RecordlyProject};
use recordly_core::recording_budget::{RecordingBudgetConfig, ResolvedRecordingPlan};
use recordly_core::specs::{
    AspectRatioPreset, BitrateTier, CapCutPreset, CapCutPresetCatalog, ColorSpace, ContainerFormat,
    FrameRate, HardwareAccelPreference, RecordingSpec, ResolutionPreset, VideoCodec,
};
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_core::timeline::TimelineCommand;
use recordly_editor::{
    BenchmarkReport, EditorSession, EditorStatusSnapshot, ExportReport, decode_preview_frame_cached,
    export_project, run_benchmark_suite,
};
use recordly_proxy::{
    ProxyCodec, ProxyManager, ProxyOptions, ProxyQualityPreset, ProxyRecord, probe_media,
};
use recordly_snip::{
    AnnotationCanvas, AnnotationShape, DetectedWindow, PickedColor, PinManager, PinTransform,
    ScreenRect, SnipHistory, capture_display, capture_full_desktop, capture_screen_rect,
    detect_windows, enumerate_displays, pick_color_from_image, run_native_pin_window,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tauri::State;

pub struct AppState {
    workspace_dir: PathBuf,
    recordings_dir: PathBuf,
    projects_dir: PathBuf,
    settings_path: PathBuf,
    settings: Mutex<Map<String, Value>>,
    current_video_path: Mutex<Option<String>>,
    current_project_path: Mutex<Option<String>>,
    selected_source: Mutex<Option<Value>>,
    media_server: LocalMediaServer,
    frame_cache: TieredCacheManager,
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
        let recordings_dir = workspace_dir.join("recordings");
        let projects_dir = workspace_dir.join("projects");
        let settings_path = workspace_dir.join("settings.json");

        let _ = std::fs::create_dir_all(&recordings_dir);
        let _ = std::fs::create_dir_all(&projects_dir);

        let settings = std::fs::read_to_string(&settings_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok())
            .unwrap_or_default();

        let media_server =
            LocalMediaServer::start().expect("failed to start local HTTP Range media server");
        let frame_cache = TieredCacheManager::open(
            workspace_dir.join("frame-cache"),
            16 * 1024 * 1024,
            1024 * 1024 * 1024,
        )
        .expect("failed to open tiered frame cache");

        Self {
            workspace_dir,
            recordings_dir,
            projects_dir,
            settings_path,
            settings: Mutex::new(settings),
            current_video_path: Mutex::new(None),
            current_project_path: Mutex::new(None),
            selected_source: Mutex::new(None),
            media_server,
            frame_cache,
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

    fn persist_settings_locked(&self, map: &Map<String, Value>) {
        if let Ok(bytes) = serde_json::to_vec_pretty(map) {
            let tmp = self.settings_path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &self.settings_path);
            }
        }
    }
}

fn encode_rgba_data_url(img: &RgbaImage) -> Result<String, String> {
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", BASE64.encode(&buf)))
}

fn file_epoch_ms(meta: &std::fs::Metadata, created: bool) -> u64 {
    let st = if created {
        meta.created().or_else(|_| meta.modified())
    } else {
        meta.modified().or_else(|_| meta.created())
    };
    st.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim_matches(['.', ' ']);
    if trimmed.is_empty() {
        "Untitled Project".into()
    } else {
        trimmed.to_string()
    }
}

// ============================================================================
// Core Recordly 2.0 Desktop Bridge IPC Commands
// ============================================================================

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemStatus {
    version: String,
    workspace_dir: String,
    recordings_dir: String,
    projects_dir: String,
    hardware: HardwareCapabilities,
    displays: Vec<recordly_snip::DisplayInfo>,
    memory: MemorySnapshot,
    recording_active: bool,
    recording_elapsed_sec: f64,
    recording_backend: Option<String>,
    recording_encoder: Option<String>,
    lan_peer_url: Option<String>,
}

#[tauri::command]
fn get_system_status(state: State<'_, AppState>) -> SystemStatus {
    let mut rec_guard = state.active_recording.lock();
    let (recording_active, recording_elapsed_sec, recording_backend, recording_encoder) =
        if let Some(sess) = rec_guard.as_mut() {
            if sess.is_alive() {
                (
                    true,
                    sess.elapsed_sec(),
                    Some(sess.capture_backend().to_string()),
                    Some(sess.encoder_used().to_string()),
                )
            } else {
                (false, 0.0, None, None)
            }
        } else {
            (false, 0.0, None, None)
        };

    SystemStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        workspace_dir: state.workspace_dir.to_string_lossy().to_string(),
        recordings_dir: state.recordings_dir.to_string_lossy().to_string(),
        projects_dir: state.projects_dir.to_string_lossy().to_string(),
        hardware: state.hw.clone(),
        displays: enumerate_displays(),
        memory: sample_process_memory(),
        recording_active,
        recording_elapsed_sec,
        recording_backend,
        recording_encoder,
        lan_peer_url: state.lan_server.lock().as_ref().map(|s| s.base_url()),
    }
}

#[tauri::command]
fn get_local_media_url(state: State<'_, AppState>, path: String) -> Result<Value, String> {
    if path.starts_with("http://") || path.starts_with("https://") || path.starts_with("data:") {
        return Ok(json!({ "success": true, "url": path }));
    }
    let url = state.media_server.media_url_for(&path);
    Ok(json!({ "success": true, "url": url }))
}

#[tauri::command]
fn settings_get_all(state: State<'_, AppState>) -> Map<String, Value> {
    state.settings.lock().clone()
}

#[tauri::command]
fn settings_set(state: State<'_, AppState>, key: String, value: Value) -> bool {
    let mut g = state.settings.lock();
    if value.is_null() {
        g.remove(&key);
    } else {
        g.insert(key, value);
    }
    state.persist_settings_locked(&g);
    true
}

#[tauri::command]
fn set_current_video_path(state: State<'_, AppState>, path: Option<String>) -> Value {
    *state.current_video_path.lock() = path;
    json!({ "success": true })
}

#[tauri::command]
fn get_current_video_path(state: State<'_, AppState>) -> Value {
    let p = state.current_video_path.lock().clone();
    match p {
        Some(path) => json!({ "success": true, "path": path }),
        None => json!({ "success": false, "error": "No current video" }),
    }
}

#[tauri::command]
fn list_project_files(state: State<'_, AppState>) -> Result<Value, String> {
    let current = state.current_project_path.lock().clone();
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&state.projects_dir).map_err(|e| e.to_string())?;
    for item in rd.flatten() {
        let p = item.path();
        if p.extension().and_then(|e| e.to_str()) != Some("recordly") {
            continue;
        }
        let Ok(meta) = item.metadata() else { continue };
        let path_str = p.to_string_lossy().to_string();
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled")
            .to_string();
        let thumb_candidate = p.with_extension("thumb.jpg");
        let thumbnail_path = if thumb_candidate.is_file() {
            Some(
                state
                    .media_server
                    .media_url_for(&thumb_candidate.to_string_lossy()),
            )
        } else {
            None
        };
        entries.push(json!({
            "path": path_str,
            "name": name,
            "createdAt": file_epoch_ms(&meta, true),
            "updatedAt": file_epoch_ms(&meta, false),
            "thumbnailPath": thumbnail_path,
            "isCurrent": current.as_deref() == Some(p.to_string_lossy().as_ref()),
            "isInProjectsDirectory": true,
        }));
    }
    entries.sort_by(|a, b| {
        b["updatedAt"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["updatedAt"].as_u64().unwrap_or(0))
    });
    Ok(json!({ "success": true, "projects": entries, "entries": entries }))
}

#[tauri::command]
fn list_recordings(state: State<'_, AppState>) -> Result<Value, String> {
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&state.recordings_dir).map_err(|e| e.to_string())?;
    for item in rd.flatten() {
        let p = item.path();
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase());
        if !matches!(ext.as_deref(), Some("mp4" | "mov" | "mkv" | "webm")) {
            continue;
        }
        let Ok(meta) = item.metadata() else { continue };
        if meta.len() == 0 {
            continue;
        }
        let path_str = p.to_string_lossy().to_string();
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("recording.mp4")
            .to_string();
        let created = file_epoch_ms(&meta, true);
        let url = state.media_server.media_url_for(&path_str);
        entries.push(json!({
            "path": path_str,
            "name": name,
            "createdAt": created,
            "fileCreatedAt": created,
            "bytes": meta.len(),
            "url": url,
        }));
    }
    entries.sort_by(|a, b| {
        b["createdAt"]
            .as_u64()
            .unwrap_or(0)
            .cmp(&a["createdAt"].as_u64().unwrap_or(0))
    });
    Ok(json!({ "success": true, "value": entries, "recordings": entries, "entries": entries }))
}

#[tauri::command]
fn get_recording_thumbnail(state: State<'_, AppState>, video_path: String) -> Result<Value, String> {
    let p = Path::new(&video_path);
    if !p.is_file() {
        return Ok(json!({ "success": false, "error": "Recording file not found" }));
    }
    match decode_preview_frame_cached(p, 500, 360, &state.frame_cache) {
        Ok(frame) => {
            let data_url = format!("data:image/jpeg;base64,{}", BASE64.encode(&frame.jpeg_bytes));
            Ok(json!({ "success": true, "thumbnail": data_url, "dataUrl": data_url }))
        }
        Err(e) => Ok(json!({ "success": false, "error": format!("{e:#}") })),
    }
}

#[tauri::command]
fn create_project_file(
    state: State<'_, AppState>,
    data: Value,
    name: Option<String>,
) -> Result<Value, String> {
    let base_name = sanitize_filename(name.as_deref().unwrap_or("Untitled Project"));
    let mut dest = state.projects_dir.join(format!("{base_name}.recordly"));
    let mut suffix = 2u32;
    while dest.exists() {
        dest = state
            .projects_dir
            .join(format!("{base_name} ({suffix}).recordly"));
        suffix += 1;
    }
    let project_id = data
        .get("projectId")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut payload = data;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("projectId".into(), json!(project_id));
    }
    let tmp = dest.with_extension("recordly.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    let path_str = dest.to_string_lossy().to_string();
    *state.current_project_path.lock() = Some(path_str.clone());
    Ok(json!({ "success": true, "path": path_str, "projectId": project_id }))
}

#[tauri::command]
fn save_project_file(
    state: State<'_, AppState>,
    data: Value,
    name: Option<String>,
    project_path: Option<String>,
    thumbnail: Option<String>,
) -> Result<Value, String> {
    let dest = if let Some(p) = project_path.filter(|s| !s.trim().is_empty()) {
        PathBuf::from(p)
    } else {
        let base_name = sanitize_filename(name.as_deref().unwrap_or("Untitled Project"));
        state.projects_dir.join(format!("{base_name}.recordly"))
    };
    if let Some(parent) = dest.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = dest.with_extension("recordly.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;

    if let Some(data_url) = thumbnail {
        if let Some((_, b64)) = data_url.split_once("base64,") {
            if let Ok(bytes) = BASE64.decode(b64) {
                let thumb_path = dest.with_extension("thumb.jpg");
                let _ = std::fs::write(thumb_path, bytes);
            }
        }
    }

    let path_str = dest.to_string_lossy().to_string();
    *state.current_project_path.lock() = Some(path_str.clone());
    let project_id = data
        .get("projectId")
        .and_then(|v| v.as_str())
        .unwrap_or("project");
    Ok(json!({ "success": true, "path": path_str, "projectId": project_id }))
}

#[tauri::command]
fn load_project_file(state: State<'_, AppState>, path: Option<String>) -> Result<Value, String> {
    let target = path.or_else(|| state.current_project_path.lock().clone());
    let Some(target_path) = target else {
        return Ok(json!({ "success": false, "error": "No project path" }));
    };
    let raw = match std::fs::read_to_string(&target_path) {
        Ok(s) => s,
        Err(e) => return Ok(json!({ "success": false, "error": e.to_string() })),
    };
    let parsed: Value =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    *state.current_project_path.lock() = Some(target_path.clone());
    if let Some(vp) = parsed.get("videoPath").and_then(|v| v.as_str()) {
        *state.current_video_path.lock() = Some(vp.to_string());
    }
    Ok(json!({ "success": true, "project": parsed, "filePath": target_path }))
}

#[tauri::command]
fn rename_project_file(
    state: State<'_, AppState>,
    path: String,
    new_name: String,
) -> Result<Value, String> {
    let src = PathBuf::from(&path);
    let parent = src.parent().unwrap_or(&state.projects_dir);
    let clean = sanitize_filename(&new_name);
    let dst = parent.join(format!("{clean}.recordly"));
    if src != dst {
        std::fs::rename(&src, &dst).map_err(|e| e.to_string())?;
        let old_thumb = src.with_extension("thumb.jpg");
        if old_thumb.is_file() {
            let _ = std::fs::rename(old_thumb, dst.with_extension("thumb.jpg"));
        }
    }
    let dst_str = dst.to_string_lossy().to_string();
    let mut cur = state.current_project_path.lock();
    if cur.as_deref() == Some(path.as_str()) {
        *cur = Some(dst_str.clone());
    }
    Ok(json!({ "success": true, "path": dst_str }))
}

#[tauri::command]
fn trash_project_files(state: State<'_, AppState>, paths: Vec<String>) -> Value {
    let mut deleted = Vec::new();
    let mut errors = Vec::new();
    let mut cur = state.current_project_path.lock();
    for p in paths {
        let pb = PathBuf::from(&p);
        match std::fs::remove_file(&pb) {
            Ok(()) => {
                let _ = std::fs::remove_file(pb.with_extension("thumb.jpg"));
                if cur.as_deref() == Some(p.as_str()) {
                    *cur = None;
                }
                deleted.push(p);
            }
            Err(e) => errors.push(json!({ "path": p, "error": e.to_string() })),
        }
    }
    json!({ "success": true, "deleted": deleted, "errors": errors })
}

#[tauri::command]
fn get_cursor_telemetry(video_path: Option<String>, state: State<'_, AppState>) -> Value {
    let target = video_path.or_else(|| state.current_video_path.lock().clone());
    let Some(vp) = target else {
        return json!({ "success": true, "samples": [] });
    };
    let cursor_path = PathBuf::from(&vp).with_extension("cursor.json");
    let Ok(raw) = std::fs::read_to_string(&cursor_path) else {
        return json!({ "success": true, "samples": [] });
    };
    let Ok(samples) = serde_json::from_str::<Vec<CursorSample>>(&raw) else {
        return json!({ "success": true, "samples": [] });
    };

    // Convert Rust CursorSample -> Recordly 2.0 CursorTelemetryPoint format!
    let mut points = Vec::with_capacity(samples.len());
    let mut prev_left = false;
    let mut prev_right = false;
    for s in samples {
        let (interaction, btn) = if s.left_down && !prev_left {
            (Some("click"), Some(1))
        } else if !s.left_down && prev_left {
            (Some("mouseup"), Some(1))
        } else if s.right_down && !prev_right {
            (Some("right-click"), Some(2))
        } else {
            (Some("move"), None)
        };
        prev_left = s.left_down;
        prev_right = s.right_down;

        let mut pt = json!({
            "timeMs": s.time_ms,
            "cx": s.x,
            "cy": s.y,
            "cursorVisible": true,
            "interactionType": interaction,
        });
        if let Some(b) = btn {
            pt["mouseButton"] = json!(b);
        }
        points.push(pt);
    }
    json!({ "success": true, "samples": points })
}

#[tauri::command]
fn probe_native_video(video_path: String) -> Value {
    match probe_media(&video_path) {
        Ok(m) => json!({
            "success": true,
            "width": m.width,
            "height": m.height,
            "duration": (m.duration_ms as f64) / 1000.0,
            "frameRate": m.fps,
            "frameRateSource": "metadata",
            "codec": m.video_codec,
            "hasAudio": m.has_audio,
            "audioCodec": m.audio_codec,
            "audioSampleRate": m.audio_sample_rate,
        }),
        Err(e) => json!({ "success": false, "error": format!("{e:#}") }),
    }
}

#[tauri::command]
fn list_capture_sources() -> Vec<Value> {
    let mut sources = Vec::new();
    for disp in enumerate_displays() {
        sources.push(json!({
            "id": format!("screen:{}:0", disp.index),
            "name": if disp.is_primary { format!("Primary Display ({}×{})", disp.bounds.width, disp.bounds.height) } else { format!("Display {} ({}×{})", disp.index + 1, disp.bounds.width, disp.bounds.height) },
            "display_id": disp.index.to_string(),
            "thumbnail": "",
            "kind": "screen",
            "bounds": disp.bounds,
        }));
    }
    for win in detect_windows(false)
        .into_iter()
        .filter(|w| !w.title.trim().is_empty())
        .take(20)
    {
        sources.push(json!({
            "id": format!("window:{}:0", win.hwnd),
            "name": win.title,
            "windowTitle": win.title,
            "thumbnail": "",
            "kind": "window",
            "bounds": win.bounds,
        }));
    }
    sources
}

#[tauri::command]
fn select_capture_source(state: State<'_, AppState>, source: Value) -> Value {
    *state.selected_source.lock() = Some(source.clone());
    json!({ "success": true, "source": source })
}

#[tauri::command]
fn get_selected_capture_source(state: State<'_, AppState>) -> Value {
    if let Some(src) = state.selected_source.lock().clone() {
        return src;
    }
    list_capture_sources()
        .into_iter()
        .next()
        .unwrap_or_else(|| json!({ "id": "screen:0:0", "name": "Primary Display", "display_id": "0", "thumbnail": "" }))
}

#[tauri::command]
fn open_path_in_explorer(path: String) -> Value {
    let pb = PathBuf::from(&path);
    let dir = if pb.is_file() {
        pb.parent().unwrap_or(&pb).to_path_buf()
    } else {
        pb
    };
    #[cfg(windows)]
    {
        let _ = Command::new("explorer.exe").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(&dir).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(&dir).spawn();
    }
    json!({ "success": true })
}

#[tauri::command]
fn open_external_url(url: String) -> Value {
    #[cfg(windows)]
    {
        let mut c = Command::new("cmd");
        configure_background_command(&mut c).args(["/C", "start", "", &url]);
        let _ = c.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(&url).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("xdg-open").arg(&url).spawn();
    }
    json!({ "success": true })
}

#[tauri::command]
fn pick_local_video_file() -> Value {
    #[cfg(windows)]
    {
        let script = r#"Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Filter = 'Video Files (*.mp4;*.mov;*.mkv;*.webm)|*.mp4;*.mov;*.mkv;*.webm|All Files (*.*)|*.*'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }"#;
        let mut cmd = Command::new("powershell");
        configure_background_command(&mut cmd).args([
            "-NoProfile",
            "-STA",
            "-Command",
            script,
        ]);
        if let Ok(out) = cmd.output() {
            let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !chosen.is_empty() && Path::new(&chosen).is_file() {
                return json!({ "success": true, "path": chosen, "canceled": false });
            }
        }
    }
    json!({ "success": false, "canceled": true })
}

// ============================================================================
// CapCut-Aligned Recording, Snipaste, Proxy, Export & Distributed Storage IPC
// ============================================================================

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
    window_title: Option<String>,
    region: Option<ScreenRect>,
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
    if let Some(existing) = guard.as_mut() {
        if existing.is_alive() {
            return Err("录制已在进行中".into());
        }
        *guard = None;
    }

    let (spec, budget) = build_spec_from_req(&req);
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let _ = std::fs::create_dir_all(&state.recordings_dir);
    let out_path = state
        .recordings_dir
        .join(format!("recordly_{ts}.{}", spec.container.extension()));

    let target = if let Some(r) = req.region {
        CaptureTarget::Region {
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        }
    } else if let Some(title) = req.window_title.filter(|t| !t.trim().is_empty()) {
        CaptureTarget::WindowTitle { title }
    } else {
        CaptureTarget::PrimaryScreen
    };

    let sess = start_recording(RecordingStartOptions {
        target,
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
        "captureBackend": sess.capture_backend(),
        "encoder": sess.encoder_used(),
        "plan": sess.plan(),
    });
    *guard = Some(sess);
    Ok(info)
}

#[tauri::command]
fn stop_screen_recording(state: State<'_, AppState>) -> Result<Value, String> {
    let sess = state
        .active_recording
        .lock()
        .take()
        .ok_or_else(|| "当前没有正在进行的录制".to_string())?;
    let res: RecordingResult = sess.stop().map_err(|e| format!("{e:#}"))?;
    *state.current_video_path.lock() = Some(res.output_path.clone());
    let media_url = state.media_server.media_url_for(&res.output_path);
    Ok(json!({
        "result": res,
        "mediaUrl": media_url,
    }))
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
// Proxy Media, Rust CapCut Export, Cache & Distributed Storage IPC
// ============================================================================

#[tauri::command]
fn ensure_proxy_for_video(
    state: State<'_, AppState>,
    video_path: String,
    quality: String,
    all_intra: bool,
) -> Result<Value, String> {
    let q = match quality.as_str() {
        "360p" => ProxyQualityPreset::UltraLight360p,
        "720p" => ProxyQualityPreset::Balanced720p,
        "1080p" => ProxyQualityPreset::Sharp1080p,
        _ => ProxyQualityPreset::FastEdit540p,
    };
    let mut mgr = ProxyManager::open(state.workspace_dir.join("proxies"))
        .map_err(|e| format!("{e:#}"))?;
    let rec: ProxyRecord = mgr
        .ensure_proxy(
            &video_path,
            &ProxyOptions {
                quality: q,
                codec: ProxyCodec::H264Fast,
                all_intra,
                ..Default::default()
            },
        )
        .map_err(|e| format!("{e:#}"))?;
    let proxy_url = state.media_server.media_url_for(&rec.proxy_path);
    let original_url = state.media_server.media_url_for(&video_path);
    Ok(json!({
        "proxy": rec,
        "proxyUrl": proxy_url,
        "originalUrl": original_url,
    }))
}

#[tauri::command]
fn export_video_capcut_rust(
    state: State<'_, AppState>,
    video_path: String,
    preset_id: String,
    export_srt: bool,
    project_override: Option<Value>,
) -> Result<ExportReport, String> {
    let mut project = if let Some(val) = project_override {
        serde_json::from_value::<RecordlyProject>(val).unwrap_or_else(|_| RecordlyProject::new(&video_path))
    } else {
        RecordlyProject::new(&video_path)
    };
    // Always guarantee full-res original video path is used for export!
    project.video_path = video_path;
    let mut spec = CapCutPresetCatalog::by_id(&preset_id)
        .map(|p| p.export)
        .ok_or_else(|| format!("未知剪映预设: {preset_id}"))?;
    spec.export_captions_sidecar = export_srt;

    let out_dir = state.workspace_dir.join("exports");
    let _ = std::fs::create_dir_all(&out_dir);
    let out_path = out_dir.join(format!(
        "recordly_export_{}.{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S"),
        spec.container.extension()
    ));
    export_project(&project, &out_path, Some(&spec)).map_err(|e| format!("{e:#}"))
}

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
fn storage_overview(state: State<'_, AppState>, clear_cache: bool) -> Result<Value, String> {
    let mut proxies = ProxyManager::open(state.workspace_dir.join("proxies"))
        .map_err(|e| format!("{e:#}"))?;
    if clear_cache {
        state.frame_cache.clear_all().map_err(|e| format!("{e:#}"))?;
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
        "frameCache": state.frame_cache.stats(),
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

#[allow(dead_code)]
fn _unused_map_hint() -> HashMap<String, String> {
    HashMap::new()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            get_system_status,
            get_local_media_url,
            settings_get_all,
            settings_set,
            set_current_video_path,
            get_current_video_path,
            list_project_files,
            list_recordings,
            get_recording_thumbnail,
            create_project_file,
            save_project_file,
            load_project_file,
            rename_project_file,
            trash_project_files,
            get_cursor_telemetry,
            probe_native_video,
            list_capture_sources,
            select_capture_source,
            get_selected_capture_source,
            open_path_in_explorer,
            open_external_url,
            pick_local_video_file,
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
            ensure_proxy_for_video,
            export_video_capcut_rust,
            editor_open_video,
            editor_apply_command,
            storage_overview,
            storage_toggle_lan_node,
            storage_sync_file,
            storage_gc,
            run_studio_benchmark,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Recordly-RS Tauri application");
}

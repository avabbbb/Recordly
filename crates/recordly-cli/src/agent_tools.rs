//! External AI Agent Tool Registry, multi-ecosystem schema exporter (MCP / OpenAI / Anthropic /
//! Gemini), and unified JSON dispatcher for Recordly-RS.

use anyhow::{Context, Result, bail};
use recordly_cache::{
    DistributedStorageEngine, LanPeerBackend, LocalFsBackend, S3BackendConfig,
    S3CompatibleBackend, TieredCacheManager, WebDavBackend, WebDavBackendConfig,
};
use recordly_capture::{
    CaptureTarget, RecordingStartOptions, primary_screen_dimensions, record_fixed_duration,
};
use recordly_core::hardware::detect_hardware;
use recordly_core::project::RecordlyProject;
use recordly_core::recording_budget::{RecordingBudgetConfig, ResolvedRecordingPlan};
use recordly_core::specs::{CapCutPresetCatalog, RecordingSpec};
use recordly_core::telemetry::sample_process_memory;
use recordly_core::timeline::TimelineCommand;
use recordly_editor::{EditorSession, export_project, run_benchmark_suite};
use recordly_proxy::{ProxyCodec, ProxyManager, ProxyOptions, ProxyQualityPreset, probe_media};
use recordly_snip::{
    AnnotationCanvas, AnnotationShape, PinManager, PinTransform, ScreenRect, ScrollStitchConfig,
    capture_display, capture_full_desktop, capture_screen_rect, create_synthetic_frame,
    detect_windows, enumerate_displays, extract_magnifier_patch, pick_color_at_screen,
    pick_color_from_image, run_native_pin_window, stitch_vertical_scroll,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaFormat {
    Mcp,
    OpenAi,
    Anthropic,
    Gemini,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

pub fn default_workspace_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RecordlyRS")
}

/// Complete catalog of 18 Agent Tools exposing every Recordly capability cleanly.
pub fn tool_catalog() -> Vec<ToolDescriptor> {
    vec![
        ToolDescriptor {
            name: "recordly_doctor".into(),
            description: "Inspect system FFmpeg/FFprobe binaries, GPU hardware encoders (NVENC/QSV/AMF/VT), attached displays, CPU cores, and current Recordly native RSS memory.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        },
        ToolDescriptor {
            name: "recordly_presets_list".into(),
            description: "List all CapCut / 剪映 latest-aligned recording and export presets (resolutions 480p..4K, 16:9/9:16/3:4/1:1, 24..60fps, H.264/HEVC/AV1/ProRes, SDR/HDR10, GIF).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "category": { "type": "string", "description": "Optional filter: recording | general | high-res | social | pro | gif" }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_recording_plan".into(),
            description: "Compute an exact memory-bounded and bitrate-bounded recording plan (MB/min, GB/hr, GOP keyframes, VBV maxrate, ring buffer frames) before recording.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "presetId": { "type": "string", "default": "capcut-compact-edit" },
                    "memoryLimitMb": { "type": "integer", "minimum": 8, "maximum": 2048 },
                    "videoBitrateKbps": { "type": "integer", "minimum": 250, "maximum": 250000 },
                    "targetMbPerMin": { "type": "number", "minimum": 1.0, "maximum": 1000.0 },
                    "keyframeIntervalSec": { "type": "number", "minimum": 0.1, "maximum": 10.0, "default": 1.0 },
                    "sourceWidth": { "type": "integer", "default": 1920 },
                    "sourceHeight": { "type": "integer", "default": 1080 }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_record_screen".into(),
            description: "Record screen, region, window, or synthetic test pattern using CapCut specs with strict configurable memory MB cap, bitrate/MB-per-min cap, and edit-friendly GOP.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["outputPath"],
                "properties": {
                    "outputPath": { "type": "string" },
                    "presetId": { "type": "string", "default": "capcut-compact-edit" },
                    "durationSec": { "type": "number", "default": 5.0 },
                    "memoryLimitMb": { "type": "integer", "default": 48 },
                    "videoBitrateKbps": { "type": "integer" },
                    "targetMbPerMin": { "type": "number" },
                    "keyframeIntervalSec": { "type": "number", "default": 1.0 },
                    "region": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "windowTitle": { "type": "string" },
                    "synthetic": {
                        "type": "object",
                        "properties": {
                            "width": { "type": "integer", "default": 1280 },
                            "height": { "type": "integer", "default": 720 }
                        }
                    },
                    "audioDevice": { "type": "string" },
                    "captureCursorTelemetry": { "type": "boolean", "default": true }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_capture".into(),
            description: "Snipaste-grade fast native screenshot of primary display, specific display index, full multi-monitor desktop, or exact pixel rectangle; saves PNG and optionally copies to clipboard.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["outputPath"],
                "properties": {
                    "outputPath": { "type": "string" },
                    "mode": { "type": "string", "enum": ["display", "full", "region", "synthetic"], "default": "display" },
                    "displayIndex": { "type": "integer", "default": 0 },
                    "region": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "copyToClipboard": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_windows".into(),
            description: "Enumerate displays and Snipaste-detected visible windows (plus optional child UI elements) with exact screen rectangles for automated capture targeting.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "includeChildElements": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_color_pick".into(),
            description: "Snipaste pixel color picker & magnifier: returns RGB, HEX, HSL, HSV, CMYK, WCAG contrast color, and optional magnifier pixel grid from live screen or an image file.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["x", "y"],
                "properties": {
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "imagePath": { "type": "string", "description": "Optional image path; if omitted, samples live screen pixel." },
                    "magnifierRadius": { "type": "integer", "minimum": 1, "maximum": 16 }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_annotate".into(),
            description: "Apply Snipaste vector annotations (rectangle, ellipse, line, arrow, pencil, marker, mosaic, gaussian-blur, text, numbered-step, eraser) onto an image and flatten to PNG.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["inputPath", "outputPath", "shapes"],
                "properties": {
                    "inputPath": { "type": "string" },
                    "outputPath": { "type": "string" },
                    "shapes": { "type": "array", "items": { "type": "object" } },
                    "copyToClipboard": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_scroll_stitch".into(),
            description: "Stitch multiple vertically scrolled screenshot PNGs into one seamless long screenshot using overlap correlation alignment.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["inputPaths", "outputPath"],
                "properties": {
                    "inputPaths": { "type": "array", "items": { "type": "string" } },
                    "outputPath": { "type": "string" },
                    "ignoreTopHeaderPx": { "type": "integer", "default": 0 },
                    "ignoreRightMarginPx": { "type": "integer", "default": 24 }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_snip_pin".into(),
            description: "Pin an image (or current clipboard image) to a lightweight native always-on-top desktop pin window with opacity, zoom, rotation, flip, and click-through support.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "imagePath": { "type": "string" },
                    "fromClipboard": { "type": "boolean", "default": false },
                    "opacity": { "type": "number", "default": 1.0 },
                    "zoom": { "type": "number", "default": 1.0 },
                    "rotationQuarterTurns": { "type": "integer", "default": 0 },
                    "flipHorizontal": { "type": "boolean", "default": false },
                    "flipVertical": { "type": "boolean", "default": false },
                    "clickThrough": { "type": "boolean", "default": false },
                    "spawnWindow": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_proxy_create".into(),
            description: "Generate or cache-hit a lightweight edit proxy (360p/540p/720p/1080p, short-GOP or all-intra, H.264/MJPEG/ProRes Proxy) plus audio waveform peaks and thumbnail filmstrip.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["inputPath"],
                "properties": {
                    "inputPath": { "type": "string" },
                    "quality": { "type": "string", "enum": ["360p", "540p", "720p", "1080p"], "default": "540p" },
                    "codec": { "type": "string", "enum": ["h264", "mjpeg", "prores"], "default": "h264" },
                    "allIntra": { "type": "boolean", "default": false },
                    "filmstripCount": { "type": "integer", "default": 8 }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_media_probe".into(),
            description: "Inspect video/audio file metadata (resolution, FPS, duration, codec, bitrate, pixel format, audio tracks, file size).".into(),
            input_schema: json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_project_create".into(),
            description: "Create a Recordly 2.0-compatible project file (.recordly) from a video, optionally generating and attaching an edit proxy immediately.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["videoPath", "projectPath"],
                "properties": {
                    "videoPath": { "type": "string" },
                    "projectPath": { "type": "string" },
                    "withProxy": { "type": "boolean", "default": true },
                    "proxyQuality": { "type": "string", "enum": ["360p", "540p", "720p", "1080p"], "default": "540p" }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_project_edit".into(),
            description: "Apply a non-destructive timeline edit command (add-trim, remove-trim, add-zoom, add-speed, add-caption, add-annotation, set-wallpaper, set-aspect-ratio) to a .recordly project.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["projectPath", "command"],
                "properties": {
                    "projectPath": { "type": "string" },
                    "command": { "type": "object", "description": "Tagged TimelineCommand JSON object" }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_project_export".into(),
            description: "Export a .recordly project using any CapCut / 剪映 preset. Automatically swaps edit proxies back to full-res original media and selects Smart Stream Copy or GPU hardware encode.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["projectPath", "outputPath"],
                "properties": {
                    "projectPath": { "type": "string" },
                    "outputPath": { "type": "string" },
                    "presetId": { "type": "string" },
                    "exportCaptionsSidecar": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_cache_stats".into(),
            description: "Inspect or clear Recordly's multi-tier L1 RAM + L2 NVMe mmap frame cache and edit proxy cache.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "clear": { "type": "boolean", "default": false }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_storage_sync".into(),
            description: "Content-addressed distributed storage operations: put (chunk + BLAKE3 deduplicate + replicate to LAN/S3/WebDAV), fetch (verified restore), list manifests, or garbage-collect orphans.".into(),
            input_schema: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["put", "fetch", "list", "gc"] },
                    "filePath": { "type": "string" },
                    "manifestId": { "type": "string" },
                    "outputPath": { "type": "string" },
                    "mediaKind": { "type": "string", "default": "video" },
                    "lanPeerUrls": { "type": "array", "items": { "type": "string" } },
                    "s3": { "type": "object" },
                    "webdav": { "type": "object" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                }
            }),
        },
        ToolDescriptor {
            name: "recordly_benchmark".into(),
            description: "Run Recordly-RS real-hardware benchmark suite (timeline O(log N) throughput, L1/L2 mmap cache latency, Snipaste 1080p annotation & scroll-stitch, proxy transcode, smart-copy & CapCut GPU export, live OS RSS memory).".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "workDir": { "type": "string" }
                }
            }),
        },
    ]
}

/// Renders the tool catalog in the exact JSON Schema format expected by MCP, OpenAI, Anthropic, or Gemini.
pub fn export_schemas(format: SchemaFormat) -> Value {
    let tools = tool_catalog();
    match format {
        SchemaFormat::Mcp => json!({
            "protocol": "mcp",
            "version": "2024-11-05",
            "tools": tools
        }),
        SchemaFormat::OpenAi => {
            let list: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.input_schema
                        }
                    })
                })
                .collect();
            json!({ "tools": list })
        }
        SchemaFormat::Anthropic => {
            let list: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.input_schema
                    })
                })
                .collect();
            json!({ "tools": list })
        }
        SchemaFormat::Gemini => {
            let list: Vec<Value> = tools
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema
                    })
                })
                .collect();
            json!({ "functionDeclarations": list })
        }
    }
}

pub fn parse_proxy_quality(s: &str) -> ProxyQualityPreset {
    match s {
        "360p" => ProxyQualityPreset::UltraLight360p,
        "540p" => ProxyQualityPreset::FastEdit540p,
        "720p" => ProxyQualityPreset::Balanced720p,
        "1080p" => ProxyQualityPreset::Sharp1080p,
        _ => ProxyQualityPreset::FastEdit540p,
    }
}

pub fn parse_proxy_codec(s: &str) -> ProxyCodec {
    match s {
        "mjpeg" => ProxyCodec::MjpegIntra,
        "prores" => ProxyCodec::ProResProxy,
        _ => ProxyCodec::H264Fast,
    }
}

/// Executes any named Agent Tool with structured JSON arguments and returns structured JSON output.
pub fn dispatch_tool(name: &str, args: &Value, workspace_dir: &Path) -> Result<Value> {
    std::fs::create_dir_all(workspace_dir)?;

    match name {
        "recordly_doctor" => {
            let hw = detect_hardware();
            let displays = enumerate_displays();
            let mem = sample_process_memory();
            Ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "hardware": hw,
                "displays": displays,
                "processMemory": mem,
                "workspaceDir": workspace_dir,
            }))
        }
        "recordly_presets_list" => {
            let cat = args.get("category").and_then(|v| v.as_str());
            let presets: Vec<_> = CapCutPresetCatalog::all()
                .into_iter()
                .filter(|p| cat.map(|c| p.category == c).unwrap_or(true))
                .collect();
            Ok(json!({ "count": presets.len(), "presets": presets }))
        }
        "recordly_recording_plan" => {
            let preset_id = args
                .get("presetId")
                .and_then(|v| v.as_str())
                .unwrap_or("capcut-compact-edit");
            let spec: RecordingSpec = CapCutPresetCatalog::by_id(preset_id)
                .map(|p| p.recording)
                .unwrap_or_default();
            let (def_w, def_h) = primary_screen_dimensions();
            let src_w = args
                .get("sourceWidth")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .unwrap_or(def_w);
            let src_h = args
                .get("sourceHeight")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32)
                .unwrap_or(def_h);
            let budget = RecordingBudgetConfig {
                memory_limit_mb: args
                    .get("memoryLimitMb")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32)
                    .unwrap_or(spec.memory_limit_mb),
                video_bitrate_kbps: args
                    .get("videoBitrateKbps")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32),
                target_mb_per_min: args.get("targetMbPerMin").and_then(|v| v.as_f64()),
                max_file_size_mb: args.get("maxFileSizeMb").and_then(|v| v.as_u64()),
                keyframe_interval_sec: args
                    .get("keyframeIntervalSec")
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32)
                    .unwrap_or(spec.keyframe_interval_sec),
                vbv_headroom: 1.25,
            };
            let plan = ResolvedRecordingPlan::solve(&spec, Some(&budget), src_w, src_h);
            Ok(serde_json::to_value(plan)?)
        }
        "recordly_record_screen" => {
            let output_path = PathBuf::from(
                args.get("outputPath")
                    .and_then(|v| v.as_str())
                    .context("missing required argument: outputPath")?,
            );
            let preset_id = args
                .get("presetId")
                .and_then(|v| v.as_str())
                .unwrap_or("capcut-compact-edit");
            let spec = CapCutPresetCatalog::by_id(preset_id)
                .map(|p| p.recording)
                .unwrap_or_default();
            let target = if let Some(syn) = args.get("synthetic") {
                CaptureTarget::SyntheticTestPattern {
                    width: syn.get("width").and_then(|v| v.as_u64()).unwrap_or(1280) as u32,
                    height: syn.get("height").and_then(|v| v.as_u64()).unwrap_or(720) as u32,
                }
            } else if let Some(reg) = args.get("region") {
                CaptureTarget::Region {
                    x: reg.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    y: reg.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    width: reg.get("width").and_then(|v| v.as_u64()).unwrap_or(1280) as u32,
                    height: reg.get("height").and_then(|v| v.as_u64()).unwrap_or(720) as u32,
                }
            } else if let Some(title) = args.get("windowTitle").and_then(|v| v.as_str()) {
                CaptureTarget::WindowTitle {
                    title: title.to_string(),
                }
            } else {
                CaptureTarget::PrimaryScreen
            };
            let budget = RecordingBudgetConfig {
                memory_limit_mb: args
                    .get("memoryLimitMb")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32)
                    .unwrap_or(spec.memory_limit_mb),
                video_bitrate_kbps: args
                    .get("videoBitrateKbps")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32),
                target_mb_per_min: args.get("targetMbPerMin").and_then(|v| v.as_f64()),
                max_file_size_mb: args.get("maxFileSizeMb").and_then(|v| v.as_u64()),
                keyframe_interval_sec: args
                    .get("keyframeIntervalSec")
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32)
                    .unwrap_or(spec.keyframe_interval_sec),
                vbv_headroom: 1.25,
            };
            let res = record_fixed_duration(RecordingStartOptions {
                target,
                output_path,
                spec,
                budget: Some(budget),
                duration_sec: args.get("durationSec").and_then(|v| v.as_f64()).or(Some(5.0)),
                capture_cursor_telemetry: args
                    .get("captureCursorTelemetry")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                draw_mouse: true,
                audio_device: args
                    .get("audioDevice")
                    .and_then(|v| v.as_str())
                    .map(String::from),
            })?;
            Ok(serde_json::to_value(res)?)
        }
        "recordly_snip_capture" => {
            let out_path = PathBuf::from(
                args.get("outputPath")
                    .and_then(|v| v.as_str())
                    .context("missing outputPath")?,
            );
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("display");
            let (rect, img) = match mode {
                "full" => capture_full_desktop()?,
                "synthetic" => {
                    let r = args.get("region");
                    let w = r.and_then(|v| v.get("width")).and_then(|v| v.as_u64()).unwrap_or(640) as u32;
                    let h = r.and_then(|v| v.get("height")).and_then(|v| v.as_u64()).unwrap_or(480) as u32;
                    let rect = ScreenRect { x: 0, y: 0, width: w, height: h };
                    (rect, create_synthetic_frame(w, h, 42))
                }
                "region" => {
                    let r = args.get("region").context("missing region object")?;
                    let rect = ScreenRect {
                        x: r.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        y: r.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        width: r.get("width").and_then(|v| v.as_u64()).unwrap_or(640) as u32,
                        height: r.get("height").and_then(|v| v.as_u64()).unwrap_or(480) as u32,
                    };
                    (rect, capture_screen_rect(rect)?)
                }
                _ => {
                    let idx = args
                        .get("displayIndex")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as usize;
                    let (disp, img) = capture_display(idx)?;
                    (disp.bounds, img)
                }
            };
            img.save(&out_path)?;
            let copied = if args
                .get("copyToClipboard")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                PinManager::copy_image_to_clipboard(&img).is_ok()
            } else {
                false
            };
            Ok(json!({
                "outputPath": out_path,
                "region": rect,
                "width": img.width(),
                "height": img.height(),
                "fileSizeBytes": std::fs::metadata(&out_path)?.len(),
                "copiedToClipboard": copied,
            }))
        }
        "recordly_snip_windows" => {
            let include_children = args
                .get("includeChildElements")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let displays = enumerate_displays();
            let windows = detect_windows(include_children);
            Ok(json!({
                "displays": displays,
                "windowCount": windows.len(),
                "windows": windows,
            }))
        }
        "recordly_snip_color_pick" => {
            let x = args.get("x").and_then(|v| v.as_i64()).context("missing x")? as i32;
            let y = args.get("y").and_then(|v| v.as_i64()).context("missing y")? as i32;
            let radius = args.get("magnifierRadius").and_then(|v| v.as_u64());
            if let Some(img_path) = args.get("imagePath").and_then(|v| v.as_str()) {
                let img = image::open(img_path)?.to_rgba8();
                if let Some(r) = radius {
                    let patch = extract_magnifier_patch(&img, x, y, r as u32);
                    return Ok(serde_json::to_value(patch)?);
                }
                let color = pick_color_from_image(&img, x.max(0) as u32, y.max(0) as u32);
                Ok(serde_json::to_value(color)?)
            } else {
                let color = pick_color_at_screen(x, y)?;
                Ok(serde_json::to_value(color)?)
            }
        }
        "recordly_snip_annotate" => {
            let input_path = args
                .get("inputPath")
                .and_then(|v| v.as_str())
                .context("missing inputPath")?;
            let output_path = args
                .get("outputPath")
                .and_then(|v| v.as_str())
                .context("missing outputPath")?;
            let shapes: Vec<AnnotationShape> = serde_json::from_value(
                args.get("shapes")
                    .cloned()
                    .context("missing shapes array")?,
            )?;
            let base = image::open(input_path)?.to_rgba8();
            let mut canvas = AnnotationCanvas::new();
            for s in shapes {
                canvas.add(s);
            }
            let flattened = canvas.flatten(&base);
            if let Some(parent) = Path::new(output_path).parent() {
                std::fs::create_dir_all(parent)?;
            }
            flattened.save(output_path)?;
            if args
                .get("copyToClipboard")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let _ = PinManager::copy_image_to_clipboard(&flattened);
            }
            Ok(json!({
                "outputPath": output_path,
                "width": flattened.width(),
                "height": flattened.height(),
                "annotationCount": canvas.items().len(),
            }))
        }
        "recordly_snip_scroll_stitch" => {
            let inputs: Vec<String> = serde_json::from_value(
                args.get("inputPaths")
                    .cloned()
                    .context("missing inputPaths")?,
            )?;
            let output_path = args
                .get("outputPath")
                .and_then(|v| v.as_str())
                .context("missing outputPath")?;
            let mut frames = Vec::with_capacity(inputs.len());
            for p in &inputs {
                frames.push(image::open(p)?.to_rgba8());
            }
            let cfg = ScrollStitchConfig {
                ignore_top_header_px: args
                    .get("ignoreTopHeaderPx")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32,
                ignore_right_margin_px: args
                    .get("ignoreRightMarginPx")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(24) as u32,
                ..Default::default()
            };
            let (stitched, report) = stitch_vertical_scroll(&frames, &cfg)?;
            if let Some(parent) = Path::new(output_path).parent() {
                std::fs::create_dir_all(parent)?;
            }
            stitched.save(output_path)?;
            Ok(json!({
                "outputPath": output_path,
                "report": report,
            }))
        }
        "recordly_snip_pin" => {
            let mut mgr = PinManager::new(16);
            let transform = PinTransform {
                opacity: args.get("opacity").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                zoom: args.get("zoom").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                rotation_quarter_turns: args
                    .get("rotationQuarterTurns")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u8,
                flip_horizontal: args
                    .get("flipHorizontal")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                flip_vertical: args
                    .get("flipVertical")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                click_through: args
                    .get("clickThrough")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                ..Default::default()
            };
            let meta = if args
                .get("fromClipboard")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let m = mgr.pin_from_clipboard("default")?;
                mgr.update_transform(&m.id, |t| *t = transform)?
            } else {
                let p = args
                    .get("imagePath")
                    .and_then(|v| v.as_str())
                    .context("provide imagePath or fromClipboard=true")?;
                mgr.add_file_pin(p, "default", transform)?
            };

            if args
                .get("spawnWindow")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let img = mgr.get(&meta.id).unwrap().decode_transformed_image()?;
                run_native_pin_window(img, meta.transform, "Recordly Pin")?;
            }
            Ok(serde_json::to_value(meta)?)
        }
        "recordly_proxy_create" => {
            let input_path = args
                .get("inputPath")
                .and_then(|v| v.as_str())
                .context("missing inputPath")?;
            let opts = ProxyOptions {
                quality: parse_proxy_quality(
                    args.get("quality").and_then(|v| v.as_str()).unwrap_or("540p"),
                ),
                codec: parse_proxy_codec(
                    args.get("codec").and_then(|v| v.as_str()).unwrap_or("h264"),
                ),
                all_intra: args
                    .get("allIntra")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                generate_filmstrip_count: args
                    .get("filmstripCount")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(8) as u32,
                ..Default::default()
            };
            let mut mgr = ProxyManager::open(workspace_dir.join("proxies"))?;
            let rec = mgr.ensure_proxy(input_path, &opts)?;
            Ok(serde_json::to_value(rec)?)
        }
        "recordly_media_probe" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("missing path")?;
            let meta = probe_media(path)?;
            Ok(serde_json::to_value(meta)?)
        }
        "recordly_project_create" => {
            let video_path = args
                .get("videoPath")
                .and_then(|v| v.as_str())
                .context("missing videoPath")?;
            let project_path = PathBuf::from(
                args.get("projectPath")
                    .and_then(|v| v.as_str())
                    .context("missing projectPath")?,
            );
            let mut session = EditorSession::open_video(video_path, workspace_dir, 16, 1024)?;
            let proxy_rec = if args
                .get("withProxy")
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
            {
                let quality = parse_proxy_quality(
                    args.get("proxyQuality")
                        .and_then(|v| v.as_str())
                        .unwrap_or("540p"),
                );
                Some(session.ensure_proxy(&ProxyOptions {
                    quality,
                    ..Default::default()
                })?)
            } else {
                None
            };
            let saved = session.save(Some(&project_path))?;
            Ok(json!({
                "projectPath": saved,
                "status": session.status(),
                "proxy": proxy_rec,
            }))
        }
        "recordly_project_edit" => {
            let project_path = args
                .get("projectPath")
                .and_then(|v| v.as_str())
                .context("missing projectPath")?;
            let cmd: TimelineCommand = serde_json::from_value(
                args.get("command")
                    .cloned()
                    .context("missing command object")?,
            )?;
            let mut session =
                EditorSession::open_project_file(project_path, workspace_dir, 16, 1024)?;
            let applied = session.apply(cmd);
            session.save(None)?;
            Ok(json!({
                "applied": applied,
                "status": session.status(),
            }))
        }
        "recordly_project_export" => {
            let project_path = args
                .get("projectPath")
                .and_then(|v| v.as_str())
                .context("missing projectPath")?;
            let output_path = args
                .get("outputPath")
                .and_then(|v| v.as_str())
                .context("missing outputPath")?;
            let project = RecordlyProject::load(project_path)?;
            let mut spec = if let Some(pid) = args.get("presetId").and_then(|v| v.as_str()) {
                CapCutPresetCatalog::by_id(pid)
                    .map(|p| p.export)
                    .with_context(|| format!("unknown CapCut preset id: {pid}"))?
            } else {
                project.export_spec.clone()
            };
            if let Some(srt) = args.get("exportCaptionsSidecar").and_then(|v| v.as_bool()) {
                spec.export_captions_sidecar = srt;
            }
            let report = export_project(&project, output_path, Some(&spec))?;
            Ok(serde_json::to_value(report)?)
        }
        "recordly_cache_stats" => {
            let cache = TieredCacheManager::open(
                workspace_dir.join("frame-cache"),
                16 * 1024 * 1024,
                1024 * 1024 * 1024,
            )?;
            let mut proxies = ProxyManager::open(workspace_dir.join("proxies"))?;
            if args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
                cache.clear_all()?;
                proxies.clear_all()?;
            }
            Ok(json!({
                "frameCache": cache.stats(),
                "proxyCache": proxies.stats(),
                "processMemory": sample_process_memory(),
            }))
        }
        "recordly_storage_sync" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .context("missing action")?;
            let local = Arc::new(LocalFsBackend::open(
                "local-primary",
                workspace_dir.join("distributed-store"),
            )?);
            let mut engine = DistributedStorageEngine::new(local);

            if let Some(peers) = args.get("lanPeerUrls").and_then(|v| v.as_array()) {
                for (i, peer) in peers.iter().enumerate() {
                    if let Some(url) = peer.as_str() {
                        engine.add_remote(Arc::new(LanPeerBackend::new(
                            format!("lan-peer-{i}"),
                            url,
                        )?));
                    }
                }
            }
            if let Some(s3_val) = args.get("s3") {
                if !s3_val.is_null() {
                    let cfg: S3BackendConfig = serde_json::from_value(s3_val.clone())?;
                    engine.add_remote(Arc::new(S3CompatibleBackend::new("s3-remote", cfg)?));
                }
            }
            if let Some(dav_val) = args.get("webdav") {
                if !dav_val.is_null() {
                    let cfg: WebDavBackendConfig = serde_json::from_value(dav_val.clone())?;
                    engine.add_remote(Arc::new(WebDavBackend::new("webdav-remote", cfg)?));
                }
            }

            match action {
                "put" => {
                    let file = args
                        .get("filePath")
                        .and_then(|v| v.as_str())
                        .context("missing filePath")?;
                    let kind = args
                        .get("mediaKind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("video");
                    let tags: Vec<String> = args
                        .get("tags")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    let (manifest, sync) = engine.put_file(file, kind, true, tags)?;
                    Ok(json!({ "manifest": manifest, "syncReport": sync }))
                }
                "fetch" => {
                    let mid = args
                        .get("manifestId")
                        .and_then(|v| v.as_str())
                        .context("missing manifestId")?;
                    let out = args
                        .get("outputPath")
                        .and_then(|v| v.as_str())
                        .context("missing outputPath")?;
                    let manifest = engine.fetch_to_file(mid, out)?;
                    Ok(json!({ "outputPath": out, "manifest": manifest }))
                }
                "list" => {
                    let ids = engine.local().list_manifests()?;
                    Ok(json!({ "manifests": ids, "remotes": engine.remote_names() }))
                }
                "gc" => {
                    let report = engine.garbage_collect_local()?;
                    Ok(serde_json::to_value(report)?)
                }
                other => bail!("unknown storage action: {other}"),
            }
        }
        "recordly_benchmark" => {
            let work = args
                .get("workDir")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .unwrap_or_else(|| workspace_dir.join("bench-run"));
            let report = run_benchmark_suite(&work)?;
            Ok(serde_json::to_value(report)?)
        }
        unknown => bail!("unknown Recordly agent tool: {unknown}"),
    }
}

//! Recordly 2.0 compatible project persistence model with lossless round-trip preservation
//! plus proxy, CapCut export spec, and distributed storage manifest references.

use crate::specs::ExportSpec;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const RECORDLY_PROJECT_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordlyProject {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub video_path: String,
    /// Optional generated edit proxy media path (instant editor playback!).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_path: Option<String>,
    /// Whether the editor should prefer the proxy during interactive playback.
    /// Final export ALWAYS swaps back to `video_path` automatically.
    #[serde(default = "default_true")]
    pub use_proxy_in_editor: bool,
    /// Optional distributed storage content-addressed manifest ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_manifest_id: Option<String>,
    /// Optional cursor telemetry JSON sidecar path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_telemetry_path: Option<String>,
    #[serde(default)]
    pub editor: EditorProjectState,
    #[serde(default)]
    pub export_spec: ExportSpec,
    /// Preserves any future or Electron-only top-level JSON fields losslessly.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_true() -> bool {
    true
}

impl RecordlyProject {
    pub fn new(video_path: impl Into<String>) -> Self {
        Self {
            version: RECORDLY_PROJECT_VERSION,
            project_id: Some(uuid::Uuid::new_v4().to_string()),
            title: None,
            video_path: video_path.into(),
            proxy_path: None,
            use_proxy_in_editor: true,
            storage_manifest_id: None,
            cursor_telemetry_path: None,
            editor: EditorProjectState::default(),
            export_spec: ExportSpec::default(),
            extra: BTreeMap::new(),
        }
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let raw = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("failed to read project {}", path.as_ref().display()))?;
        let trimmed = raw.trim_start_matches('\u{feff}');
        serde_json::from_str(trimmed)
            .with_context(|| format!("invalid Recordly project JSON in {}", path.as_ref().display()))
    }

    pub fn save_atomic(&self, path: impl AsRef<Path>) -> Result<()> {
        let dest = path.as_ref();
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = dest.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, dest)?;
        Ok(())
    }

    /// Resolves which media path should be decoded for interactive editing vs final export.
    pub fn active_playback_source(&self) -> &str {
        if self.use_proxy_in_editor {
            if let Some(proxy) = self.proxy_path.as_deref() {
                if Path::new(proxy).exists() {
                    return proxy;
                }
            }
        }
        &self.video_path
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorProjectState {
    #[serde(default = "default_wallpaper")]
    pub wallpaper: String,
    #[serde(default = "default_shadow")]
    pub shadow_intensity: f32,
    #[serde(default)]
    pub background_blur: f32,
    #[serde(default = "default_border_radius")]
    pub border_radius: f32,
    #[serde(default)]
    pub padding: Padding,
    #[serde(default)]
    pub crop: CropRect,
    #[serde(default = "default_aspect")]
    pub aspect_ratio: String,
    #[serde(default)]
    pub zoom_regions: Vec<ZoomRegion>,
    #[serde(default)]
    pub trim_regions: Vec<TrimRegion>,
    #[serde(default)]
    pub clip_regions: Vec<ClipRegion>,
    #[serde(default)]
    pub speed_regions: Vec<SpeedRegion>,
    #[serde(default)]
    pub annotation_regions: Vec<AnnotationRegion>,
    #[serde(default)]
    pub audio_regions: Vec<AudioRegion>,
    #[serde(default)]
    pub auto_captions: Vec<CaptionSegment>,
    #[serde(default)]
    pub cursor: CursorSettings,
    #[serde(default)]
    pub webcam: WebcamSettings,
    #[serde(default)]
    pub source_duration_ms: u64,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

fn default_wallpaper() -> String {
    "#0f172a".into()
}
fn default_shadow() -> f32 {
    0.45
}
fn default_border_radius() -> f32 {
    12.0
}
fn default_aspect() -> String {
    "16:9".into()
}

impl Default for EditorProjectState {
    fn default() -> Self {
        Self {
            wallpaper: default_wallpaper(),
            shadow_intensity: default_shadow(),
            background_blur: 0.0,
            border_radius: default_border_radius(),
            padding: Padding::default(),
            crop: CropRect::default(),
            aspect_ratio: default_aspect(),
            zoom_regions: Vec::new(),
            trim_regions: Vec::new(),
            clip_regions: Vec::new(),
            speed_regions: Vec::new(),
            annotation_regions: Vec::new(),
            audio_regions: Vec::new(),
            auto_captions: Vec::new(),
            cursor: CursorSettings::default(),
            webcam: WebcamSettings::default(),
            source_duration_ms: 0,
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Padding {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    #[serde(default = "default_true")]
    pub linked: bool,
}

impl Default for Padding {
    fn default() -> Self {
        Self {
            top: 8.0,
            right: 8.0,
            bottom: 8.0,
            left: 8.0,
            linked: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropRect {
    /// Normalized 0.0..=1.0
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoomRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Zoom multiplier (e.g., 1.5, 2.0, 3.0)
    pub depth: f32,
    /// Normalized focus coordinates 0.0..=1.0
    pub focus_x: f32,
    pub focus_y: f32,
    #[serde(default = "default_zoom_transition_ms")]
    pub transition_ms: u64,
}

fn default_zoom_transition_ms() -> u64 {
    350
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrimRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(default = "default_speed")]
    pub speed: f32,
    #[serde(default)]
    pub muted: bool,
}

fn default_speed() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeedRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub speed: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub kind: String,
    pub text: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioRegion {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub source_path: String,
    #[serde(default = "default_speed")]
    pub volume: f32,
    #[serde(default)]
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionSegment {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorSettings {
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_speed")]
    pub scale: f32,
    #[serde(default = "default_true")]
    pub smooth_motion: bool,
    #[serde(default = "default_true")]
    pub click_highlight: bool,
}

impl Default for CursorSettings {
    fn default() -> Self {
        Self {
            visible: true,
            scale: 1.0,
            smooth_motion: true,
            click_highlight: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorSample {
    pub time_ms: u64,
    pub x: f32,
    pub y: f32,
    pub left_down: bool,
    pub right_down: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebcamSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_path: Option<String>,
    #[serde(default = "default_webcam_scale")]
    pub scale: f32,
    #[serde(default = "default_webcam_corner")]
    pub corner: String,
    #[serde(default = "default_true")]
    pub circle_mask: bool,
}

fn default_webcam_scale() -> f32 {
    0.22
}
fn default_webcam_corner() -> String {
    "bottom-right".into()
}

impl Default for WebcamSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            video_path: None,
            scale: default_webcam_scale(),
            corner: default_webcam_corner(),
            circle_mask: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_roundtrip_preserves_unknown_electron_fields() {
        let upstream_json = r##"{
            "version": 2,
            "projectId": "proj-123",
            "videoPath": "/tmp/demo.mp4",
            "futureElectronFlag": true,
            "editor": {
                "wallpaper": "#112233",
                "shadowIntensity": 0.6,
                "zoomRegions": [
                    { "id": "zoom-1", "startMs": 1000, "endMs": 4000, "depth": 2.0, "focusX": 0.5, "focusY": 0.5 }
                ],
                "customUpstreamField": { "nested": 42 }
            }
        }"##;
        let parsed: RecordlyProject = serde_json::from_str(upstream_json).unwrap();
        assert_eq!(parsed.project_id.as_deref(), Some("proj-123"));
        assert_eq!(parsed.editor.zoom_regions.len(), 1);
        assert_eq!(parsed.extra.get("futureElectronFlag"), Some(&serde_json::json!(true)));
        assert!(parsed.editor.extra.contains_key("customUpstreamField"));

        let serialized = serde_json::to_string(&parsed).unwrap();
        let reparsed: RecordlyProject = serde_json::from_str(&serialized).unwrap();
        assert_eq!(parsed, reparsed);
    }
}

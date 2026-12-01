//! Ultra-low-memory stateful Video Editor Session coordinating TimelineEngine, ProxyManager,
//! TieredCacheManager (L1 RAM + L2 mmap disk), and CapCut-aligned Exporter.

use crate::decoder::{DecodedPreviewFrame, decode_preview_frame_cached};
use crate::exporter::{ExportReport, export_project};
use anyhow::Result;
use recordly_cache::{TieredCacheManager, TieredCacheStats};
use recordly_core::project::RecordlyProject;
use recordly_core::specs::ExportSpec;
use recordly_core::telemetry::{MemorySnapshot, sample_process_memory};
use recordly_core::timeline::{ActiveZoomTransform, TimelineCommand, TimelineEngine};
use recordly_proxy::{ProxyManager, ProxyOptions, ProxyRecord, probe_media};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorStatusSnapshot {
    pub project_id: Option<String>,
    pub video_path: String,
    pub active_playback_source: String,
    pub proxy_active: bool,
    pub source_duration_ms: u64,
    pub effective_duration_ms: u64,
    pub segment_count: usize,
    pub zoom_count: usize,
    pub trim_count: usize,
    pub speed_count: usize,
    pub caption_count: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub cache_stats: TieredCacheStats,
    pub process_memory: MemorySnapshot,
}

pub struct EditorSession {
    pub project: RecordlyProject,
    pub timeline: TimelineEngine,
    pub cache: TieredCacheManager,
    pub proxy_manager: ProxyManager,
    pub project_file_path: Option<PathBuf>,
}

impl EditorSession {
    /// Creates a new editor session from any video file with strict L1 RAM & L2 NVMe cache bounds.
    pub fn open_video(
        video_path: impl AsRef<Path>,
        workspace_cache_dir: impl AsRef<Path>,
        l1_ram_budget_mb: usize,
        l2_disk_budget_mb: u64,
    ) -> Result<Self> {
        let video_path = video_path.as_ref();
        let meta = probe_media(video_path)?;
        let mut project = RecordlyProject::new(video_path.to_string_lossy());
        project.editor.source_duration_ms = meta.duration_ms;

        Self::from_project(project, None, workspace_cache_dir, l1_ram_budget_mb, l2_disk_budget_mb)
    }

    pub fn open_project_file(
        project_path: impl AsRef<Path>,
        workspace_cache_dir: impl AsRef<Path>,
        l1_ram_budget_mb: usize,
        l2_disk_budget_mb: u64,
    ) -> Result<Self> {
        let path = project_path.as_ref().to_path_buf();
        let mut project = RecordlyProject::load(&path)?;
        if project.editor.source_duration_ms == 0 && Path::new(&project.video_path).is_file() {
            if let Ok(meta) = probe_media(&project.video_path) {
                project.editor.source_duration_ms = meta.duration_ms;
            }
        }
        Self::from_project(
            project,
            Some(path),
            workspace_cache_dir,
            l1_ram_budget_mb,
            l2_disk_budget_mb,
        )
    }

    fn from_project(
        project: RecordlyProject,
        project_file_path: Option<PathBuf>,
        workspace_cache_dir: impl AsRef<Path>,
        l1_ram_budget_mb: usize,
        l2_disk_budget_mb: u64,
    ) -> Result<Self> {
        let root = workspace_cache_dir.as_ref();
        let cache = TieredCacheManager::open(
            root.join("frame-cache"),
            l1_ram_budget_mb.clamp(4, 512) * 1024 * 1024,
            l2_disk_budget_mb.clamp(64, 102_400) * 1024 * 1024,
        )?;
        let proxy_manager = ProxyManager::open(root.join("proxies"))?;
        let timeline = TimelineEngine::new(project.editor.clone());

        Ok(Self {
            project,
            timeline,
            cache,
            proxy_manager,
            project_file_path,
        })
    }

    /// Generates (or hits cache for) an edit proxy and switches editor playback to it immediately.
    pub fn ensure_proxy(&mut self, opts: &ProxyOptions) -> Result<ProxyRecord> {
        self.proxy_manager.attach_to_project(&mut self.project, opts)
    }

    pub fn set_use_proxy(&mut self, enabled: bool) {
        self.project.use_proxy_in_editor = enabled;
    }

    pub fn apply(&mut self, cmd: TimelineCommand) -> bool {
        let changed = self.timeline.apply(cmd);
        if changed {
            self.project.editor = self.timeline.state.clone();
        }
        changed
    }

    pub fn undo(&mut self) -> bool {
        let changed = self.timeline.undo();
        if changed {
            self.project.editor = self.timeline.state.clone();
        }
        changed
    }

    pub fn redo(&mut self) -> bool {
        let changed = self.timeline.redo();
        if changed {
            self.project.editor = self.timeline.state.clone();
        }
        changed
    }

    /// Seeks to `output_ms` on the edited timeline, resolving through O(log N) TimelineIndex
    /// and decoding from the proxy (if enabled) into the strictly bounded L1/L2 cache!
    pub fn preview_frame_at(
        &self,
        output_ms: u64,
        max_width: u32,
    ) -> Result<(DecodedPreviewFrame, ActiveZoomTransform)> {
        let source_ms = self
            .timeline
            .index()
            .map_output_to_source_ms(output_ms)
            .unwrap_or(0);
        let zoom = self.timeline.active_zoom_at_output(output_ms);
        let (media_path, _) = ProxyManager::resolve_playback_path(&self.project, false);
        let frame = decode_preview_frame_cached(&media_path, source_ms, max_width, &self.cache)?;
        Ok((frame, zoom))
    }

    pub fn save(&mut self, dest: Option<&Path>) -> Result<PathBuf> {
        self.project.editor = self.timeline.state.clone();
        let target = dest
            .map(PathBuf::from)
            .or_else(|| self.project_file_path.clone())
            .ok_or_else(|| anyhow::anyhow!("no project save path specified"))?;
        self.project.save_atomic(&target)?;
        self.project_file_path = Some(target.clone());
        Ok(target)
    }

    pub fn export(
        &self,
        output_path: impl AsRef<Path>,
        spec_override: Option<&ExportSpec>,
    ) -> Result<ExportReport> {
        let mut snapshot = self.project.clone();
        snapshot.editor = self.timeline.state.clone();
        export_project(&snapshot, output_path, spec_override)
    }

    pub fn status(&self) -> EditorStatusSnapshot {
        let (active_src, proxy_active) = ProxyManager::resolve_playback_path(&self.project, false);
        EditorStatusSnapshot {
            project_id: self.project.project_id.clone(),
            video_path: self.project.video_path.clone(),
            active_playback_source: active_src.to_string_lossy().to_string(),
            proxy_active,
            source_duration_ms: self.timeline.index().source_duration_ms(),
            effective_duration_ms: self.timeline.index().effective_duration_ms(),
            segment_count: self.timeline.index().segments().len(),
            zoom_count: self.timeline.state.zoom_regions.len(),
            trim_count: self.timeline.state.trim_regions.len(),
            speed_count: self.timeline.state.speed_regions.len(),
            caption_count: self.timeline.state.auto_captions.len(),
            can_undo: self.timeline.can_undo(),
            can_redo: self.timeline.can_redo(),
            cache_stats: self.cache.stats(),
            process_memory: sample_process_memory(),
        }
    }
}

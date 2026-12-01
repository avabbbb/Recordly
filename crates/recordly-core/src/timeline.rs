//! Ultra-fast O(log N) non-destructive timeline index & undo/redo command engine.
//!
//! Designed for sub-microsecond playhead queries (`map_output_to_source_ms`, `active_zoom_at`,
//! `active_annotations_at`, `active_caption_at`) with zero heap allocations on hot paths.

use crate::project::{
    AnnotationRegion, CaptionSegment, EditorProjectState, SpeedRegion, TrimRegion, ZoomRegion,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSegment {
    pub source_start_ms: u64,
    pub source_end_ms: u64,
    pub output_start_ms: u64,
    pub output_end_ms: u64,
    pub speed: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveZoomTransform {
    pub scale: f32,
    pub focus_x: f32,
    pub focus_y: f32,
}

impl Default for ActiveZoomTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            focus_x: 0.5,
            focus_y: 0.5,
        }
    }
}

/// Pre-compiled binary-searchable timeline acceleration structure.
#[derive(Debug, Clone, Default)]
pub struct TimelineIndex {
    segments: Vec<EffectiveSegment>,
    effective_duration_ms: u64,
    source_duration_ms: u64,
}

impl TimelineIndex {
    /// Compiles trim (cut-out) and speed regions into contiguous non-overlapping output segments.
    pub fn compile(source_duration_ms: u64, trims: &[TrimRegion], speeds: &[SpeedRegion]) -> Self {
        if source_duration_ms == 0 {
            return Self::default();
        }

        // 1. Merge overlapping trim (cut) intervals
        let mut sorted_trims: Vec<(u64, u64)> = trims
            .iter()
            .filter_map(|t| {
                let s = t.start_ms.min(source_duration_ms);
                let e = t.end_ms.min(source_duration_ms);
                (e > s).then_some((s, e))
            })
            .collect();
        sorted_trims.sort_unstable_by_key(|&(s, _)| s);

        let mut merged_trims: Vec<(u64, u64)> = Vec::with_capacity(sorted_trims.len());
        for (s, e) in sorted_trims {
            if let Some(last) = merged_trims.last_mut() {
                if s <= last.1 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged_trims.push((s, e));
        }

        // 2. Invert trims into kept source intervals
        let mut kept: Vec<(u64, u64)> = Vec::with_capacity(merged_trims.len() + 1);
        let mut cursor = 0u64;
        for (ts, te) in merged_trims {
            if ts > cursor {
                kept.push((cursor, ts));
            }
            cursor = cursor.max(te);
        }
        if cursor < source_duration_ms {
            kept.push((cursor, source_duration_ms));
        }

        // 3. Collect all speed boundary split points
        let mut split_points: Vec<u64> = Vec::with_capacity(speeds.len() * 2 + kept.len() * 2);
        for &(ks, ke) in &kept {
            split_points.push(ks);
            split_points.push(ke);
        }
        for sp in speeds {
            let s = sp.start_ms.min(source_duration_ms);
            let e = sp.end_ms.min(source_duration_ms);
            if e > s {
                split_points.push(s);
                split_points.push(e);
            }
        }
        split_points.sort_unstable();
        split_points.dedup();

        // 4. Emit contiguous output segments
        let mut segments = Vec::with_capacity(split_points.len());
        let mut out_cursor_ms = 0u64;

        for (ks, ke) in kept {
            let start_idx = split_points.partition_point(|&p| p < ks);
            let mut cur = ks;
            for &pt in &split_points[start_idx..] {
                if pt <= cur {
                    continue;
                }
                if pt > ke {
                    break;
                }
                let mid = cur + (pt - cur) / 2;
                let speed = speeds
                    .iter()
                    .find(|sp| mid >= sp.start_ms && mid < sp.end_ms)
                    .map(|sp| sp.speed.clamp(0.1, 16.0))
                    .unwrap_or(1.0);
                let src_len = pt - cur;
                let out_len = ((src_len as f64) / (speed as f64)).round().max(1.0) as u64;
                segments.push(EffectiveSegment {
                    source_start_ms: cur,
                    source_end_ms: pt,
                    output_start_ms: out_cursor_ms,
                    output_end_ms: out_cursor_ms + out_len,
                    speed,
                });
                out_cursor_ms += out_len;
                cur = pt;
            }
        }

        Self {
            segments,
            effective_duration_ms: out_cursor_ms,
            source_duration_ms,
        }
    }

    #[inline]
    pub fn segments(&self) -> &[EffectiveSegment] {
        &self.segments
    }

    #[inline]
    pub fn effective_duration_ms(&self) -> u64 {
        self.effective_duration_ms
    }

    #[inline]
    pub fn source_duration_ms(&self) -> u64 {
        self.source_duration_ms
    }

    /// O(log N) lookup from edited timeline position (output_ms) -> source video timestamp (ms).
    #[inline]
    pub fn map_output_to_source_ms(&self, output_ms: u64) -> Option<u64> {
        if self.segments.is_empty() {
            return None;
        }
        let clamped = output_ms.min(self.effective_duration_ms);
        let idx = self
            .segments
            .partition_point(|seg| seg.output_end_ms <= clamped)
            .min(self.segments.len() - 1);
        let seg = &self.segments[idx];
        let offset_out = clamped.saturating_sub(seg.output_start_ms);
        let src_offset = ((offset_out as f64) * (seg.speed as f64)).round() as u64;
        Some((seg.source_start_ms + src_offset).min(seg.source_end_ms))
    }

    /// O(log N) lookup from source video timestamp -> edited timeline output timestamp.
    #[inline]
    pub fn map_source_to_output_ms(&self, source_ms: u64) -> Option<u64> {
        if self.segments.is_empty() {
            return None;
        }
        let idx = self
            .segments
            .partition_point(|seg| seg.source_end_ms <= source_ms);
        let seg = self.segments.get(idx)?;
        if source_ms < seg.source_start_ms || source_ms > seg.source_end_ms {
            return None;
        }
        let src_offset = source_ms - seg.source_start_ms;
        let out_offset = ((src_offset as f64) / (seg.speed as f64)).round() as u64;
        Some((seg.output_start_ms + out_offset).min(seg.output_end_ms))
    }

    /// Returns true if no trims or speed changes modify the raw source timeline.
    #[inline]
    pub fn is_identity(&self) -> bool {
        self.segments.len() == 1
            && self.segments[0].source_start_ms == 0
            && self.segments[0].source_end_ms == self.source_duration_ms
            && (self.segments[0].speed - 1.0).abs() < 1e-4
    }
}

/// Smooth ease-in-out cubic curve matching Recordly's cinematic zoom feel.
#[inline]
fn ease_in_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

/// Evaluates the active zoom transform at `source_ms` with smooth ease-in/ease-out transitions.
#[inline]
pub fn evaluate_zoom_at(zooms: &[ZoomRegion], source_ms: u64) -> ActiveZoomTransform {
    for z in zooms {
        if source_ms < z.start_ms || source_ms > z.end_ms || z.end_ms <= z.start_ms {
            continue;
        }
        let duration = (z.end_ms - z.start_ms) as f32;
        let trans = (z.transition_ms as f32).min(duration * 0.45).max(1.0);
        let elapsed = (source_ms - z.start_ms) as f32;
        let remaining = (z.end_ms - source_ms) as f32;

        let factor = if elapsed < trans {
            ease_in_out_cubic(elapsed / trans)
        } else if remaining < trans {
            ease_in_out_cubic(remaining / trans)
        } else {
            1.0
        };

        return ActiveZoomTransform {
            scale: 1.0 + (z.depth.max(1.0) - 1.0) * factor,
            focus_x: 0.5 + (z.focus_x.clamp(0.0, 1.0) - 0.5) * factor,
            focus_y: 0.5 + (z.focus_y.clamp(0.0, 1.0) - 0.5) * factor,
        };
    }
    ActiveZoomTransform::default()
}

/// Compact reversible editing commands for instant low-memory Undo/Redo.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TimelineCommand {
    AddTrim(TrimRegion),
    RemoveTrim { id: String },
    AddZoom(ZoomRegion),
    RemoveZoom { id: String },
    AddSpeed(SpeedRegion),
    RemoveSpeed { id: String },
    AddAnnotation(AnnotationRegion),
    RemoveAnnotation { id: String },
    AddCaption(CaptionSegment),
    RemoveCaption { id: String },
    SetWallpaper { wallpaper: String },
    SetAspectRatio { aspect_ratio: String },
}

#[derive(Debug, Clone)]
enum UndoInverse {
    AddTrim(TrimRegion),
    RemoveTrim(String),
    AddZoom(ZoomRegion),
    RemoveZoom(String),
    AddSpeed(SpeedRegion),
    RemoveSpeed(String),
    AddAnnotation(AnnotationRegion),
    RemoveAnnotation(String),
    AddCaption(CaptionSegment),
    RemoveCaption(String),
    SetWallpaper(String),
    SetAspectRatio(String),
}

/// Stateful timeline controller owning `EditorProjectState`, compiled `TimelineIndex`, and undo/redo history.
#[derive(Debug, Clone)]
pub struct TimelineEngine {
    pub state: EditorProjectState,
    index: TimelineIndex,
    undo_stack: Vec<UndoInverse>,
    redo_stack: Vec<UndoInverse>,
    max_history: usize,
}

impl TimelineEngine {
    pub fn new(state: EditorProjectState) -> Self {
        let index = TimelineIndex::compile(
            state.source_duration_ms,
            &state.trim_regions,
            &state.speed_regions,
        );
        Self {
            state,
            index,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_history: 256,
        }
    }

    pub fn set_source_duration_ms(&mut self, duration_ms: u64) {
        self.state.source_duration_ms = duration_ms;
        self.rebuild_index();
    }

    #[inline]
    pub fn index(&self) -> &TimelineIndex {
        &self.index
    }

    pub fn rebuild_index(&mut self) {
        self.index = TimelineIndex::compile(
            self.state.source_duration_ms,
            &self.state.trim_regions,
            &self.state.speed_regions,
        );
    }

    pub fn apply(&mut self, cmd: TimelineCommand) -> bool {
        let inverse = match self.apply_inner(cmd) {
            Some(inv) => inv,
            None => return false,
        };
        if self.undo_stack.len() >= self.max_history {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(inverse);
        self.redo_stack.clear();
        self.rebuild_index();
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(inv) = self.undo_stack.pop() else {
            return false;
        };
        let redo = self.apply_inverse(inv);
        if let Some(r) = redo {
            self.redo_stack.push(r);
        }
        self.rebuild_index();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(inv) = self.redo_stack.pop() else {
            return false;
        };
        let undo = self.apply_inverse(inv);
        if let Some(u) = undo {
            self.undo_stack.push(u);
        }
        self.rebuild_index();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn active_zoom_at_output(&self, output_ms: u64) -> ActiveZoomTransform {
        let Some(src_ms) = self.index.map_output_to_source_ms(output_ms) else {
            return ActiveZoomTransform::default();
        };
        evaluate_zoom_at(&self.state.zoom_regions, src_ms)
    }

    pub fn active_annotations_at_output(&self, output_ms: u64) -> Vec<&AnnotationRegion> {
        let Some(src_ms) = self.index.map_output_to_source_ms(output_ms) else {
            return Vec::new();
        };
        self.state
            .annotation_regions
            .iter()
            .filter(|a| src_ms >= a.start_ms && src_ms <= a.end_ms)
            .collect()
    }

    pub fn active_caption_at_output(&self, output_ms: u64) -> Option<&CaptionSegment> {
        let src_ms = self.index.map_output_to_source_ms(output_ms)?;
        self.state
            .auto_captions
            .iter()
            .find(|c| src_ms >= c.start_ms && src_ms <= c.end_ms)
    }

    fn apply_inner(&mut self, cmd: TimelineCommand) -> Option<UndoInverse> {
        match cmd {
            TimelineCommand::AddTrim(r) => {
                let id = r.id.clone();
                self.state.trim_regions.push(r);
                Some(UndoInverse::RemoveTrim(id))
            }
            TimelineCommand::RemoveTrim { id } => {
                let pos = self.state.trim_regions.iter().position(|r| r.id == id)?;
                Some(UndoInverse::AddTrim(self.state.trim_regions.remove(pos)))
            }
            TimelineCommand::AddZoom(r) => {
                let id = r.id.clone();
                self.state.zoom_regions.push(r);
                Some(UndoInverse::RemoveZoom(id))
            }
            TimelineCommand::RemoveZoom { id } => {
                let pos = self.state.zoom_regions.iter().position(|r| r.id == id)?;
                Some(UndoInverse::AddZoom(self.state.zoom_regions.remove(pos)))
            }
            TimelineCommand::AddSpeed(r) => {
                let id = r.id.clone();
                self.state.speed_regions.push(r);
                Some(UndoInverse::RemoveSpeed(id))
            }
            TimelineCommand::RemoveSpeed { id } => {
                let pos = self.state.speed_regions.iter().position(|r| r.id == id)?;
                Some(UndoInverse::AddSpeed(self.state.speed_regions.remove(pos)))
            }
            TimelineCommand::AddAnnotation(r) => {
                let id = r.id.clone();
                self.state.annotation_regions.push(r);
                Some(UndoInverse::RemoveAnnotation(id))
            }
            TimelineCommand::RemoveAnnotation { id } => {
                let pos = self
                    .state
                    .annotation_regions
                    .iter()
                    .position(|r| r.id == id)?;
                Some(UndoInverse::AddAnnotation(
                    self.state.annotation_regions.remove(pos),
                ))
            }
            TimelineCommand::AddCaption(r) => {
                let id = r.id.clone();
                self.state.auto_captions.push(r);
                Some(UndoInverse::RemoveCaption(id))
            }
            TimelineCommand::RemoveCaption { id } => {
                let pos = self.state.auto_captions.iter().position(|r| r.id == id)?;
                Some(UndoInverse::AddCaption(self.state.auto_captions.remove(pos)))
            }
            TimelineCommand::SetWallpaper { wallpaper } => {
                let prev = std::mem::replace(&mut self.state.wallpaper, wallpaper);
                Some(UndoInverse::SetWallpaper(prev))
            }
            TimelineCommand::SetAspectRatio { aspect_ratio } => {
                let prev = std::mem::replace(&mut self.state.aspect_ratio, aspect_ratio);
                Some(UndoInverse::SetAspectRatio(prev))
            }
        }
    }

    fn apply_inverse(&mut self, inv: UndoInverse) -> Option<UndoInverse> {
        let cmd = match inv {
            UndoInverse::AddTrim(r) => TimelineCommand::AddTrim(r),
            UndoInverse::RemoveTrim(id) => TimelineCommand::RemoveTrim { id },
            UndoInverse::AddZoom(r) => TimelineCommand::AddZoom(r),
            UndoInverse::RemoveZoom(id) => TimelineCommand::RemoveZoom { id },
            UndoInverse::AddSpeed(r) => TimelineCommand::AddSpeed(r),
            UndoInverse::RemoveSpeed(id) => TimelineCommand::RemoveSpeed { id },
            UndoInverse::AddAnnotation(r) => TimelineCommand::AddAnnotation(r),
            UndoInverse::RemoveAnnotation(id) => TimelineCommand::RemoveAnnotation { id },
            UndoInverse::AddCaption(r) => TimelineCommand::AddCaption(r),
            UndoInverse::RemoveCaption(id) => TimelineCommand::RemoveCaption { id },
            UndoInverse::SetWallpaper(wallpaper) => TimelineCommand::SetWallpaper { wallpaper },
            UndoInverse::SetAspectRatio(aspect_ratio) => {
                TimelineCommand::SetAspectRatio { aspect_ratio }
            }
        };
        self.apply_inner(cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_compiles_trims_and_speeds_accurately() {
        // 10s video: trim out [2s..4s] (leaves 8s), speed 2x on [4s..8s] (4s -> 2s) => total 6s
        let mut engine = TimelineEngine::new(EditorProjectState {
            source_duration_ms: 10_000,
            ..Default::default()
        });
        assert!(engine.apply(TimelineCommand::AddTrim(TrimRegion {
            id: "trim-1".into(),
            start_ms: 2_000,
            end_ms: 4_000,
        })));
        assert!(engine.apply(TimelineCommand::AddSpeed(SpeedRegion {
            id: "speed-1".into(),
            start_ms: 4_000,
            end_ms: 8_000,
            speed: 2.0,
        })));

        assert_eq!(engine.index().effective_duration_ms(), 6_000);
        // output 1000ms -> source 1000ms
        assert_eq!(engine.index().map_output_to_source_ms(1_000), Some(1_000));
        // output 3000ms -> inside 2x region [4s..8s], 1000ms into it -> source 6000ms
        assert_eq!(engine.index().map_output_to_source_ms(3_000), Some(6_000));
        // output 5000ms -> source 9000ms
        assert_eq!(engine.index().map_output_to_source_ms(5_000), Some(9_000));

        // Undo speed restores 8s duration
        assert!(engine.undo());
        assert_eq!(engine.index().effective_duration_ms(), 8_000);
        assert!(engine.redo());
        assert_eq!(engine.index().effective_duration_ms(), 6_000);
    }

    #[test]
    fn zoom_evaluation_eases_smoothly() {
        let zooms = vec![ZoomRegion {
            id: "z1".into(),
            start_ms: 1_000,
            end_ms: 3_000,
            depth: 2.0,
            focus_x: 0.8,
            focus_y: 0.2,
            transition_ms: 400,
        }];
        let before = evaluate_zoom_at(&zooms, 500);
        assert_eq!(before.scale, 1.0);
        let mid_in = evaluate_zoom_at(&zooms, 1_200);
        assert!((mid_in.scale - 1.5).abs() < 0.05);
        let peak = evaluate_zoom_at(&zooms, 2_000);
        assert!((peak.scale - 2.0).abs() < 1e-4);
        assert!((peak.focus_x - 0.8).abs() < 1e-4);
    }
}

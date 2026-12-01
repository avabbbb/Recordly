//! `recordly-core` — Domain models, CapCut/剪映-aligned media specs, recording memory/bitrate
//! budget solver, Recordly 2.0 project compatibility, O(log N) timeline engine, hardware encoder
//! probing, and native OS memory/performance telemetry.

pub mod hardware;
pub mod project;
pub mod recording_budget;
pub mod specs;
pub mod telemetry;
pub mod timeline;

pub use hardware::{HardwareCapabilities, ResolvedEncoder, detect_hardware};
pub use project::{
    AnnotationRegion, AudioRegion, CaptionSegment, ClipRegion, CropRect, CursorSample,
    CursorSettings, EditorProjectState, Padding, RecordlyProject, SpeedRegion, TrimRegion,
    WebcamSettings, ZoomRegion,
};
pub use recording_budget::{
    CompactRecordingProfile, RecordingBudgetConfig, ResolvedRecordingPlan,
};
pub use specs::{
    AspectRatioPreset, AudioCodec, AudioSampleRate, AudioSpec, BitrateTier, CapCutPreset,
    CapCutPresetCatalog, ColorSpace, ContainerFormat, ExportSpec, FrameRate,
    HardwareAccelPreference, RateControlMode, RecordingSpec, ResolutionPreset, VideoCodec,
};
pub use telemetry::{MemorySnapshot, PerfTimer, sample_process_memory};
pub use timeline::{
    ActiveZoomTransform, EffectiveSegment, TimelineCommand, TimelineEngine, TimelineIndex,
};

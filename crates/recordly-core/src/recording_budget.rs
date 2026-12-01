//! Configurable recording memory budget & bitrate solver.
//!
//! Solves the classic screen-recording pain point:
//! "不要每次都录制那么大一坨剪辑都不好剪" (no more multi-gigabyte un-scrubbable recordings!).
//!
//! Users can constrain:
//! - Hard RAM buffer limit (`memory_limit_mb`, e.g. 16–512 MB) enforced on capture ring buffers
//!   and FFmpeg `rtbufsize` / `thread_queue_size`
//! - Exact video bitrate (`video_bitrate_kbps`) OR target storage rate (`target_mb_per_min`)
//! - VBV maxrate & bufsize ceiling so sudden motion spikes never bloat file size
//! - Short keyframe/GOP interval (`keyframe_interval_sec`, default 1.0s) so timeline scrubbing
//!   in Recordly / CapCut / Premiere is instantaneous!

use crate::specs::{
    AspectRatioPreset, AudioSpec, BitrateTier, CapCutPresetCatalog, ColorSpace, ContainerFormat,
    FrameRate, HardwareAccelPreference, RateControlMode, RecordingSpec, ResolutionPreset,
    VideoCodec, resolve_dimensions, resolve_video_bitrate_kbps,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompactRecordingProfile {
    /// 720p30 HEVC ~10 MB/min, 32 MB RAM cap, 1s GOP
    UltraLight,
    /// 1080p30 HEVC ~25 MB/min, 48 MB RAM cap, 1s GOP (default)
    CompactEdit,
    /// 1080p60 H.264 ~60 MB/min, 64 MB RAM cap, 1s GOP
    BalancedCapCut,
    /// 1440p60 HEVC ~100 MB/min, 96 MB RAM cap, 1s GOP
    HighQuality2K,
    /// 2160p60 HEVC ~180 MB/min, 128 MB RAM cap, 1s GOP
    Studio4K,
}

impl CompactRecordingProfile {
    pub fn to_recording_spec(self) -> RecordingSpec {
        match self {
            Self::UltraLight => CapCutPresetCatalog::by_id("capcut-ultra-light")
                .expect("builtin")
                .recording,
            Self::CompactEdit => CapCutPresetCatalog::compact_edit_recording(),
            Self::BalancedCapCut => RecordingSpec {
                preset_id: "profile-balanced-capcut".into(),
                resolution: ResolutionPreset::P1080,
                aspect_ratio: AspectRatioPreset::Original,
                frame_rate: FrameRate::Fps60,
                video_codec: VideoCodec::H264,
                color_space: ColorSpace::SdrRec709,
                bitrate_tier: BitrateTier::TargetMbPerMin(60.0),
                rate_control: RateControlMode::Vbr,
                audio: AudioSpec::default(),
                container: ContainerFormat::Mp4,
                hardware_accel: HardwareAccelPreference::Auto,
                keyframe_interval_sec: 1.0,
                memory_limit_mb: 64,
                faststart: true,
                segment_duration_sec: None,
            },
            Self::HighQuality2K => RecordingSpec {
                preset_id: "profile-high-2k".into(),
                resolution: ResolutionPreset::Qhd2K,
                aspect_ratio: AspectRatioPreset::Original,
                frame_rate: FrameRate::Fps60,
                video_codec: VideoCodec::Hevc,
                color_space: ColorSpace::SdrRec709,
                bitrate_tier: BitrateTier::TargetMbPerMin(100.0),
                rate_control: RateControlMode::Vbr,
                audio: AudioSpec {
                    bitrate_kbps: 256,
                    ..AudioSpec::default()
                },
                container: ContainerFormat::Mp4,
                hardware_accel: HardwareAccelPreference::Auto,
                keyframe_interval_sec: 1.0,
                memory_limit_mb: 96,
                faststart: true,
                segment_duration_sec: None,
            },
            Self::Studio4K => RecordingSpec {
                preset_id: "profile-studio-4k".into(),
                resolution: ResolutionPreset::Uhd4K,
                aspect_ratio: AspectRatioPreset::Original,
                frame_rate: FrameRate::Fps60,
                video_codec: VideoCodec::Hevc,
                color_space: ColorSpace::SdrRec709,
                bitrate_tier: BitrateTier::TargetMbPerMin(180.0),
                rate_control: RateControlMode::Vbr,
                audio: AudioSpec {
                    bitrate_kbps: 320,
                    ..AudioSpec::default()
                },
                container: ContainerFormat::Mp4,
                hardware_accel: HardwareAccelPreference::Auto,
                keyframe_interval_sec: 1.0,
                memory_limit_mb: 128,
                faststart: true,
                segment_duration_sec: None,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingBudgetConfig {
    /// Strict memory ceiling in MiB for the capture frame ring buffer + encoder input queue.
    pub memory_limit_mb: u32,
    /// Optional explicit video bitrate cap in kbps (overrides preset tier if set).
    pub video_bitrate_kbps: Option<u32>,
    /// Optional target file size budget in MiB/minute (overrides preset tier if bitrate unset).
    pub target_mb_per_min: Option<f64>,
    /// Optional max total file size in MiB (enables auto-segmentation or graceful stop).
    pub max_file_size_mb: Option<u64>,
    /// Keyframe interval in seconds (0.5s – 2.0s recommended for zero-lag editing).
    pub keyframe_interval_sec: f32,
    /// Peak bitrate headroom multiplier over average bitrate (VBV maxrate, e.g. 1.25x).
    pub vbv_headroom: f32,
}

impl Default for RecordingBudgetConfig {
    fn default() -> Self {
        Self {
            memory_limit_mb: 48,
            video_bitrate_kbps: None,
            target_mb_per_min: Some(25.0),
            max_file_size_mb: None,
            keyframe_interval_sec: 1.0,
            vbv_headroom: 1.25,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedRecordingPlan {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: VideoCodec,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub total_bitrate_kbps: u32,
    pub vbv_maxrate_kbps: u32,
    pub vbv_bufsize_kbps: u32,
    pub gop_frames: u32,
    pub keyframe_interval_sec: f32,
    pub memory_limit_mb: u32,
    pub ring_buffer_bytes: usize,
    pub ring_buffer_max_frames: usize,
    pub ffmpeg_rtbufsize_mb: u32,
    pub ffmpeg_thread_queue_size: u32,
    pub estimated_mb_per_min: f64,
    pub estimated_gb_per_hour: f64,
    pub editability_score: String,
}

impl ResolvedRecordingPlan {
    /// Solve a concrete, memory-bounded, bitrate-bounded recording execution plan.
    pub fn solve(
        spec: &RecordingSpec,
        budget: Option<&RecordingBudgetConfig>,
        source_width: u32,
        source_height: u32,
    ) -> Self {
        let (width, height) = resolve_dimensions(
            spec.resolution,
            spec.aspect_ratio,
            source_width,
            source_height,
        );
        let fps = spec.frame_rate.as_u32();
        let audio_bitrate_kbps = spec.audio.bitrate_kbps;

        let effective_tier = if let Some(b) = budget {
            if let Some(kbps) = b.video_bitrate_kbps {
                BitrateTier::CustomKbps(kbps)
            } else if let Some(mb_min) = b.target_mb_per_min {
                BitrateTier::TargetMbPerMin(mb_min)
            } else {
                spec.bitrate_tier
            }
        } else {
            spec.bitrate_tier
        };

        let video_bitrate_kbps = resolve_video_bitrate_kbps(
            width,
            height,
            fps,
            spec.video_codec,
            effective_tier,
            audio_bitrate_kbps,
        );

        let headroom = budget
            .map(|b| b.vbv_headroom.clamp(1.0, 2.0))
            .unwrap_or(1.25);
        let vbv_maxrate_kbps = ((video_bitrate_kbps as f64) * (headroom as f64)).round() as u32;
        // 1.5s VBV buffer prevents burst bloat while preserving smooth detail
        let vbv_bufsize_kbps = ((vbv_maxrate_kbps as f64) * 1.5).round() as u32;

        let keyframe_interval_sec = budget
            .map(|b| b.keyframe_interval_sec)
            .unwrap_or(spec.keyframe_interval_sec)
            .clamp(0.1, 10.0);
        let gop_frames = ((fps as f32) * keyframe_interval_sec).round().max(1.0) as u32;

        let memory_limit_mb = budget
            .map(|b| b.memory_limit_mb)
            .unwrap_or(spec.memory_limit_mb)
            .clamp(8, 2048);

        // Split RAM budget cleanly: 50% native frame ring buffer, 50% FFmpeg capture/encoder queue
        let ring_buffer_bytes = ((memory_limit_mb as usize) * 1024 * 1024) / 2;
        let single_rgba_frame_bytes = (width as usize) * (height as usize) * 4;
        let ring_buffer_max_frames = (ring_buffer_bytes / single_rgba_frame_bytes.max(1)).clamp(2, 60);

        let ffmpeg_rtbufsize_mb = (memory_limit_mb / 2).clamp(8, 512);
        let ffmpeg_thread_queue_size = (ring_buffer_max_frames as u32 * 4).clamp(16, 512);

        let total_bitrate_kbps = video_bitrate_kbps + audio_bitrate_kbps;
        let estimated_mb_per_min = (total_bitrate_kbps as f64) * 60.0 / 8_192.0;
        let estimated_gb_per_hour = (estimated_mb_per_min * 60.0) / 1024.0;

        let editability_score = if gop_frames <= fps {
            "instant-scrub (<=1s GOP)".to_string()
        } else if gop_frames <= fps * 2 {
            "fast-scrub (<=2s GOP)".to_string()
        } else {
            "standard-gop".to_string()
        };

        Self {
            width,
            height,
            fps,
            video_codec: spec.video_codec,
            video_bitrate_kbps,
            audio_bitrate_kbps,
            total_bitrate_kbps,
            vbv_maxrate_kbps,
            vbv_bufsize_kbps,
            gop_frames,
            keyframe_interval_sec,
            memory_limit_mb,
            ring_buffer_bytes,
            ring_buffer_max_frames,
            ffmpeg_rtbufsize_mb,
            ffmpeg_thread_queue_size,
            estimated_mb_per_min,
            estimated_gb_per_hour,
            editability_score,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_edit_plan_bounds_memory_and_size() {
        let spec = CompactRecordingProfile::CompactEdit.to_recording_spec();
        let plan = ResolvedRecordingPlan::solve(&spec, None, 1920, 1080);

        assert_eq!(plan.width, 1920);
        assert_eq!(plan.height, 1080);
        assert_eq!(plan.fps, 30);
        assert_eq!(plan.gop_frames, 30); // 1s keyframe interval -> instant scrub!
        assert_eq!(plan.memory_limit_mb, 48);
        assert!(plan.estimated_mb_per_min <= 25.5);
        assert!(plan.estimated_mb_per_min >= 24.5);
        assert!(plan.ring_buffer_max_frames >= 2);
        assert_eq!(plan.editability_score, "instant-scrub (<=1s GOP)");
    }

    #[test]
    fn custom_budget_overrides_memory_and_bitrate() {
        let spec = CompactRecordingProfile::BalancedCapCut.to_recording_spec();
        let budget = RecordingBudgetConfig {
            memory_limit_mb: 24,
            video_bitrate_kbps: Some(2_000),
            target_mb_per_min: None,
            max_file_size_mb: Some(200),
            keyframe_interval_sec: 0.5,
            vbv_headroom: 1.2,
        };
        let plan = ResolvedRecordingPlan::solve(&spec, Some(&budget), 2560, 1440);
        assert_eq!(plan.memory_limit_mb, 24);
        assert_eq!(plan.video_bitrate_kbps, 2_000);
        assert_eq!(plan.vbv_maxrate_kbps, 2_400);
        assert_eq!(plan.gop_frames, 30); // 60fps * 0.5s
        assert_eq!(plan.ffmpeg_rtbufsize_mb, 12);
    }
}

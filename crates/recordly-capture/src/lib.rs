//! `recordly-capture` — Native low-memory, bitrate-bounded, CapCut-aligned screen & cursor recorder.

pub mod cursor;
pub mod recorder;
pub mod ring_buffer;

pub use cursor::CursorTelemetryRecorder;
pub use recorder::{
    ActiveRecordingSession, CaptureTarget, RecordingResult, RecordingStartOptions,
    build_recording_ffmpeg_args, primary_screen_dimensions, record_fixed_duration, start_recording,
};
pub use ring_buffer::{CapturedFrame, MemoryBoundedFrameRing, RingBufferStats};

#[cfg(test)]
mod tests {
    use super::*;
    use recordly_core::hardware::find_binary;
    use recordly_core::recording_budget::{CompactRecordingProfile, RecordingBudgetConfig};
    use tempfile::tempdir;

    #[test]
    fn records_compact_bitrate_bounded_mp4_within_memory_budget() {
        if find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH").is_none() {
            return;
        }
        let dir = tempdir().unwrap();
        let out = dir.path().join("compact_test.mp4");
        let spec = CompactRecordingProfile::UltraLight.to_recording_spec();
        let budget = RecordingBudgetConfig {
            memory_limit_mb: 32,
            video_bitrate_kbps: None,
            target_mb_per_min: Some(10.0),
            max_file_size_mb: Some(50),
            keyframe_interval_sec: 1.0,
            vbv_headroom: 1.25,
        };

        let result = record_fixed_duration(RecordingStartOptions {
            target: CaptureTarget::SyntheticTestPattern {
                width: 1280,
                height: 720,
            },
            output_path: out.clone(),
            spec,
            budget: Some(budget),
            duration_sec: Some(2.0),
            capture_cursor_telemetry: true,
            draw_mouse: true,
            audio_device: None,
        })
        .unwrap();

        assert!(out.is_file());
        assert_eq!(result.metadata.width, 1280);
        assert_eq!(result.metadata.height, 720);
        // Compact 10 MB/min target for 2s should stay well under ~1 MB (unlike raw 50+ Mbps dumps!)
        assert!(
            result.actual_size_mb < 1.5,
            "expected compact recording < 1.5 MB, got {:.3} MB",
            result.actual_size_mb
        );
        assert_eq!(result.plan.memory_limit_mb, 32);
        assert_eq!(result.plan.gop_frames, 30);
    }
}

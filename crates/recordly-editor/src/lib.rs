//! `recordly-editor` — Ultra-low-memory non-destructive Rust video editor, proxy-first
//! preview frame decoder, CapCut/剪映-aligned smart exporter, and benchmark suite.

pub mod benchmark;
pub mod decoder;
pub mod engine;
pub mod exporter;

pub use benchmark::{BenchmarkReport, run_benchmark_suite};
pub use decoder::{DecodedPreviewFrame, decode_preview_frame_cached};
pub use engine::{EditorSession, EditorStatusSnapshot};
pub use exporter::{ExportReport, export_project, write_srt_sidecar};

#[cfg(test)]
mod tests {
    use super::*;
    use recordly_core::hardware::find_binary;
    use recordly_core::project::{CaptionSegment, SpeedRegion, TrimRegion};
    use recordly_core::specs::CapCutPresetCatalog;
    use recordly_core::timeline::TimelineCommand;
    use recordly_proxy::{ProxyOptions, ProxyQualityPreset};
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn editor_edits_seeks_cached_proxy_and_exports_capcut_mp4_srt_and_gif() {
        let Some(ffmpeg) = find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH") else {
            return;
        };
        let dir = tempdir().unwrap();
        let src = dir.path().join("input.mp4");
        let st = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=520:duration=3",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
            ])
            .arg(&src)
            .status()
            .unwrap();
        assert!(st.success());

        let mut session =
            EditorSession::open_video(&src, dir.path().join("cache"), 16, 128).unwrap();
        session
            .ensure_proxy(&ProxyOptions {
                quality: ProxyQualityPreset::UltraLight360p,
                generate_filmstrip_count: 3,
                ..Default::default()
            })
            .unwrap();

        // Seek frame from proxy -> first decode fills L1/L2 cache; second decode is instant cache hit!
        let (f1, _) = session.preview_frame_at(500, 640).unwrap();
        assert!(!f1.from_cache);
        let (f2, _) = session.preview_frame_at(500, 640).unwrap();
        assert!(f2.from_cache);

        // Apply timeline edits: trim [1000..1500], 2x speed [1500..2500], add caption
        session.apply(TimelineCommand::AddTrim(TrimRegion {
            id: "trim-1".into(),
            start_ms: 1000,
            end_ms: 1500,
        }));
        session.apply(TimelineCommand::AddSpeed(SpeedRegion {
            id: "spd-1".into(),
            start_ms: 1500,
            end_ms: 2500,
            speed: 2.0,
        }));
        session.apply(TimelineCommand::AddCaption(CaptionSegment {
            id: "cap-1".into(),
            start_ms: 0,
            end_ms: 1000,
            text: "Hello Recordly Rust".into(),
        }));

        // Export CapCut 9:16 vertical MP4 + SRT sidecar -> MUST auto-swap proxy back to full-res original!
        let mut spec = CapCutPresetCatalog::by_id("capcut-douyin-9x16-1080p60")
            .unwrap()
            .export;
        spec.export_captions_sidecar = true;
        let out_mp4 = dir.path().join("out_douyin.mp4");
        let rep = session.export(&out_mp4, Some(&spec)).unwrap();
        assert!(out_mp4.is_file());
        assert!(rep.swapped_from_proxy);
        assert_eq!(rep.source_used, src.to_string_lossy());
        assert_eq!((rep.width, rep.height), (1080, 1920));
        assert!(rep.caption_sidecar_path.is_some());

        // Export optimized palette GIF
        let gif_spec = CapCutPresetCatalog::by_id("capcut-gif-smooth")
            .unwrap()
            .export;
        let out_gif = dir.path().join("out.gif");
        let gif_rep = session.export(&out_gif, Some(&gif_spec)).unwrap();
        assert!(out_gif.is_file());
        assert_eq!(gif_rep.route_used, "gif-palette");
    }
}

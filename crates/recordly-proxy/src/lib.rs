//! `recordly-proxy` — Edit-proxy media generation, waveform peak extraction, filmstrip caching,
//! and automatic editor(proxy) <-> export(original) resolution.

pub mod config;
pub mod generator;
pub mod manager;
pub mod probe;

pub use config::{ProxyCodec, ProxyOptions, ProxyQualityPreset};
pub use generator::{
    GeneratedProxyFiles, extract_filmstrip_thumbnails, extract_waveform_peaks,
    fingerprint_media_file, transcode_proxy,
};
pub use manager::{ProxyManager, ProxyManagerStats, ProxyRecord};
pub use probe::{MediaMetadata, probe_media};

#[cfg(test)]
mod tests {
    use super::*;
    use recordly_core::hardware::find_binary;
    use recordly_core::project::RecordlyProject;
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn generates_real_proxy_waveform_filmstrip_and_switches_for_export() {
        let Some(ffmpeg) = find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH") else {
            return;
        };
        let dir = tempdir().unwrap();
        let source = dir.path().join("source_1080p.mp4");

        // Create a real 2-second 1080p30 video + 440Hz sine audio with FFmpeg
        let status = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-b:v",
                "12000k",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success());

        let mut mgr = ProxyManager::open(dir.path().join("proxy-cache")).unwrap();
        let mut project = RecordlyProject::new(source.to_string_lossy());
        let opts = ProxyOptions {
            quality: ProxyQualityPreset::UltraLight360p,
            generate_filmstrip_count: 4,
            ..Default::default()
        };

        let rec = mgr.attach_to_project(&mut project, &opts).unwrap();
        assert!(!rec.cache_hit);
        assert_eq!(rec.proxy_meta.height, 360);
        assert!(rec.proxy_size_bytes < rec.source_size_bytes);
        assert!(!rec.waveform_peaks.is_empty());
        assert!(!rec.thumbnail_paths.is_empty());

        // Editor uses proxy; final export automatically swaps back to full-res original!
        let (edit_src, edit_is_proxy) = ProxyManager::resolve_playback_path(&project, false);
        assert!(edit_is_proxy);
        assert_eq!(edit_src.to_string_lossy(), rec.proxy_path);

        let (export_src, export_is_proxy) = ProxyManager::resolve_playback_path(&project, true);
        assert!(!export_is_proxy);
        assert_eq!(export_src, source);

        // Second ensure_proxy call must be an instant cache hit!
        let rec2 = mgr.ensure_proxy(&source, &opts).unwrap();
        assert!(rec2.cache_hit);
    }
}

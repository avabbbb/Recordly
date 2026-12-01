//! Reproducible real-hardware benchmark harness measuring actual Rust Recordly performance & RSS.

use crate::engine::EditorSession;
use anyhow::Result;
use bytes::Bytes;
use recordly_cache::TieredCacheManager;
use recordly_core::hardware::find_binary;
use recordly_core::project::{EditorProjectState, SpeedRegion, TrimRegion, ZoomRegion};
use recordly_core::specs::CapCutPresetCatalog;
use recordly_core::telemetry::{MemorySnapshot, PerfTimer, sample_process_memory};
use recordly_core::timeline::TimelineEngine;
use recordly_proxy::{ProxyOptions, ProxyQualityPreset};
use recordly_snip::{
    AnnotationCanvas, AnnotationShape, ColorRgba, ScrollStitchConfig, create_synthetic_frame,
    stitch_vertical_scroll,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkReport {
    pub timeline_100k_queries_ms: f64,
    pub timeline_queries_per_sec: f64,
    pub cache_l1_hit_avg_ns: f64,
    pub cache_l2_mmap_read_avg_us: f64,
    pub snip_1080p_annotate_flatten_ms: f64,
    pub scroll_stitch_3x720p_ms: f64,
    pub proxy_1080p_to_540p_ms: Option<f64>,
    pub proxy_size_reduction_x: Option<f64>,
    pub smart_copy_export_ms: Option<f64>,
    pub smart_copy_realtime_x: Option<f64>,
    pub filtered_capcut_export_ms: Option<f64>,
    pub filtered_capcut_realtime_x: Option<f64>,
    pub filtered_encoder_used: Option<String>,
    pub memory_before: MemorySnapshot,
    pub memory_after: MemorySnapshot,
}

pub fn run_benchmark_suite(work_dir: &Path) -> Result<BenchmarkReport> {
    std::fs::create_dir_all(work_dir)?;
    let memory_before = sample_process_memory();

    // 1. Timeline O(log N) query benchmark (100,000 playhead + zoom evaluations across 50 edits)
    let mut state = EditorProjectState {
        source_duration_ms: 3_600_000, // 1-hour timeline
        ..Default::default()
    };
    for i in 0..25u64 {
        state.trim_regions.push(TrimRegion {
            id: format!("t-{i}"),
            start_ms: i * 120_000 + 10_000,
            end_ms: i * 120_000 + 25_000,
        });
        state.speed_regions.push(SpeedRegion {
            id: format!("s-{i}"),
            start_ms: i * 120_000 + 40_000,
            end_ms: i * 120_000 + 70_000,
            speed: 1.5,
        });
        state.zoom_regions.push(ZoomRegion {
            id: format!("z-{i}"),
            start_ms: i * 120_000 + 5_000,
            end_ms: i * 120_000 + 9_000,
            depth: 2.0,
            focus_x: 0.4,
            focus_y: 0.6,
            transition_ms: 350,
        });
    }
    let engine = TimelineEngine::new(state);
    let dur = engine.index().effective_duration_ms();
    let t_tl = PerfTimer::start();
    let mut sink = 0u64;
    for i in 0..100_000u64 {
        let pos = (i * 37) % dur;
        if let Some(src) = engine.index().map_output_to_source_ms(pos) {
            let z = engine.active_zoom_at_output(pos);
            sink = sink.wrapping_add(src ^ (z.scale.to_bits() as u64));
        }
    }
    std::hint::black_box(sink);
    let timeline_100k_queries_ms = t_tl.elapsed_ms();
    let timeline_queries_per_sec = 100_000.0 / (timeline_100k_queries_ms / 1000.0).max(1e-6);

    // 2. Multi-tier L1 RAM & L2 zero-copy mmap cache benchmark
    let cache = TieredCacheManager::open(
        work_dir.join("bench-cache"),
        16 * 1024 * 1024,
        128 * 1024 * 1024,
    )?;
    let blob = Bytes::from(vec![0x5Au8; 64 * 1024]);
    cache.put("bench-tile", blob)?;
    let t_l1 = PerfTimer::start();
    for _ in 0..50_000 {
        let hit = cache.l1_memory.get("bench-tile").unwrap();
        std::hint::black_box(hit.len());
    }
    let cache_l1_hit_avg_ns = (t_l1.elapsed_ms() * 1_000_000.0) / 50_000.0;

    let t_l2 = PerfTimer::start();
    for _ in 0..500 {
        let mm = cache.l2_disk.get_mmap("bench-tile")?.unwrap();
        std::hint::black_box(mm[0]);
    }
    let cache_l2_mmap_read_avg_us = (t_l2.elapsed_ms() * 1_000.0) / 500.0;

    // 3. Snipaste 1080p annotation flatten + 3x720p scroll stitch
    let base_1080p = create_synthetic_frame(1920, 1080, 11);
    let mut canvas = AnnotationCanvas::new();
    canvas.add(AnnotationShape::Rectangle {
        x: 100.0,
        y: 100.0,
        width: 500.0,
        height: 300.0,
        stroke_width: 4.0,
        color: ColorRgba::new(239, 68, 68, 255),
        filled: false,
    });
    canvas.add(AnnotationShape::Arrow {
        x1: 650.0,
        y1: 200.0,
        x2: 950.0,
        y2: 450.0,
        stroke_width: 5.0,
        head_size: 20.0,
        color: ColorRgba::new(34, 197, 94, 255),
    });
    canvas.add(AnnotationShape::Mosaic {
        x: 1000.0,
        y: 600.0,
        width: 320.0,
        height: 180.0,
        block_size: 12,
    });
    canvas.add(AnnotationShape::NumberedStep {
        cx: 120.0,
        cy: 120.0,
        number: 1,
        radius: 18.0,
        color: ColorRgba::new(239, 68, 68, 255),
        text_color: ColorRgba::new(255, 255, 255, 255),
    });
    let t_snip = PerfTimer::start();
    let flattened = canvas.flatten(&base_1080p);
    std::hint::black_box(flattened.width());
    let snip_1080p_annotate_flatten_ms = t_snip.elapsed_ms();

    let tall = create_synthetic_frame(640, 1200, 5);
    let sf0 = image::imageops::crop_imm(&tall, 0, 0, 640, 500).to_image();
    let sf1 = image::imageops::crop_imm(&tall, 0, 350, 640, 500).to_image();
    let sf2 = image::imageops::crop_imm(&tall, 0, 700, 640, 500).to_image();
    let t_scroll = PerfTimer::start();
    let (stitched, _) = stitch_vertical_scroll(&[sf0, sf1, sf2], &ScrollStitchConfig::default())?;
    std::hint::black_box(stitched.height());
    let scroll_stitch_3x720p_ms = t_scroll.elapsed_ms();

    // 4. Real FFmpeg video proxy + smart-copy export + CapCut filtered export
    let mut proxy_1080p_to_540p_ms = None;
    let mut proxy_size_reduction_x = None;
    let mut smart_copy_export_ms = None;
    let mut smart_copy_realtime_x = None;
    let mut filtered_capcut_export_ms = None;
    let mut filtered_capcut_realtime_x = None;
    let mut filtered_encoder_used = None;

    if let Some(ffmpeg) = find_binary("ffmpeg", "RECORDLY_FFMPEG_PATH") {
        let src_video = work_dir.join("bench_src_1080p.mp4");
        let st = Command::new(&ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1920x1080:rate=30:duration=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=4",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-b:v",
                "16000k",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
            ])
            .arg(&src_video)
            .status()?;

        if st.success() {
            let mut session =
                EditorSession::open_video(&src_video, work_dir.join("editor-cache"), 16, 256)?;
            let proxy_rec = session.ensure_proxy(&ProxyOptions {
                quality: ProxyQualityPreset::FastEdit540p,
                generate_filmstrip_count: 4,
                ..Default::default()
            })?;
            proxy_1080p_to_540p_ms = Some(proxy_rec.generation_ms);
            proxy_size_reduction_x = Some(proxy_rec.size_reduction_ratio);

            // Smart copy export (1080p -> 1080p untouched)
            let mut copy_spec = CapCutPresetCatalog::by_id("capcut-1080p30-recommended")
                .unwrap()
                .export;
            copy_spec.smart_copy = true;
            let copy_rep = session.export(work_dir.join("bench_copy.mp4"), Some(&copy_spec))?;
            smart_copy_export_ms = Some(copy_rep.elapsed_ms);
            smart_copy_realtime_x = Some(copy_rep.realtime_speedup_x);

            // CapCut 9:16 vertical Douyin export with hardware encoder
            let douyin_spec = CapCutPresetCatalog::by_id("capcut-douyin-9x16-1080p60")
                .unwrap()
                .export;
            let filt_rep =
                session.export(work_dir.join("bench_douyin.mp4"), Some(&douyin_spec))?;
            filtered_capcut_export_ms = Some(filt_rep.elapsed_ms);
            filtered_capcut_realtime_x = Some(filt_rep.realtime_speedup_x);
            filtered_encoder_used = Some(filt_rep.encoder_used);
        }
    }

    let memory_after = sample_process_memory();
    Ok(BenchmarkReport {
        timeline_100k_queries_ms,
        timeline_queries_per_sec,
        cache_l1_hit_avg_ns,
        cache_l2_mmap_read_avg_us,
        snip_1080p_annotate_flatten_ms,
        scroll_stitch_3x720p_ms,
        proxy_1080p_to_540p_ms,
        proxy_size_reduction_x,
        smart_copy_export_ms,
        smart_copy_realtime_x,
        filtered_capcut_export_ms,
        filtered_capcut_realtime_x,
        filtered_encoder_used,
        memory_before,
        memory_after,
    })
}

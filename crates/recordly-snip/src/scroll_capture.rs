//! Scrolling / Long Screenshot vertical overlap alignment and seamless stitching engine.
//!
//! Uses fast row-signature coarse search + 2D RGB Sum-of-Absolute-Differences (SAD) refinement
//! while ignoring static side scrollbars so web pages, chats, code editors, and long documents
//! stitch cleanly into a single crisp tall image!

use anyhow::{Result, bail};
use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollStitchConfig {
    /// Strip height (in pixels) sampled near the top of the next frame to align against previous frame.
    pub match_band_height: u32,
    /// Horizontal pixels ignored on the right edge (skips moving scrollbar thumb!).
    pub ignore_right_margin_px: u32,
    /// Ignore fixed sticky header pixels at top of subsequent frames.
    pub ignore_top_header_px: u32,
    /// Minimum pixel step required to consider a frame scrolled.
    pub min_scroll_step_px: u32,
    /// Maximum allowed mean RGB difference (0..255) per pixel to accept an overlap alignment.
    pub max_mean_abs_diff: f32,
}

impl Default for ScrollStitchConfig {
    fn default() -> Self {
        Self {
            match_band_height: 48,
            ignore_right_margin_px: 24,
            ignore_top_header_px: 0,
            min_scroll_step_px: 8,
            max_mean_abs_diff: 14.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameStitchStep {
    pub frame_index: usize,
    pub overlap_px: u32,
    pub appended_rows: u32,
    pub mean_abs_diff: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrollStitchReport {
    pub input_frames: usize,
    pub output_width: u32,
    pub output_height: u32,
    pub steps: Vec<FrameStitchStep>,
}

/// Stitches a sequence of vertically scrolled viewport captures into one seamless long screenshot.
pub fn stitch_vertical_scroll(
    frames: &[RgbaImage],
    cfg: &ScrollStitchConfig,
) -> Result<(RgbaImage, ScrollStitchReport)> {
    if frames.is_empty() {
        bail!("cannot stitch zero frames");
    }
    let width = frames[0].width();
    if width == 0 || frames[0].height() == 0 {
        bail!("invalid zero-dimension frame");
    }
    if frames.len() == 1 {
        let out = frames[0].clone();
        let h = out.height();
        return Ok((
            out,
            ScrollStitchReport {
                input_frames: 1,
                output_width: width,
                output_height: h,
                steps: Vec::new(),
            },
        ));
    }

    let mut placements: Vec<(usize, u32, u32)> = Vec::with_capacity(frames.len()); // (idx, src_y_start, dst_y)
    let mut steps = Vec::new();
    let mut total_height = frames[0].height();
    placements.push((0, 0, 0));

    let mut prev_idx = 0usize;
    for idx in 1..frames.len() {
        let prev = &frames[prev_idx];
        let curr = &frames[idx];
        if curr.width() != width {
            bail!(
                "frame {idx} width {} does not match frame 0 width {width}",
                curr.width()
            );
        }

        let header = cfg.ignore_top_header_px.min(curr.height() / 3);
        let band_h = cfg
            .match_band_height
            .min(curr.height().saturating_sub(header) / 2)
            .max(8);
        let active_w = width
            .saturating_sub(cfg.ignore_right_margin_px)
            .max(width / 2);

        // Search where `curr[header .. header + band_h]` matches inside `prev`
        let mut best_y_in_prev = None;
        let mut best_sad = f32::MAX;

        let max_search_y = prev.height().saturating_sub(band_h);
        let start_search_y = header.saturating_add(cfg.min_scroll_step_px).min(max_search_y);

        // Step by 2 pixels horizontally for ultra-fast SIMD-friendly matching
        let x_step = if active_w > 400 { 4 } else { 2 };

        for py in start_search_y..=max_search_y {
            let mut sad: u64 = 0;
            let mut count: u64 = 0;
            // Sample every 2nd row inside band for speed
            for dy in (0..band_h).step_by(2) {
                let row_prev = py + dy;
                let row_curr = header + dy;
                for x in (0..active_w).step_by(x_step) {
                    let p = prev.get_pixel(x, row_prev).0;
                    let c = curr.get_pixel(x, row_curr).0;
                    sad += (p[0] as i32 - c[0] as i32).unsigned_abs() as u64
                        + (p[1] as i32 - c[1] as i32).unsigned_abs() as u64
                        + (p[2] as i32 - c[2] as i32).unsigned_abs() as u64;
                    count += 3;
                }
            }
            let mean = (sad as f32) / (count.max(1) as f32);
            if mean < best_sad {
                best_sad = mean;
                best_y_in_prev = Some(py);
            }
        }

        if let Some(match_y) = best_y_in_prev {
            if best_sad <= cfg.max_mean_abs_diff {
                // `curr[header]` aligns with `prev[match_y]` -> overlap in prev is `prev.height() - match_y`
                let overlap_px = prev.height().saturating_sub(match_y);
                let src_y_start = (header + overlap_px).min(curr.height());
                let appended_rows = curr.height().saturating_sub(src_y_start);
                if appended_rows > 0 {
                    placements.push((idx, src_y_start, total_height));
                    total_height += appended_rows;
                    prev_idx = idx;
                }
                steps.push(FrameStitchStep {
                    frame_index: idx,
                    overlap_px,
                    appended_rows,
                    mean_abs_diff: best_sad,
                });
                continue;
            }
        }

        // If no overlap matched (e.g. jump scroll > 1 viewport), append cleanly after header
        let src_y_start = header;
        let appended_rows = curr.height().saturating_sub(src_y_start);
        placements.push((idx, src_y_start, total_height));
        total_height += appended_rows;
        prev_idx = idx;
        steps.push(FrameStitchStep {
            frame_index: idx,
            overlap_px: 0,
            appended_rows,
            mean_abs_diff: best_sad,
        });
    }

    let mut output = RgbaImage::from_pixel(width, total_height, Rgba([0, 0, 0, 255]));
    for (frame_idx, src_y_start, dst_y) in placements {
        let src = &frames[frame_idx];
        let copy_rows = src.height().saturating_sub(src_y_start);
        for row in 0..copy_rows {
            let sy = src_y_start + row;
            let dy = dst_y + row;
            for x in 0..width {
                output.put_pixel(x, dy, *src.get_pixel(x, sy));
            }
        }
    }

    Ok((
        output,
        ScrollStitchReport {
            input_frames: frames.len(),
            output_width: width,
            output_height: total_height,
            steps,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::imageops::crop_imm;

    #[test]
    fn stitches_overlapping_vertical_scroll_frames_to_exact_height() {
        // Build a synthetic 240x600 tall page with distinct colorful horizontal stripes
        let mut page = RgbaImage::new(240, 600);
        for (x, y, px) in page.enumerate_pixels_mut() {
            let stripe = (y / 12) * 37;
            *px = Rgba([
                ((stripe + x) % 256) as u8,
                ((stripe * 3 + y * 5) % 256) as u8,
                (((x * 7) ^ (y * 13)) % 256) as u8,
                255,
            ]);
        }

        // Slice into 3 overlapping 240x300 viewport frames scrolling by +150px each time
        let f0 = crop_imm(&page, 0, 0, 240, 300).to_image();
        let f1 = crop_imm(&page, 0, 150, 240, 300).to_image();
        let f2 = crop_imm(&page, 0, 300, 240, 300).to_image();

        let (stitched, report) =
            stitch_vertical_scroll(&[f0, f1, f2], &ScrollStitchConfig::default()).unwrap();
        assert_eq!(stitched.width(), 240);
        assert_eq!(stitched.height(), 600);
        assert_eq!(report.steps.len(), 2);
        assert_eq!(report.steps[0].overlap_px, 150);
        assert_eq!(report.steps[1].overlap_px, 150);
        assert_eq!(stitched.as_raw(), page.as_raw());
    }
}

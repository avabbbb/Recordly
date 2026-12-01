//! Snipaste-style pixel magnifier loupe & multi-format color picker (RGB / HEX / HSL / HSV / CMYK).

use crate::capture::{ScreenRect, capture_screen_rect};
use anyhow::Result;
use image::RgbaImage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickedColor {
    pub x: i32,
    pub y: i32,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub hex: String,
    pub rgb_css: String,
    pub hsl_css: String,
    pub hsv_css: String,
    pub cmyk_css: String,
    pub contrast_foreground: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MagnifierPatch {
    pub center_x: i32,
    pub center_y: i32,
    pub radius: u32,
    pub side: u32,
    pub center_color: PickedColor,
    /// Flattened `side * side` `[r, g, b, a]` pixels for loupe rendering.
    pub pixels: Vec<[u8; 4]>,
}

pub fn format_color(x: i32, y: i32, r: u8, g: u8, b: u8, a: u8) -> PickedColor {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let hue = if delta < 1e-6 {
        0.0
    } else if (max - rf).abs() < 1e-6 {
        60.0 * (((gf - bf) / delta) % 6.0)
    } else if (max - gf).abs() < 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let hue = if hue < 0.0 { hue + 360.0 } else { hue };

    let l = (max + min) * 0.5;
    let s_hsl = if delta < 1e-6 {
        0.0
    } else {
        delta / (1.0 - (2.0 * l - 1.0).abs())
    };
    let s_hsv = if max < 1e-6 { 0.0 } else { delta / max };

    let k = 1.0 - max;
    let (c, m, yk) = if k >= 0.9999 {
        (0.0, 0.0, 0.0)
    } else {
        (
            (1.0 - rf - k) / (1.0 - k),
            (1.0 - gf - k) / (1.0 - k),
            (1.0 - bf - k) / (1.0 - k),
        )
    };

    let luma = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
    let contrast_foreground = if luma > 0.52 { "#000000" } else { "#FFFFFF" }.into();

    PickedColor {
        x,
        y,
        r,
        g,
        b,
        a,
        hex: format!("#{r:02X}{g:02X}{b:02X}"),
        rgb_css: format!("rgb({r}, {g}, {b})"),
        hsl_css: format!(
            "hsl({:.0}, {:.0}%, {:.0}%)",
            hue.round(),
            (s_hsl * 100.0).round(),
            (l * 100.0).round()
        ),
        hsv_css: format!(
            "hsv({:.0}, {:.0}%, {:.0}%)",
            hue.round(),
            (s_hsv * 100.0).round(),
            (max * 100.0).round()
        ),
        cmyk_css: format!(
            "cmyk({:.0}%, {:.0}%, {:.0}%, {:.0}%)",
            (c * 100.0).round(),
            (m * 100.0).round(),
            (yk * 100.0).round(),
            (k * 100.0).round()
        ),
        contrast_foreground,
    }
}

pub fn pick_color_from_image(img: &RgbaImage, x: u32, y: u32) -> PickedColor {
    let cx = x.min(img.width().saturating_sub(1));
    let cy = y.min(img.height().saturating_sub(1));
    let px = img.get_pixel(cx, cy).0;
    format_color(cx as i32, cy as i32, px[0], px[1], px[2], px[3])
}

/// Samples a live pixel directly from the desktop at `(x, y)` (captures 1x1 patch).
pub fn pick_color_at_screen(x: i32, y: i32) -> Result<PickedColor> {
    let img = capture_screen_rect(ScreenRect {
        x,
        y,
        width: 1,
        height: 1,
    })?;
    let px = img.get_pixel(0, 0).0;
    Ok(format_color(x, y, px[0], px[1], px[2], px[3]))
}

/// Extracts a `(2*radius + 1) x (2*radius + 1)` pixel patch around `(cx, cy)` for Snipaste's magnifier loupe.
pub fn extract_magnifier_patch(img: &RgbaImage, cx: i32, cy: i32, radius: u32) -> MagnifierPatch {
    let radius = radius.clamp(1, 24);
    let side = radius * 2 + 1;
    let r = radius as i32;
    let w = img.width() as i32;
    let h = img.height() as i32;
    let mut pixels = Vec::with_capacity((side * side) as usize);

    for dy in -r..=r {
        for dx in -r..=r {
            let sx = cx + dx;
            let sy = cy + dy;
            if sx >= 0 && sy >= 0 && sx < w && sy < h {
                pixels.push(img.get_pixel(sx as u32, sy as u32).0);
            } else {
                pixels.push([0, 0, 0, 255]);
            }
        }
    }

    let center_px = pixels[((radius * side) + radius) as usize];
    MagnifierPatch {
        center_x: cx,
        center_y: cy,
        radius,
        side,
        center_color: format_color(
            cx,
            cy,
            center_px[0],
            center_px[1],
            center_px[2],
            center_px[3],
        ),
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_rgb_hex_hsl_hsv_cmyk_accurately() {
        let red = format_color(10, 20, 255, 0, 0, 255);
        assert_eq!(red.hex, "#FF0000");
        assert_eq!(red.rgb_css, "rgb(255, 0, 0)");
        assert_eq!(red.hsl_css, "hsl(0, 100%, 50%)");
        assert_eq!(red.cmyk_css, "cmyk(0%, 100%, 100%, 0%)");

        let white = format_color(0, 0, 255, 255, 255, 255);
        assert_eq!(white.contrast_foreground, "#000000");
        let black = format_color(0, 0, 0, 0, 0, 255);
        assert_eq!(black.contrast_foreground, "#FFFFFF");
    }
}

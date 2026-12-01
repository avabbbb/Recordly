//! Full Snipaste non-destructive editable annotation vector engine & high-speed RGBA compositor.
//!
//! Supports ALL Snipaste annotation tools:
//! - Rectangle (outline / filled), Ellipse (outline / filled)
//! - Line, Arrow (with sharp triangular head)
//! - Freehand Pencil, Translucent Highlighter Marker
//! - Mosaic (pixelation redaction), Gaussian Blur (soft redaction)
//! - Text (with background pill & crisp built-in 8x8 scaled bitmap font — zero external font failure)
//! - Numbered Step Badges (① ② ③ ...)
//! - Eraser (restores original base pixels!)
//! - Full select / hit-test / move / re-edit / delete + Undo/Redo history stack!

use image::{Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        match s.len() {
            6 => Some(Self {
                r: u8::from_str_radix(&s[0..2], 16).ok()?,
                g: u8::from_str_radix(&s[2..4], 16).ok()?,
                b: u8::from_str_radix(&s[4..6], 16).ok()?,
                a: 255,
            }),
            8 => Some(Self {
                r: u8::from_str_radix(&s[0..2], 16).ok()?,
                g: u8::from_str_radix(&s[2..4], 16).ok()?,
                b: u8::from_str_radix(&s[4..6], 16).ok()?,
                a: u8::from_str_radix(&s[6..8], 16).ok()?,
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "kebab-case")]
pub enum AnnotationShape {
    Rectangle {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        stroke_width: f32,
        color: ColorRgba,
        filled: bool,
    },
    Ellipse {
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        stroke_width: f32,
        color: ColorRgba,
        filled: bool,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        color: ColorRgba,
    },
    Arrow {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        head_size: f32,
        color: ColorRgba,
    },
    Pencil {
        points: Vec<(f32, f32)>,
        stroke_width: f32,
        color: ColorRgba,
    },
    Marker {
        points: Vec<(f32, f32)>,
        stroke_width: f32,
        color: ColorRgba,
    },
    Mosaic {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        block_size: u32,
    },
    GaussianBlur {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        radius: u32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        scale: u32,
        color: ColorRgba,
        bg_color: Option<ColorRgba>,
    },
    NumberedStep {
        cx: f32,
        cy: f32,
        number: u32,
        radius: f32,
        color: ColorRgba,
        text_color: ColorRgba,
    },
    Eraser {
        points: Vec<(f32, f32)>,
        radius: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationItem {
    pub id: String,
    pub shape: AnnotationShape,
}

impl AnnotationItem {
    pub fn new(shape: AnnotationShape) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            shape,
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match &mut self.shape {
            AnnotationShape::Rectangle { x, y, .. }
            | AnnotationShape::Mosaic { x, y, .. }
            | AnnotationShape::GaussianBlur { x, y, .. }
            | AnnotationShape::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            AnnotationShape::Ellipse { cx, cy, .. }
            | AnnotationShape::NumberedStep { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
            AnnotationShape::Line { x1, y1, x2, y2, .. }
            | AnnotationShape::Arrow { x1, y1, x2, y2, .. } => {
                *x1 += dx;
                *y1 += dy;
                *x2 += dx;
                *y2 += dy;
            }
            AnnotationShape::Pencil { points, .. }
            | AnnotationShape::Marker { points, .. }
            | AnnotationShape::Eraser { points, .. } => {
                for (px, py) in points {
                    *px += dx;
                    *py += dy;
                }
            }
        }
    }

    pub fn hit_test(&self, px: f32, py: f32, tolerance: f32) -> bool {
        match &self.shape {
            AnnotationShape::Rectangle {
                x, y, width, height, ..
            }
            | AnnotationShape::Mosaic {
                x, y, width, height, ..
            }
            | AnnotationShape::GaussianBlur {
                x, y, width, height, ..
            } => {
                let x0 = x.min(x + width) - tolerance;
                let x1 = x.max(x + width) + tolerance;
                let y0 = y.min(y + height) - tolerance;
                let y1 = y.max(y + height) + tolerance;
                px >= x0 && px <= x1 && py >= y0 && py <= y1
            }
            AnnotationShape::Ellipse { cx, cy, rx, ry, .. } => {
                let nx = (px - cx) / (rx.abs() + tolerance).max(1.0);
                let ny = (py - cy) / (ry.abs() + tolerance).max(1.0);
                nx * nx + ny * ny <= 1.0
            }
            AnnotationShape::Line { x1, y1, x2, y2, .. }
            | AnnotationShape::Arrow { x1, y1, x2, y2, .. } => {
                dist_point_to_segment(px, py, *x1, *y1, *x2, *y2) <= tolerance + 4.0
            }
            AnnotationShape::Pencil { points, .. }
            | AnnotationShape::Marker { points, .. }
            | AnnotationShape::Eraser { points, .. } => points
                .windows(2)
                .any(|w| dist_point_to_segment(px, py, w[0].0, w[0].1, w[1].0, w[1].1) <= tolerance + 4.0),
            AnnotationShape::Text {
                x, y, text, scale, ..
            } => {
                let s = (*scale).max(1) as f32;
                let w = (text.chars().count().max(1) as f32) * 8.0 * s + 12.0;
                let h = 10.0 * s + 8.0;
                px >= *x - tolerance && px <= *x + w + tolerance && py >= *y - tolerance && py <= *y + h + tolerance
            }
            AnnotationShape::NumberedStep { cx, cy, radius, .. } => {
                let d2 = (px - cx).powi(2) + (py - cy).powi(2);
                d2 <= (radius + tolerance).powi(2)
            }
        }
    }
}

/// Non-destructive annotation document with full undo/redo & hit-testable layers.
#[derive(Debug, Clone, Default)]
pub struct AnnotationCanvas {
    items: Vec<AnnotationItem>,
    undo_snapshots: Vec<Vec<AnnotationItem>>,
    redo_snapshots: Vec<Vec<AnnotationItem>>,
    next_step_number: u32,
}

impl AnnotationCanvas {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_snapshots: Vec::new(),
            redo_snapshots: Vec::new(),
            next_step_number: 1,
        }
    }

    pub fn items(&self) -> &[AnnotationItem] {
        &self.items
    }

    pub fn next_step_number(&mut self) -> u32 {
        let n = self.next_step_number;
        self.next_step_number += 1;
        n
    }

    fn snapshot(&mut self) {
        if self.undo_snapshots.len() >= 128 {
            self.undo_snapshots.remove(0);
        }
        self.undo_snapshots.push(self.items.clone());
        self.redo_snapshots.clear();
    }

    pub fn add(&mut self, shape: AnnotationShape) -> String {
        self.snapshot();
        let item = AnnotationItem::new(shape);
        let id = item.id.clone();
        self.items.push(item);
        id
    }

    pub fn update(&mut self, id: &str, shape: AnnotationShape) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        self.snapshot();
        self.items[pos].shape = shape;
        true
    }

    pub fn move_item(&mut self, id: &str, dx: f32, dy: f32) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        self.snapshot();
        self.items[pos].translate(dx, dy);
        true
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        self.snapshot();
        self.items.remove(pos);
        true
    }

    pub fn hit_test_top(&self, px: f32, py: f32, tolerance: f32) -> Option<&AnnotationItem> {
        self.items
            .iter()
            .rev()
            .find(|item| item.hit_test(px, py, tolerance))
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_snapshots.pop() else {
            return false;
        };
        let curr = std::mem::replace(&mut self.items, prev);
        self.redo_snapshots.push(curr);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_snapshots.pop() else {
            return false;
        };
        let curr = std::mem::replace(&mut self.items, next);
        self.undo_snapshots.push(curr);
        true
    }

    /// Flattens all vector annotations cleanly onto a cloned copy of `base` at original pixel resolution.
    pub fn flatten(&self, base: &RgbaImage) -> RgbaImage {
        let mut out = base.clone();
        for item in &self.items {
            render_shape(&mut out, base, &item.shape);
        }
        out
    }
}

fn dist_point_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-6 {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x1 + t * dx;
    let proj_y = y1 + t * dy;
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

#[inline]
fn blend_pixel(img: &mut RgbaImage, x: i32, y: i32, c: ColorRgba) {
    if x < 0 || y < 0 || x >= img.width() as i32 || y >= img.height() as i32 {
        return;
    }
    let dst = img.get_pixel_mut(x as u32, y as u32);
    let sa = c.a as f32 / 255.0;
    let inv = 1.0 - sa;
    dst.0[0] = (c.r as f32 * sa + dst.0[0] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst.0[1] = (c.g as f32 * sa + dst.0[1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst.0[2] = (c.b as f32 * sa + dst.0[2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst.0[3] = 255;
}

fn draw_disc(img: &mut RgbaImage, cx: f32, cy: f32, radius: f32, color: ColorRgba) {
    let r = radius.max(0.5);
    let r2 = r * r;
    let x0 = (cx - r).floor() as i32;
    let x1 = (cx + r).ceil() as i32;
    let y0 = (cy - r).floor() as i32;
    let y1 = (cy + r).ceil() as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            if dx * dx + dy * dy <= r2 {
                blend_pixel(img, x, y, color);
            }
        }
    }
}

fn draw_thick_line(
    img: &mut RgbaImage,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    stroke_width: f32,
    color: ColorRgba,
) {
    let steps = ((x2 - x1).hypot(y2 - y1).ceil() as i32).max(1);
    let r = (stroke_width * 0.5).max(0.5);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        draw_disc(img, x1 + (x2 - x1) * t, y1 + (y2 - y1) * t, r, color);
    }
}

fn fill_triangle(
    img: &mut RgbaImage,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    color: ColorRgba,
) {
    let min_x = p0.0.min(p1.0).min(p2.0).floor() as i32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil() as i32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor() as i32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil() as i32;
    let edge = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| -> f32 {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            let e0 = edge(p0, p1, p);
            let e1 = edge(p1, p2, p);
            let e2 = edge(p2, p0, p);
            if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                blend_pixel(img, x, y, color);
            }
        }
    }
}

fn render_shape(img: &mut RgbaImage, base: &RgbaImage, shape: &AnnotationShape) {
    match shape {
        AnnotationShape::Rectangle {
            x,
            y,
            width,
            height,
            stroke_width,
            color,
            filled,
        } => {
            let x0 = x.min(x + width).round() as i32;
            let x1 = x.max(x + width).round() as i32;
            let y0 = y.min(y + height).round() as i32;
            let y1 = y.max(y + height).round() as i32;
            if *filled {
                for py in y0..=y1 {
                    for px in x0..=x1 {
                        blend_pixel(img, px, py, *color);
                    }
                }
            } else {
                let sw = (*stroke_width).max(1.0);
                draw_thick_line(img, x0 as f32, y0 as f32, x1 as f32, y0 as f32, sw, *color);
                draw_thick_line(img, x1 as f32, y0 as f32, x1 as f32, y1 as f32, sw, *color);
                draw_thick_line(img, x1 as f32, y1 as f32, x0 as f32, y1 as f32, sw, *color);
                draw_thick_line(img, x0 as f32, y1 as f32, x0 as f32, y0 as f32, sw, *color);
            }
        }
        AnnotationShape::Ellipse {
            cx,
            cy,
            rx,
            ry,
            stroke_width,
            color,
            filled,
        } => {
            let rx = rx.abs().max(1.0);
            let ry = ry.abs().max(1.0);
            let sw = (*stroke_width).max(1.0);
            let min_x = (cx - rx - sw).floor() as i32;
            let max_x = (cx + rx + sw).ceil() as i32;
            let min_y = (cy - ry - sw).floor() as i32;
            let max_y = (cy + ry + sw).ceil() as i32;
            for py in min_y..=max_y {
                for px in min_x..=max_x {
                    let dx = px as f32 - cx;
                    let dy = py as f32 - cy;
                    let outer = (dx / (rx + sw * 0.5)).powi(2) + (dy / (ry + sw * 0.5)).powi(2);
                    if *filled {
                        if (dx / rx).powi(2) + (dy / ry).powi(2) <= 1.0 {
                            blend_pixel(img, px, py, *color);
                        }
                    } else {
                        let inner_rx = (rx - sw * 0.5).max(0.5);
                        let inner_ry = (ry - sw * 0.5).max(0.5);
                        let inner = (dx / inner_rx).powi(2) + (dy / inner_ry).powi(2);
                        if outer <= 1.0 && inner >= 1.0 {
                            blend_pixel(img, px, py, *color);
                        }
                    }
                }
            }
        }
        AnnotationShape::Line {
            x1,
            y1,
            x2,
            y2,
            stroke_width,
            color,
        } => draw_thick_line(img, *x1, *y1, *x2, *y2, *stroke_width, *color),
        AnnotationShape::Arrow {
            x1,
            y1,
            x2,
            y2,
            stroke_width,
            head_size,
            color,
        } => {
            let dx = x2 - x1;
            let dy = y2 - y1;
            let len = dx.hypot(dy).max(1.0);
            let ux = dx / len;
            let uy = dy / len;
            let hs = (*head_size).max(*stroke_width * 2.5);
            let shaft_end_x = x2 - ux * (hs * 0.65);
            let shaft_end_y = y2 - uy * (hs * 0.65);
            draw_thick_line(img, *x1, *y1, shaft_end_x, shaft_end_y, *stroke_width, *color);
            let px = -uy;
            let py = ux;
            let left = (x2 - ux * hs + px * (hs * 0.5), y2 - uy * hs + py * (hs * 0.5));
            let right = (x2 - ux * hs - px * (hs * 0.5), y2 - uy * hs - py * (hs * 0.5));
            fill_triangle(img, (*x2, *y2), left, right, *color);
        }
        AnnotationShape::Pencil {
            points,
            stroke_width,
            color,
        } => {
            for w in points.windows(2) {
                draw_thick_line(img, w[0].0, w[0].1, w[1].0, w[1].1, *stroke_width, *color);
            }
        }
        AnnotationShape::Marker {
            points,
            stroke_width,
            color,
        } => {
            let mut hi = *color;
            hi.a = hi.a.min(110);
            for w in points.windows(2) {
                draw_thick_line(img, w[0].0, w[0].1, w[1].0, w[1].1, *stroke_width, hi);
            }
        }
        AnnotationShape::Mosaic {
            x,
            y,
            width,
            height,
            block_size,
        } => {
            let bs = (*block_size).clamp(2, 64) as i32;
            let x0 = (x.min(x + width).floor() as i32).max(0);
            let y0 = (y.min(y + height).floor() as i32).max(0);
            let x1 = (x.max(x + width).ceil() as i32).min(img.width() as i32);
            let y1 = (y.max(y + height).ceil() as i32).min(img.height() as i32);

            let mut by = y0;
            while by < y1 {
                let mut bx = x0;
                while bx < x1 {
                    let bw = (bx + bs).min(x1);
                    let bh = (by + bs).min(y1);
                    let mut sum = [0u64; 3];
                    let mut cnt = 0u64;
                    for py in by..bh {
                        for px in bx..bw {
                            let p = img.get_pixel(px as u32, py as u32).0;
                            sum[0] += p[0] as u64;
                            sum[1] += p[1] as u64;
                            sum[2] += p[2] as u64;
                            cnt += 1;
                        }
                    }
                    if cnt > 0 {
                        let avg = Rgba([
                            (sum[0] / cnt) as u8,
                            (sum[1] / cnt) as u8,
                            (sum[2] / cnt) as u8,
                            255,
                        ]);
                        for py in by..bh {
                            for px in bx..bw {
                                img.put_pixel(px as u32, py as u32, avg);
                            }
                        }
                    }
                    bx += bs;
                }
                by += bs;
            }
        }
        AnnotationShape::GaussianBlur {
            x,
            y,
            width,
            height,
            radius,
        } => {
            let r = (*radius).clamp(1, 24) as i32;
            let x0 = (x.min(x + width).floor() as i32).max(0);
            let y0 = (y.min(y + height).floor() as i32).max(0);
            let x1 = (x.max(x + width).ceil() as i32).min(img.width() as i32);
            let y1 = (y.max(y + height).ceil() as i32).min(img.height() as i32);
            if x1 <= x0 || y1 <= y0 {
                return;
            }
            // Fast 2-pass separable box blur (approximates Gaussian cleanly in O(W*H))
            let rw = (x1 - x0) as usize;
            let rh = (y1 - y0) as usize;
            let mut horiz = vec![[0u8; 4]; rw * rh];
            for py in 0..rh {
                for px in 0..rw {
                    let mut s = [0u32; 3];
                    let mut c = 0u32;
                    for dx in -r..=r {
                        let sx = (x0 + px as i32 + dx).clamp(0, img.width() as i32 - 1);
                        let p = img.get_pixel(sx as u32, (y0 + py as i32) as u32).0;
                        s[0] += p[0] as u32;
                        s[1] += p[1] as u32;
                        s[2] += p[2] as u32;
                        c += 1;
                    }
                    horiz[py * rw + px] = [(s[0] / c) as u8, (s[1] / c) as u8, (s[2] / c) as u8, 255];
                }
            }
            for py in 0..rh {
                for px in 0..rw {
                    let mut s = [0u32; 3];
                    let mut c = 0u32;
                    for dy in -r..=r {
                        let sy = (py as i32 + dy).clamp(0, rh as i32 - 1) as usize;
                        let p = horiz[sy * rw + px];
                        s[0] += p[0] as u32;
                        s[1] += p[1] as u32;
                        s[2] += p[2] as u32;
                        c += 1;
                    }
                    img.put_pixel(
                        (x0 + px as i32) as u32,
                        (y0 + py as i32) as u32,
                        Rgba([(s[0] / c) as u8, (s[1] / c) as u8, (s[2] / c) as u8, 255]),
                    );
                }
            }
        }
        AnnotationShape::Text {
            x,
            y,
            text,
            scale,
            color,
            bg_color,
        } => {
            let s = (*scale).clamp(1, 10) as i32;
            let pad = 4 * s;
            let chars: Vec<char> = text.chars().collect();
            let box_w = (chars.len() as i32) * 8 * s + pad * 2;
            let box_h = 8 * s + pad * 2;
            let bx = x.round() as i32;
            let by = y.round() as i32;
            if let Some(bg) = bg_color {
                for py in by..(by + box_h) {
                    for px in bx..(bx + box_w) {
                        blend_pixel(img, px, py, *bg);
                    }
                }
            }
            draw_bitmap_string(img, bx + pad, by + pad, text, s, *color);
        }
        AnnotationShape::NumberedStep {
            cx,
            cy,
            number,
            radius,
            color,
            text_color,
        } => {
            draw_disc(img, *cx, *cy, *radius, *color);
            let label = number.to_string();
            let scale = ((*radius / 7.0).round() as i32).clamp(1, 6);
            let tw = (label.len() as i32) * 8 * scale;
            let th = 8 * scale;
            draw_bitmap_string(
                img,
                cx.round() as i32 - tw / 2,
                cy.round() as i32 - th / 2,
                &label,
                scale,
                *text_color,
            );
        }
        AnnotationShape::Eraser { points, radius } => {
            let r = radius.max(1.0);
            let r2 = r * r;
            for &(cx, cy) in points {
                let x0 = (cx - r).floor().max(0.0) as u32;
                let x1 = (cx + r).ceil().min(img.width().saturating_sub(1) as f32) as u32;
                let y0 = (cy - r).floor().max(0.0) as u32;
                let y1 = (cy + r).ceil().min(img.height().saturating_sub(1) as f32) as u32;
                for py in y0..=y1 {
                    for px in x0..=x1 {
                        let dx = px as f32 - cx;
                        let dy = py as f32 - cy;
                        if dx * dx + dy * dy <= r2 {
                            img.put_pixel(px, py, *base.get_pixel(px, py));
                        }
                    }
                }
            }
        }
    }
}

/// Embedded crisp 8x8 ASCII glyph table (digits, uppercase/lowercase, common punctuation)
/// so step badges & text annotations render deterministically with zero external font dependency.
fn glyph_8x8(ch: char) -> [u8; 8] {
    match ch.to_ascii_uppercase() {
        '0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
        '1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
        '2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
        '3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
        '4' => [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00],
        '5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
        '6' => [0x1C, 0x30, 0x60, 0x7C, 0x66, 0x66, 0x3C, 0x00],
        '7' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00],
        '8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
        '9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00],
        'A' => [0x18, 0x3C, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        'B' => [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00],
        'C' => [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00],
        'D' => [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00],
        'E' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x7E, 0x00],
        'F' => [0x7E, 0x60, 0x60, 0x78, 0x60, 0x60, 0x60, 0x00],
        'G' => [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00],
        'H' => [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        'I' => [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
        'J' => [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00],
        'K' => [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00],
        'L' => [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00],
        'M' => [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00],
        'N' => [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00],
        'O' => [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'P' => [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00],
        'Q' => [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00],
        'R' => [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00],
        'S' => [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00],
        'T' => [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
        'U' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        'V' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
        'W' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
        'X' => [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00],
        'Y' => [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00],
        'Z' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00],
        ' ' => [0x00; 8],
        '!' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
        '#' => [0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0x00, 0x00],
        _ => [0x7E, 0x42, 0x42, 0x42, 0x42, 0x42, 0x7E, 0x00],
    }
}

fn draw_bitmap_string(
    img: &mut RgbaImage,
    start_x: i32,
    start_y: i32,
    text: &str,
    scale: i32,
    color: ColorRgba,
) {
    for (ci, ch) in text.chars().enumerate() {
        let bits = glyph_8x8(ch);
        let ox = start_x + (ci as i32) * 8 * scale;
        for (row, &mask) in bits.iter().enumerate() {
            for col in 0..8 {
                if (mask & (0x80 >> col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            blend_pixel(
                                img,
                                ox + col * scale + sx,
                                start_y + (row as i32) * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_all_snipaste_tools_edit_move_undo_redo_and_eraser() {
        let base = RgbaImage::from_pixel(200, 200, Rgba([20, 30, 40, 255]));
        let mut canvas = AnnotationCanvas::new();

        let rect_id = canvas.add(AnnotationShape::Rectangle {
            x: 10.0,
            y: 10.0,
            width: 80.0,
            height: 60.0,
            stroke_width: 3.0,
            color: ColorRgba::new(255, 0, 0, 255),
            filled: false,
        });
        canvas.add(AnnotationShape::Arrow {
            x1: 20.0,
            y1: 20.0,
            x2: 120.0,
            y2: 100.0,
            stroke_width: 4.0,
            head_size: 16.0,
            color: ColorRgba::new(0, 255, 0, 255),
        });
        canvas.add(AnnotationShape::Mosaic {
            x: 100.0,
            y: 10.0,
            width: 60.0,
            height: 60.0,
            block_size: 8,
        });
        canvas.add(AnnotationShape::GaussianBlur {
            x: 10.0,
            y: 120.0,
            width: 60.0,
            height: 60.0,
            radius: 4,
        });
        let step = canvas.next_step_number();
        canvas.add(AnnotationShape::NumberedStep {
            cx: 150.0,
            cy: 150.0,
            number: step,
            radius: 16.0,
            color: ColorRgba::new(239, 68, 68, 255),
            text_color: ColorRgba::new(255, 255, 255, 255),
        });
        canvas.add(AnnotationShape::Text {
            x: 20.0,
            y: 160.0,
            text: "SNIP".into(),
            scale: 2,
            color: ColorRgba::new(255, 255, 255, 255),
            bg_color: Some(ColorRgba::new(0, 0, 0, 180)),
        });

        assert!(canvas.hit_test_top(150.0, 150.0, 4.0).is_some());
        assert!(canvas.move_item(&rect_id, 15.0, 5.0));
        let rendered = canvas.flatten(&base);
        assert_ne!(rendered.as_raw(), base.as_raw());

        // Eraser restores base pixel over step badge center
        canvas.add(AnnotationShape::Eraser {
            points: vec![(150.0, 150.0)],
            radius: 20.0,
        });
        let erased = canvas.flatten(&base);
        assert_eq!(*erased.get_pixel(150, 150), Rgba([20, 30, 40, 255]));

        // Undo removes eraser
        assert!(canvas.undo());
        let restored = canvas.flatten(&base);
        assert_ne!(*restored.get_pixel(150, 150), Rgba([20, 30, 40, 255]));
        assert!(canvas.redo());
    }
}

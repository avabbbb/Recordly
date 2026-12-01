//! Bounded Snipaste capture history ring (compressed PNG storage -> tiny RAM footprint).

use crate::annotations::AnnotationItem;
use crate::capture::ScreenRect;
use anyhow::Result;
use chrono::{DateTime, Utc};
use image::{ImageFormat, RgbaImage};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Cursor;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnipHistoryMeta {
    pub id: String,
    pub captured_at: DateTime<Utc>,
    pub region: ScreenRect,
    pub width: u32,
    pub height: u32,
    pub compressed_png_bytes: usize,
    pub annotation_count: usize,
}

pub struct SnipHistoryEntry {
    pub meta: SnipHistoryMeta,
    pub png_bytes: Vec<u8>,
    pub annotations: Vec<AnnotationItem>,
}

/// Keeps the last `max_items` captures compressed in memory (typically ~50–300 KB each)
/// so users can replay, re-edit, or re-pin any recent Snipaste capture instantaneously.
pub struct SnipHistory {
    entries: VecDeque<SnipHistoryEntry>,
    max_items: usize,
    max_total_bytes: usize,
    total_bytes: usize,
}

impl SnipHistory {
    pub fn new(max_items: usize, max_total_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            max_items: max_items.max(1),
            max_total_bytes: max_total_bytes.max(1024 * 1024),
            total_bytes: 0,
        }
    }

    pub fn push(
        &mut self,
        region: ScreenRect,
        image: &RgbaImage,
        annotations: Vec<AnnotationItem>,
    ) -> Result<SnipHistoryMeta> {
        let mut png_bytes = Vec::new();
        image.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)?;
        let len = png_bytes.len();
        let meta = SnipHistoryMeta {
            id: uuid::Uuid::new_v4().to_string(),
            captured_at: Utc::now(),
            region,
            width: image.width(),
            height: image.height(),
            compressed_png_bytes: len,
            annotation_count: annotations.len(),
        };

        while self.entries.len() >= self.max_items
            || (self.total_bytes + len > self.max_total_bytes && !self.entries.is_empty())
        {
            if let Some(old) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.png_bytes.len());
            }
        }
        self.total_bytes += len;
        self.entries.push_back(SnipHistoryEntry {
            meta: meta.clone(),
            png_bytes,
            annotations,
        });
        Ok(meta)
    }

    pub fn list(&self) -> Vec<SnipHistoryMeta> {
        self.entries.iter().rev().map(|e| e.meta.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&SnipHistoryEntry> {
        self.entries.iter().find(|e| e.meta.id == id)
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

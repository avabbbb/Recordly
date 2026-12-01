//! Content-defined chunking (CDC) and content-addressed manifest model for distributed storage.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkRef {
    pub hash: String,
    pub offset: u64,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageManifest {
    pub manifest_id: String,
    pub logical_name: String,
    pub media_kind: String,
    pub total_size: u64,
    pub unique_bytes: u64,
    pub dedup_ratio: String,
    pub root_hash: String,
    pub created_at: DateTime<Utc>,
    pub chunks: Vec<ChunkRef>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Fast content-defined chunking parameters (min 256 KiB, avg 1 MiB, max 4 MiB).
#[derive(Debug, Clone, Copy)]
pub struct ChunkingConfig {
    pub min_size: usize,
    pub avg_mask: u32,
    pub max_size: usize,
}

impl Default for ChunkingConfig {
    fn default() -> Self {
        Self {
            min_size: 256 * 1024,
            // 20 zero bits -> ~1 MiB average chunk size
            avg_mask: (1u32 << 20) - 1,
            max_size: 4 * 1024 * 1024,
        }
    }
}

/// Splits a byte slice into content-defined chunk ranges using a fast Gear-style rolling hash.
/// Editing or trimming the start of a recording still deduplicates all untouched trailing chunks!
pub fn content_defined_chunks(data: &[u8], cfg: ChunkingConfig) -> Vec<(usize, usize)> {
    if data.is_empty() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut start = 0usize;
    let len = data.len();

    while start < len {
        let remaining = len - start;
        if remaining <= cfg.min_size {
            ranges.push((start, len));
            break;
        }
        let max_end = (start + cfg.max_size).min(len);
        let mut hash: u32 = 0;
        let mut cut = max_end;
        let mut i = start + cfg.min_size;
        while i < max_end {
            // Fast mixing gear step
            hash = hash
                .wrapping_shl(1)
                .wrapping_add((data[i] as u32).wrapping_mul(0x9E37_79B1));
            if (hash & cfg.avg_mask) == 0 {
                cut = i + 1;
                break;
            }
            i += 1;
        }
        ranges.push((start, cut));
        start = cut;
    }

    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_defined_chunking_covers_entire_buffer_and_dedups_shifted_data() {
        let cfg = ChunkingConfig {
            min_size: 1024,
            avg_mask: (1 << 12) - 1, // ~4KB avg
            max_size: 16 * 1024,
        };
        let mut base = vec![0u8; 64 * 1024];
        for (i, b) in base.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 3)) & 0xff) as u8;
        }
        let c1 = content_defined_chunks(&base, cfg);
        assert_eq!(c1.first().unwrap().0, 0);
        assert_eq!(c1.last().unwrap().1, base.len());

        // Prepend 777 bytes -> CDC should re-synchronize and share hashes for trailing chunks!
        let mut shifted = vec![0xAAu8; 777];
        shifted.extend_from_slice(&base);
        let c2 = content_defined_chunks(&shifted, cfg);

        let hashes1: std::collections::HashSet<_> = c1
            .iter()
            .map(|&(s, e)| blake3::hash(&base[s..e]).to_hex().to_string())
            .collect();
        let shared = c2
            .iter()
            .filter(|&&(s, e)| hashes1.contains(&blake3::hash(&shifted[s..e]).to_hex().to_string()))
            .count();
        assert!(shared >= 2, "expected CDC boundary resync, shared={shared}");
    }
}

//! Strict byte-bounded L1 in-memory LRU cache using zero-copy `Bytes`.

use bytes::Bytes;
use lru::LruCache;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::num::NonZeroUsize;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCacheStats {
    pub entries: usize,
    pub used_bytes: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub hit_rate: f64,
}

struct Inner {
    lru: LruCache<String, Bytes>,
    used_bytes: usize,
    max_bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

/// Thread-safe L1 memory cache that strictly enforces `max_bytes`.
/// Guarantees editor frame/thumbnail/waveform memory never grows past its budget.
pub struct BoundedByteLruCache {
    inner: Mutex<Inner>,
}

impl BoundedByteLruCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                lru: LruCache::unbounded(),
                used_bytes: 0,
                max_bytes: max_bytes.max(1024),
                hits: 0,
                misses: 0,
                evictions: 0,
            }),
        }
    }

    pub fn with_max_entries(max_bytes: usize, max_entries: usize) -> Self {
        let cap = NonZeroUsize::new(max_entries.max(1)).expect("non-zero");
        Self {
            inner: Mutex::new(Inner {
                lru: LruCache::new(cap),
                used_bytes: 0,
                max_bytes: max_bytes.max(1024),
                hits: 0,
                misses: 0,
                evictions: 0,
            }),
        }
    }

    pub fn get(&self, key: &str) -> Option<Bytes> {
        let mut g = self.inner.lock();
        if let Some(val) = g.lru.get(key).cloned() {
            g.hits += 1;
            Some(val)
        } else {
            g.misses += 1;
            None
        }
    }

    /// Inserts `value`, evicting least-recently-used entries until `used_bytes <= max_bytes`.
    /// Returns `false` if a single item is larger than the entire `max_bytes` budget (refuses OOM).
    pub fn put(&self, key: impl Into<String>, value: Bytes) -> bool {
        let key = key.into();
        let mut g = self.inner.lock();
        let size = value.len();
        if size > g.max_bytes {
            return false;
        }
        if let Some(prev) = g.lru.pop(&key) {
            g.used_bytes = g.used_bytes.saturating_sub(prev.len());
        }
        while g.used_bytes + size > g.max_bytes {
            let Some((_, evicted)) = g.lru.pop_lru() else {
                break;
            };
            g.used_bytes = g.used_bytes.saturating_sub(evicted.len());
            g.evictions += 1;
        }
        if let Some((_, displaced)) = g.lru.push(key, value) {
            g.used_bytes = g.used_bytes.saturating_sub(displaced.len());
            g.evictions += 1;
        }
        g.used_bytes += size;
        true
    }

    pub fn remove(&self, key: &str) -> Option<Bytes> {
        let mut g = self.inner.lock();
        let removed = g.lru.pop(key)?;
        g.used_bytes = g.used_bytes.saturating_sub(removed.len());
        Some(removed)
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock();
        g.lru.clear();
        g.used_bytes = 0;
    }

    pub fn set_max_bytes(&self, max_bytes: usize) {
        let mut g = self.inner.lock();
        g.max_bytes = max_bytes.max(1024);
        while g.used_bytes > g.max_bytes {
            let Some((_, evicted)) = g.lru.pop_lru() else {
                break;
            };
            g.used_bytes = g.used_bytes.saturating_sub(evicted.len());
            g.evictions += 1;
        }
    }

    pub fn stats(&self) -> MemoryCacheStats {
        let g = self.inner.lock();
        let total = g.hits + g.misses;
        MemoryCacheStats {
            entries: g.lru.len(),
            used_bytes: g.used_bytes,
            max_bytes: g.max_bytes,
            hits: g.hits,
            misses: g.misses,
            evictions: g.evictions,
            hit_rate: if total > 0 {
                (g.hits as f64) / (total as f64)
            } else {
                0.0
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_strict_byte_budget_and_lru_eviction() {
        let cache = BoundedByteLruCache::new(1024);
        assert!(cache.put("a", Bytes::from(vec![1u8; 400])));
        assert!(cache.put("b", Bytes::from(vec![2u8; 400])));
        assert!(cache.get("a").is_some()); // 'a' becomes MRU, 'b' becomes LRU
        assert!(cache.put("c", Bytes::from(vec![3u8; 400]))); // evicts 'b'

        assert!(cache.get("b").is_none());
        assert!(cache.get("a").is_some());
        assert!(cache.get("c").is_some());
        let st = cache.stats();
        assert_eq!(st.used_bytes, 800);
        assert_eq!(st.evictions, 1);

        // Single item exceeding max_bytes is rejected cleanly without blowing budget
        assert!(!cache.put("huge", Bytes::from(vec![9u8; 2048])));
        assert_eq!(cache.stats().used_bytes, 800);
    }
}

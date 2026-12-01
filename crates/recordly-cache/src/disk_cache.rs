//! BLAKE3 content-addressed L2 NVMe disk cache with `memmap2` zero-copy reads and quota eviction.

use anyhow::{Context, Result};
use bytes::Bytes;
use memmap2::Mmap;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskCacheEntryMeta {
    pub key: String,
    pub blake3_hash: String,
    pub size_bytes: u64,
    pub last_access_epoch_ms: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskCacheStats {
    pub entries: usize,
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub evictions: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DiskIndexFile {
    entries: HashMap<String, DiskCacheEntryMeta>,
}

/// Content-addressed disk cache backed by BLAKE3 fanout files and zero-copy `memmap2`.
pub struct ContentDiskCache {
    root: PathBuf,
    max_bytes: u64,
    state: Mutex<DiskCacheState>,
}

struct DiskCacheState {
    entries: HashMap<String, DiskCacheEntryMeta>,
    used_bytes: u64,
    evictions: u64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl ContentDiskCache {
    pub fn open(root: impl AsRef<Path>, max_bytes: u64) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("objects"))?;

        let index_path = root.join("index.json");
        let mut entries = if index_path.exists() {
            fs::read_to_string(&index_path)
                .ok()
                .and_then(|s| serde_json::from_str::<DiskIndexFile>(&s).ok())
                .map(|i| i.entries)
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        // Reconcile missing object files
        entries.retain(|_, meta| Self::object_path_for(&root, &meta.blake3_hash).is_file());
        let used_bytes = entries.values().map(|e| e.size_bytes).sum();

        Ok(Self {
            root,
            max_bytes: max_bytes.max(1024 * 1024),
            state: Mutex::new(DiskCacheState {
                entries,
                used_bytes,
                evictions: 0,
            }),
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root
    }

    fn object_path_for(root: &Path, hash: &str) -> PathBuf {
        let prefix = hash.get(0..2).unwrap_or("00");
        root.join("objects").join(prefix).join(hash)
    }

    pub fn put(&self, key: &str, data: &[u8]) -> Result<DiskCacheEntryMeta> {
        let hash = blake3::hash(data).to_hex().to_string();
        let obj_path = Self::object_path_for(&self.root, &hash);
        if !obj_path.exists() {
            if let Some(parent) = obj_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp = obj_path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
            fs::write(&tmp, data)?;
            fs::rename(&tmp, &obj_path)?;
        }

        let meta = DiskCacheEntryMeta {
            key: key.to_string(),
            blake3_hash: hash,
            size_bytes: data.len() as u64,
            last_access_epoch_ms: now_epoch_ms(),
        };

        let mut g = self.state.lock();
        if let Some(prev) = g.entries.insert(key.to_string(), meta.clone()) {
            g.used_bytes = g.used_bytes.saturating_sub(prev.size_bytes);
        }
        g.used_bytes += meta.size_bytes;

        self.evict_if_needed_locked(&mut g)?;
        self.persist_index_locked(&g)?;
        Ok(meta)
    }

    /// Zero-copy OS page-cache mapped read (no heap allocation of full payload!).
    pub fn get_mmap(&self, key: &str) -> Result<Option<Mmap>> {
        let path = {
            let mut g = self.state.lock();
            let Some(meta) = g.entries.get_mut(key) else {
                return Ok(None);
            };
            meta.last_access_epoch_ms = now_epoch_ms();
            Self::object_path_for(&self.root, &meta.blake3_hash)
        };
        if !path.is_file() {
            return Ok(None);
        }
        let file = File::open(&path)
            .with_context(|| format!("failed to open cache object {}", path.display()))?;
        // SAFETY: Content-addressed cache objects are immutable once atomically renamed into place.
        let mmap = unsafe { Mmap::map(&file)? };
        Ok(Some(mmap))
    }

    pub fn get_bytes(&self, key: &str) -> Result<Option<Bytes>> {
        let Some(mmap) = self.get_mmap(key)? else {
            return Ok(None);
        };
        Ok(Some(Bytes::copy_from_slice(&mmap)))
    }

    pub fn contains(&self, key: &str) -> bool {
        self.state.lock().entries.contains_key(key)
    }

    pub fn remove(&self, key: &str) -> Result<bool> {
        let mut g = self.state.lock();
        let Some(removed) = g.entries.remove(key) else {
            return Ok(false);
        };
        g.used_bytes = g.used_bytes.saturating_sub(removed.size_bytes);
        let still_referenced = g
            .entries
            .values()
            .any(|e| e.blake3_hash == removed.blake3_hash);
        if !still_referenced {
            let _ = fs::remove_file(Self::object_path_for(&self.root, &removed.blake3_hash));
        }
        self.persist_index_locked(&g)?;
        Ok(true)
    }

    pub fn clear(&self) -> Result<()> {
        let mut g = self.state.lock();
        g.entries.clear();
        g.used_bytes = 0;
        let obj_dir = self.root.join("objects");
        if obj_dir.exists() {
            fs::remove_dir_all(&obj_dir)?;
            fs::create_dir_all(&obj_dir)?;
        }
        self.persist_index_locked(&g)?;
        Ok(())
    }

    pub fn stats(&self) -> DiskCacheStats {
        let g = self.state.lock();
        DiskCacheStats {
            entries: g.entries.len(),
            used_bytes: g.used_bytes,
            max_bytes: self.max_bytes,
            evictions: g.evictions,
        }
    }

    fn evict_if_needed_locked(&self, g: &mut DiskCacheState) -> Result<()> {
        if g.used_bytes <= self.max_bytes {
            return Ok(());
        }
        let mut by_age: Vec<(String, u64)> = g
            .entries
            .iter()
            .map(|(k, v)| (k.clone(), v.last_access_epoch_ms))
            .collect();
        by_age.sort_by_key(|&(_, ts)| ts);

        for (key, _) in by_age {
            if g.used_bytes <= self.max_bytes {
                break;
            }
            if let Some(evicted) = g.entries.remove(&key) {
                g.used_bytes = g.used_bytes.saturating_sub(evicted.size_bytes);
                g.evictions += 1;
                let still_referenced = g
                    .entries
                    .values()
                    .any(|e| e.blake3_hash == evicted.blake3_hash);
                if !still_referenced {
                    let _ = fs::remove_file(Self::object_path_for(&self.root, &evicted.blake3_hash));
                }
            }
        }
        Ok(())
    }

    fn persist_index_locked(&self, g: &DiskCacheState) -> Result<()> {
        let index_path = self.root.join("index.json");
        let tmp = self
            .root
            .join(format!("index.{}.tmp", uuid::Uuid::new_v4()));
        let payload = serde_json::to_vec(&DiskIndexFile {
            entries: g.entries.clone(),
        })?;
        fs::write(&tmp, payload)?;
        fs::rename(&tmp, &index_path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn disk_cache_mmap_reads_and_deduplicates_and_evicts() {
        let dir = tempdir().unwrap();
        let cache = ContentDiskCache::open(dir.path(), 1024 * 1024).unwrap();
        let data = vec![42u8; 400_000];
        let m1 = cache.put("frame-1", &data).unwrap();
        let m2 = cache.put("frame-2", &data).unwrap();
        // Same content -> identical BLAKE3 hash (automatic deduplication!)
        assert_eq!(m1.blake3_hash, m2.blake3_hash);

        let mapped = cache.get_mmap("frame-1").unwrap().unwrap();
        assert_eq!(mapped.len(), 400_000);
        assert_eq!(mapped[0], 42);
        drop(mapped);

        // Third 400KB entry pushes total logical accounting to 1.2MB > 1MB quota -> evicts oldest
        let data3 = vec![7u8; 400_000];
        cache.put("frame-3", &data3).unwrap();
        assert!(cache.stats().used_bytes <= 1024 * 1024);
        assert!(cache.stats().evictions >= 1);
    }
}

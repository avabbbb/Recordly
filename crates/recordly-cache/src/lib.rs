//! `recordly-cache` — Multi-tier bounded RAM LRU cache, BLAKE3 zero-copy `memmap2` NVMe disk
//! cache, and content-addressed Distributed Storage Engine (Local/NAS, S3/MinIO, WebDAV, LAN Peer).

pub mod disk_cache;
pub mod distributed;
pub mod manifest;
pub mod memory_cache;

pub use disk_cache::{ContentDiskCache, DiskCacheEntryMeta, DiskCacheStats};
pub use distributed::{
    DistributedStorageEngine, GcReport, LanPeerBackend, LanPeerServer, LocalFsBackend,
    S3BackendConfig, S3CompatibleBackend, StorageBackend, SyncReport, WebDavBackend,
    WebDavBackendConfig,
};
pub use manifest::{ChunkRef, ChunkingConfig, StorageManifest, content_defined_chunks};
pub use memory_cache::{BoundedByteLruCache, MemoryCacheStats};

use anyhow::Result;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TieredCacheStats {
    pub l1_memory: MemoryCacheStats,
    pub l2_disk: DiskCacheStats,
}

/// Unified L1 (bounded RAM) + L2 (zero-copy mmap NVMe disk) cache manager for frames, thumbnails,
/// waveforms, and proxy artifacts.
pub struct TieredCacheManager {
    pub l1_memory: BoundedByteLruCache,
    pub l2_disk: ContentDiskCache,
}

impl TieredCacheManager {
    pub fn open(
        disk_root: impl AsRef<Path>,
        l1_max_bytes: usize,
        l2_max_bytes: u64,
    ) -> Result<Self> {
        Ok(Self {
            l1_memory: BoundedByteLruCache::new(l1_max_bytes),
            l2_disk: ContentDiskCache::open(disk_root, l2_max_bytes)?,
        })
    }

    /// Reads L1 first; on miss, promotes from L2 zero-copy disk cache into L1.
    pub fn get(&self, key: &str) -> Result<Option<Bytes>> {
        if let Some(hit) = self.l1_memory.get(key) {
            return Ok(Some(hit));
        }
        if let Some(disk_hit) = self.l2_disk.get_bytes(key)? {
            self.l1_memory.put(key.to_string(), disk_hit.clone());
            return Ok(Some(disk_hit));
        }
        Ok(None)
    }

    /// Writes to both L1 RAM cache and L2 persistent BLAKE3 disk cache.
    pub fn put(&self, key: &str, data: Bytes) -> Result<()> {
        self.l2_disk.put(key, &data)?;
        self.l1_memory.put(key.to_string(), data);
        Ok(())
    }

    pub fn clear_all(&self) -> Result<()> {
        self.l1_memory.clear();
        self.l2_disk.clear()
    }

    pub fn stats(&self) -> TieredCacheStats {
        TieredCacheStats {
            l1_memory: self.l1_memory.stats(),
            l2_disk: self.l2_disk.stats(),
        }
    }
}

//! Persistent Proxy Media Registry & Automatic Editor/Export Source Switcher.

use crate::config::ProxyOptions;
use crate::generator::{fingerprint_media_file, transcode_proxy};
use crate::probe::MediaMetadata;
use anyhow::Result;
use chrono::{DateTime, Utc};
use recordly_core::project::RecordlyProject;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyRecord {
    pub fingerprint: String,
    pub source_path: String,
    pub proxy_path: String,
    pub quality_id: String,
    pub all_intra: bool,
    pub encoder_used: String,
    pub source_size_bytes: u64,
    pub proxy_size_bytes: u64,
    pub size_reduction_ratio: f64,
    pub source_meta: MediaMetadata,
    pub proxy_meta: MediaMetadata,
    pub waveform_peaks: Vec<f32>,
    pub thumbnail_paths: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub generation_ms: f64,
    pub cache_hit: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProxyRegistryIndex {
    records: HashMap<String, ProxyRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyManagerStats {
    pub proxy_count: usize,
    pub total_proxy_bytes: u64,
    pub total_source_bytes: u64,
    pub average_size_reduction_ratio: f64,
}

pub struct ProxyManager {
    root: PathBuf,
    index: ProxyRegistryIndex,
}

impl ProxyManager {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("media"))?;
        fs::create_dir_all(root.join("thumbs"))?;
        let index_path = root.join("proxy-index.json");
        let mut index = if index_path.is_file() {
            fs::read_to_string(&index_path)
                .ok()
                .and_then(|s| serde_json::from_str::<ProxyRegistryIndex>(&s).ok())
                .unwrap_or_default()
        } else {
            ProxyRegistryIndex::default()
        };
        index
            .records
            .retain(|_, r| Path::new(&r.proxy_path).is_file());
        Ok(Self { root, index })
    }

    fn key_for(fingerprint: &str, opts: &ProxyOptions) -> String {
        format!(
            "{}-{}-{}",
            fingerprint,
            opts.quality.id(),
            if opts.all_intra { "intra" } else { "gop15" }
        )
    }

    /// Generates (or instantly returns cached) edit proxy for `source_path`.
    pub fn ensure_proxy(
        &mut self,
        source_path: impl AsRef<Path>,
        opts: &ProxyOptions,
    ) -> Result<ProxyRecord> {
        let source_path = source_path.as_ref();
        let fp = fingerprint_media_file(source_path)?;
        let key = Self::key_for(&fp, opts);

        if let Some(existing) = self.index.records.get(&key) {
            if Path::new(&existing.proxy_path).is_file() {
                let mut hit = existing.clone();
                hit.cache_hit = true;
                return Ok(hit);
            }
        }

        let proxy_file = self
            .root
            .join("media")
            .join(format!("{key}.{}", opts.codec.container_ext()));
        let thumb_dir = self.root.join("thumbs").join(&key);
        let generated = transcode_proxy(source_path, &proxy_file, Some(&thumb_dir), opts)?;

        let src_bytes = generated.source_meta.file_size_bytes.max(1);
        let proxy_bytes = generated.proxy_meta.file_size_bytes.max(1);
        let reduction = (src_bytes as f64) / (proxy_bytes as f64);

        let record = ProxyRecord {
            fingerprint: key.clone(),
            source_path: source_path.to_string_lossy().to_string(),
            proxy_path: generated.proxy_video_path.to_string_lossy().to_string(),
            quality_id: opts.quality.id().to_string(),
            all_intra: opts.all_intra,
            encoder_used: generated.encoder_used,
            source_size_bytes: src_bytes,
            proxy_size_bytes: proxy_bytes,
            size_reduction_ratio: reduction,
            source_meta: generated.source_meta,
            proxy_meta: generated.proxy_meta,
            waveform_peaks: generated.waveform_peaks,
            thumbnail_paths: generated
                .thumbnail_paths
                .into_iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect(),
            created_at: Utc::now(),
            generation_ms: generated.elapsed_ms,
            cache_hit: false,
        };

        self.index.records.insert(key, record.clone());
        self.save_index()?;
        Ok(record)
    }

    /// Attaches a proxy to a `RecordlyProject` so the editor uses it while export uses original.
    pub fn attach_to_project(
        &mut self,
        project: &mut RecordlyProject,
        opts: &ProxyOptions,
    ) -> Result<ProxyRecord> {
        let rec = self.ensure_proxy(&project.video_path, opts)?;
        project.proxy_path = Some(rec.proxy_path.clone());
        project.use_proxy_in_editor = true;
        if project.editor.source_duration_ms == 0 {
            project.editor.source_duration_ms = rec.source_meta.duration_ms;
        }
        Ok(rec)
    }

    /// Resolves source path: interactive editor uses proxy if enabled & present; export ALWAYS uses original!
    pub fn resolve_playback_path(project: &RecordlyProject, for_export: bool) -> (PathBuf, bool) {
        if !for_export && project.use_proxy_in_editor {
            if let Some(proxy) = project.proxy_path.as_deref() {
                let p = PathBuf::from(proxy);
                if p.is_file() {
                    return (p, true);
                }
            }
        }
        (PathBuf::from(&project.video_path), false)
    }

    pub fn list(&self) -> Vec<ProxyRecord> {
        let mut items: Vec<_> = self.index.records.values().cloned().collect();
        items.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        items
    }

    pub fn stats(&self) -> ProxyManagerStats {
        let count = self.index.records.len();
        let total_proxy: u64 = self.index.records.values().map(|r| r.proxy_size_bytes).sum();
        let total_src: u64 = self.index.records.values().map(|r| r.source_size_bytes).sum();
        let avg_ratio = if total_proxy > 0 {
            (total_src as f64) / (total_proxy as f64)
        } else {
            1.0
        };
        ProxyManagerStats {
            proxy_count: count,
            total_proxy_bytes: total_proxy,
            total_source_bytes: total_src,
            average_size_reduction_ratio: avg_ratio,
        }
    }

    pub fn clear_all(&mut self) -> Result<usize> {
        let n = self.index.records.len();
        self.index.records.clear();
        let media = self.root.join("media");
        let thumbs = self.root.join("thumbs");
        if media.exists() {
            fs::remove_dir_all(&media)?;
            fs::create_dir_all(&media)?;
        }
        if thumbs.exists() {
            fs::remove_dir_all(&thumbs)?;
            fs::create_dir_all(&thumbs)?;
        }
        self.save_index()?;
        Ok(n)
    }

    fn save_index(&self) -> Result<()> {
        let path = self.root.join("proxy-index.json");
        let tmp = self.root.join("proxy-index.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.index)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

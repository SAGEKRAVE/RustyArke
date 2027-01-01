//! Persistent cache of calculated folder sizes (logical bytes and size on disk)
//! remembered across restarts.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/foldersize.rs`, MIT).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const MAX_CACHE_ENTRIES: usize = 10_000;

/// Cached folder size measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSizeEntry {
    /// Total logical file bytes inside the folder.
    pub logical_bytes: u64,
    /// Total allocated bytes on disk (cluster-rounded / compressed).
    pub size_on_disk_bytes: u64,
    /// Folder modification timestamp (Unix milliseconds) when measured.
    pub modified_ms: i64,
}

/// Bounded persistent cache of folder sizes keyed by normalized path.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FolderSizeCache {
    entries: HashMap<String, FolderSizeEntry>,
    order: VecDeque<String>,
}

impl FolderSizeCache {
    /// Loads the cache from `path`, returning an empty cache if missing or invalid.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Atomically persists the cache to `path`.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Looks up a cached size if its recorded `modified_ms` matches.
    pub fn get(&self, path: &Path, modified_ms: i64) -> Option<FolderSizeEntry> {
        let key = normalize_key(path);
        let entry = self.entries.get(&key).copied()?;
        (entry.modified_ms == modified_ms).then_some(entry)
    }

    /// Inserts or updates a folder size measurement, evicting oldest entries past [`MAX_CACHE_ENTRIES`].
    pub fn insert(&mut self, path: &Path, entry: FolderSizeEntry) {
        let key = normalize_key(path);
        if self.entries.contains_key(&key) {
            self.order.retain(|k| k != &key);
        }
        self.entries.insert(key.clone(), entry);
        self.order.push_back(key);
        while self.entries.len() > MAX_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Invalidates any cached entry for `path`.
    pub fn invalidate(&mut self, path: &Path) {
        let key = normalize_key(path);
        self.entries.remove(&key);
        self.order.retain(|k| k != &key);
    }
}

/// Rounds `logical_bytes` up to `cluster_bytes` (default 4096 when unknown) for size-on-disk estimates.
pub const fn round_to_cluster(logical_bytes: u64, cluster_bytes: u64) -> u64 {
    if logical_bytes == 0 {
        return 0;
    }
    let cluster = if cluster_bytes == 0 {
        4096
    } else {
        cluster_bytes
    };
    logical_bytes.div_ceil(cluster).saturating_mul(cluster)
}

fn normalize_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        raw.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_persists_and_invalidates_on_mtime_change() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("folder_sizes.json");
        let dir = tmp.path().join("Projects");

        let mut cache = FolderSizeCache::default();
        cache.insert(
            &dir,
            FolderSizeEntry {
                logical_bytes: 12_345,
                size_on_disk_bytes: 16_384,
                modified_ms: 1_700_000_000_000,
            },
        );
        cache.save(&db).unwrap();

        let loaded = FolderSizeCache::load(&db);
        assert_eq!(
            loaded.get(&dir, 1_700_000_000_000).map(|e| e.logical_bytes),
            Some(12_345)
        );
        assert!(loaded.get(&dir, 1_700_000_000_001).is_none());
        assert_eq!(round_to_cluster(1, 4096), 4096);
        assert_eq!(round_to_cluster(0, 4096), 0);
    }
}

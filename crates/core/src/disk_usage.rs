//! Background disk usage scanner for folder treemap visualization.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/diskusage.rs`, MIT).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::folder_size_cache::round_to_cluster;
use crate::treemap::{Rect, squarify};

/// Size metric for disk usage analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageMetric {
    /// Logical file byte length.
    #[default]
    Logical,
    /// Cluster-rounded allocated size on disk.
    OnDisk,
}

/// One node in a scanned directory tree.
#[derive(Debug, Clone)]
pub struct DiskNode {
    /// Entry name.
    pub name: String,
    /// Full path.
    pub path: PathBuf,
    /// Whether this node is a directory.
    pub is_dir: bool,
    /// Total logical bytes (subtree sum for directories).
    pub logical_bytes: u64,
    /// Total size on disk (subtree sum for directories).
    pub on_disk_bytes: u64,
    /// Direct children sorted descending by selected metric.
    pub children: Vec<Self>,
}

impl DiskNode {
    /// Returns bytes according to `metric`.
    pub const fn bytes(&self, metric: UsageMetric) -> u64 {
        match metric {
            UsageMetric::Logical => self.logical_bytes,
            UsageMetric::OnDisk => self.on_disk_bytes,
        }
    }

    /// Computes a squarified treemap layout for this node's direct children inside `bounds`.
    pub fn treemap_children(&self, bounds: Rect, metric: UsageMetric) -> Vec<(&Self, Rect)> {
        let weights: Vec<u64> = self.children.iter().map(|c| c.bytes(metric)).collect();
        let rects = squarify(&weights, bounds);
        self.children.iter().zip(rects).collect()
    }
}

/// Scans `root` on the calling (background) thread, skipping symlinks/reparse points.
pub fn scan_tree(
    root: &Path,
    cluster_bytes: u64,
    metric: UsageMetric,
    cancel: &AtomicBool,
) -> std::io::Result<DiskNode> {
    crate::fs::debug_assert_not_ui_thread("disk_usage::scan_tree", root);
    Ok(scan_dir(root, cluster_bytes, metric, cancel))
}

fn scan_dir(
    dir: &Path,
    cluster_bytes: u64,
    metric: UsageMetric,
    cancel: &AtomicBool,
) -> DiskNode {
    let name = dir
        .file_name()
        .map_or_else(|| dir.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
    let mut children = Vec::new();
    let mut logical_sum = 0u64;
    let mut on_disk_sum = 0u64;

    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let child = scan_dir(&path, cluster_bytes, metric, cancel);
                logical_sum = logical_sum.saturating_add(child.logical_bytes);
                on_disk_sum = on_disk_sum.saturating_add(child.on_disk_bytes);
                children.push(child);
            } else {
                let sz = meta.len();
                let disk = round_to_cluster(sz, cluster_bytes);
                logical_sum = logical_sum.saturating_add(sz);
                on_disk_sum = on_disk_sum.saturating_add(disk);
                children.push(DiskNode {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path,
                    is_dir: false,
                    logical_bytes: sz,
                    on_disk_bytes: disk,
                    children: Vec::new(),
                });
            }
        }
    }

    children.sort_by_key(|c| std::cmp::Reverse(c.bytes(metric)));
    DiskNode {
        name,
        path: dir.to_path_buf(),
        is_dir: true,
        logical_bytes: logical_sum,
        on_disk_bytes: on_disk_sum,
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_tree_and_computes_treemap() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("big.bin"), vec![1u8; 8000]).unwrap();
        fs::write(tmp.path().join("sub").join("small.bin"), vec![2u8; 500]).unwrap();

        let cancel = AtomicBool::new(false);
        let tree = scan_tree(tmp.path(), 4096, UsageMetric::Logical, &cancel).unwrap();
        assert_eq!(tree.logical_bytes, 8500);
        assert_eq!(tree.on_disk_bytes, 8192 + 4096);
        assert_eq!(tree.children[0].name, "big.bin");

        let layout = tree.treemap_children(Rect::new(0.0, 0.0, 400.0, 200.0), UsageMetric::Logical);
        assert_eq!(layout.len(), 2);
        assert!(layout[0].1.area() > layout[1].1.area());
    }
}

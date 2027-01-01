//! Pure-Rust ISO 9660 and UDF reading and extraction via `hadris-iso` and `hadris-udf` (MIT).
//!
//! Adapted from `rustyfiles` (`crates/rf-archive/src/iso.rs`, MIT).

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;

use hadris_fs::sync::FileSystem;
use hadris_fs::{DirCursor, FileType, MountOptions, NodeId, OpenMode};
use hadris_io::StdIo;
use hadris_iso::sync::IsoFs;
use hadris_storage::sync::StreamDevice;
use hadris_storage::{BlockSize, ReadOnly};
use hadris_udf::sync::UdfFs;

use super::safety::{
    MAX_ARCHIVE_ENTRIES, check_bomb_limits, copy_zone_identifier, validate_entry_path,
};
use super::{
    ArchiveError, ArchiveItem, ArchiveListing, ExtractOptions, ExtractProgress, ExtractSummary,
    safe_relative_path,
};

const MAX_ISO_DEPTH: usize = 64;

type IsoDevice = StreamDevice<ReadOnly<StdIo<File>>>;

struct IsoNode {
    path: String,
    id: NodeId,
    is_dir: bool,
    size: u64,
}

fn open_device(path: &Path) -> Result<IsoDevice, ArchiveError> {
    let file = File::open(path).map_err(|source| ArchiveError::Open {
        path: path.to_path_buf(),
        source,
    })?;
    let block_size = BlockSize::new(2048).ok_or_else(|| ArchiveError::UnsupportedMethod {
        method: "invalid ISO block size".to_owned(),
    })?;
    StreamDevice::new(ReadOnly::new(StdIo::new(file)), block_size).map_err(|err| {
        ArchiveError::UnsupportedMethod {
            method: format!("ISO read error: {err:?}"),
        }
    })
}

fn walk_fs<F: FileSystem>(fs: &mut F) -> Result<Vec<IsoNode>, ArchiveError> {
    let mut out = Vec::new();
    let mut stack: Vec<(NodeId, String, usize)> = vec![(fs.root(), String::new(), 0)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        if depth >= MAX_ISO_DEPTH {
            return Err(ArchiveError::UnsupportedMethod {
                method: "ISO directory tree exceeds maximum depth".to_owned(),
            });
        }
        let mut children = Vec::new();
        let mut cursor = DirCursor::START;
        while let Some(entry) =
            fs.readdir(dir, cursor)
                .map_err(|err| ArchiveError::UnsupportedMethod {
                    method: format!("ISO readdir error: {err}"),
                })?
        {
            cursor = entry.next_cursor();
            let name = String::from_utf8_lossy(entry.name().as_bytes()).into_owned();
            if name == "." || name == ".." || name.is_empty() {
                continue;
            }
            let meta = entry.metadata();
            let full = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            match meta.file_type() {
                FileType::Dir => children.push(IsoNode {
                    path: full,
                    id: entry.node(),
                    is_dir: true,
                    size: 0,
                }),
                FileType::File => children.push(IsoNode {
                    path: full,
                    id: entry.node(),
                    is_dir: false,
                    size: meta.len(),
                }),
                _ => {}
            }
            if out.len() + children.len() > MAX_ARCHIVE_ENTRIES {
                return Err(ArchiveError::UnsupportedMethod {
                    method: "ISO exceeds maximum entry limit".to_owned(),
                });
            }
        }
        let mut dirs = Vec::new();
        for child in children {
            if child.is_dir {
                dirs.push((child.id, child.path.clone(), depth + 1));
            }
            out.push(child);
        }
        for d in dirs.into_iter().rev() {
            stack.push(d);
        }
    }
    Ok(out)
}

fn with_mounted<T>(
    path: &Path,
    f_udf: impl FnOnce(&mut UdfFs<IsoDevice>) -> Result<T, ArchiveError>,
    f_iso: impl FnOnce(&mut IsoFs<IsoDevice>) -> Result<T, ArchiveError>,
) -> Result<T, ArchiveError> {
    let dev = open_device(path)?;
    if let Ok(mut udf) = UdfFs::mount(dev, MountOptions::new()) {
        return f_udf(&mut udf);
    }
    let dev = open_device(path)?;
    let mut iso =
        IsoFs::mount(dev, MountOptions::new()).map_err(|err| ArchiveError::UnsupportedMethod {
            method: format!("ISO mount failed: {err}"),
        })?;
    f_iso(&mut iso)
}

/// Lists entries in an ISO 9660 or UDF image.
pub(super) fn list(path: &Path, max: usize) -> Result<ArchiveListing, ArchiveError> {
    let nodes = with_mounted(path, walk_fs, walk_fs)?;
    let mut listing = ArchiveListing::default();
    let total = nodes.len();
    for node in nodes {
        listing.push(
            ArchiveItem {
                path: node.path,
                size: node.size,
                is_dir: node.is_dir,
            },
            max,
        );
    }
    listing.complete = listing.items.len() == total;
    Ok(listing)
}

/// Extracts an ISO 9660 or UDF image into `dest`.
pub(super) fn extract(
    path: &Path,
    dest: &Path,
    opts: &ExtractOptions<'_>,
) -> Result<ExtractSummary, ArchiveError> {
    let archive_bytes = fs::metadata(path).map_or(0, |m| m.len());
    with_mounted(
        path,
        |fs| extract_fs(fs, path, archive_bytes, dest, opts),
        |fs| extract_fs(fs, path, archive_bytes, dest, opts),
    )
}

fn extract_fs<F: FileSystem>(
    fs_img: &mut F,
    archive_path: &Path,
    archive_bytes: u64,
    dest: &Path,
    opts: &ExtractOptions<'_>,
) -> Result<ExtractSummary, ArchiveError> {
    let nodes = walk_fs(fs_img)?;
    let total_bytes: u64 = nodes
        .iter()
        .filter(|n| !n.is_dir)
        .fold(0u64, |acc, n| acc.saturating_add(n.size));
    check_bomb_limits(archive_bytes, total_bytes, nodes.len())?;

    let mut summary = ExtractSummary::default();
    let mut done_bytes = 0u64;
    let mut buf = vec![0u8; 256 * 1024];

    for node in nodes {
        if opts.cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return Ok(summary);
        }
        validate_entry_path(&node.path)?;
        let Some(rel) = safe_relative_path(node.path.as_bytes(), opts.decode_legacy) else {
            summary.skipped_unsafe += 1;
            continue;
        };
        let target = dest.join(&rel);

        if node.is_dir {
            fs::create_dir_all(&target).map_err(|source| ArchiveError::Create {
                path: target,
                source,
            })?;
            summary.dirs += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|source| ArchiveError::Create {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut out = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                summary.skipped_existing += 1;
                continue;
            }
            Err(source) => {
                return Err(ArchiveError::Create {
                    path: target,
                    source,
                });
            }
        };
        fs_img
            .open(node.id, OpenMode::Read)
            .map_err(|err| ArchiveError::UnsupportedMethod {
                method: format!("ISO open entry failed: {err}"),
            })?;
        let mut offset = 0u64;
        loop {
            let n = fs_img.read(node.id, offset, &mut buf).map_err(|err| {
                ArchiveError::UnsupportedMethod {
                    method: format!("ISO read entry failed: {err}"),
                }
            })?;
            if n == 0 {
                break;
            }
            offset = offset.saturating_add(n as u64);
            if let Err(source) = out.write_all(&buf[..n]) {
                drop(out);
                let _ = fs::remove_file(&target);
                return Err(ArchiveError::Write {
                    path: target,
                    source,
                });
            }
        }
        drop(out);
        copy_zone_identifier(archive_path, &target);

        summary.files += 1;
        done_bytes = done_bytes.saturating_add(node.size);
        (opts.progress)(ExtractProgress {
            done: done_bytes,
            total: total_bytes,
            files: summary.files,
        });
    }

    Ok(summary)
}

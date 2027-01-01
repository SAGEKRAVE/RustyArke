//! In-archive editing for `.zip` archives: add files, delete entries, rename entries, and
//! create directories by atomically rewriting to a `.part` file and raw-copying untouched entries.
//!
//! Adapted from `rustyfiles` (`crates/rf-archive/src/edit.rs`, MIT).

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::ArchiveError;
use super::safety::validate_entry_path;

/// Summary of an in-archive edit operation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditSummary {
    /// Files added.
    pub added_files: u64,
    /// Directories added.
    pub added_dirs: u64,
    /// Entries removed.
    pub removed: u64,
    /// Entries renamed.
    pub renamed: u64,
}

fn norm_inner(name: &str) -> String {
    name.replace('\\', "/")
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn part_path(archive: &Path) -> PathBuf {
    let mut os = archive.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn finalize_part(part: &Path, archive: &Path) -> Result<(), ArchiveError> {
    fs::rename(part, archive).map_err(|source| ArchiveError::Write {
        path: archive.to_path_buf(),
        source,
    })
}

/// Adds `sources` (files or directories) under `inner_dir` inside a `.zip` archive.
pub fn zip_add(
    archive: &Path,
    sources: &[PathBuf],
    inner_dir: &str,
) -> Result<EditSummary, ArchiveError> {
    let inner = norm_inner(inner_dir);
    if !inner.is_empty() {
        validate_entry_path(&inner)?;
    }

    let part = part_path(archive);
    let src_file = File::open(archive).map_err(|source| ArchiveError::Open {
        path: archive.to_path_buf(),
        source,
    })?;
    let mut reader = ZipArchive::new(BufReader::new(src_file))
        .map_err(|source| ArchiveError::NotZip { source })?;

    let out_file = File::create(&part).map_err(|source| ArchiveError::Create {
        path: part.clone(),
        source,
    })?;
    let mut writer = ZipWriter::new(BufWriter::new(out_file));
    let mut taken = HashSet::new();

    for i in 0..reader.len() {
        let entry = reader
            .by_index_raw(i)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
        let entry_name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        taken.insert(norm_inner(&entry_name));
        writer
            .raw_copy_file(entry)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
    }

    let mut summary = EditSummary::default();
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for src in sources {
        if src == archive || src == &part {
            continue;
        }
        let Some(name) = src.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let target_base = if inner.is_empty() {
            name.to_owned()
        } else {
            format!("{inner}/{name}")
        };
        if src.is_dir() {
            add_dir_recursive(
                src,
                &target_base,
                &opts,
                &mut taken,
                &mut writer,
                &mut summary,
            )?;
        } else if src.is_file() {
            let unique = unique_inner_name(&target_base, &taken);
            taken.insert(unique.clone());
            writer
                .start_file(&unique, opts)
                .map_err(|source| ArchiveError::CorruptZip { source })?;
            let mut f = File::open(src).map_err(|source| ArchiveError::Open {
                path: src.clone(),
                source,
            })?;
            io::copy(&mut f, &mut writer).map_err(|source| ArchiveError::Write {
                path: part.clone(),
                source,
            })?;
            summary.added_files += 1;
        }
    }

    writer
        .finish()
        .map_err(|source| ArchiveError::CorruptZip { source })?;
    finalize_part(&part, archive)?;
    Ok(summary)
}

fn add_dir_recursive(
    dir: &Path,
    inner_prefix: &str,
    opts: &SimpleFileOptions,
    taken: &mut HashSet<String>,
    writer: &mut ZipWriter<BufWriter<File>>,
    summary: &mut EditSummary,
) -> Result<(), ArchiveError> {
    let dir_entry = format!("{}/", norm_inner(inner_prefix));
    if !taken.contains(&norm_inner(inner_prefix)) {
        taken.insert(norm_inner(inner_prefix));
        writer
            .add_directory(&dir_entry, *opts)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
        summary.added_dirs += 1;
    }
    let rd = fs::read_dir(dir).map_err(|source| ArchiveError::Read {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in rd.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let child_inner = format!("{inner_prefix}/{name}");
        if p.is_dir() {
            add_dir_recursive(&p, &child_inner, opts, taken, writer, summary)?;
        } else if p.is_file() {
            let unique = unique_inner_name(&child_inner, taken);
            taken.insert(unique.clone());
            writer
                .start_file(&unique, *opts)
                .map_err(|source| ArchiveError::CorruptZip { source })?;
            let mut f = File::open(&p).map_err(|source| ArchiveError::Open { path: p, source })?;
            io::copy(&mut f, writer).map_err(|source| ArchiveError::Write {
                path: PathBuf::new(),
                source,
            })?;
            summary.added_files += 1;
        }
    }
    Ok(())
}

/// Deletes `targets` (files or folder prefixes) from a `.zip` archive.
pub fn zip_delete(archive: &Path, targets: &[String]) -> Result<EditSummary, ArchiveError> {
    let normalized: Vec<String> = targets.iter().map(|t| norm_inner(t)).collect();
    let part = part_path(archive);
    let src_file = File::open(archive).map_err(|source| ArchiveError::Open {
        path: archive.to_path_buf(),
        source,
    })?;
    let mut reader = ZipArchive::new(BufReader::new(src_file))
        .map_err(|source| ArchiveError::NotZip { source })?;
    let out_file = File::create(&part).map_err(|source| ArchiveError::Create {
        path: part.clone(),
        source,
    })?;
    let mut writer = ZipWriter::new(BufWriter::new(out_file));
    let mut summary = EditSummary::default();

    for i in 0..reader.len() {
        let entry = reader
            .by_index_raw(i)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
        let entry_name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        let key = norm_inner(&entry_name);
        let matches = normalized
            .iter()
            .any(|t| key == *t || key.starts_with(&format!("{t}/")));
        if matches {
            summary.removed += 1;
            continue;
        }
        writer
            .raw_copy_file(entry)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
    }

    writer
        .finish()
        .map_err(|source| ArchiveError::CorruptZip { source })?;
    finalize_part(&part, archive)?;
    Ok(summary)
}

/// Renames `from` to `to` inside a `.zip` archive (preserving raw compressed bytes).
pub fn zip_rename(archive: &Path, from: &str, to: &str) -> Result<EditSummary, ArchiveError> {
    let from_norm = norm_inner(from);
    let to_norm = norm_inner(to);
    validate_entry_path(&to_norm)?;

    let part = part_path(archive);
    let src_file = File::open(archive).map_err(|source| ArchiveError::Open {
        path: archive.to_path_buf(),
        source,
    })?;
    let mut reader = ZipArchive::new(BufReader::new(src_file))
        .map_err(|source| ArchiveError::NotZip { source })?;
    let out_file = File::create(&part).map_err(|source| ArchiveError::Create {
        path: part.clone(),
        source,
    })?;
    let mut writer = ZipWriter::new(BufWriter::new(out_file));
    let mut summary = EditSummary::default();

    for i in 0..reader.len() {
        let entry = reader
            .by_index_raw(i)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
        let raw_name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        let key = norm_inner(&raw_name);
        if key == from_norm {
            let new_name = if raw_name.ends_with('/') {
                format!("{to_norm}/")
            } else {
                to_norm.clone()
            };
            writer
                .raw_copy_file_rename(entry, &new_name)
                .map_err(|source| ArchiveError::CorruptZip { source })?;
            summary.renamed += 1;
        } else if let Some(rest) = key.strip_prefix(&format!("{from_norm}/")) {
            let new_name = if raw_name.ends_with('/') {
                format!("{to_norm}/{rest}/")
            } else {
                format!("{to_norm}/{rest}")
            };
            writer
                .raw_copy_file_rename(entry, &new_name)
                .map_err(|source| ArchiveError::CorruptZip { source })?;
            summary.renamed += 1;
        } else {
            writer
                .raw_copy_file(entry)
                .map_err(|source| ArchiveError::CorruptZip { source })?;
        }
    }

    writer
        .finish()
        .map_err(|source| ArchiveError::CorruptZip { source })?;
    finalize_part(&part, archive)?;
    Ok(summary)
}

/// Creates an empty directory `inner_dir` inside a `.zip` archive.
pub fn zip_create_dir(archive: &Path, inner_dir: &str) -> Result<EditSummary, ArchiveError> {
    let inner = norm_inner(inner_dir);
    validate_entry_path(&inner)?;

    let part = part_path(archive);
    let src_file = File::open(archive).map_err(|source| ArchiveError::Open {
        path: archive.to_path_buf(),
        source,
    })?;
    let mut reader = ZipArchive::new(BufReader::new(src_file))
        .map_err(|source| ArchiveError::NotZip { source })?;
    let out_file = File::create(&part).map_err(|source| ArchiveError::Create {
        path: part.clone(),
        source,
    })?;
    let mut writer = ZipWriter::new(BufWriter::new(out_file));

    for i in 0..reader.len() {
        let entry = reader
            .by_index_raw(i)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
        writer
            .raw_copy_file(entry)
            .map_err(|source| ArchiveError::CorruptZip { source })?;
    }

    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer
        .add_directory(format!("{inner}/"), opts)
        .map_err(|source| ArchiveError::CorruptZip { source })?;
    writer
        .finish()
        .map_err(|source| ArchiveError::CorruptZip { source })?;
    finalize_part(&part, archive)?;
    Ok(EditSummary {
        added_dirs: 1,
        ..EditSummary::default()
    })
}

fn unique_inner_name(base: &str, taken: &HashSet<String>) -> String {
    let norm = norm_inner(base);
    if !taken.contains(&norm) {
        return norm;
    }
    let (prefix, file) = match norm.rsplit_once('/') {
        Some((p, f)) => (Some(p), f),
        None => (None, norm.as_str()),
    };
    let (stem, ext) = match file.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (file, None),
    };
    for n in 2u32..100_000 {
        let candidate_name = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let full = match prefix {
            Some(p) => format!("{p}/{candidate_name}"),
            None => candidate_name,
        };
        if !taken.contains(&full) {
            return full;
        }
    }
    norm
}

//! Pure-Rust RAR reading and extraction via `rarchive` (MIT).
//!
//! Adapted from `rustyfiles` (`crates/rf-archive/src/rar.rs` and `own.rs`, MIT).

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use super::safety::{check_bomb_limits, copy_zone_identifier, validate_entry_path};
use super::{
    ArchiveError, ArchiveItem, ArchiveListing, ExtractOptions, ExtractProgress, ExtractSummary,
    safe_relative_path,
};

fn map_rarchive_err(err: rarchive::Error) -> ArchiveError {
    match err {
        rarchive::Error::NeedPassword => ArchiveError::Encrypted,
        rarchive::Error::BadPassword => ArchiveError::WrongPassword,
        rarchive::Error::NotArchive => ArchiveError::UnsupportedMethod {
            method: "not a RAR archive".to_owned(),
        },
        rarchive::Error::Unsupported(what) => ArchiveError::UnsupportedMethod {
            method: what.to_owned(),
        },
        rarchive::Error::OldFormat => ArchiveError::UnsupportedMethod {
            method: "RAR 1.3/1.4 old format".to_owned(),
        },
        rarchive::Error::Io(source) => ArchiveError::Read {
            path: PathBuf::new(),
            source,
        },
        rarchive::Error::Corrupt(msg) => ArchiveError::UnsupportedMethod {
            method: format!("corrupt RAR: {msg}"),
        },
        rarchive::Error::BadChecksum(msg) => ArchiveError::UnsupportedMethod {
            method: format!("bad RAR checksum: {msg}"),
        },
    }
}

/// Lists a RAR archive via `rarchive`.
pub(super) fn list(
    path: &Path,
    max: usize,
    decode_legacy: &dyn Fn(&[u8]) -> String,
) -> Result<ArchiveListing, ArchiveError> {
    let archive = rarchive::Archive::open(path).map_err(map_rarchive_err)?;
    let mut listing = ArchiveListing::default();
    for entry in archive.entries() {
        let name = if entry.raw_name.is_empty() {
            entry.name.clone()
        } else {
            super::display_name(&entry.raw_name, decode_legacy)
        };
        listing.push(
            ArchiveItem {
                path: name,
                size: if entry.is_dir { 0 } else { entry.size },
                is_dir: entry.is_dir,
            },
            max,
        );
    }
    listing.complete = listing.items.len() == archive.entries().len();
    Ok(listing)
}

struct RarDiskSink<'a> {
    archive_path: &'a Path,
    dest: &'a Path,
    opts: &'a ExtractOptions<'a>,
    total_declared: u64,
    done_bytes: u64,
    summary: ExtractSummary,
    open: Option<(BufWriter<File>, PathBuf)>,
    err: Option<ArchiveError>,
}

impl rarchive::Sink for RarDiskSink<'_> {
    fn begin(&mut self, entry: &rarchive::Entry) -> io::Result<bool> {
        if self.opts.cancel.load(Ordering::Relaxed) {
            self.summary.cancelled = true;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let raw_bytes: &[u8] = if entry.raw_name.is_empty() {
            entry.name.as_bytes()
        } else {
            &entry.raw_name
        };
        let raw_str = super::display_name(raw_bytes, self.opts.decode_legacy);
        if let Err(e) = validate_entry_path(&raw_str) {
            self.err = Some(e);
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsafe path"));
        }
        if entry.is_link {
            self.summary.skipped_unsafe += 1;
            return Ok(false);
        }
        let Some(rel) = safe_relative_path(raw_bytes, self.opts.decode_legacy) else {
            self.summary.skipped_unsafe += 1;
            return Ok(false);
        };
        let target = self.dest.join(&rel);
        if entry.is_dir {
            if let Err(source) = fs::create_dir_all(&target) {
                self.err = Some(ArchiveError::Create {
                    path: target,
                    source,
                });
                return Err(io::Error::other("mkdir failed"));
            }
            self.summary.dirs += 1;
            return Ok(false);
        }
        if let Some(parent) = target.parent()
            && let Err(source) = fs::create_dir_all(parent)
        {
            self.err = Some(ArchiveError::Create {
                path: parent.to_path_buf(),
                source,
            });
            return Err(io::Error::other("mkdir parent failed"));
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => {
                self.open = Some((BufWriter::new(file), target));
                Ok(true)
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                self.summary.skipped_existing += 1;
                Ok(false)
            }
            Err(source) => {
                self.err = Some(ArchiveError::Create {
                    path: target,
                    source,
                });
                Err(io::Error::other("create failed"))
            }
        }
    }

    fn data(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.opts.cancel.load(Ordering::Relaxed) {
            self.summary.cancelled = true;
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if let Some((writer, _)) = &mut self.open {
            writer.write_all(bytes)?;
        }
        Ok(())
    }

    fn end(&mut self, entry: &rarchive::Entry) -> io::Result<()> {
        if let Some((mut writer, target)) = self.open.take() {
            writer.flush()?;
            drop(writer);
            copy_zone_identifier(self.archive_path, &target);
            self.summary.files += 1;
            self.done_bytes = self.done_bytes.saturating_add(entry.size);
            (self.opts.progress)(ExtractProgress {
                done: self.done_bytes,
                total: self.total_declared,
                files: self.summary.files,
            });
        }
        Ok(())
    }
}

/// Extracts a RAR archive via `rarchive` with zip-bomb, path-traversal, and Zone.Identifier checks.
pub(super) fn extract(
    archive_path: &Path,
    dest: &Path,
    opts: &ExtractOptions<'_>,
) -> Result<ExtractSummary, ArchiveError> {
    let archive_bytes = fs::metadata(archive_path).map_or(0, |m| m.len());
    let archive = rarchive::Archive::open_with_password(archive_path, opts.password)
        .map_err(map_rarchive_err)?;

    if let Some((entry, why)) = archive.unsupported() {
        return Err(ArchiveError::UnsupportedMethod {
            method: format!("{why:?} ({})", entry.name),
        });
    }
    if archive.needs_password() {
        if opts.password.is_none() {
            return Err(ArchiveError::Encrypted);
        }
        archive.verify_password().map_err(map_rarchive_err)?;
    }

    let total_declared: u64 = archive
        .entries()
        .iter()
        .filter(|e| !e.is_dir)
        .fold(0u64, |acc, e| acc.saturating_add(e.size));
    check_bomb_limits(archive_bytes, total_declared, archive.entries().len())?;

    let mut sink = RarDiskSink {
        archive_path,
        dest,
        opts,
        total_declared,
        done_bytes: 0,
        summary: ExtractSummary::default(),
        open: None,
        err: None,
    };

    if let Err(err) = archive.extract(&mut sink) {
        if let Some((_, partial)) = sink.open.take() {
            let _ = fs::remove_file(partial);
        }
        if sink.summary.cancelled {
            return Ok(sink.summary);
        }
        if let Some(e) = sink.err.take() {
            return Err(e);
        }
        return Err(map_rarchive_err(err));
    }

    Ok(sink.summary)
}

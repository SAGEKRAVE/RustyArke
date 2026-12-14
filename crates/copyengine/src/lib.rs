//! Platform-neutral copy/move engine trait and Windows fast-copy implementation.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/fastcopy.rs`, MIT) for RustyArke.

#![cfg_attr(
    test,
    expect(
        clippy::unwrap_used,
        reason = "a failing test should stop right there"
    )
)]

#[cfg(windows)]
pub mod win;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

/// Transfer operation kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Copy sources into the destination directory.
    Copy,
    /// Move sources into the destination directory (rename on same volume).
    Move,
}

/// Post-copy verification mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum VerifyMode {
    /// Skip post-copy verification.
    #[default]
    Off,
    /// Same size check.
    Quick,
    /// Byte-by-byte readback comparison from disk.
    Full,
}

/// How to resolve a destination name collision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    /// Atomically replace the destination file via a temporary file.
    Replace,
    /// Leave the existing destination file untouched.
    Skip,
    /// Write the source beside the destination using a numbered suffix.
    KeepBoth,
}

/// Metadata for a destination conflict.
#[derive(Clone, Debug)]
pub struct ConflictInfo {
    /// Source file path.
    pub src: PathBuf,
    /// Conflicting destination file path.
    pub dst: PathBuf,
    /// Whether the source is a directory.
    pub src_is_dir: bool,
    /// Whether the destination is a directory.
    pub dst_is_dir: bool,
    /// Source file size in bytes.
    pub src_size: u64,
    /// Destination file size in bytes.
    pub dst_size: u64,
    /// Source modification timestamp.
    pub src_modified: Option<SystemTime>,
    /// Destination modification timestamp.
    pub dst_modified: Option<SystemTime>,
}

/// Shared progress, pause, cancel, and speed-cap controls for a transfer.
pub struct TransferControl {
    /// Bytes transferred so far.
    pub bytes_done: AtomicU64,
    /// Total planned bytes.
    pub bytes_total: AtomicU64,
    /// Files completed so far.
    pub files_done: AtomicU64,
    /// Total planned files.
    pub files_total: AtomicU64,
    /// Set to `true` to cancel the transfer.
    pub cancel: AtomicBool,
    /// Set to `true` to pause the transfer.
    pub paused: AtomicBool,
    /// Optional speed cap in bytes per second (`0` = unlimited).
    pub speed_cap_bps: AtomicU64,
    conflict_resolver: Box<dyn Fn(&ConflictInfo) -> ConflictResolution + Send + Sync>,
}

impl TransferControl {
    /// Creates a new `TransferControl` with the given conflict callback.
    pub fn new(
        conflict_resolver: impl Fn(&ConflictInfo) -> ConflictResolution + Send + Sync + 'static,
    ) -> Self {
        Self {
            bytes_done: AtomicU64::new(0),
            bytes_total: AtomicU64::new(0),
            files_done: AtomicU64::new(0),
            files_total: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            speed_cap_bps: AtomicU64::new(0),
            conflict_resolver: Box::new(conflict_resolver),
        }
    }

    /// Invokes the conflict callback for `info`.
    pub fn resolve_conflict(&self, info: &ConflictInfo) -> ConflictResolution {
        (self.conflict_resolver)(info)
    }

    /// Returns `true` if cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Returns `true` if the transfer is paused.
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
}

impl Default for TransferControl {
    fn default() -> Self {
        Self::new(|_| ConflictResolution::KeepBoth)
    }
}

/// Request parameters for a transfer.
#[derive(Clone, Debug)]
pub struct CopyRequest {
    /// Copy or move.
    pub kind: TransferKind,
    /// Source files or folders.
    pub sources: Vec<PathBuf>,
    /// Target directory.
    pub dest_dir: PathBuf,
    /// Post-copy verification mode.
    pub verify: VerifyMode,
    /// Worker thread count (`0` = engine picks based on CPU cores).
    pub threads: usize,
}

/// Failure record for a single item that could not be transferred or verified.
#[derive(Clone, Debug)]
pub struct ItemFailure {
    /// Source path.
    pub src: PathBuf,
    /// Destination path.
    pub dst: PathBuf,
    /// Human-readable error message.
    pub message: String,
}

/// Result of a transfer run.
#[derive(Clone, Debug, Default)]
pub struct CopyOutcome {
    /// Destination paths created (used for undo).
    pub created: Vec<PathBuf>,
    /// Items that could not be handled by the fast engine and should fall back to the shell engine.
    pub fallback: Vec<PathBuf>,
    /// Items that failed with an error.
    pub failed: Vec<ItemFailure>,
    /// Whether the transfer was cancelled before finishing.
    pub cancelled: bool,
    /// Total bytes copied/verified.
    pub bytes_copied: u64,
    /// Total files transferred.
    pub files_copied: u64,
}

/// Errors returned before or during transfer planning.
#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    /// Destination directory does not exist or is not a folder.
    #[error("destination is not a directory: {}", .0.display())]
    InvalidDestination(PathBuf),
    /// Source folder cannot be copied/moved into a descendant of itself.
    #[error("cannot transfer a folder into itself: {}", .0.display())]
    SelfIntoSelf(PathBuf),
    /// Underlying I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Abstraction over a file copy/move backend (fast Win32 engine or Windows shell fallback).
pub trait CopyEngine: Send + Sync {
    /// Engine identifier for logs and diagnostics.
    fn name(&self) -> &'static str;
    /// Returns `true` if this engine can handle all items in `req`.
    fn can_handle(&self, req: &CopyRequest) -> bool;
    /// Executes the requested transfer.
    fn transfer(
        &self,
        req: &CopyRequest,
        control: &Arc<TransferControl>,
    ) -> Result<CopyOutcome, CopyError>;
}

/// Ensures `name` is a single relative filename without separators or traversal.
pub fn is_safe_relative_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed != "."
        && trimmed != ".."
        && !trimmed.contains(['\\', '/', ':'])
        && trimmed == name
}

/// Generates a non-colliding `name (2).ext`, `name (3).ext`, ... path in the same folder.
pub fn numbered_sibling(dst: &Path) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new(""));
    let stem = dst
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = dst.extension().and_then(|e| e.to_str());
    for n in 2u32..100_000 {
        let candidate = match ext {
            Some(e) if !e.is_empty() => parent.join(format!("{stem} ({n}).{e}")),
            _ => parent.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{stem} (copy)"))
}

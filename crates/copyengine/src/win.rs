//! Windows `CopyFile2`-based fast copy/move engine.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/fastcopy.rs`, MIT).

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use parking_lot::Mutex;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};
use windows::Win32::Storage::FileSystem::{
    COPY_FILE_FAIL_IF_EXISTS, COPY_FILE_NO_BUFFERING, COPYFILE2_CALLBACK_CHUNK_FINISHED,
    COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE, COPYFILE2_MESSAGE_ACTION,
    COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE, CopyFile2, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, GetDiskFreeSpaceExW, GetDriveTypeW, GetFileAttributesW,
    MOVEFILE_REPLACE_EXISTING, MoveFileExW, SetFileAttributesW,
};
use windows::core::PCWSTR;

use crate::{
    ConflictInfo, ConflictResolution, CopyEngine, CopyError, CopyOutcome, CopyRequest,
    ItemFailure, TransferControl, TransferKind, VerifyMode, numbered_sibling,
};

const BIG_FILE_THRESHOLD: u64 = 8 << 20;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOVABLE: u32 = 2;

/// Fast Win32 `CopyFile2` + `MoveFileExW` engine.
#[derive(Debug, Default)]
pub struct FastCopyEngine;

impl CopyEngine for FastCopyEngine {
    fn name(&self) -> &'static str {
        "fastcopy-win32"
    }

    fn can_handle(&self, req: &CopyRequest) -> bool {
        if !is_plain_local_path(&req.dest_dir) {
            return false;
        }
        req.sources
            .iter()
            .all(|s| is_plain_local_path(s) && !is_reparse_point(s))
    }

    fn transfer(
        &self,
        req: &CopyRequest,
        control: &Arc<TransferControl>,
    ) -> Result<CopyOutcome, CopyError> {
        if !req.dest_dir.is_dir() {
            return Err(CopyError::InvalidDestination(req.dest_dir.clone()));
        }

        let mut plan = TransferPlan::default();
        plan_sources(req, control, &mut plan)?;
        if plan.outcome.cancelled {
            return Ok(plan.outcome);
        }

        control.bytes_total.store(plan.total_bytes, Ordering::Relaxed);
        control
            .files_total
            .store(plan.jobs.len() as u64, Ordering::Relaxed);

        create_dest_dirs(&plan.dir_creates, control, &mut plan.outcome.failed);
        if control.is_cancelled() {
            plan.outcome.cancelled = true;
            return Ok(plan.outcome);
        }

        if let Some(avail) = available_space(&req.dest_dir)
            && plan.total_bytes > avail
        {
            return Err(CopyError::Io(io::Error::other(format!(
                "insufficient disk space: need {} bytes, available {avail} bytes",
                plan.total_bytes
            ))));
        }

        Ok(run_worker_pool(req, control, plan))
    }
}

#[derive(Default)]
struct TransferPlan {
    outcome: CopyOutcome,
    jobs: Vec<FileJob>,
    dir_creates: Vec<PathBuf>,
    move_cleanup_dirs: Vec<PathBuf>,
    total_bytes: u64,
}

fn plan_sources(
    req: &CopyRequest,
    control: &TransferControl,
    plan: &mut TransferPlan,
) -> Result<(), CopyError> {
    let dest_canon = normalize_prefix(&req.dest_dir);
    for src in &req.sources {
        if control.is_cancelled() {
            plan.outcome.cancelled = true;
            return Ok(());
        }
        if !is_plain_local_path(src) || is_reparse_point(src) {
            plan.outcome.fallback.push(src.clone());
            continue;
        }
        let src_canon = normalize_prefix(src);
        if dest_canon.starts_with(&src_canon) && dest_canon != src_canon {
            return Err(CopyError::SelfIntoSelf(src.clone()));
        }
        let Ok(meta) = fs::symlink_metadata(src) else {
            plan.outcome.failed.push(ItemFailure {
                src: src.clone(),
                dst: req.dest_dir.clone(),
                message: "source not found".to_owned(),
            });
            continue;
        };
        let Some(name) = src.file_name() else {
            plan.outcome.fallback.push(src.clone());
            continue;
        };
        let dst_root = req.dest_dir.join(name);
        if req.kind == TransferKind::Move
            && same_volume(src, &req.dest_dir)
            && !dst_root.exists()
            && rename_path(src, &dst_root, false).is_ok()
        {
            plan.outcome.created.push(dst_root);
            plan.outcome.files_copied += 1;
            continue;
        }
        if meta.is_dir() {
            let mut walk_fallback = false;
            collect_dir_jobs(
                src,
                &dst_root,
                req.kind,
                control,
                &mut plan.dir_creates,
                &mut plan.jobs,
                &mut plan.move_cleanup_dirs,
                &mut plan.total_bytes,
                &mut walk_fallback,
                &mut plan.outcome.failed,
            );
            if walk_fallback {
                plan.outcome.fallback.push(src.clone());
            } else if !dst_root.exists() {
                plan.outcome.created.push(dst_root);
            }
        } else if let Some(planned) =
            plan_file_job(src, &dst_root, meta.len(), meta.modified().ok(), control)
        {
            plan.total_bytes = plan.total_bytes.saturating_add(planned.size);
            plan.outcome.created.push(planned.dst.clone());
            plan.jobs.push(planned);
        }
    }
    Ok(())
}

fn create_dest_dirs(
    dirs: &[PathBuf],
    control: &TransferControl,
    failed: &mut Vec<ItemFailure>,
) {
    for dir in dirs {
        if control.is_cancelled() {
            return;
        }
        if let Err(err) = fs::create_dir_all(long_path(dir)) {
            failed.push(ItemFailure {
                src: dir.clone(),
                dst: dir.clone(),
                message: format!("create dir failed: {err}"),
            });
        }
    }
}

fn run_worker_pool(
    req: &CopyRequest,
    control: &Arc<TransferControl>,
    mut plan: TransferPlan,
) -> CopyOutcome {
    let ordered = schedule_jobs(plan.jobs);
    let workers = pick_threads(req.threads, ordered.len());
    let queue = Mutex::new(VecDeque::from(ordered));
    let results = Mutex::new(Vec::<Result<(PathBuf, PathBuf, u64), FallbackOrFail>>::new());
    let limiter = Arc::new(SpeedLimiter::new());

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let next = queue.lock().pop_front();
                    let Some(job) = next else { break };
                    if control.is_cancelled() {
                        break;
                    }
                    let res = execute_job(&job, req.kind, req.verify, control, &limiter);
                    results.lock().push(res);
                }
            });
        }
    });

    for item in results.into_inner() {
        match item {
            Ok((_src, _dst, bytes)) => {
                plan.outcome.files_copied += 1;
                plan.outcome.bytes_copied = plan.outcome.bytes_copied.saturating_add(bytes);
            }
            Err(FallbackOrFail::Fallback(src)) => plan.outcome.fallback.push(src),
            Err(FallbackOrFail::Fail(fail)) => plan.outcome.failed.push(fail),
        }
    }

    if control.is_cancelled() {
        plan.outcome.cancelled = true;
    } else if req.kind == TransferKind::Move && plan.outcome.failed.is_empty() {
        for dir in plan.move_cleanup_dirs.iter().rev() {
            let _ = fs::remove_dir(long_path(dir));
        }
    }

    plan.outcome
}

#[derive(Clone, Debug)]
struct FileJob {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    replace: bool,
}

enum FallbackOrFail {
    Fallback(PathBuf),
    Fail(ItemFailure),
}

fn plan_file_job(
    src: &Path,
    dst: &Path,
    size: u64,
    src_modified: Option<SystemTime>,
    control: &TransferControl,
) -> Option<FileJob> {
    if let Ok(dst_meta) = fs::symlink_metadata(long_path(dst)) {
        let info = ConflictInfo {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            src_is_dir: false,
            dst_is_dir: dst_meta.is_dir(),
            src_size: size,
            dst_size: dst_meta.len(),
            src_modified,
            dst_modified: dst_meta.modified().ok(),
        };
        match control.resolve_conflict(&info) {
            ConflictResolution::Skip => None,
            ConflictResolution::Replace if !dst_meta.is_dir() => Some(FileJob {
                src: src.to_path_buf(),
                dst: dst.to_path_buf(),
                size,
                replace: true,
            }),
            ConflictResolution::Replace | ConflictResolution::KeepBoth => Some(FileJob {
                src: src.to_path_buf(),
                dst: numbered_sibling(dst),
                size,
                replace: false,
            }),
        }
    } else {
        Some(FileJob {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            size,
            replace: false,
        })
    }
}

#[expect(clippy::too_many_arguments, reason = "recursive directory walk accumulator")]
fn collect_dir_jobs(
    src_dir: &Path,
    dst_dir: &Path,
    kind: TransferKind,
    control: &TransferControl,
    dir_creates: &mut Vec<PathBuf>,
    jobs: &mut Vec<FileJob>,
    move_cleanup_dirs: &mut Vec<PathBuf>,
    total_bytes: &mut u64,
    walk_fallback: &mut bool,
    failed: &mut Vec<ItemFailure>,
) {
    if control.is_cancelled() {
        return;
    }
    dir_creates.push(dst_dir.to_path_buf());
    if kind == TransferKind::Move {
        move_cleanup_dirs.push(src_dir.to_path_buf());
    }

    let Ok(rd) = fs::read_dir(long_path(src_dir)) else {
        failed.push(ItemFailure {
            src: src_dir.to_path_buf(),
            dst: dst_dir.to_path_buf(),
            message: "cannot read source directory".to_owned(),
        });
        return;
    };

    for entry in rd.flatten() {
        let child_src = entry.path();
        if is_reparse_point(&child_src) {
            *walk_fallback = true;
            return;
        }
        let child_dst = dst_dir.join(entry.file_name());
        let Ok(meta) = fs::symlink_metadata(long_path(&child_src)) else {
            continue;
        };
        if meta.is_dir() {
            collect_dir_jobs(
                &child_src,
                &child_dst,
                kind,
                control,
                dir_creates,
                jobs,
                move_cleanup_dirs,
                total_bytes,
                walk_fallback,
                failed,
            );
            if *walk_fallback {
                return;
            }
        } else if let Some(job) =
            plan_file_job(&child_src, &child_dst, meta.len(), meta.modified().ok(), control)
        {
            *total_bytes = total_bytes.saturating_add(job.size);
            jobs.push(job);
        }
    }
}

/// Schedules large files first, then round-robins small files across destination folders to avoid
/// NTFS directory-lock contention.
fn schedule_jobs(jobs: Vec<FileJob>) -> Vec<FileJob> {
    let mut big = Vec::new();
    let mut by_folder: HashMap<PathBuf, VecDeque<FileJob>> = HashMap::new();
    let mut folders = Vec::new();

    for job in jobs {
        if job.size >= BIG_FILE_THRESHOLD {
            big.push(job);
        } else {
            let parent = job
                .dst
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf);
            if !by_folder.contains_key(&parent) {
                folders.push(parent.clone());
            }
            by_folder.entry(parent).or_default().push_back(job);
        }
    }

    big.sort_by_key(|a| std::cmp::Reverse(a.size));

    let mut out = big;
    loop {
        let mut any = false;
        for folder in &folders {
            if let Some(q) = by_folder.get_mut(folder)
                && let Some(job) = q.pop_front()
            {
                out.push(job);
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    out
}

fn execute_job(
    job: &FileJob,
    kind: TransferKind,
    verify: VerifyMode,
    control: &Arc<TransferControl>,
    limiter: &Arc<SpeedLimiter>,
) -> Result<(PathBuf, PathBuf, u64), FallbackOrFail> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    let temp_dst = if job.replace {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let parent = job
            .dst
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        let name = job
            .dst
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        Some(parent.join(format!(".{name}.rustyarke-tmp-{seq}")))
    } else {
        None
    };

    let target = temp_dst.as_deref().unwrap_or(&job.dst);
    let copy_res = copy_one_file(&job.src, target, job.size, control, limiter);

    if let Err(err) = copy_res {
        if let Some(tmp) = &temp_dst {
            let _ = fs::remove_file(long_path(tmp));
        } else {
            let _ = fs::remove_file(long_path(target));
        }
        if is_fallback_os_error(&err) {
            return Err(FallbackOrFail::Fallback(job.src.clone()));
        }
        return Err(FallbackOrFail::Fail(ItemFailure {
            src: job.src.clone(),
            dst: job.dst.clone(),
            message: err.to_string(),
        }));
    }

    if let Err(msg) = verify_copy(&job.src, target, verify) {
        if let Some(tmp) = &temp_dst {
            let _ = fs::remove_file(long_path(tmp));
        }
        return Err(FallbackOrFail::Fail(ItemFailure {
            src: job.src.clone(),
            dst: job.dst.clone(),
            message: msg,
        }));
    }

    if let Some(tmp) = &temp_dst {
        clear_readonly_if_needed(&job.dst);
        if let Err(err) = rename_path(tmp, &job.dst, true) {
            let _ = fs::remove_file(long_path(tmp));
            return Err(FallbackOrFail::Fail(ItemFailure {
                src: job.src.clone(),
                dst: job.dst.clone(),
                message: format!("atomic replace failed: {err}"),
            }));
        }
    }

    if kind == TransferKind::Move {
        clear_readonly_if_needed(&job.src);
        if let Err(err) = fs::remove_file(long_path(&job.src)) {
            return Err(FallbackOrFail::Fail(ItemFailure {
                src: job.src.clone(),
                dst: job.dst.clone(),
                message: format!("copied but could not remove source: {err}"),
            }));
        }
    }

    control.files_done.fetch_add(1, Ordering::Relaxed);
    Ok((job.src.clone(), job.dst.clone(), job.size))
}

struct ChunkCtx<'a> {
    control: &'a TransferControl,
    limiter: &'a SpeedLimiter,
    last_bytes: u64,
}

unsafe extern "system" fn on_chunk(
    msg: *const COPYFILE2_MESSAGE,
    ctx: *const core::ffi::c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    if ctx.is_null() || msg.is_null() {
        return COPYFILE2_PROGRESS_CONTINUE;
    }
    // SAFETY: `ctx` points to a stack-pinned `ChunkCtx` for the duration of `CopyFile2`.
    let state = unsafe { &mut *(ctx.cast_mut().cast::<ChunkCtx<'_>>()) };
    // SAFETY: `msg` is non-null and provided by Windows `CopyFile2` during this callback.
    let message = unsafe { &*msg };

    if message.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        // SAFETY: `Type == COPYFILE2_CALLBACK_CHUNK_FINISHED` selects `ChunkFinished` in the union.
        let transferred = unsafe { message.Info.ChunkFinished.uliTotalBytesTransferred };
        let delta = transferred.saturating_sub(state.last_bytes);
        state.last_bytes = transferred;
        if delta > 0 {
            state
                .control
                .bytes_done
                .fetch_add(delta, Ordering::Relaxed);
            state
                .limiter
                .throttle(delta, state.control.speed_cap_bps.load(Ordering::Relaxed));
        }
    }

    while state.control.is_paused() && !state.control.is_cancelled() {
        std::thread::sleep(Duration::from_millis(50));
    }

    if state.control.is_cancelled() {
        COPYFILE2_PROGRESS_CANCEL
    } else {
        COPYFILE2_PROGRESS_CONTINUE
    }
}

fn copy_one_file(
    src: &Path,
    dst: &Path,
    size: u64,
    control: &TransferControl,
    limiter: &SpeedLimiter,
) -> io::Result<()> {
    let src_w = wide_long(src);
    let dst_w = wide_long(dst);

    let mut flags = COPY_FILE_FAIL_IF_EXISTS;
    if size >= BIG_FILE_THRESHOLD {
        flags |= COPY_FILE_NO_BUFFERING;
    }

    let mut ctx = ChunkCtx {
        control,
        limiter,
        last_bytes: 0,
    };

    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: u32::try_from(std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>())
            .unwrap_or(u32::MAX),
        dwCopyFlags: flags,
        pfCancel: std::ptr::null_mut(),
        pProgressRoutine: Some(on_chunk),
        pvCallbackContext: (&raw mut ctx).cast(),
    };

    // SAFETY: `src_w` and `dst_w` are NUL-terminated UTF-16 paths and `params` stays valid for the call.
    let res = unsafe { CopyFile2(PCWSTR(src_w.as_ptr()), PCWSTR(dst_w.as_ptr()), Some(&raw const params)) };
    if let Err(err) = res {
        return Err(io::Error::from_raw_os_error(err.code().0));
    }
    Ok(())
}

fn verify_copy(src: &Path, dst: &Path, mode: VerifyMode) -> Result<(), String> {
    match mode {
        VerifyMode::Off => Ok(()),
        VerifyMode::Quick => {
            let sm = fs::metadata(long_path(src)).map_err(|e| format!("verify stat src: {e}"))?;
            let dm = fs::metadata(long_path(dst)).map_err(|e| format!("verify stat dst: {e}"))?;
            if sm.len() != dm.len() {
                return Err(format!(
                    "size mismatch: src={} dst={}",
                    sm.len(),
                    dm.len()
                ));
            }
            Ok(())
        }
        VerifyMode::Full => {
            let mut sf = File::open(long_path(src)).map_err(|e| format!("verify open src: {e}"))?;
            let mut df = File::open(long_path(dst)).map_err(|e| format!("verify open dst: {e}"))?;
            let mut sb = vec![0u8; 64 * 1024];
            let mut db = vec![0u8; 64 * 1024];
            loop {
                let sn = sf.read(&mut sb).map_err(|e| format!("verify read src: {e}"))?;
                let dn = df.read(&mut db).map_err(|e| format!("verify read dst: {e}"))?;
                if sn != dn || sb[..sn] != db[..dn] {
                    return Err("byte-by-byte verification failed".to_owned());
                }
                if sn == 0 {
                    break;
                }
            }
            Ok(())
        }
    }
}

struct SpeedLimiter {
    state: Mutex<(Instant, u64)>,
}

impl SpeedLimiter {
    fn new() -> Self {
        Self {
            state: Mutex::new((Instant::now(), 0)),
        }
    }

    fn throttle(&self, bytes: u64, cap_bps: u64) {
        if cap_bps == 0 {
            return;
        }
        let sleep_for = {
            let mut guard = self.state.lock();
            let now = Instant::now();
            if now.duration_since(guard.0) >= Duration::from_secs(1) {
                *guard = (now, bytes);
                return;
            }
            guard.1 = guard.1.saturating_add(bytes);
            if guard.1 > cap_bps {
                let over = guard.1 - cap_bps;
                drop(guard);
                let secs = over as f64 / cap_bps as f64;
                Duration::from_secs_f64(secs.min(1.0))
            } else {
                Duration::ZERO
            }
        };
        if !sleep_for.is_zero() {
            std::thread::sleep(sleep_for);
        }
    }
}

fn is_fallback_os_error(err: &io::Error) -> bool {
    let Some(code) = err.raw_os_error() else {
        return false;
    };
    code == ERROR_ACCESS_DENIED.0.cast_signed() || code == ERROR_SHARING_VIOLATION.0.cast_signed()
}

fn rename_path(src: &Path, dst: &Path, replace: bool) -> io::Result<()> {
    let src_w = wide_long(src);
    let dst_w = wide_long(dst);
    let flags = if replace {
        MOVEFILE_REPLACE_EXISTING
    } else {
        windows::Win32::Storage::FileSystem::MOVE_FILE_FLAGS(0)
    };
    // SAFETY: `src_w` and `dst_w` are NUL-terminated UTF-16 paths.
    let res = unsafe { MoveFileExW(PCWSTR(src_w.as_ptr()), PCWSTR(dst_w.as_ptr()), flags) };
    res.map_err(|e| io::Error::from_raw_os_error(e.code().0))
}

fn clear_readonly_if_needed(path: &Path) {
    let w = wide_long(path);
    // SAFETY: `w` is a NUL-terminated UTF-16 path.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_READONLY.0) != 0 {
        // SAFETY: `w` is a NUL-terminated UTF-16 path.
        let _ = unsafe {
            SetFileAttributesW(
                PCWSTR(w.as_ptr()),
                windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
                    attrs & !FILE_ATTRIBUTE_READONLY.0,
                ),
            )
        };
    }
}

fn is_reparse_point(path: &Path) -> bool {
    let w = wide_long(path);
    // SAFETY: `w` is a NUL-terminated UTF-16 path.
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    attrs != u32::MAX && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn is_plain_local_path(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return false;
    };
    let root = format!("{}:\\", letter as char);
    let w: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `w` is a NUL-terminated UTF-16 drive root string.
    let dtype = unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) };
    dtype == DRIVE_FIXED || dtype == DRIVE_REMOVABLE
}

fn same_volume(a: &Path, b: &Path) -> bool {
    drive_letter(a).is_some() && drive_letter(a) == drive_letter(b)
}

fn drive_letter(p: &Path) -> Option<u8> {
    let Some(Component::Prefix(prefix)) = p.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
        _ => None,
    }
}

fn available_space(dir: &Path) -> Option<u64> {
    let w = wide_long(dir);
    let mut free = 0u64;
    // SAFETY: `w` is a NUL-terminated UTF-16 path and `free` is a valid stack `u64`.
    let ok = unsafe {
        GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&raw mut free), None, None).is_ok()
    };
    ok.then_some(free)
}

fn pick_threads(requested: usize, jobs: usize) -> usize {
    if jobs <= 1 {
        return 1;
    }
    let cores = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(8);
    if requested == 0 {
        cores.min(jobs)
    } else {
        requested.min(jobs).max(1)
    }
}

fn normalize_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    PathBuf::from(stripped.to_ascii_lowercase())
}

fn long_path(path: &Path) -> PathBuf {
    let s = path.as_os_str().to_string_lossy();
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        return path.to_path_buf();
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        return PathBuf::from(format!(r"\\?\UNC\{rest}"));
    }
    if s.as_bytes().get(1) == Some(&b':') {
        return PathBuf::from(format!(r"\\?\{s}"));
    }
    path.to_path_buf()
}

fn wide_long(path: &Path) -> Vec<u16> {
    long_path(path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use sha2::{Digest, Sha256};

    fn sha256_file(path: &Path) -> [u8; 32] {
        let data = fs::read(long_path(path)).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&data);
        hasher.finalize().into()
    }

    #[test]
    fn copies_tree_and_verifies_checksums() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.bin"), b"hello world").unwrap();
        fs::write(src.join("sub").join("b.bin"), vec![42u8; 8192]).unwrap();

        let engine = FastCopyEngine;
        let ctl = Arc::new(TransferControl::default());
        let req = CopyRequest {
            kind: TransferKind::Copy,
            sources: vec![src.clone()],
            dest_dir: dst.clone(),
            verify: VerifyMode::Full,
            threads: 4,
        };
        let out = engine.transfer(&req, &ctl).unwrap();
        assert!(out.failed.is_empty());
        assert_eq!(out.files_copied, 2);
        assert_eq!(
            sha256_file(&src.join("a.bin")),
            sha256_file(&dst.join("src").join("a.bin"))
        );
        assert_eq!(
            sha256_file(&src.join("sub").join("b.bin")),
            sha256_file(&dst.join("src").join("sub").join("b.bin"))
        );
    }

    #[test]
    fn conflict_replace_skip_keep_both() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("file.txt");
        let dst_dir = tmp.path().join("dst");
        fs::create_dir_all(&dst_dir).unwrap();
        fs::write(&src, b"new-data").unwrap();
        fs::write(dst_dir.join("file.txt"), b"old-data").unwrap();

        let engine = FastCopyEngine;

        // Skip
        let skip_ctl = Arc::new(TransferControl::new(|_| ConflictResolution::Skip));
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![src.clone()],
                    dest_dir: dst_dir.clone(),
                    verify: VerifyMode::Full,
                    threads: 1,
                },
                &skip_ctl,
            )
            .unwrap();
        assert_eq!(out.files_copied, 0);
        assert_eq!(fs::read(dst_dir.join("file.txt")).unwrap(), b"old-data");

        // KeepBoth
        let keep_ctl = Arc::new(TransferControl::new(|_| ConflictResolution::KeepBoth));
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![src.clone()],
                    dest_dir: dst_dir.clone(),
                    verify: VerifyMode::Full,
                    threads: 1,
                },
                &keep_ctl,
            )
            .unwrap();
        assert_eq!(out.files_copied, 1);
        assert_eq!(
            fs::read(dst_dir.join("file (2).txt")).unwrap(),
            b"new-data"
        );

        // Replace
        let rep_ctl = Arc::new(TransferControl::new(|_| ConflictResolution::Replace));
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![src],
                    dest_dir: dst_dir.clone(),
                    verify: VerifyMode::Full,
                    threads: 1,
                },
                &rep_ctl,
            )
            .unwrap();
        assert_eq!(out.files_copied, 1);
        assert_eq!(fs::read(dst_dir.join("file.txt")).unwrap(), b"new-data");
    }

    #[test]
    fn fault_missing_source_and_long_paths_and_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&dst).unwrap();

        let engine = FastCopyEngine;
        let ctl = Arc::new(TransferControl::default());

        // Missing source
        let missing = tmp.path().join("does_not_exist.bin");
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![missing],
                    dest_dir: dst.clone(),
                    verify: VerifyMode::Off,
                    threads: 1,
                },
                &ctl,
            )
            .unwrap();
        assert_eq!(out.failed.len(), 1);

        // Long path (> 260 chars)
        let deep = tmp
            .path()
            .join("a".repeat(80))
            .join("b".repeat(80))
            .join("c".repeat(80))
            .join("d".repeat(60));
        fs::create_dir_all(long_path(&deep)).unwrap();
        let long_src = deep.join("long.txt");
        fs::write(long_path(&long_src), b"long-path-ok").unwrap();
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![long_src.clone()],
                    dest_dir: dst.clone(),
                    verify: VerifyMode::Full,
                    threads: 1,
                },
                &ctl,
            )
            .unwrap();
        assert!(out.failed.is_empty());
        assert_eq!(
            sha256_file(&long_src),
            sha256_file(&dst.join("long.txt"))
        );

        // Interrupted / cancelled before start leaves source intact
        let cancel_ctl = Arc::new(TransferControl::default());
        cancel_ctl.cancel.store(true, Ordering::Relaxed);
        let out = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Move,
                    sources: vec![long_src.clone()],
                    dest_dir: dst,
                    verify: VerifyMode::Full,
                    threads: 1,
                },
                &cancel_ctl,
            )
            .unwrap();
        assert!(out.cancelled);
        assert!(long_path(&long_src).exists());
    }

    #[test]
    fn fault_self_into_self_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("folder");
        let nested = src.join("inner");
        fs::create_dir_all(&nested).unwrap();
        let engine = FastCopyEngine;
        let ctl = Arc::new(TransferControl::default());
        let err = engine
            .transfer(
                &CopyRequest {
                    kind: TransferKind::Copy,
                    sources: vec![src],
                    dest_dir: nested,
                    verify: VerifyMode::Off,
                    threads: 1,
                },
                &ctl,
            )
            .unwrap_err();
        assert!(matches!(err, CopyError::SelfIntoSelf(_)));
    }

    proptest! {
        #[test]
        fn prop_copy_preserves_bytes_and_checksum(
            files in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..4096), 1..12)
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("src");
            let dst = tmp.path().join("dst");
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();

            let mut expected = Vec::new();
            for (i, bytes) in files.iter().enumerate() {
                let p = src.join(format!("item_{i}.bin"));
                fs::write(&p, bytes).unwrap();
                expected.push((format!("item_{i}.bin"), sha256_file(&p)));
            }

            let engine = FastCopyEngine;
            let ctl = Arc::new(TransferControl::default());
            let out = engine.transfer(&CopyRequest {
                kind: TransferKind::Copy,
                sources: vec![src],
                dest_dir: dst.clone(),
                verify: VerifyMode::Full,
                threads: 4,
            }, &ctl).unwrap();
            prop_assert!(out.failed.is_empty());
            prop_assert_eq!(out.files_copied as usize, files.len());
            for (name, digest) in expected {
                prop_assert_eq!(sha256_file(&dst.join("src").join(name)), digest);
            }
        }
    }
}

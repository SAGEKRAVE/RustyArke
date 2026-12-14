//! Background-cached Git status badges for Details view.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Updates whether Git status badges are enabled.
#[expect(dead_code, reason = "wired to Settings toggle")]
pub(crate) fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns whether Git status badges are currently enabled.
pub(crate) fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

use arke_core::git_status::{GitFileState, GitRepoStatus, repo_root};
use parking_lot::Mutex;

struct Cache {
    repos: HashMap<PathBuf, GitRepoStatus>,
    in_flight: HashSet<PathBuf>,
}

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(|| {
    Mutex::new(Cache {
        repos: HashMap::new(),
        in_flight: HashSet::new(),
    })
});

/// Returns `(label, rgb_hex)` for `path` if `enabled` is true and a cached status exists.
/// Triggers a background refresh if the repository has not been queried yet.
pub(crate) fn badge_for(path: &Path, enabled: bool) -> Option<(&'static str, u32)> {
    if !enabled {
        return None;
    }
    let root = repo_root(path)?;
    let state = {
        let mut guard = CACHE.lock();
        if let Some(status) = guard.repos.get(&root) {
            status.state_for(path)
        } else {
            if guard.in_flight.insert(root.clone()) {
                let root_bg = root;
                crate::explorer::spawn_thread("git-status", move || {
                    let result = arke_platform::git::query_status(&root_bg);
                    let mut guard = CACHE.lock();
                    guard.in_flight.remove(&root_bg);
                    if let Some(status) = result {
                        guard.repos.insert(root_bg, status);
                    }
                });
            }
            drop(guard);
            None
        }
    }?;
    Some(match state {
        GitFileState::Modified => ("M", 0xE5A00D),
        GitFileState::Added => ("A", 0x30A46C),
        GitFileState::Deleted => ("D", 0xE5484D),
        GitFileState::Renamed => ("R", 0x0090FF),
        GitFileState::Untracked => ("?", 0x8D8D86),
        GitFileState::Ignored => ("!", 0x6E6E68),
        GitFileState::Conflicted => ("U", 0xE5484D),
    })
}

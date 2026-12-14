//! App-level colour tag store backed by `%APPDATA%\RustyArke\tags.json`.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use arke_core::tags::{TagColor, TagStore};
use parking_lot::Mutex;

static STORE: LazyLock<Mutex<TagStore>> = LazyLock::new(|| {
    let store = store_path().map_or_default(|p| TagStore::load(&p));
    Mutex::new(store)
});

fn store_path() -> Option<PathBuf> {
    crate::paths::local_dir().map(|d| d.join("tags.json"))
}

/// Returns the colour tag for `path`, if any.
pub(crate) fn get(path: &Path) -> Option<TagColor> {
    STORE.lock().get(path)
}

/// Assigns `color` to all `paths` and persists in the background.
pub(crate) fn set_many(paths: &[PathBuf], color: TagColor) {
    let snapshot = {
        let mut guard = STORE.lock();
        for p in paths {
            guard.set(p, color);
        }
        guard.clone()
    };
    save_bg(snapshot);
}

/// Clears any colour tag from all `paths` and persists in the background.
pub(crate) fn clear_many(paths: &[PathBuf]) {
    let snapshot = {
        let mut guard = STORE.lock();
        for p in paths {
            guard.remove(p);
        }
        guard.clone()
    };
    save_bg(snapshot);
}

fn save_bg(snapshot: TagStore) {
    let Some(path) = store_path() else {
        return;
    };
    crate::explorer::spawn_thread("save-tags", move || {
        if let Err(err) = snapshot.save(&path) {
            log::warn!("saving {}: {err}", path.display());
        }
    });
}

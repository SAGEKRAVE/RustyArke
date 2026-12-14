//! Local colour tags for files and folders.
//!
//! Adapted from `rustyfiles` (`crates/rf-app/src/tags.rs`, MIT).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Available colour tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagColor {
    /// Red tag.
    Red,
    /// Orange tag.
    Orange,
    /// Yellow tag.
    Yellow,
    /// Green tag.
    Green,
    /// Blue tag.
    Blue,
    /// Purple tag.
    Purple,
    /// Gray tag.
    Gray,
}

impl TagColor {
    /// All tag colours in display order.
    pub const ALL: [Self; 7] = [
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Blue,
        Self::Purple,
        Self::Gray,
    ];

    /// Human-readable English label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Orange => "Orange",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Gray => "Gray",
        }
    }

    /// sRGB hex value (`0xRRGGBB`) for badge rendering.
    pub const fn rgb_hex(self) -> u32 {
        match self {
            Self::Red => 0xE5484D,
            Self::Orange => 0xF76B15,
            Self::Yellow => 0xF5D90A,
            Self::Green => 0x30A46C,
            Self::Blue => 0x0090FF,
            Self::Purple => 0x8E4EC6,
            Self::Gray => 0x8D8D86,
        }
    }
}

/// Persistent map of normalized item path -> [`TagColor`].
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TagStore {
    tags: HashMap<String, TagColor>,
}

impl TagStore {
    /// Loads tags from `path`, returning an empty store if missing or unreadable.
    pub fn load(path: &Path) -> Self {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Atomically saves tags to `path` via a sibling `.tmp` file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Assigns `color` to `path`.
    pub fn set(&mut self, path: &Path, color: TagColor) {
        self.tags.insert(normalize_key(path), color);
    }

    /// Removes any colour tag from `path`.
    pub fn remove(&mut self, path: &Path) -> Option<TagColor> {
        self.tags.remove(&normalize_key(path))
    }

    /// Returns the colour tag for `path`, if any.
    pub fn get(&self, path: &Path) -> Option<TagColor> {
        self.tags.get(&normalize_key(path)).copied()
    }

    /// Returns all paths tagged with `color`.
    pub fn paths_with(&self, color: TagColor) -> Vec<PathBuf> {
        self.tags
            .iter()
            .filter(|&(_, &v)| v == color)
            .map(|(k, _)| PathBuf::from(k))
            .collect()
    }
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
    fn tag_store_round_trip_and_lookup() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("tags.json");
        let item = tmp.path().join("Report.pdf");

        let mut store = TagStore::default();
        store.set(&item, TagColor::Blue);
        assert_eq!(store.get(&item), Some(TagColor::Blue));
        store.save(&file).unwrap();

        let loaded = TagStore::load(&file);
        assert_eq!(loaded.get(&item), Some(TagColor::Blue));
        assert_eq!(loaded.paths_with(TagColor::Blue).len(), 1);
    }
}

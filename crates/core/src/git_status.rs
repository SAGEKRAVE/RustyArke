//! Read-only Git status model and `status --porcelain=v2 -z` parser.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/git.rs`, MIT).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Per-file or folded-folder Git working tree state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitFileState {
    /// Modified in index or working tree.
    Modified,
    /// Newly added to index.
    Added,
    /// Deleted from index or working tree.
    Deleted,
    /// Renamed or copied.
    Renamed,
    /// Untracked file or directory.
    Untracked,
    /// Ignored by `.gitignore`.
    Ignored,
    /// Unmerged conflict.
    Conflicted,
}

impl GitFileState {
    const fn rank(self) -> u8 {
        match self {
            Self::Conflicted => 4,
            Self::Modified | Self::Added | Self::Deleted | Self::Renamed => 3,
            Self::Untracked => 2,
            Self::Ignored => 1,
        }
    }

    /// Short English label for the Details Git status column.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Modified => "Modified",
            Self::Added => "Added",
            Self::Deleted => "Deleted",
            Self::Renamed => "Renamed",
            Self::Untracked => "Untracked",
            Self::Ignored => "Ignored",
            Self::Conflicted => "Conflicted",
        }
    }
}

/// Parsed Git repository status.
#[derive(Debug, Clone, Default)]
pub struct GitRepoStatus {
    /// Repository root path.
    pub root: PathBuf,
    /// Branch name or `HEAD (sha)`.
    pub branch: String,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
    /// Repo-relative file path -> state.
    pub files: HashMap<PathBuf, GitFileState>,
    /// Derived repo-relative folder -> folded descendant state.
    pub dirs: HashMap<PathBuf, GitFileState>,
}

impl GitRepoStatus {
    /// Rebuilds [`Self::dirs`] from [`Self::files`].
    pub fn reindex(&mut self) {
        let mut dirs: HashMap<PathBuf, GitFileState> = HashMap::new();
        for (path, &state) in &self.files {
            if state == GitFileState::Ignored {
                continue;
            }
            let folded = match state {
                GitFileState::Conflicted => GitFileState::Conflicted,
                GitFileState::Untracked => GitFileState::Untracked,
                _ => GitFileState::Modified,
            };
            for ancestor in path.ancestors().skip(1) {
                if ancestor.as_os_str().is_empty() {
                    break;
                }
                dirs.entry(ancestor.to_path_buf())
                    .and_modify(|cur| {
                        if folded.rank() > cur.rank()
                            || (folded.rank() == cur.rank() && folded == GitFileState::Modified)
                        {
                            *cur = folded;
                        }
                    })
                    .or_insert(folded);
            }
        }
        self.dirs = dirs;
    }

    /// Looks up the state of an absolute `path` inside this repo.
    pub fn state_for(&self, path: &Path) -> Option<GitFileState> {
        let rel = path.strip_prefix(&self.root).ok()?;
        self.files.get(rel).or_else(|| self.dirs.get(rel)).copied()
    }
}

/// Walks up from `dir` looking for a `.git` entry.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

/// Parses `git status --porcelain=v2 -z --branch --ignored=matching` output.
pub fn parse_porcelain_v2_z(root: PathBuf, raw: &[u8]) -> GitRepoStatus {
    let mut status = GitRepoStatus {
        root,
        ..GitRepoStatus::default()
    };
    let mut parts = raw.split(|&b| b == 0).peekable();
    while let Some(rec) = parts.next() {
        if rec.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(rec);
        if let Some(rest) = line.strip_prefix("# branch.head ") {
            rest.clone_into(&mut status.branch);
        } else if let Some(rest) = line.strip_prefix("# branch.ab ") {
            for tok in rest.split_whitespace() {
                if let Some(a) = tok.strip_prefix('+') {
                    status.ahead = a.parse().unwrap_or(0);
                } else if let Some(b) = tok.strip_prefix('-') {
                    status.behind = b.parse().unwrap_or(0);
                }
            }
        } else if line.starts_with("1 ") {
            if let Some((xy, path)) = parse_ordinary(&line) {
                status.files.insert(PathBuf::from(path), xy);
            }
        } else if line.starts_with("2 ") {
            // Rename/copy entry consumes an extra NUL-terminated original-path record.
            let _orig = parts.next();
            if let Some(path) = line.splitn(10, ' ').nth(9) {
                status
                    .files
                    .insert(PathBuf::from(path), GitFileState::Renamed);
            }
        } else if line.starts_with("u ") {
            if let Some(path) = line.splitn(11, ' ').nth(10) {
                status
                    .files
                    .insert(PathBuf::from(path), GitFileState::Conflicted);
            }
        } else if let Some(path) = line.strip_prefix("? ") {
            status
                .files
                .insert(PathBuf::from(path), GitFileState::Untracked);
        } else if let Some(path) = line.strip_prefix("! ") {
            status
                .files
                .insert(PathBuf::from(path), GitFileState::Ignored);
        }
    }
    status.reindex();
    status
}

fn parse_ordinary(line: &str) -> Option<(GitFileState, &str)> {
    let mut fields = line.splitn(9, ' ');
    let _tag = fields.next()?;
    let xy = fields.next()?;
    for _ in 0..6 {
        let _ = fields.next()?;
    }
    let path = fields.next()?;
    let state = if xy.contains('D') {
        GitFileState::Deleted
    } else if xy.starts_with('A') {
        GitFileState::Added
    } else {
        GitFileState::Modified
    };
    Some((state, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2_and_folds_directories() {
        let raw = b"# branch.head main\0# branch.ab +2 -1\x001 .M N... 100644 100644 100644 a b src/lib.rs\0? notes.txt\0";
        let st = parse_porcelain_v2_z(PathBuf::from("repo"), raw);
        assert_eq!(st.branch, "main");
        assert_eq!(st.ahead, 2);
        assert_eq!(st.behind, 1);
        assert_eq!(
            st.files.get(Path::new("src/lib.rs")),
            Some(&GitFileState::Modified)
        );
        assert_eq!(st.dirs.get(Path::new("src")), Some(&GitFileState::Modified));
        assert_eq!(
            st.files.get(Path::new("notes.txt")),
            Some(&GitFileState::Untracked)
        );
    }
}

//! Folder organizing rules: conditions on name, extension, kind, size, and age;
//! actions move, rename, or send to Recycle Bin; preview before apply; undoable.
//!
//! Safety invariants:
//! - Automatic runs are **OFF by default**.
//! - Never permanently deletes (only `RecycleBin` or `MoveToFolder` / `Rename`).
//! - Never overwrites existing files (colliding targets are auto-numbered).
//! - Skips partial downloads, hidden/system files, symlinks, and files outside the root.
//!
//! Adapted from `rustyfiles` (`crates/rf-core/src/organize/` and `rf-win/src/organize.rs`, MIT).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

/// Coarse file category for rule matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileCategory {
    /// Image files.
    Images,
    /// Video files.
    Videos,
    /// Audio files.
    Audio,
    /// Document and text files.
    Documents,
    /// Archive and disc image files.
    Archives,
    /// Source code and config files.
    Code,
}

impl FileCategory {
    /// Classifies a lowercase extension (without leading dot).
    pub fn matches_ext(self, ext: &str) -> bool {
        match self {
            Self::Images => matches!(
                ext,
                "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "ico" | "heic" | "avif"
            ),
            Self::Videos => matches!(ext, "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv"),
            Self::Audio => matches!(ext, "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus"),
            Self::Documents => matches!(
                ext,
                "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv"
            ),
            Self::Archives => matches!(
                ext,
                "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso"
            ),
            Self::Code => matches!(
                ext,
                "rs" | "py"
                    | "js"
                    | "ts"
                    | "tsx"
                    | "c"
                    | "cpp"
                    | "h"
                    | "go"
                    | "java"
                    | "json"
                    | "toml"
                    | "yml"
            ),
        }
    }
}

/// Condition evaluated against a candidate file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleCondition {
    /// Case-insensitive substring in filename.
    NameContains(String),
    /// Exact case-insensitive extension (without dot).
    Extension(String),
    /// Coarse file category.
    Category(FileCategory),
    /// Minimum size in bytes.
    MinSizeBytes(u64),
    /// Maximum size in bytes.
    MaxSizeBytes(u64),
    /// Minimum age in days since last modification.
    OlderThanDays(u64),
}

/// Action taken when all conditions of a rule match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleAction {
    /// Move into a relative subfolder under the organized root.
    MoveToSubfolder(String),
    /// Rename using a prefix/suffix or pattern (`{stem}`, `{ext}`).
    RenamePattern(String),
    /// Send to Recycle Bin (never permanent delete).
    RecycleBin,
}

/// One folder organizing rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrganizeRule {
    /// Rule display name.
    pub name: String,
    /// Whether this rule is active.
    pub enabled: bool,
    /// Whether this rule may run automatically (OFF by default).
    #[serde(default)]
    pub auto_run: bool,
    /// Conditions (all must match).
    pub conditions: Vec<RuleCondition>,
    /// Action to perform.
    pub action: RuleAction,
}

/// One planned step shown in the preview before Apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedStep {
    /// Rule name that matched.
    pub rule_name: String,
    /// Source file path.
    pub src: PathBuf,
    /// Target path (for move/rename), or `None` for Recycle Bin.
    pub dst: Option<PathBuf>,
    /// Action to run.
    pub action: RuleAction,
}

/// Undo record for a completed organize run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrganizeUndo {
    /// `(from, to)` moves performed (undo moves `to` back to `from`).
    pub moves: Vec<(PathBuf, PathBuf)>,
    /// Directories created during the run (removed if empty on undo).
    pub created_dirs: Vec<PathBuf>,
}

/// Returns `true` if `name` looks like an in-progress partial download.
pub fn is_partial_download(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|ext| {
        ext.eq_ignore_ascii_case("crdownload")
            || ext.eq_ignore_ascii_case("part")
            || ext.eq_ignore_ascii_case("tmp")
            || ext.eq_ignore_ascii_case("download")
    })
}

/// Builds a preview plan for `root` using `rules` without modifying disk.
pub fn preview_plan(
    root: &Path,
    rules: &[OrganizeRule],
    now: SystemTime,
) -> std::io::Result<Vec<PlannedStep>> {
    let mut steps = Vec::new();
    for entry in fs::read_dir(root)?.flatten() {
        let src = entry.path();
        let Ok(meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || is_partial_download(&name) {
            continue;
        }
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map_or_default(str::to_ascii_lowercase);
        let size = meta.len();
        let age_days = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map_or(0, |d: Duration| d.as_secs() / 86_400);

        for rule in rules {
            if !rule.enabled {
                continue;
            }
            if matches_all(&rule.conditions, &name, &ext, size, age_days) {
                let dst = match &rule.action {
                    RuleAction::MoveToSubfolder(sub) => {
                        let clean = sub.trim_matches(['\\', '/']);
                        if clean.is_empty() || clean.contains("..") || clean.contains(':') {
                            continue;
                        }
                        Some(non_colliding_path(&root.join(clean).join(&name)))
                    }
                    RuleAction::RenamePattern(pat) => {
                        let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
                        let rendered = pat.replace("{stem}", stem).replace("{ext}", &ext);
                        if rendered.contains(['\\', '/', ':']) || rendered.is_empty() {
                            continue;
                        }
                        Some(non_colliding_path(&root.join(rendered)))
                    }
                    RuleAction::RecycleBin => None,
                };
                steps.push(PlannedStep {
                    rule_name: rule.name.clone(),
                    src,
                    dst,
                    action: rule.action.clone(),
                });
                break;
            }
        }
    }
    Ok(steps)
}

/// Applies non-destructive move/rename steps from `plan`, returning an [`OrganizeUndo`] record.
///
/// `RecycleBin` steps are delegated to the caller's platform recycler so permanent deletion is
/// never performed here.
pub fn apply_moves(plan: &[PlannedStep]) -> std::io::Result<OrganizeUndo> {
    let mut undo = OrganizeUndo::default();
    for step in plan {
        let Some(dst) = &step.dst else { continue };
        let final_dst = non_colliding_path(dst);
        if let Some(parent) = final_dst.parent()
            && !parent.exists()
        {
            fs::create_dir_all(parent)?;
            undo.created_dirs.push(parent.to_path_buf());
        }
        fs::rename(&step.src, &final_dst)?;
        undo.moves.push((step.src.clone(), final_dst));
    }
    Ok(undo)
}

/// Undoes an [`OrganizeUndo`] record.
pub fn undo_moves(record: &OrganizeUndo) -> std::io::Result<()> {
    for (from, to) in record.moves.iter().rev() {
        if to.exists() && !from.exists() {
            fs::rename(to, from)?;
        }
    }
    for dir in record.created_dirs.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

fn matches_all(
    conditions: &[RuleCondition],
    name: &str,
    ext: &str,
    size: u64,
    age_days: u64,
) -> bool {
    let name_lower = name.to_ascii_lowercase();
    conditions.iter().all(|c| match c {
        RuleCondition::NameContains(needle) => name_lower.contains(&needle.to_ascii_lowercase()),
        RuleCondition::Extension(want) => ext == want.trim_start_matches('.').to_ascii_lowercase(),
        RuleCondition::Category(cat) => cat.matches_ext(ext),
        RuleCondition::MinSizeBytes(min) => size >= *min,
        RuleCondition::MaxSizeBytes(max) => size <= *max,
        RuleCondition::OlderThanDays(days) => age_days >= *days,
    })
}

fn non_colliding_path(target: &Path) -> PathBuf {
    if !target.exists() {
        return target.to_path_buf();
    }
    let parent = target.parent().unwrap_or_else(|| Path::new(""));
    let stem = target
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = target.extension().and_then(|e| e.to_str());
    for n in 2u32..100_000 {
        let candidate = match ext {
            Some(e) if !e.is_empty() => parent.join(format!("{stem} ({n}).{e}")),
            _ => parent.join(format!("{stem} ({n})")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    target.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_apply_and_undo_never_overwrites_and_skips_partial() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("photo.png"), b"img").unwrap();
        fs::write(tmp.path().join("video.crdownload"), b"partial").unwrap();
        fs::create_dir_all(tmp.path().join("Images")).unwrap();
        fs::write(tmp.path().join("Images").join("photo.png"), b"existing").unwrap();

        let rules = vec![OrganizeRule {
            name: "Sort Images".to_owned(),
            enabled: true,
            auto_run: false,
            conditions: vec![RuleCondition::Category(FileCategory::Images)],
            action: RuleAction::MoveToSubfolder("Images".to_owned()),
        }];

        let plan = preview_plan(tmp.path(), &rules, SystemTime::now()).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(
            plan[0].dst.as_deref(),
            Some(tmp.path().join("Images").join("photo (2).png").as_path())
        );

        let undo = apply_moves(&plan).unwrap();
        assert!(tmp.path().join("Images").join("photo (2).png").exists());
        assert_eq!(
            fs::read(tmp.path().join("Images").join("photo.png")).unwrap(),
            b"existing"
        );
        assert!(tmp.path().join("video.crdownload").exists());

        undo_moves(&undo).unwrap();
        assert!(tmp.path().join("photo.png").exists());
    }
}

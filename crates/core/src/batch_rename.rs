//! Pure bulk-rename computation and collision validation (no I/O).
//!
//! Adapted from `rustyfiles` (`crates/rf-core/src/rename.rs`, MIT).

use std::collections::HashSet;

/// Case transformation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameCase {
    /// All lowercase.
    Lower,
    /// All uppercase.
    Upper,
    /// Title-case words.
    Title,
}

/// Bulk rename transformation mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameMode {
    /// Substring find and replace.
    FindReplace {
        /// Substring to find.
        find: String,
        /// Replacement text.
        replace: String,
        /// Whether matching is ASCII case-insensitive.
        case_insensitive: bool,
    },
    /// Template pattern supporting `{n}` / `{n:03}`, `{name}` (stem), and `{ext}`.
    Pattern {
        /// Template string.
        pattern: String,
        /// Starting counter value.
        start: i64,
        /// Counter increment per item.
        step: i64,
    },
    /// Case conversion.
    Case(RenameCase),
    /// Add prefix and/or suffix.
    PrefixSuffix {
        /// Prepended text.
        prefix: String,
        /// Appended text.
        suffix: String,
    },
}

/// Validation error for a computed target name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameValidationError {
    /// Resulting name is empty or whitespace.
    Empty,
    /// Contains forbidden Windows filename characters.
    InvalidChars,
    /// Collides with another item in the batch or an existing sibling.
    Collision,
}

/// Computes new names for `names` under `mode` and validates uniqueness against `existing`.
pub fn compute_batch(
    names: &[String],
    mode: &RenameMode,
    include_ext: bool,
    existing: &[String],
) -> Vec<Result<String, RenameValidationError>> {
    let existing_lower: HashSet<String> = existing.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut seen_lower = HashSet::new();
    let mut results = Vec::with_capacity(names.len());

    for (idx, old) in names.iter().enumerate() {
        let new_name = transform_one(old, idx, mode, include_ext);
        let trimmed = new_name.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            results.push(Err(RenameValidationError::Empty));
            continue;
        }
        if new_name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
            results.push(Err(RenameValidationError::InvalidChars));
            continue;
        }
        let lower = new_name.to_ascii_lowercase();
        if existing_lower.contains(&lower) || !seen_lower.insert(lower) {
            results.push(Err(RenameValidationError::Collision));
            continue;
        }
        results.push(Ok(new_name));
    }

    results
}

fn split_stem_ext(name: &str, include_ext: bool) -> (&str, &str) {
    if include_ext {
        return (name, "");
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, ext),
        _ => (name, ""),
    }
}

fn transform_one(old: &str, idx: usize, mode: &RenameMode, include_ext: bool) -> String {
    let (stem, ext) = split_stem_ext(old, include_ext);
    let transformed_stem = match mode {
        RenameMode::FindReplace {
            find,
            replace,
            case_insensitive,
        } => {
            if find.is_empty() {
                stem.to_owned()
            } else if *case_insensitive {
                replace_ascii_ci(stem, find, replace)
            } else {
                stem.replace(find, replace)
            }
        }
        RenameMode::Pattern {
            pattern,
            start,
            step,
        } => {
            let num = start.saturating_add(
                i64::try_from(idx)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(*step),
            );
            let mut out = pattern
                .replace("{name}", stem)
                .replace("{ext}", ext)
                .replace("{n:03}", &format!("{num:03}"))
                .replace("{n:02}", &format!("{num:02}"))
                .replace("{n}", &num.to_string());
            if !include_ext && !ext.is_empty() && !pattern.contains("{ext}") {
                out.push('.');
                out.push_str(ext);
            }
            return out;
        }
        RenameMode::Case(c) => match c {
            RenameCase::Lower => stem.to_lowercase(),
            RenameCase::Upper => stem.to_uppercase(),
            RenameCase::Title => to_title_case(stem),
        },
        RenameMode::PrefixSuffix { prefix, suffix } => format!("{prefix}{stem}{suffix}"),
    };

    if ext.is_empty() {
        transformed_stem
    } else {
        format!("{transformed_stem}.{ext}")
    }
}

fn replace_ascii_ci(input: &str, find: &str, replace: &str) -> String {
    let lower_in = input.to_ascii_lowercase();
    let lower_find = find.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel) = lower_in[pos..].find(&lower_find) {
        let hit = pos + rel;
        out.push_str(&input[pos..hit]);
        out.push_str(replace);
        pos = hit + find.len();
    }
    out.push_str(&input[pos..]);
    out
}

fn to_title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut new_word = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if new_word {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                new_word = false;
            } else {
                for low in ch.to_lowercase() {
                    out.push(low);
                }
            }
        } else {
            out.push(ch);
            new_word = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_and_collision_detection() {
        let names = vec!["a.jpg".to_owned(), "b.jpg".to_owned()];
        let out = compute_batch(
            &names,
            &RenameMode::Pattern {
                pattern: "photo_{n:03}".to_owned(),
                start: 1,
                step: 1,
            },
            false,
            &[],
        );
        assert_eq!(out[0].as_deref(), Ok("photo_001.jpg"));
        assert_eq!(out[1].as_deref(), Ok("photo_002.jpg"));

        let collide = compute_batch(
            &names,
            &RenameMode::FindReplace {
                find: "a".to_owned(),
                replace: "b".to_owned(),
                case_insensitive: false,
            },
            false,
            &[],
        );
        assert_eq!(collide[0].as_deref(), Ok("b.jpg"));
        assert_eq!(collide[1], Err(RenameValidationError::Collision));
    }
}

//! Pure rules for optional address-bar command execution (**OFF by default**).
//!
//! A real file or folder at the typed path (or inside the open folder) always wins over a program
//! name. URLs and empty strings are never treated as commands, and autocomplete completions never
//! trigger execution.
//!
//! Adapted from `rustyfiles` (`crates/rf-core/src/addrcmd.rs`, MIT).

use std::path::{Path, PathBuf};

/// Executable extensions completed in `PATHEXT` order (scripts like `.vbs`/`.js` excluded).
pub const EXEC_EXTS: [&str; 4] = ["com", "exe", "bat", "cmd"];

/// Parsed program and argument string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    /// Program name or path.
    pub program: String,
    /// Trailing arguments as typed.
    pub args: String,
}

/// Interpretation of address-bar Enter input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressIntent {
    /// Existing path on disk (always takes priority).
    Place(PathBuf),
    /// Candidate command readings (only when `address_commands` is enabled).
    Command(Vec<CommandLine>),
    /// Missing path or URL; handle normally.
    Neither,
}

/// Decides whether `text` resolves to an existing place, a candidate command, or neither.
pub fn decide(text: &str, places: &[PathBuf], exists: &dyn Fn(&Path) -> bool) -> AddressIntent {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return AddressIntent::Neither;
    }
    if let Some(place) = places.iter().find(|p| exists(p)) {
        return AddressIntent::Place(place.clone());
    }
    if looks_like_url(trimmed) {
        return AddressIntent::Neither;
    }
    let cmds = split_command(trimmed);
    if cmds.is_empty() {
        AddressIntent::Neither
    } else {
        AddressIntent::Command(cmds)
    }
}

/// Returns `true` for URL-like inputs (`https://...`, `sftp://...`).
pub fn looks_like_url(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    let Some(idx) = first.find("://") else {
        return false;
    };
    let scheme = &first[..idx];
    scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Splits `text` into candidate `(program, args)` pairs.
pub fn split_command(text: &str) -> Vec<CommandLine> {
    let t = text.trim();
    if t.is_empty() {
        return Vec::new();
    }
    if let Some(after_open) = t.strip_prefix('"') {
        let Some(end) = after_open.find('"') else {
            return Vec::new();
        };
        let program = after_open[..end].trim().to_owned();
        if program.is_empty() {
            return Vec::new();
        }
        let args = after_open[end + 1..].trim().to_owned();
        return vec![CommandLine { program, args }];
    }
    let mut out = Vec::new();
    for (idx, ch) in t.char_indices() {
        if ch.is_whitespace() {
            let program = t[..idx].trim().to_owned();
            let args = t[idx..].trim().to_owned();
            if !program.is_empty() {
                out.push(CommandLine { program, args });
            }
        }
    }
    out.push(CommandLine {
        program: t.to_owned(),
        args: String::new(),
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_place_always_wins_over_command() {
        let cmd_dir = PathBuf::from(r"C:\work\cmd");
        let intent = decide("cmd", std::slice::from_ref(&cmd_dir), &|p| p == cmd_dir);
        assert_eq!(intent, AddressIntent::Place(cmd_dir));
    }

    #[test]
    fn urls_never_become_commands() {
        assert_eq!(
            decide("https://example.com", &[], &|_| false),
            AddressIntent::Neither
        );
    }

    #[test]
    fn parses_command_with_args() {
        let intent = decide("wt -d C:\\", &[], &|_| false);
        let AddressIntent::Command(cmds) = intent else {
            panic!("expected command");
        };
        assert_eq!(cmds[0].program, "wt");
        assert_eq!(cmds[0].args, "-d C:\\");
    }
}

//! Read-only Git status runner that disables repo-local smudge/process filters and network fetches.
//!
//! Adapted from `rustyfiles` (`crates/rf-win/src/git.rs`, MIT).

use std::path::Path;
use std::process::{Command, Stdio};

use arke_core::git_status::{GitRepoStatus, parse_porcelain_v2_z, repo_root};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Queries `git status --porcelain=v2 -z` for `dir` if it lies inside a Git repository.
///
/// Explicitly disables `core.fsmonitor`, `gc.auto`, and `remote.*.promisor` fetches so reading
/// status never executes repo-configured filter commands or touches the network.
pub fn query_status(dir: &Path) -> Option<GitRepoStatus> {
    let root = repo_root(dir)?;
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&root)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "fetch.negotiationAlgorithm=noop",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--ignored=matching",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(parse_porcelain_v2_z(root, &output.stdout))
}

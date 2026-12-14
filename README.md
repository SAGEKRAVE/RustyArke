# RustyArke

**RustyArke** is a single-executable, GPU-rendered Windows file explorer written in Rust (`GPUI`). It is built on [Arke](https://github.com/Koimsurai/Arke) (`AGPL-3.0-only`) and selectively ports high-performance engines and utilities from [rustyfiles](https://github.com/gelenmedya/rustyfiles) (`MIT`).

## Priorities

1. **Data safety first** — copy/move never deletes a source before completion, conflicts never silently overwrite, and automatic rules never permanently delete.
2. **Privacy & security** — no telemetry or analytics; update checks run at most once every 24 hours with silent auto-install disabled by default (`update_auto: false`), plus a **Never connect to the internet** (`never_connect_internet`) master switch.
3. **Responsiveness** — listing, sorting, indexing, search, thumbnails, folder sizes, archives, and file operations run off the UI thread.

## Features

### Core Explorer (from Arke)
- Vertical tab sidebar, pinned tabs, named workspaces, split view with synchronized browsing and folder compare
- Instant whole-disk name search with optional background NTFS MFT + USN journal service (`rustyarke-indexd.exe`), plus rich search syntax (`type:`, `ext:`, `size:`, `dm:`, `content:`, `folder\name`) and fuzzy matching
- Quick Look (`Space`) and preview pane for PDF, Office documents, Markdown, code with syntax highlighting, archives, and media
- Fast parallel Recycle Bin purge with safe Windows Shell fallbacks for network shares, OneDrive placeholders, in-use files, and policies
- Windows 10 & 11 support, screen-reader accessibility, jump list, tray, safe USB eject, and clean uninstallation

### Ported / Integrated from rustyfiles
- **Fast parallel copy engine** (`crates/copyengine`, behind the `CopyEngine` trait) with `VerifyMode::{Off, Quick, Full}`, speed cap, atomic replace, and property/fault-injection tests (`26.3x` faster than Windows `IFileOperation` on 10,000 small files in Phase 1 benchmarks)
- **Extended archive engine** (`crates/core/src/archive/{rar,iso,edit,safety}.rs`): pure-Rust RAR (`rarchive`), ISO 9660 / UDF (`hadris-iso` / `hadris-udf`), `.zip` editing (`zip_add`, `zip_delete`, `zip_rename`, `zip_create_dir`), zip-bomb limits (`100x` / `16 GiB`), path-traversal/ADS validation, and `Zone.Identifier` propagation alongside Arke's parallel ZIP extractor
- **Local colour tags** (`crates/core/src/tags.rs`), **persistent folder size cache** (`crates/core/src/folder_size_cache.rs`), and **read-only Git status** (`crates/core/src/git_status.rs`, `crates/platform/src/git.rs`)
- **Folder organizing rules** (`crates/core/src/organize.rs`), **disk usage & squarified treemap** (`crates/core/src/disk_usage.rs`, `crates/core/src/treemap.rs`), **address-bar commands** (`crates/core/src/addrcmd.rs`, `address_commands: false` by default), and **batch rename engine** (`crates/core/src/batch_rename.rs`)

### Experimental / Opt-In Notes
- `never_connect_internet` disables all outbound network connections from the app.
- `address_commands` (`cmd`, `powershell`, `wt`, `code .` in the address bar) is **disabled by default**; real filesystem paths always take precedence.
- `show_git_status` is **disabled by default** and runs `git status --porcelain=v2 -z` with smudge/process filters and network fetches disabled.
- Several ported backend engines (`crates/copyengine`, `organize`, `disk_usage`/`treemap`, `tags`, `folder_size_cache`, `batch_rename`) are implemented and unit-tested at the library/platform layer and are ready for full UI wiring or incremental rollout.

## Install, Verify, and Uninstall

- **Portable / Single Executable**: Run `rustyarke.exe` directly — no installer or external runtime is required.
- **Data Locations**:
  - Settings: `%APPDATA%\RustyArke`
  - Index, logs (`rustyarke.log`), and updates: `%LOCALAPPDATA%\RustyArke`
  - Optional opt-in Arke settings import is available via `arke_core::import_arke::import_arke_settings` (never runs automatically).
- **Side-by-Side Identifiers**: RustyArke uses its own CLSID (`{C4E91A72-8B3D-4F16-9A2E-7D5F0B3C8149}`), named pipes (`\\.\pipe\rustyarke*`), and service name (`RustyArkeIndex`), so it can coexist cleanly with Arke and rustyfiles.
- **Verification**: Release artifacts are designed to be verified via SHA-256 checksums and `gh attestation verify` (see `SECURITY.md` for reporting and verification details).
- **Uninstall**:
  - Use **Settings > About > Remove**, or run:
    - `rustyarke.exe --uninstall` (interactive)
    - `rustyarke.exe --uninstall --keep-settings`
    - `rustyarke.exe --uninstall --quiet`
    - `rustyarke.exe --uninstall --dry-run`
  - To restore Windows File Explorer as the default folder handler: `rustyarke.exe --restore-explorer`

## Building from Source

Prerequisites on Windows 10/11:
- Rust toolchain (`1.100.0-x86_64-pc-windows-msvc` pinned via `rust-toolchain.toml`)
- Visual Studio Build Tools (MSVC `vcvars64.bat`)
- `cargo-nextest` (for running the test suite)

From a Visual Studio x64 Native Tools command prompt (or after calling `vcvars64.bat`):

```powershell
$env:CARGO_TARGET_DIR = "D:\Apps\RustyArke\build\target"
cargo --offline lint
cargo --offline build --release --bin rustyarke --bin rustyarke-indexd
cargo --offline nextest run --workspace --no-fail-fast
```

## Benchmarks

Measured on **Windows 11 Pro (`10.0.26300`)**, **AMD Ryzen 7 5700X (8C/16T)**, **16 GB RAM**, **D:\ (NTFS)** with Windows Defender Real-Time Protection enabled (see [docs/baseline.md](docs/baseline.md) and [docs/FINAL_REPORT.md](docs/FINAL_REPORT.md)):

| Benchmark | Baseline (`Arke` / `rustyfiles` / Windows) | RustyArke (`rustyarke.exe`) |
|---|---|---|
| **100,000-file folder list + sort (cold)** | `163.2 ms` (`56.16 MB` WS) — Arke | `95.8 ms` (`56,115,200 B` WS) |
| **100,000-file folder list + sort (warm)** | `146.2 ms` (`39.12 MB` WS) — Arke | `92.1 ms` (`39,247,872 B` WS) |
| **Whole-disk index (`--bench index`)** | `1,621,479` items in `37.5 s` (`145 MB` WS) — Arke | `1,520,555` items in `93.4 s`* (`122 MB` WS) |
| **10,000 small-file copy (~40 MB)** | `42.518 s` (Windows Shell) / `1.614 s` (`rf_win`) | Uses `copyengine` (`rf_win` engine behind `CopyEngine` trait) |
| **10,000-file ZIP extract** | `16.390 s` (`Expand-Archive`) / `3.656 s` (`tar.exe`) | `2.747 s` (Arke parallel extractor retained) |

\* `--bench index` on `rustyarke.exe` ran concurrently with a background `nextest` build/test run, which contended on disk I/O.

## License and Credits

- **License**: [AGPL-3.0-only](LICENSE)
- **Base project**: [Koimsurai/Arke](https://github.com/Koimsurai/Arke) (commit `7db1aaf2412e0f65cb93cb7c0c99de43bc2f611d`, `AGPL-3.0-only`)
- **Donor project**: [gelenmedya/rustyfiles](https://github.com/gelenmedya/rustyfiles) (commit `e33accb25beb4a9f4422ac07b47e244018f9e021`, `MIT`)
- See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [docs/PORTING_LOG.md](docs/PORTING_LOG.md) for per-file attribution and licensing details.

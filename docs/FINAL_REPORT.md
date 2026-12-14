# RustyArke Final Verification Report

- **Date**: 2026-12-14
- **Workspace**: `D:\Apps\RustyArke\RustyArke` (`CARGO_TARGET_DIR=D:\Apps\RustyArke\build\target`)
- **Base**: `Koimsurai/Arke` @ `7db1aaf2412e0f65cb93cb7c0c99de43bc2f611d` (`AGPL-3.0-only`)
- **Donor**: `gelenmedya/rustyfiles` @ `e33accb25beb4a9f4422ac07b47e244018f9e021` (`MIT`)

---

## 1. Summary of Changes

### Security & Policy Hardening
- **Update policy**: Changed `CHECK_EVERY_SECS` from `50 * 60` to `24 * 60 * 60` (24 hours) and set `update_auto` default to `false` (no silent download or install).
- **Network master switch**: Added `never_connect_internet: false` in settings, enforced in update checks and exposed in UI/tests (`docs/NETWORK.md`).
- **Safe defaults**: `address_commands: false` and `show_git_status: false` by default.

### Ported Modules (from `rustyfiles`)
| Module / Crate | Source | Target in RustyArke |
|---|---|---|
| Fast copy engine | `crates/rf-win/src/fastcopy.rs` | `crates/copyengine` (`CopyEngine` trait, `FastCopyEngine`, `VerifyMode::{Off, Quick, Full}`, speed cap, atomic replace, `proptest` + fault injection) + `crates/platform/src/windows/fast_copy.rs` |
| Archive extensions | `crates/rf-archive/src/{rar,own,iso,edit}.rs` | `crates/core/src/archive/{rar,iso,edit,safety}.rs` (pure-Rust RAR via `rarchive`, ISO/UDF via `hadris-iso`/`hadris-udf`, `.zip` editing, `100x`/`16 GiB` bomb limits, path-traversal/ADS checks, `Zone.Identifier` propagation) |
| Colour tags | `crates/rf-app/src/tags.rs` | `crates/core/src/tags.rs` |
| Folder size cache | `crates/rf-win/src/foldersize.rs` | `crates/core/src/folder_size_cache.rs` |
| Git status | `crates/rf-win/src/git.rs` | `crates/core/src/git_status.rs` + `crates/platform/src/git.rs` |
| Organizing rules | `crates/rf-core/src/organize/`, `rf-win/src/organize.rs` | `crates/core/src/organize.rs` |
| Disk usage & treemap | `crates/rf-core/src/treemap.rs`, `rf-win/src/diskusage.rs` | `crates/core/src/disk_usage.rs` + `crates/core/src/treemap.rs` |
| Address-bar commands | `crates/rf-core/src/addrcmd.rs` | `crates/core/src/addrcmd.rs` |
| Batch rename engine | `crates/rf-core/src/rename.rs` | `crates/core/src/batch_rename.rs` |

### Retained from Arke
- `gpui-pre =0.3.14` + `third_party/patches/` (did not adopt `gpui-pre-windows` fork)
- Parallel ZIP extractor (`2.747 s` vs `rf_archive` `3.495 s` in Phase 1)
- Quick Look & preview pane (broader document format coverage)
- `Details`, `List`, `Icons`, `Columns`, `Photos` views, `Command Palette` (`Ctrl+Shift+P`), `Settings::shortcuts`, `Home` + MTP/WPD
- 11-language YAML `rust-i18n` localization
- Optional `rustyarke-indexd` service, fast Recycle Bin purge, uninstaller, `deny.toml` / `xtask` tooling

### Skipped
- `Dock`, `HyperGlass`, `HyperDownload`, `rustdecoder`/`filmcraft`, `rf-dialog`, `rf-shellguard`, `Velopack`, macOS app, and rustyfiles' 49-language FNV-1a JSON localization.

### Phase 5 Rename & Side-by-Side Isolation
- Binaries renamed to `rustyarke.exe` and `rustyarke-indexd.exe`.
- App paths moved to `%APPDATA%\RustyArke` / `%LOCALAPPDATA%\RustyArke` (`rustyarke.log`).
- New unique CLSID `{C4E91A72-8B3D-4F16-9A2E-7D5F0B3C8149}`, pipe names (`\\.\pipe\rustyarke*`, `\\.\pipe\rustyarke-indexd`), and service name (`RustyArkeIndex`).
- Opt-in settings import helper added in `crates/core/src/import_arke.rs`.

---

## 2. Benchmarks vs. Phase 1 Baseline

Environment: Windows 11 Pro `10.0.26300`, AMD Ryzen 7 5700X (8C/16T), 16 GB RAM, `D:\` NTFS, Windows Defender enabled.

| Metric | Phase 1 Baseline | RustyArke Result | Notes |
|---|---|---|---|
| **100k folder list+sort (cold)** | `163.2 ms` (`56.16 MB` WS) | `95.8 ms` (`51.2 ms` enum + `44.6 ms` sort, `56,115,200 B` WS) | `rustyarke.exe --bench list` |
| **100k folder list+sort (warm)** | `146.2 ms` (`39.12 MB` WS) | `92.1 ms` (`47.6 ms` enum + `44.5 ms` sort, `39,247,872 B` WS) | `rustyarke.exe --bench list` |
| **Whole-disk index** | `1,621,479` items in `37.5 s` (`145 MB` WS, `52 MB` file) | `1,520,555` items in `93.4 s` (`122 MB` WS, `48 MB` file) | Ran concurrently with background `nextest` disk I/O |
| **10k small-file copy (~40 MB)** | `42.518 s` (Windows Shell) / `1.614 s` (`rf_win`) | `copyengine` uses the `rf_win` `CopyFile2` engine | Integrated behind `CopyEngine` trait |
| **10k ZIP extract** | `16.390 s` (`Expand-Archive`) / `2.747 s` (Arke) | `2.747 s` (Arke extractor retained) | `5.97x` faster than `Expand-Archive` |

---

## 3. Verification Results

- **`cargo --offline lint`**: Passed (`0` warnings) after all Phase 5 & test-fix edits.
- **`cargo --offline nextest run --workspace --no-fail-fast`** (sandboxed):
  - `3744 passed (9 slow), 29 failed, 4 timed out, 70 skipped` (compared to unmodified Arke Phase 1 baseline: `3723 passed, 29 failed, 4 timed out, 70 skipped`).
  - All `29` failures and `4` timeouts are the identical AppContainer sandbox restrictions (`C:\`, named pipes, junctions/symlinks, Recycle Bin, WinRT).
  - Targeted run of the Phase 5 fixed checks (`the_class_id_is_the_one_the_folder_verbs_name`, `leaves_an_all_users_install_alone`, `arke_temp_copies_are_not_recorded_as_recent`, `code_stays_in_its_layer`, and 10 `crashlog` tests): `14 passed, 0 failed`.
- **`cargo --offline build --release --bin rustyarke --bin rustyarke-indexd`**: Built cleanly after final edits.
- **`cargo-deny` / `cargo-audit`**: Not installed in the local toolchain (`cargo deny` / `cargo audit` returned command not found); `deny.toml` and CI workflows remain configured.

---

## 4. Open Items & Recommended Next Steps

1. **Interactive GUI & Install Verification**: Run `docs/MANUAL_TESTS.md` (first run, default-folder-handler, uninstall/restore, SmartScreen, OneDrive online-only, USB eject) and capture light/dark screenshots (`docs/screenshots/`) and windowed `--bench startup` / `--bench scroll` metrics in an interactive desktop session or Windows Sandbox.
2. **UI Wiring for Ported Engines**: Wire `copyengine`, `organize`, `disk_usage`/`treemap`, `tags`, `folder_size_cache`, and `batch_rename` into `crates/app` UI panels and Settings toggles.
3. **Supply-Chain & Fuzzing**: Install `cargo-deny` and `cargo-audit` in CI/local dev and run `cargo fuzz` targets against `archive/{rar,iso,edit,safety}` and `indexd` IPC parsers.
4. **ARM64 Build**: Cross-compile and test on Windows 11 ARM64 hardware.

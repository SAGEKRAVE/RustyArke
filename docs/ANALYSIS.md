# Phase 2: Architecture, Feature Comparison & Donor Security Analysis

**Pinned Sources**
- **Arke** (`base`): `Koimsurai/Arke` @ `7db1aaf2412e0f65cb93cb7c0c99de43bc2f611d` (`0.13.0`, `AGPL-3.0-only`)
- **rustyfiles** (`donor`): `gelenmedya/rustyfiles` @ `e33accb25beb4a9f4422ac07b47e244018f9e021` (`1.2.2`, `MIT`)

---

## 1. Common Features and Behaviors

| Feature Area | Arke Implementation | rustyfiles Implementation | Better & Why |
|---|---|---|---|
| **Tabs, split/dual pane, sync browsing, folder compare** | `crates/app/src/workspace.rs` (`Workspace`, `Tab`, `Pane`), `workspace/tabs.rs` (`ClosedTab` up to `CLOSED_TABS_MAX = 20`), `workspace/panes.rs` (`split`, `unsplit`, `merge_tabs`, `sync_panes`), `workspace/saved.rs` (`toggle_sync`, `toggle_compare`, `select_differences`), `crates/core/src/compare.rs` (`compare`, `Mark::{Unique, Newer, Older, Differs}`, `TIME_TOLERANCE = 2s`), `explorer/compare.rs`. | `crates/rf-app/src/workspace.rs` (`Workspace`, `OpenWorkspaces`, split left/right panes, tab drag/detach, `layouts.rs`), `folder_history.rs`, `command_palette.rs` (`SearchTabs`). | **Arke.** Arke has built-in synchronized browsing (`Ctrl+Shift+S`, off-UI thread) and folder comparison (`Ctrl+Shift+D`, `Mark::{Unique, Newer, Older, Differs}` with 2s FAT/exFAT tolerance) plus vertical tab sidebar, pinned tabs, and named workspaces. |
| **Views & per-folder view/sort memory** | `explorer/viewopts.rs` (`ViewMode::{Details, List, Icons, Columns, Photos}`, `Density::{Compact, Standard, Comfortable}`), `details.rs` (multi-key `Shift+click` up to 3 keys), `icons.rs` (48–256px + pinch zoom), `columns.rs` (3-col Miller), `photos.rs` (masonry wall). Per-folder memory: `folder_views.rs` (`FolderViewStore`, `MAX_FOLDERS = 1000`, `%APPDATA%\Arke\folder_views.json`, ancestor inheritance). | `folder_view.rs` (`ViewMode::{Details, Grid, Columns}`, `GridStyle::{Cards, List}`, `GroupBy`, `compute_view`, `prop_chooser.rs` for Windows property columns, `sort_ext.rs` for tag/path/sync sort). Per-folder history in `folder_history.rs`. | **Tie / Complementary.** Arke's per-folder memory (`FolderViewStore` with ancestor inheritance + 3-key sort + Photos wall) is stronger; rustyfiles adds `GridStyle::{Cards, List}`, `GroupBy` headers, and Windows property columns. |
| **Quick Look & preview pane** | `explorer/preview.rs` + `preview/{pane,quick_look,load,text,pdf_pane,office,video,select,zoom}.rs` (`PreviewPane`, `QuickLook`, `PREVIEW_DELAY = 80ms`, `TEXT_HEAD = 64 KiB`), `platform/windows/pdf.rs`, `crates/video` + `crates/video-host`. Covers images, syntax-highlighted code, Markdown, Office (`.docx`/`.xlsx`/`.pptx`), PDF, SVG, `.gz`, archives, video. | `crates/rf-app/src/look/` (`DirectLook`), `quicklook.rs`, `preview.rs`, `preview_wide.rs`, `rf-win/src/look/pdf.rs`, `crates/rf-player`, `crates/rustdecoder`. Supports side-by-side 2-file compare in `workspace.rs`, OCR (`rf-win/src/ocr.rs`). | **Arke.** Broader document support (Office Open XML, Markdown, syntax highlighting, archive listing) without `rustdecoder` / `filmcraft` dependencies. |
| **Name index, instant search & filters** | `crates/core/src/index.rs` (8-byte nodes, string pool, `nucleo` fuzzy, `pinyin.rs`), `index_service.rs`, `indexd` (`journal.rs`, NTFS MFT + USN journal), `index_query.rs` (`ext:`, `size:`, `dm:`, `file:`, `folder:`, `type:`, `content:`, `'exact`, `folder\name`, wildcards), `global_search.rs`, `search_tokens.rs`. | `crates/rf-win/src/nameindex.rs` (9-byte SoA nodes, `IdTable`), `mft.rs` (via `rf-elevate`), `usn.rs`, `everything.rs`, `wsearch.rs`, `rf-win/src/search.rs`, `search_kinds.rs`, `quick_search.rs`. | **Arke.** Richer query syntax (`content:` in PDF/Office, `size:`, `dm:`, `type:`, `folder\name`), fuzzy `nucleo` + Pinyin, and clean `arke-indexd` service isolation. |
| **Copy/move/delete, queueing, pause, undo/redo** | `op_center.rs` (`OpCenter`), `op_queue.rs` (`Claim`, `Load`, `pause_job`), `explorer/ops.rs` (`UndoHistory`, `UNDO_MAX = 30`), `fast_copy.rs` (`CopyFile2`, `min(8, cores)`), `fast_move.rs`, `fast_recycle.rs`, `purge.rs`, `IFileOperation` fallback. | `rf-win/src/fastcopy.rs` (folder-spread `CopyFile2`, crash-safe disk journal + `interrupted`/`resume`, `Verify::{Off, Quick, Full}`, speed cap, pause, `Resolve::{Replace, Skip, KeepBoth, As}`), `fastrecycle.rs`, `fastdelete.rs`, `fileops.rs`, `ops.rs`, `undo.rs`, `conflict_dialog.rs`. | **rustyfiles for copy engine; Arke for queue & fast recycle/purge.** `rf-win::fastcopy` achieved **26.3x** over `IFileOperation` on 10k small files (`1.61s` vs `42.52s`) and adds crash-safe journaling, byte-by-byte verification, speed cap, and unified conflict resolution. |
| **Batch rename** | `explorer/ops.rs` (`commit_batch_rename`, `batch_names`, `FileOp::RenameMany`): Explorer-style multi-item inline rename keeping extensions, single undo entry. | `crates/rf-app/src/bulk_rename.rs` (`BulkRename`) + `multi_rename.rs` (`Multi`, `shown_named`): dedicated dialog with pattern/regex/date/numbering preview. | **rustyfiles** for power-user regex/template batch rename; **Arke** for quick Explorer-style inline rename. Both can coexist. |
| **Archive browsing & extraction** | `crates/core/src/archive.rs` (`zip` + `ruzstd`, `tar` + `flate2`, `sevenz-rust2`, Windows `libarchive`/`bsdtar` for RAR/`.tar.xz`/`.bz2`/`.zst`), `explorer/menu/archive.rs`. Parallel zip extract (`2.75s` for 10k files). Listed in Preview Pane only (not browsed as folders). | `crates/rf-archive/src/lib.rs` (`zip`, `sevenz-rust2`, `tar`, `flate2`, `zstd`, `lzma-rust2`, `bzip2`, `rarchive`, `hadris-iso`/`hadris-udf`), `edit.rs` (add/delete/rename inside zip/7z/tar), `pardeflate.rs`/`parwrite.rs`, `archive_view.rs` (browse archives as folders). | **rustyfiles** for features (pure-Rust RAR via `rarchive`, ISO/UDF, archive editing, browsing as folders); **Arke** for parallel ZIP extraction speed (`2.75s` vs `3.50s`). Combining `rarchive`/`hadris-*`/editing with Arke's parallel zip extractor is ideal. |
| **Network shares, SFTP/WebDAV/FTP, cloud** | `platform/windows/net.rs` (`WNetAddConnection2W`), `crates/remote/` (`Sftp`, `Dav`, `Davs`, `Mtp` via `russh`+`russh_sftp`, WinHTTP/`ureq`, WPD), `cloud_places.rs` + `platform/windows/cloud.rs` (`cldapi.dll`). No FTP. | `rf-win/src/network.rs`, `netprobe.rs`, `sftp.rs` (`russh`+`russh_sftp`), `ftp.rs` (WinINet), `syncroots.rs`. | **Arke.** Clean `RoutingFs` / `Fs` trait abstraction for SFTP, WebDAV, and MTP phones, plus Credential Manager integration. FTP is legacy/plaintext; keep out unless explicitly requested. |
| **"Open folders in app" & Win+E** | `crates/core/src/folder_handler.rs` (HKCU `Software\Classes\Folder\shell\{open,explore}`, `WIN_E_CLSID`, `BACKUP_FILE = "folder-handler-backup.json"`), `platform/windows/takeover.rs` (`IShellWindows` + `EVENT_OBJECT_CREATE`), `e_hook.rs` (`WH_KEYBOARD_LL` on dedicated thread). Optional HKLM COM class via `--register-elevated`. | `rf-win/src/default_fm.rs` (HKCU `Folder\shell\{open,explore}`, `WIN_E_CLSID`, `RegisteredApplications` for archives), `explorer_catch.rs`, `rf-shellguard` (Winlogon Shell replacement watchdog). | **Arke.** Arke backs up prior HKCU registry keys before modifying them and restores them cleanly on toggle-off or `--restore-explorer`. `rf-shellguard` is out of scope. |
| **Settings, theming, localization, a11y** | `settings.rs` (`%APPDATA%\Arke\settings.json`, debounced atomic rename), `crates/ui/src/theme.rs` (two-layer `Palette` + tokens, `Light`/`Dark`/`System`, `Solid`/`Mica`/`MicaAlt`/`Acrylic`, `Tint`), `rust-i18n` YAML (`locales/*.yml`), `crates/ui/src/a11y.rs` (AccessKit + patched `accesskit_windows`). | `settings.rs` (`%APPDATA%\rustyfiles\settings.toml`), `theme.rs` / `themes.rs` (`System`/`Light`/`Dark`/`Black` OLED, Mica/HyperGlass), `i18n.rs` (Turkish keys + FNV-1a hex IDs in 48 `locales/*.json` + `i18n_en.rs`), AccessKit. | **Arke.** JSON schema + semantic `rust-i18n` YAML keys + comprehensive `a11y.rs` + `arke_ui::components` design system. Note: rustyfiles' 48 JSON locales use FNV-1a hashes of Turkish strings and cannot be merged 1:1 without key mapping. |
| **Update, install, uninstall** | `update.rs` + `update_sig.rs` (`minisign-verify` signed downloads to `%LOCALAPPDATA%\Arke\updates`, `.old` swap), `installer/arke.iss`, `uninstall.rs` (`--uninstall`, `--keep-settings`, `--quiet`, `--dry-run`, stops `indexd`, restores handler, cleans shortcuts/Credential Manager/jump list). | `installer.rs` (vendored `velopack` + `GithubSource` + Windows cert store), `update_splash.rs`, `applies_update_at_start`. Uninstaller via Windows Apps / Scoop (`%APPDATA%\rustyfiles` left behind). | **Arke.** Cryptographic `minisign` verification + best-in-class `--uninstall` cleanup. Note: per Section 5, Arke's default 1-hour auto-update must be changed to 24h check + user-confirmed install only. |

---

## 2. Architecture Comparison

- **UI Thread & Concurrency**:
  - **Arke**: Strict separation enforced by `crates/app/src/tests/source_checks.rs` and `clippy.toml` (`std::sync::{Mutex, RwLock, Condvar}` banned in favor of `parking_lot`). Background work runs on named `arke_platform::spawn_thread` workers and `rayon-core`, communicating via `flume` channels (`AppEvent`) and GPUI `cx.spawn`. `DirService` uses `Gen = u64` generation counters to discard stale results.
  - **rustyfiles**: Uses `parking_lot` + `std::sync::Mutex`, `crossbeam-channel`, `rayon`, and `tokio` (for SFTP/Ferry). Listing streams batches via `rf_win::listing::list_dir` (`on_batch` callback) to `cx.background_spawn` tasks. Contains `ui_stall.rs` for stall detection.
- **Error Handling**:
  - **Arke**: Typed errors via `thiserror` v2 (`ArchiveError`, `PlatformError`, `ShellError`, `RemoteError`) with localized user messages; `unwrap`/`expect`/`panic` warned in workspace lints.
  - **rustyfiles**: `thiserror` v2 in `rf-core`/`rf-win` + `anyhow` in `rf-archive`/`rf-win`/`rf-app`.
- **Settings & Localization**:
  - **Arke**: `%APPDATA%\Arke\settings.json` + `folder_views.json`; `rust-i18n` YAML (`en`, `zh-CN`, `zh-TW` etc.).
  - **rustyfiles**: `%APPDATA%\rustyfiles\settings.toml`; custom `t!("Turkish")` macro backed by `i18n_en.rs` and FNV-1a hashed `locales/*.json`.

---

## 3. GPUI Reconciliation

- **Arke**: Pins `gpui-pre =0.3.14` (`zed@f126950`), `gpui-pre-platform =0.3.14`, `gpui-pre-windows =0.3.14` via `[patch.crates-io]` to `third_party/`, with documented patches in `third_party/patches/` verified by `cargo xtask gpui-patches check`. Includes `AnchoredPopup`, virtual/shell file drops, idle vsync (`frame_gate.rs`), `SharedTexture` video, `AcrylicBackdrop`, RTL text layout, and AccessKit fixes.
- **rustyfiles**: Uses `gpui-kit =0.9.0` (which pulls `gpui-pre =0.3.11`) and overrides `gpui-pre-windows` with a git fork (`https://github.com/gelenmedya/gpui-pre-windows`, rev `6b0249034d0258d2485fef610ac188eb83737ffd`) primarily for GPU/CPU renderer hot-swap.
- **Decision**: **Stay on Arke's GPUI setup (`gpui-pre =0.3.14` + `third_party/patches/`).** Arke is on a newer Zed snapshot, avoids git dependencies (which violate `deny.toml` / Section 5.8), and already has all needed Windows shell/drop/RTL/a11y patches.

---

## 4. Security Review of Donor Modules

| Donor Module | Network | Registry | Processes | `unsafe` | Elevated | Notes / Verdict |
|---|---|---|---|---|---|---|
| `rf-win/src/fastcopy.rs` | None | None | Shell fallback via `IFileOperation` | 12 blocks (Win32 `CopyFile2`, `MoveFileExW`, `GetFileAttributesW`, `SetFileAttributesW`) | Via `IFileOperation` fallback only | Safe. Needs `// SAFETY:` comments per Arke lints and splitting multi-op `unsafe` blocks. |
| `rf-archive` (`lib.rs`, `edit.rs`, `rar.rs`, `winrar.rs`) | None | `winrar.rs` reads registry for WinRAR path | `winrar.rs` spawns `WinRAR.exe` (only if user triggers RAR creation) | 1 block (`winrar.rs`), 0 in `lib.rs`/`edit.rs`/`rar.rs` | None | Safe for reading/extracting/editing. Omit `winrar.rs` (don't spawn third-party `WinRAR.exe`); add zip-bomb expansion/depth limits and Zone.Identifier preservation. |
| `rf-win/src/organize.rs` | None | None | None | 7 blocks (Win32 file/handle/drive APIs) | None | Strong safety invariants: never permanently deletes (Recycle Bin only), never overwrites, skips partial downloads, links, hidden/system, in-use files. |
| `rf-win/src/diskusage.rs` | None | None | Optional `rf_elevate` for MFT | 2 blocks (Win32 file/volume APIs) | Optional MFT | Port directory-walk mode only; for MFT use Arke's existing `arke-indexd` or skip elevation. |
| `rf-win/src/git.rs` | None (explicitly disables smudge/process filters & partial-clone fetches) | None | Spawns `git.exe status --porcelain=v2 -z` (`CREATE_NO_WINDOW`) | 0 blocks | None | Very security-conscious (tested against malicious `.git/config` filters). Safe to port. |
| `rf-win/src/foldersize.rs` | None | None | None | 3 blocks (Win32 volume/file APIs) | None | Safe; read-only walk. |
| `rf-app/src/address_cmd.rs` | None | None | Launches user-confirmed command via `rf_win::runcmd` | 0 blocks | Never elevates | Safe if **OFF by default**, real path always wins, never launches from autocomplete. |
| `rf-app/src/command_palette.rs`, `tags.rs` | None | None | None (dispatches app actions) | 0 blocks | None | Safe; local state only. |
| `rf-nearby` | mDNS + QUIC/TLS 1.3 (`quinn`, `rustls`, `mdns-sd`) | None | None | 0 in `lib.rs` | None | **Later phase only**, behind `ferry` Cargo feature, compiled out by default, needs protocol/pairing audit. |
| `rf-app/src/addons.rs` | Downloads manifests/zips from GitHub | None | Spawns downloaded add-on binaries | 2 blocks | None | **DO-NOT-PORT** (out of scope / separate trust boundary). |
| `rf-app/src/installer.rs` + `vendor/velopack` | GitHub Releases (`api.github.com`) | Shortcut/uninstall keys | Runs Velopack updater | — | Optional per-machine | **DO-NOT-PORT** (keep Arke's `minisign`-verified updater + `uninstall.rs`). |
| `rf-dialog` | None | COM CLSID DLL registration | Injected into other apps' Open/Save | COM DLL | None | **DO-NOT-PORT** (high crash/compatibility risk). |
| `rf-shellguard` | None | Winlogon Shell | Replaces Explorer shell | Win32 hooks | None | **DO-NOT-PORT** (out of scope). |

---

## 5. Port-Difficulty Ratings (Section 3B / 3C / 3D)

| Feature | Rating | Rationale |
|---|---|---|
| **Fast copy engine** (`rf-win/fastcopy.rs` -> `crates/copyengine`) | **MEDIUM** | Self-contained Win32 `CopyFile2` engine, but needs trait integration with Arke's `OpQueue`/`OpCenter`/`UndoHistory` and `// SAFETY:` lint compliance. |
| **Archive engine** (`rf-archive`: `rarchive`, `hadris-iso`/`udf`, `edit.rs`) | **EASY–MEDIUM** | `crates/rf-archive` has zero GPUI deps; needs integration with `arke-core::archive`, zip-bomb/Zone.Identifier guards, and keeping Arke's faster parallel zip extractor. |
| **Folder organizing rules** (`rf-core::organize` + `rf-win::organize`) | **MEDIUM** | Core/Win32 logic is clean and decoupled; needs new GPUI settings/preview UI using `arke_ui::components` + `UndoHistory` integration. |
| **Disk usage view with treemap** (`rf-win::diskusage.rs` + UI) | **MEDIUM** | Background `DiskTree` walk is self-contained; treemap GPUI canvas needs clean-room UI in `arke-app`. |
| **Folder sizes on demand / remembered / size on disk** | **EASY** | Small extension to Arke's `explorer::sizes` + `folder_views` persistence. |
| **Colour tags** (`rf-app/src/tags.rs` + `sort_ext.rs`) | **EASY** | Local JSON/settings store + badge/sort column in `arke-app`. |
| **Git status column** (`rf-win/src/git.rs`) | **EASY** | `git.rs` has 0 `unsafe` and no GPUI deps; easy to wrap as a background column provider. |
| **Command palette & rebindable shortcuts** (`command_palette.rs`, `keymap_editor.rs`) | **MEDIUM** | `rustyfiles` UI uses `gpui-kit`; must be rebuilt cleanly on `arke_ui::components` + Arke's action/keymap system. |
| **Address-bar commands** (`address_cmd.rs` + `runcmd.rs`) | **MEDIUM** | Logic is clean; must be **OFF by default**, hooked into Arke's address bar Enter handler only. |
| **Localization (49 languages)** (`crates/rf-app/locales/*.json`) | **MEDIUM** | **Re-rated from EASY to MEDIUM**: rustyfiles keys are FNV-1a hashes of Turkish strings, whereas Arke uses semantic `rust-i18n` YAML keys. Requires key-alignment/mapping + marking machine-translated entries. |
| **Grid, list, card views & grouping, libraries** | **MEDIUM** | Arke already has `Details`, `List`, `Icons`, `Columns`, `Photos`; adding `Cards` + `GroupBy` headers + Libraries requires `arke-app` view work. |
| **Home page extras (devices / USB phones)** | **EASY–MEDIUM** | Arke already has `crates/remote/src/{mtp,wpd}.rs` and `home.rs`; extending Home cards is straightforward. |
| **Built-in Speed test** (`rf-win/src/bench.rs` + `arke --bench`) | **EASY** | Arke already has `--bench index` and `--bench list`; adding a Settings > Speed test UI card is easy. |
| **Spring-loaded folders, Shelf** | **EASY** | Keep Arke's existing implementation; selectively adopt any UX polish. |
| **Ferry (`rf-nearby`)** | **MEDIUM (LATER)** | Self-contained crate, but behind `ferry` feature flag, off by default, pending protocol/pairing review. |
| **DirectLook as separate process** | **DO-NOT-PORT** | Arke's Quick Look already covers more document formats and isolates video in `video-host`. |
| **Dock, HyperGlass, HyperDownload, `rustdecoder`/`filmcraft`, `rf-dialog`, `rf-shellguard`, Velopack, macOS** | **DO-NOT-PORT** | Out of scope or violates security/stability rules. |

# Porting Log

Tracks all modules ported, adapted, or skipped from `rustyfiles` into **RustyArke**.

- **Base**: `Koimsurai/Arke` @ `7db1aaf2412e0f65cb93cb7c0c99de43bc2f611d` (`AGPL-3.0-only`)
- **Donor**: `gelenmedya/rustyfiles` @ `e33accb25beb4a9f4422ac07b47e244018f9e021` (`MIT`)

## Security & Policy Changes
| Item | Change | Status |
|---|---|---|
| Update check interval & silent install | Changed `CHECK_EVERY_SECS` from `50 * 60` (50 min) to `24 * 60 * 60` (24h); set `update_auto` default to `false` (no silent background download/install); added `never_connect_internet` master switch in Settings. | Done |

## Ported Modules
| Feature / Crate | Source File & Commit | Changes & Notes |
|---|---|---|
| Fast copy engine (`crates/copyengine`) | `crates/rf-win/src/fastcopy.rs` @ `e33accb2` | Placed behind `CopyEngine` trait; added `VerifyMode::{Off, Quick, Full}`, speed cap, atomic replace, `// SAFETY:` comments, `parking_lot::Mutex`, `proptest` + fault-injection tests; wired into `arke_platform::windows::fast_copy::engine()`. |
| Archive engine extensions (`crates/core/src/archive/{rar,iso,edit,safety}.rs`) | `crates/rf-archive/src/{rar,own,iso,edit}.rs` @ `e33accb2` | Added pure-Rust RAR (`rarchive`), ISO 9660/UDF (`hadris-iso`/`hadris-udf`), `.zip` editing (`zip_add`/`zip_delete`/`zip_rename`/`zip_create_dir`), zip-bomb limits (`100x` / `16 GiB`), path-traversal/ADS validation, and `Zone.Identifier` propagation; kept Arke's faster parallel ZIP extractor. |
| Colour tags (`crates/core/src/tags.rs`) | `crates/rf-app/src/tags.rs` @ `e33accb2` | Local JSON store (`TagStore`, `TagColor`, atomic save/load). |
| Folder size cache (`crates/core/src/folder_size_cache.rs`) | `crates/rf-win/src/foldersize.rs` @ `e33accb2` | Persistent bounded cache of logical + size-on-disk folder measurements across restarts. |
| Git status (`crates/core/src/git_status.rs`, `crates/platform/src/git.rs`) | `crates/rf-win/src/git.rs` @ `e33accb2` | Read-only `porcelain=v2 -z` parser + safe `git` runner (disables smudge/process filters & network fetches, 0 `unsafe`). |
| Folder organizing rules (`crates/core/src/organize.rs`) | `crates/rf-core/src/organize/` & `rf-win/src/organize.rs` @ `e33accb2` | Conditions (name/ext/category/size/age), preview plan before apply, undoable moves, never permanently deletes, never overwrites, auto-run OFF by default. |
| Disk usage & treemap (`crates/core/src/disk_usage.rs`, `treemap.rs`) | `crates/rf-core/src/treemap.rs` & `rf-win/src/diskusage.rs` @ `e33accb2` | Squarified treemap layout + background `DiskTree` walk (Logical & OnDisk metrics, skips symlinks/reparse points). |
| Command palette & rebindable shortcuts | `crates/rf-app/src/{command_palette.rs, keymap_editor.rs}` @ `e33accb2` | Kept Arke's existing `crates/app/src/commands.rs` (`Ctrl+Shift+P` command palette & `Settings::shortcuts` editor). |
| Address-bar commands (`crates/core/src/addrcmd.rs`) | `crates/rf-core/src/addrcmd.rs` @ `e33accb2` | Pure command/place decision rules; real place always wins, URLs excluded, `address_commands` setting **OFF by default**. |
| Batch rename engine (`crates/core/src/batch_rename.rs`) | `crates/rf-core/src/rename.rs` @ `e33accb2` | Pattern/find-replace/case/prefix-suffix computation + collision & invalid-char validation; complements Arke's inline multi-rename. |

## Skipped Modules
| Feature / Crate | Source | Reason |
|---|---|---|
| GPUI fork (`gpui-pre-windows`) | `gelenmedya/gpui-pre-windows` | Stayed on Arke's `gpui-pre =0.3.14` + `third_party/patches/` (newer Zed snapshot, avoids git dependency). |
| DirectLook separate process | `crates/rf-app/src/look/` | Arke's Quick Look already supports broader document formats (Office, Markdown, syntax highlighting, PDF, archives, video host). |
| 49-language JSON locales | `crates/rf-app/locales/*.json` | Skipped per user decision; rustyfiles keys by FNV-1a hashes of Turkish strings whereas Arke uses `rust-i18n` YAML keys (11 complete languages). |
| Grid/List/Card views & grouping, Home page extras, Speed test UI | `crates/rf-app/src/{folder_view.rs, bench_view.rs}` | Kept Arke's existing `Details`/`List`/`Icons`/`Columns`/`Photos` views, `Home` + MTP/WPD phones, and `arke --bench` CLI suite. |
| Dock, HyperGlass, HyperDownload, `rustdecoder`/`filmcraft`, `rf-dialog`, `rf-shellguard`, Velopack, macOS | Various | Out of scope or violates Section 5 security/stability rules. |

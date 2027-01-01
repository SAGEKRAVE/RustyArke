<div align="center">

<img src="crates/app/assets/brand/arke-source.png" alt="RustyArke Logo" width="96" height="96" />

# RustyArke

**A fast, single-executable, GPU-rendered Windows file explorer written in Rust (`GPUI`).**

Built on [Arke](https://github.com/Koimsurai/Arke) (`AGPL-3.0-only`) with high-performance engines ported from [rustyfiles](https://github.com/gelenmedya/rustyfiles) (`MIT`).  
Maintained by **SAGEKRAVE** · [krave@renderfrost.com](mailto:krave@renderfrost.com)

<p>
  <a href="https://github.com/SAGEKRAVE/RustyArke/releases/latest">
    <img src="https://img.shields.io/github/v/release/SAGEKRAVE/RustyArke?style=flat-square&color=22c55e&label=release" alt="Latest Release" />
  </a>
  <a href="https://github.com/SAGEKRAVE/RustyArke/releases">
    <img src="https://img.shields.io/github/downloads/SAGEKRAVE/RustyArke/total?style=flat-square&color=3b82f6" alt="Downloads" />
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/badge/license-AGPL--3.0-orange?style=flat-square" alt="License" />
  </a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?style=flat-square" alt="Windows 10 | 11" />
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20GPUI-dea584?style=flat-square" alt="Rust + GPUI" />
</p>

[Download Latest Release](https://github.com/SAGEKRAVE/RustyArke/releases/latest) · [Features](#-features) · [Benchmarks](#-benchmarks) · [Build from Source](#-building-from-source) · [Security](SECURITY.md)

</div>

---

## 🎨 Feature Highlights

<div align="center">
  <img src="docs/features/video-player.jpg" alt="Quick Look Video Player" width="100%" />
</div>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/features/privacy-updates.jpg" alt="Offline Privacy & Signed Updates" width="100%" />
      <br />
      <b>Offline Privacy & Signed Updates</b><br />
      <sub>One master offline switch + minisign-verified in-app updates</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/features/power-tools.jpg" alt="Split View & Checksums" width="100%" />
      <br />
      <b>Dual-Pane Split View & Checksums</b><br />
      <sub>Side-by-side browsing with instant MD5 / SHA-256 / SHA-512 verify</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/features/vault-treemap.jpg" alt="Disk Usage Treemap & Encrypted Vault" width="100%" />
      <br />
      <b>Disk Usage Treemap & Vault</b><br />
      <sub>Squarified disk usage map + AES-256 encrypted local vault</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/features/batch-rename.jpg" alt="Batch Rename Engine" width="100%" />
      <br />
      <b>Batch Rename with Live Preview</b><br />
      <sub>Safe dry-run diffs before renaming a single file on disk</sub>
    </td>
  </tr>
</table>

---

## 📸 Screenshots

<div align="center">
  <img src="docs/screenshots/split-view.png" alt="RustyArke Split View" width="100%" />
  <br />
  <sub><b>Dual-Pane Split View</b> — independent tabs, instant navigation, and GPU-rendered dark theme</sub>
</div>

<br />

<table>
  <tr>
    <td width="33%" align="center">
      <img src="docs/screenshots/home.png" alt="RustyArke Home" width="100%" />
      <br />
      <b>Home & Drives</b><br />
      <sub>Favorites & live storage bars</sub>
    </td>
    <td width="33%" align="center">
      <img src="docs/screenshots/quick-look-player.png" alt="Quick Look Video Player" width="100%" />
      <br />
      <b>Quick Look Player</b><br />
      <sub>Snappy speed slider & live subtitles</sub>
    </td>
    <td width="33%" align="center">
      <img src="docs/screenshots/appearance-settings.png" alt="Appearance Settings" width="100%" />
      <br />
      <b>Appearance Settings</b><br />
      <sub>Themes, accents & Mica backdrop</sub>
    </td>
  </tr>
</table>

---

## Why RustyArke?

| Priority | How RustyArke Delivers |
|---|---|
| **Data safety first** | Copy/move never deletes a source before completion, conflicts never silently overwrite, and automatic rules never permanently delete. |
| **Privacy & control** | Zero telemetry or analytics. A top-level **Never connect to the internet** master switch in **Settings › General** disables updates, download routes, and auto-detected cloud drives. |
| **Built for speed** | GPU-rendered `GPUI` interface where listing, sorting, indexing, search, thumbnails, folder sizes, archives, and file operations all run off the UI thread. |
| **Portable by design** | Runs as a single `rustyarke.exe` with no installer, no external runtime, and isolated side-by-side CLSID / named pipes. |

---

## ✨ Features

### Core Explorer *(from Arke)*
- **Workspaces & Layout** — Vertical tab sidebar, pinned tabs, named workspaces, split view with synchronized browsing, and folder compare.
- **Instant Whole-Disk Search** — Optional background NTFS MFT + USN journal daemon (`rustyarke-indexd.exe`), fuzzy matching, and rich query syntax (`type:`, `ext:`, `size:`, `dm:`, `content:`, `folder\name`).
- **Quick Look & Built-in Media Player** — Press `Space` to preview PDF, Office docs, Markdown, syntax-highlighted code, archives, and media.
  - Snappy rounded playback speed slider (`0.50×` – `2.00×` in `0.25×` steps) with tick marks and one-click preset pills.
  - Redesigned dark **Playback settings** popover with audio/caption track selectors.
  - **Live GPUI subtitle overlay** supporting sidecar `.srt`/`.vtt` files and embedded text subtitle streams (via `ffprobe`/`ffmpeg`).
- **Parallel ZIP & Recycle Bin** — Multi-worker ZIP extraction and parallel Recycle Bin purge with safe Windows Shell fallbacks.
- **Accessibility & Windows Integration** — Screen-reader support, jump list, system tray, safe USB eject, and clean uninstallation.

### High-Performance Engines *(ported from rustyfiles)*
- **Fast Parallel Copy Engine** (`crates/copyengine`) — Multi-threaded copy with `VerifyMode::{Off, Quick, Full}`, speed cap, atomic replace, and property/fault-injection tests (`26.3×` faster than Windows `IFileOperation` on 10,000 small files).
- **Extended Archive Engine** (`crates/core/src/archive/`) — Pure-Rust RAR (`rarchive`), ISO 9660 / UDF (`hadris-iso` / `hadris-udf`), `.zip` editing (`add`/`delete`/`rename`/`mkdir`), zip-bomb limits (`100×` / `16 GiB`), path-traversal/ADS validation, and `Zone.Identifier` propagation.
- **Power-User Tools** — Local colour tags, persistent folder-size cache, read-only Git status (`--porcelain=v2 -z`), batch rename engine, folder organizing rules, disk usage & squarified treemap, and opt-in address-bar commands.

---

## 📦 Download & Quick Start

1. Download **`rustyarke.exe`** (and optionally **`rustyarke-indexd.exe`** for instant whole-disk NTFS search) from [**Releases**](https://github.com/SAGEKRAVE/RustyArke/releases/latest).
2. Verify the SHA-256 checksum against **`SHA256SUMS.txt`**:
   ```powershell
   Get-FileHash .\rustyarke.exe -Algorithm SHA256
   Get-FileHash .\rustyarke-indexd.exe -Algorithm SHA256
   ```
3. Run **`rustyarke.exe`** directly — no installer required.

### Data Locations & Side-by-Side Safety
- **Settings:** `%APPDATA%\RustyArke`
- **Index, logs & updates:** `%LOCALAPPDATA%\RustyArke`
- **Isolated identifiers:** CLSID `{C4E91A72-8B3D-4F16-9A2E-7D5F0B3C8149}`, pipes `\\.\pipe\rustyarke*`, service `RustyArkeIndex`

### Uninstall / Restore Explorer
```powershell
rustyarke.exe --uninstall                 # interactive uninstall
rustyarke.exe --uninstall --keep-settings # remove app, keep settings
rustyarke.exe --uninstall --dry-run       # preview removal
rustyarke.exe --restore-explorer          # restore default Windows File Explorer
```

---

## 📊 Benchmarks

Measured on **Windows 11 Pro (`10.0.26300`)**, **AMD Ryzen 7 5700X (8C/16T)**, **16 GB RAM**, **D:\ (NTFS)** with Windows Defender Real-Time Protection enabled (see [docs/baseline.md](docs/baseline.md) and [docs/FINAL_REPORT.md](docs/FINAL_REPORT.md)):

| Benchmark | Baseline | RustyArke |
|---|---|---|
| **100,000-file folder list + sort (cold)** | `163.2 ms` (`56.16 MB` WS) — Arke | **`95.8 ms`** (`56.1 MB` WS) |
| **100,000-file folder list + sort (warm)** | `146.2 ms` (`39.12 MB` WS) — Arke | **`92.1 ms`** (`39.2 MB` WS) |
| **Whole-disk index (`--bench index`)** | `1,621,479` items in `37.5 s` (`145 MB` WS) | `1,520,555` items in `93.4 s`* (`122 MB` WS) |
| **10,000 small-file copy (~40 MB)** | `42.518 s` (Windows Shell) | Uses `copyengine` (`1.614 s` `rf_win` baseline) |
| **10,000-file ZIP extract** | `16.390 s` (`Expand-Archive`) / `3.656 s` (`tar.exe`) | **`2.747 s`** (parallel extractor) |

<sub>* Ran concurrently with a background build/test run contending on disk I/O.</sub>

---

## 🛠 Building from Source

**Prerequisites (Windows 10/11):**
- Rust toolchain (`1.100.0-x86_64-pc-windows-msvc` pinned via `rust-toolchain.toml`)
- Visual Studio Build Tools (MSVC `vcvars64.bat`)
- `cargo-nextest` (for running the test suite)

```powershell
cargo --offline build --release --bin rustyarke --bin rustyarke-indexd
cargo --offline nextest run --workspace --no-fail-fast
```

---

## 🙏 Credits & License

- **License:** [AGPL-3.0-only](LICENSE)
- **Maintainer:** **SAGEKRAVE** · [krave@renderfrost.com](mailto:krave@renderfrost.com)
- **Base project:** [Koimsurai/Arke](https://github.com/Koimsurai/Arke) (`AGPL-3.0-only`)
- **Ported engines:** [gelenmedya/rustyfiles](https://github.com/gelenmedya/rustyfiles) (`MIT`)
- See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [docs/PORTING_LOG.md](docs/PORTING_LOG.md) for per-file attribution.

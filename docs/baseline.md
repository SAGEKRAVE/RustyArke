# Phase 1 Baseline Benchmarks & Test Results

## Environment
- **Date**: 2026-12-14
- **OS**: Microsoft Windows 11 Pro `10.0.26300` (Build `26300`)
- **CPU**: AMD Ryzen 7 5700X 8-Core Processor (8 cores, 16 logical processors)
- **RAM**: 16 GB
- **Storage**: HP SSD EX900 Plus 512GB (NVMe SSD), TOSHIBA DT01ACA100 (SATA HDD); all benchmark working directories on `D:\` (NTFS)
- **Antivirus**: Windows Defender (`AntivirusEnabled: True`, `RealTimeProtectionEnabled: True`)
- **Rust Toolchain**: `1.100.0-x86_64-pc-windows-msvc` (Arke pinned) / `1.100.1`
- **Source Commits**:
  - `Arke`: `7db1aaf2412e0f65cb93cb7c0c99de43bc2f611d` (`release/0.13.0`)
  - `rustyfiles`: `e33accb25beb4a9f4422ac07b47e244018f9e021` (`1.2.2`)

---

## Build & Test Suite Baseline

| Project | Build (`--release`) | `cargo lint` | `cargo nextest run --workspace` (Sandboxed) | Notes |
|---|---|---|---|---|
| **Arke** (`RustyArke`) | Pass (`12m 44s`) | Pass (`0` warnings) | `3723` passed, `29` failed, `4` timed out, `70` skipped | All 33 sandbox failures/timeouts are AppContainer restrictions (`C:\`, named pipes, symlinks/junctions, Recycle Bin, WinRT). Running those filtered tests unsandboxed: `86/87` passed; `windows::pdf::tests::renders_pages_with_windows` passed its test assertion (`ok`) then aborted on WinRT teardown (`0xc0000005`). |
| **rustyfiles** | Pass (`9m 16s`) | N/A | `5952` passed, `81` failed, `74` skipped | Failures in sandbox are AppContainer restrictions + `rustdecoder` tests requiring external media/ffmpeg fixtures. |

---

## Benchmark Results

### 1. Whole-Disk Index (`arke --bench index`)
- **Volumes**: `C:\`, `D:\`, `H:\` (directory walk; optional `arke-indexd` service not installed)
- **Items Indexed**: `1,621,479`
- **Build Time**: `37.5 s`
- **Memory**: Peak `145 MB` working set (`147 MB` private); after build `66 MB` working set (`17 MB` private)
- **Index File Size**: `52 MB`

### 2. 100,000-File Folder Listing & Search (`D:\Apps\RustyArke\tmp\bench-100k`)
| Operation | Arke (`arke --bench list`) | rustyfiles (`rf_win::listing` + `nameindex`) |
|---|---|---|
| List + Sort (cold) | `163.2 ms` (`80.0 ms` enum + `83.2 ms` sort), peak WS `56.16 MB` (`56,156,160 B`) | — |
| List + Sort (warm) | `146.2 ms` (`76.0 ms` enum + `70.3 ms` sort), peak WS `39.12 MB` (`39,120,896 B`) | `220.3 ms` (`209.6 ms` enum + `10.7 ms` sort) |
| 100k Name Index Build | — | `2500.8 ms` |
| 100k Name Search (`"report"`, 25,000 hits) | — | `6.57 ms` |

### 3. File Copy Benchmarks (on `D:\` NTFS)
| Workload | `rf_win::fastcopy::transfer` | Windows Shell (`IFileOperation`) | Speedup |
|---|---|---|---|
| **10,000 small files in 100 folders** (4 KB each, ~40 MB) | `1.652 s` (run 0) / `1.614 s` (run 1) | `42.518 s` | **26.3x faster** |
| **One 1 GB file** (`1,073,741,824 B`) | `1.320 s` | `1.237 s` | `0.94x` (parity) |
| **`copybench.rs`** (20,000 x 4 KB + 20 x 50 MB = ~1.08 GB) | `9.17 s` (`118 MB/s`, run 0) / `5.67 s` (`190 MB/s`, run 1) | — | — |

### 4. ZIP Extraction (10,000 files, ~40 MB uncompressed)
- ZIP creation (`rf_archive::compress_with`, Deflate level 6): `1.430 s`

| Extractor | Time | Notes |
|---|---|---|
| **Arke** (`arke_core::archive::extract`, `workers=8`) | `2.747 s` | `5.97x` faster than `Expand-Archive` |
| **rustyfiles** (`rf_archive::extract_with`) | `3.495 s` | `4.69x` faster than `Expand-Archive` |
| **Windows `tar.exe -xf`** | `3.656 s` | Built-in Windows bsdtar |
| **PowerShell `Expand-Archive`** | `16.390 s` | Baseline `.NET`/PowerShell archive cmdlet |

### 5. Memory After Listing 10,000 Files (Headless Core)
| Engine | Entries | Elapsed | Private Bytes | Working Set |
|---|---|---|---|---|
| **Arke** (`arke_core::fs::RealFs::read_dir` + `SortSpec::sort`) | `10,101` | `19.46 ms` | `4.71 MiB` (`4,939,776 B`) | `7.81 MiB` (`8,192,000 B`) |
| **rustyfiles** (`rf_win::listing::list_dir`) | `10,101` | `17.07 ms` | `3.33 MiB` (`3,493,888 B`) | `8.63 MiB` (`9,052,160 B`) |

> **Note on GUI window benchmarks**: Windowed GPU startup/scroll benchmarks (`arke --bench startup|scroll` and rustyfiles `Settings > Speed test`) were not run in this headless terminal session and remain to be measured interactively if needed.

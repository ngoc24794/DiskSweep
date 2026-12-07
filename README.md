# DiskSweep

A fast, lightweight, 100% native Windows disk cleaner built with **Rust** and **CPUI (`cpui 0.1`)**.

DiskSweep focuses on four core goals:
1. **Multi-threaded scanning performance** without freezing the UI (`jwalk` + `rayon` + `crossbeam-channel`).
2. **Ultra-lightweight CPU-rendered desktop UI** (~3.2 MB single `.exe`, no WebView2 or GPU context overhead) with full Vietnamese diacritics support, Light/Dark mode, and a custom frameless rounded titlebar.
3. **Accurate on-disk size measurement** via Windows API (`GetCompressedFileSizeW` + file attribute checks) so OneDrive Cloud-only placeholder files are reported as `0 B` on disk rather than miscounted.
4. **Safe review-before-delete workflow** with **Dry-run ON by default**, explicit confirmation dialogs, default deletion to the Windows Recycle Bin (`trash`), optional permanent deletion, and graceful skipping of locked/in-use files.

---

## Features

- **Disk Overview:** Lists mounted Windows drives (`C:\`, `D:\`, ...) with Used / Free / Total capacity bars.
- **Priority-Based Junk Scanning:**
  - **Level 1 (Safe):** User Temp (`%TEMP%`), CrashDumps, Chrome & Edge Caches, `pip` & `npm` caches.
  - **Level 2 (Medium):** Shader Caches (`NVIDIA DXCache`, `D3DSCache`).
  - **Level 3 (Careful Review):** `Downloads` folder and optional `node_modules` / `.venv` scanning inside a user-specified directory.
- **Interactive Review & Filtering:**
  - Persistent sidebar navigation (*Smart Scan*, *System Junk*, *Dev Cache*, *Downloads*, *Cleanup History*).
  - Priority filter chips, sortable virtualized results table, per-item checkboxes, and live estimated space to free.
  - Instant Light / Dark theme switching.
- **Safe Cleanup Engine:**
  - **Dry-run mode ON by default** to prevent accidental deletion.
  - Confirmation modal before real deletion, defaulting to **Windows Recycle Bin** with an option for permanent delete.
  - Automatically skips locked/in-use or permission-denied files without crashing and presents a cleanup report.

---

## Tech Stack

| Layer | Crates |
| :--- | :--- |
| UI Framework | `cpui` (`0.1`) |
| Scanning & Concurrency | `jwalk`, `rayon`, `crossbeam-channel` |
| System & Windows API | `sysinfo`, `directories`, `windows-sys` (`GetCompressedFileSizeW`, `GetFileAttributesW`, DWM) |
| Safe Deletion | `trash`, `std::fs` |

---

## Requirements

- Windows 10 / 11 (x64)
- Rust toolchain (`stable-x86_64-pc-windows-msvc`)
- Visual Studio Build Tools (`Desktop development with C++` / MSVC linker)

---

## Build & Run

```powershell
# Run unit & safe integration tests (isolated temporary directory only)
cargo test

# Build optimized release binary
cargo build --release

# Launch the GUI application (Dry-run is ON by default)
.\target\release\disksweep.exe

# Run non-GUI benchmark & isolated safe deletion self-test
.\target\release\disksweep.exe --self-test
```

---

## Project Structure

```text
src/
├── main.rs        # Application entry point, GUI options, and --self-test CLI mode
├── lib.rs         # Library module exports
├── models.rs      # Shared data models (DiskInfo, PriorityLevel, ScanItem, CleanMode, CleanReport)
├── disk.rs        # Drive enumeration (sysinfo) and byte/count formatters
├── size.rs        # Accurate Windows on-disk size (GetCompressedFileSizeW + cloud placeholder check)
├── scanner.rs     # Multi-threaded directory scanner (jwalk + rayon + crossbeam-channel)
├── cleaner.rs     # Safe Dry-run, Recycle Bin, and locked-file-resilient permanent cleaner
├── ui.rs          # CPUI 0.1 Light/Dark desktop interface and custom titlebar
└── win_chrome.rs  # Windows DWM window attribute helpers
```

---

## Benchmarks & PoC Evaluation

See [POC_REPORT.md](POC_REPORT.md) for measured binary size, RAM footprint, scan speed, and the `cpui 0.1` technical evaluation.

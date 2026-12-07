# DiskSweep PoC Evaluation Report (Rust + CPUI 0.1)

**Date:** 2026-12-07  
**Platform:** Windows (`x86_64-pc-windows-msvc`, `rustc 1.100.1`, `cargo 1.100.1`)  
**UI Framework:** `cpui 0.1.4` (CPU-rendered immediate-mode GUI)

---

## 1. Executive Summary

The DiskSweep Proof of Concept (PoC) successfully validates a **100% native Rust + CPUI** Windows disk cleaner across all four target pillars: multi-threaded scanning performance, CPU-rendered UI/UX responsiveness, accurate on-disk size measurement (`GetCompressedFileSizeW` + cloud placeholder detection), and safe deletion workflows (`Dry-run` by default, Recycle Bin via `trash`, and resilient permanent deletion).

### Acceptance Criteria Checklist
- [x] Native Rust toolchain (`rustc 1.100.1`, MSVC) set up and `cargo build --release` succeeds with **0 errors and 0 warnings**.
- [x] All 7 unit tests (`cargo test -- --nocapture`) pass **100%** (0.98s).
- [x] Real-world `--self-test` benchmark scans 11 Windows categories (694.72 MB on-disk) in **0.099s** and verifies Dry-run, Recycle Bin, and locked-file-resilient Permanent deletion in an isolated temp directory.
- [x] Live GUI (`disksweep.exe`) launches cleanly (`HasExited=False`, `MainWindowHandle=985708`) with ultra-low memory footprint.

---

## 2. Measured Metrics

| Metric | Measured Value | Notes |
| :--- | :--- | :--- |
| **Release Binary Size** (`target\release\disksweep.exe`) | **3,250,176 bytes (3.10 MB)** | `lto = true`, `codegen-units = 1`, `strip = true`, `opt-level = "z"` |
| **GUI Idle Working Set** (`WorkingSet64`) | **33,865,728 bytes (32.30 MB)** | Measured 3s after launch |
| **GUI Idle Private Memory** (`PrivateMemorySize64`) | **6,889,472 bytes (6.57 MB)** | No GPU context created |
| **Live Category Scan Speed** (`--self-test`) | **0.099 seconds** | 11 items, **694.72 MB** total on-disk |
| **Disk Detection** (`sysinfo::Disks`) | **2 drives** (`C:\` 147.03 / 237.48 GB, `D:\` 267.61 / 465.76 GB) | Matches Windows NTFS volumes |
| **Automated Unit Tests** (`cargo test`) | **7 / 7 passed** (0.98s) | Isolated `%TEMP%\disksweep-poc-test-*` only |

---

## 3. Evaluation of the Four PoC Pillars

### Pillar 1: Performance (`jwalk` + `rayon` + `crossbeam-channel`)
- Scanning 11 real Windows categories totaling **694.72 MB** on-disk completed in **0.099s** (99 ms).
- Background thread execution with `crossbeam-channel` + `cpui::Waker` ensures the UI thread never blocks during scans or deletions.
- `jwalk::process_read_dir` directory pruning skips descending into already-matched `node_modules`, `.venv`, and `.git` trees.

### Pillar 2: UI/UX with `cpui 0.1.4`
- **CPU-only rendering** keeps idle private memory at **6.57 MB** (32.30 MB working set) and total binary size at **3.10 MB**—dramatically smaller and lighter than Electron/Tauri/WebView2 or GPU-backed frameworks.
- Built-in virtualized `ui.table` with sortable columns, `ui.flow` drive cards, `ui.progress`, `ui.switch`, `ui.select`, and `ui.alert_dialog` allowed implementing the entire Vietnamese interface in ~390 lines (`src/ui.rs`).
- Text shaping via `harfrust`/`skrifa` supports full Unicode Vietnamese diacritics out of the box.

### Pillar 3: On-Disk Size Accuracy (`windows-sys`)
- `src/size.rs` queries `GetFileAttributesW` and `GetCompressedFileSizeW`.
- Cloud-only OneDrive placeholders (`FILE_ATTRIBUTE_OFFLINE`, `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `FILE_ATTRIBUTE_RECALL_ON_OPEN`) report `on_disk_bytes = 0` so cloud files are never miscounted as local disk space.
- NTFS-compressed and sparse files report actual allocated on-disk bytes rather than logical file size.

### Pillar 4: Deletion Safety
- **Dry-run ON by default** (`dry_run: true`) prevents accidental deletion.
- `delete_contents_only: true` on shared system folders (`%TEMP%`, `Downloads`, `CrashDumps`, browser/shader caches) ensures parent directories are preserved while cleaning only their contents.
- Real deletion requires explicit confirmation via `ui.alert_dialog("confirm_clean", ...)` and defaults to **Recycle Bin** (`trash::delete`).
- Permanent deletion walks files/subdirectories resiliently and skips locked/in-use files (`share_mode(0)` verified in tests) without crashing.

---

## 4. `cpui 0.1.4` Pros, Cons & Production Recommendation

### Pros
1. **Tiny footprint:** 3.10 MB single `.exe`, 6.57 MB private RAM, zero WebView2/GPU runtime dependency.
2. **Ergonomic immediate-mode API:** Chained layout builders (`ui.column().fill().p(16).gap(12)`), inline event checks, built-in `ui.table` virtualization/sorting, `ui.alert_dialog`, and `ui.set_appearance(Appearance::Dark | Light)`.
3. **Clean async integration:** `ui.waker()` + `App::update` pairs naturally with `crossbeam-channel`.

### Cons / Limitations Observed
1. **Early ecosystem (`0.1.4`):** Fewer third-party widgets/examples compared to `egui` or `iced`; `ui.progress` takes `f64` instead of `f32`, and folder-picker dialogs require custom wiring or text input.
2. **CPU rendering ceiling:** Ideal for utility/desktop tools with tables, cards, and forms (like DiskSweep); not suited for heavy custom 60fps animations or complex vector charts (e.g., animated sunburst/treemaps).
3. **Windows Smart App Control:** Unsigned local Rust binaries in `target\` can be blocked by Windows Smart App Control during development unless Smart App Control is disabled or binaries are code-signed for distribution.

### Recommendation
**Proceed with `cpui` for DiskSweep v1** if the goal is a fast, ultra-lightweight (~3 MB, ~7 MB private RAM), native Windows utility focused on tables, progress bars, and safe review-before-delete workflows. For production distribution, code-signing the final release `.exe` is recommended so Windows Smart App Control trusts the binary on end-user machines.

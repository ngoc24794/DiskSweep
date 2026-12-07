#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use cpui::Options;
use crossbeam_channel::unbounded;
use disksweep::cleaner;
use disksweep::disk::{self, format_bytes};
use disksweep::models::{CleanMode, PriorityLevel, ScanCategory, ScanItem, ScanProgress};
use disksweep::scanner;
use disksweep::ui::DiskSweepApp;

fn run_self_test() {
    println!("=== DiskSweep PoC Self-Test ===");

    let disks = disk::list_disks();
    println!("Disks detected: {}", disks.len());
    for d in &disks {
        println!(
            "  {} ({}) — used {} / {} (free {})",
            d.mount_point.display(),
            d.file_system,
            format_bytes(d.used_bytes),
            format_bytes(d.total_bytes),
            format_bytes(d.available_bytes)
        );
    }

    let (tx, rx) = unbounded();
    scanner::run_scan(&[], &[], &[], &Arc::new(AtomicBool::new(false)), &tx, &|| {});
    let mut scan_duration = Duration::ZERO;
    let mut item_count = 0usize;
    let mut total_bytes = 0u64;
    while let Ok(msg) = rx.try_recv() {
        if let ScanProgress::Completed {
            duration,
            total_items,
            total_on_disk_bytes,
            cancelled: _,
        } = msg
        {
            scan_duration = duration;
            item_count = total_items;
            total_bytes = total_on_disk_bytes;
        }
    }
    println!(
        "Live category scan: {} items, {} total on-disk, elapsed {:.3}s",
        item_count,
        format_bytes(total_bytes),
        scan_duration.as_secs_f64()
    );

    // Isolated safe temp directory test
    let test_root = std::env::temp_dir().join(format!(
        "disksweep-poc-test-selftest-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&test_root);
    std::fs::create_dir_all(&test_root).unwrap();

    let unlocked = test_root.join("unlocked.tmp");
    let locked = test_root.join("locked.tmp");
    let recycle_file = test_root.join("recycle.tmp");
    std::fs::write(&unlocked, vec![b'A'; 4096]).unwrap();
    std::fs::write(&recycle_file, b"recycle me").unwrap();
    {
        let mut f = std::fs::File::create(&locked).unwrap();
        f.write_all(&vec![b'B'; 4096]).unwrap();
    }

    let (on_disk, logical, files) = scanner::scan_directory_stats(&test_root);
    let item = ScanItem {
        id: 1,
        category: ScanCategory::UserTemp,
        priority: PriorityLevel::Safe,
        display_name: "Self-test Temp".to_string(),
        path: test_root.clone(),
        on_disk_bytes: on_disk,
        logical_bytes: logical,
        file_count: files,
        selected: true,
        delete_contents_only: true,
        requires_admin: false,
        top_entries: Vec::new(),
    };

    let dry_report = cleaner::clean_items(std::slice::from_ref(&item), CleanMode::DryRun);
    println!(
        "DryRun: files_deleted={}, bytes_freed={}, still_exists={}",
        dry_report.files_deleted,
        dry_report.bytes_freed,
        unlocked.exists()
    );
    assert!(unlocked.exists());

    let recycle_item = ScanItem {
        path: recycle_file.clone(),
        delete_contents_only: false,
        ..item.clone()
    };
    let recycle_report = cleaner::clean_items(&[recycle_item], CleanMode::RecycleBin);
    println!(
        "RecycleBin: files_deleted={}, gone={}",
        recycle_report.files_deleted,
        !recycle_file.exists()
    );
    assert!(!recycle_file.exists());

    let lock_guard = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&locked)
        .expect("lock file");
    let perm_report = cleaner::clean_items(&[item], CleanMode::Permanent);
    println!(
        "Permanent: files_deleted={}, files_skipped={}, locked_exists={}",
        perm_report.files_deleted,
        perm_report.files_skipped,
        locked.exists()
    );
    assert!(!unlocked.exists());
    assert!(locked.exists());
    assert!(perm_report.files_skipped >= 1);

    drop(lock_guard);
    let _ = std::fs::remove_dir_all(&test_root);
    println!("=== Self-Test PASSED ===");
}

fn main() -> Result<(), cpui::Error> {
    if std::env::args().any(|arg| arg == "--self-test") {
        disksweep::win_native::attach_parent_console_if_cli();
        run_self_test();
        return Ok(());
    }

    let cfg = disksweep::config::load_config();
    let options = Options::new("DiskSweep — Dọn dẹp ổ đĩa Windows")
        .size(cfg.window_width.max(960), cfg.window_height.max(620))
        .min_size(960, 620)
        .decorations(false)
        .transparent(true)
        .app_id("com.disksweep.app");
    cpui::run(options, DiskSweepApp::new(cfg))
}

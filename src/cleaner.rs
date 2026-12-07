use std::path::Path;

use crossbeam_channel::Sender;

use crate::models::{CleanMode, CleanReport, ScanCategory, ScanItem};
use crate::scanner::scan_directory_stats;

const MAX_ERRORS: usize = 50;

fn push_error(report: &mut CleanReport, msg: String) {
    if report.errors.len() < MAX_ERRORS {
        report.errors.push(msg);
    }
}

/// Recursively deletes files and directories permanently, skipping locked or
/// permission-denied entries without aborting.
fn remove_dir_resilient(dir: &Path, remove_self: bool, report: &mut CleanReport) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) => {
            report.files_skipped += 1;
            push_error(report, format!("{}: {err}", dir.display()));
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            report.files_skipped += 1;
            continue;
        };

        if meta.is_dir() && !meta.file_type().is_symlink() {
            remove_dir_resilient(&path, true, report);
        } else {
            let (on_disk, _) = crate::size::actual_on_disk_size(&path);
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    report.files_deleted += 1;
                    report.bytes_freed += on_disk;
                }
                Err(err) => {
                    report.files_skipped += 1;
                    push_error(report, format!("{}: {err}", path.display()));
                }
            }
        }
    }

    if remove_self {
        if let Err(err) = std::fs::remove_dir(dir) {
            // Only log if directory still exists (ignore if already removed or non-empty due to skipped locked file)
            if dir.exists() {
                push_error(report, format!("{}: {err}", dir.display()));
            }
        }
    }
}

fn delete_to_recycle_bin(path: &Path, delete_contents_only: bool, report: &mut CleanReport) {
    if !path.exists() {
        return;
    }

    if delete_contents_only && path.is_dir() {
        let entries = match std::fs::read_dir(path) {
            Ok(e) => e,
            Err(err) => {
                report.files_skipped += 1;
                push_error(report, format!("{}: {err}", path.display()));
                return;
            }
        };

        for entry in entries.flatten() {
            let child = entry.path();
            let (on_disk, _, file_count) = scan_directory_stats(&child);
            match trash::delete(&child) {
                Ok(()) => {
                    report.files_deleted += file_count.max(1);
                    report.bytes_freed += on_disk;
                }
                Err(err) => {
                    report.files_skipped += file_count.max(1);
                    push_error(report, format!("{}: {err}", child.display()));
                }
            }
        }
    } else {
        let (on_disk, _, file_count) = scan_directory_stats(path);
        match trash::delete(path) {
            Ok(()) => {
                report.files_deleted += file_count.max(1);
                report.bytes_freed += on_disk;
            }
            Err(err) => {
                report.files_skipped += file_count.max(1);
                push_error(report, format!("{}: {err}", path.display()));
            }
        }
    }
}

/// Cleans the provided `items` according to `mode`.
///
/// - `CleanMode::DryRun`: Simulates deletion without touching the filesystem.
/// - `CleanMode::RecycleBin`: Moves targets (or their children if `delete_contents_only`) to the Recycle Bin.
/// - `CleanMode::Permanent`: Permanently deletes targets, skipping locked/in-use files gracefully.
pub fn clean_items(items: &[ScanItem], mode: CleanMode) -> CleanReport {
    let mut report = CleanReport {
        mode: Some(mode),
        ..Default::default()
    };

    for item in items {
        if item.category == ScanCategory::RecycleBin {
            report.items_processed += 1;
            match mode {
                CleanMode::DryRun => {
                    report.files_deleted += item.file_count;
                    report.bytes_freed += item.on_disk_bytes;
                }
                CleanMode::RecycleBin | CleanMode::Permanent => {
                    match crate::win_native::empty_recycle_bin() {
                        Ok(()) => {
                            report.files_deleted += item.file_count;
                            report.bytes_freed += item.on_disk_bytes;
                        }
                        Err(e) => {
                            report.files_skipped += item.file_count.max(1);
                            push_error(&mut report, e);
                        }
                    }
                }
            }
            continue;
        }

        if !item.path.exists() {
            continue;
        }
        report.items_processed += 1;

        match mode {
            CleanMode::DryRun => {
                let (on_disk, _, count) = if item.file_count > 0 {
                    (item.on_disk_bytes, item.logical_bytes, item.file_count)
                } else {
                    scan_directory_stats(&item.path)
                };
                report.files_deleted += count;
                report.bytes_freed += on_disk;
            }
            CleanMode::RecycleBin => {
                delete_to_recycle_bin(&item.path, item.delete_contents_only, &mut report);
            }
            CleanMode::Permanent => {
                if item.path.is_dir() {
                    remove_dir_resilient(&item.path, !item.delete_contents_only, &mut report);
                } else {
                    let (on_disk, _) = crate::size::actual_on_disk_size(&item.path);
                    match std::fs::remove_file(&item.path) {
                        Ok(()) => {
                            report.files_deleted += 1;
                            report.bytes_freed += on_disk;
                        }
                        Err(err) => {
                            report.files_skipped += 1;
                            push_error(&mut report, format!("{}: {err}", item.path.display()));
                        }
                    }
                }
            }
        }
    }

    report
}

/// Spawns `clean_items` on a background OS thread and notifies the UI via `tx` + `on_done`.
pub fn spawn_clean(
    items: Vec<ScanItem>,
    mode: CleanMode,
    tx: Sender<CleanReport>,
    on_done: Box<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        let report = clean_items(&items, mode);
        let _ = tx.send(report);
        on_done();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{PriorityLevel, ScanCategory};
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    fn make_test_item(path: std::path::PathBuf, delete_contents_only: bool) -> ScanItem {
        let (on_disk, logical, count) = scan_directory_stats(&path);
        ScanItem {
            id: 1,
            category: ScanCategory::UserTemp,
            priority: PriorityLevel::Safe,
            display_name: "Test Item".to_string(),
            path,
            on_disk_bytes: on_disk,
            logical_bytes: logical,
            file_count: count,
            selected: true,
            delete_contents_only,
            requires_admin: false,
            top_entries: Vec::new(),
        }
    }

    #[test]
    fn test_clean_recycle_bin_category_dry_run() {
        let item = ScanItem {
            id: 99,
            category: ScanCategory::RecycleBin,
            priority: PriorityLevel::Safe,
            display_name: "Thùng rác Windows (Recycle Bin)".to_string(),
            path: std::path::PathBuf::from("Recycle Bin"),
            on_disk_bytes: 1_048_576,
            logical_bytes: 1_048_576,
            file_count: 5,
            selected: true,
            delete_contents_only: true,
            requires_admin: false,
            top_entries: Vec::new(),
        };
        let report = clean_items(&[item], CleanMode::DryRun);
        assert_eq!(report.items_processed, 1);
        assert_eq!(report.files_deleted, 5);
        assert_eq!(report.bytes_freed, 1_048_576);
        assert_eq!(report.files_skipped, 0);
    }

    #[test]
    fn test_clean_dry_run_preserves_files() {
        let dir = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-dryrun",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let file = dir.join("keep.txt");
        std::fs::write(&file, vec![b'D'; 4096]).unwrap();

        let item = make_test_item(dir.clone(), true);
        let report = clean_items(&[item], CleanMode::DryRun);

        assert!(file.exists(), "DryRun must not delete files");
        assert_eq!(report.files_deleted, 1);
        assert!(report.bytes_freed > 0);
        assert_eq!(report.files_skipped, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_clean_permanent_skips_locked_file() {
        let dir = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-permanent",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let unlocked = dir.join("unlocked.tmp");
        let locked = dir.join("locked.tmp");
        std::fs::write(&unlocked, vec![b'U'; 4096]).unwrap();
        {
            let mut f = std::fs::File::create(&locked).unwrap();
            f.write_all(&vec![b'L'; 4096]).unwrap();
        }

        // Hold an exclusive lock (share_mode(0)) on `locked` so Windows refuses deletion.
        let _lock_guard = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked)
            .expect("open locked file with share_mode(0)");

        let item = make_test_item(dir.clone(), true);
        let report = clean_items(&[item], CleanMode::Permanent);

        assert!(!unlocked.exists(), "Unlocked file should be deleted");
        assert!(locked.exists(), "Locked file should remain");
        assert!(dir.exists(), "Root dir should remain when delete_contents_only=true");
        assert!(report.files_deleted >= 1);
        assert!(report.files_skipped >= 1);

        drop(_lock_guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_clean_recycle_bin() {
        let dir = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-recycle",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let trash_target = dir.join("safe_to_trash.txt");
        std::fs::write(&trash_target, b"hello disksweep recycle bin test").unwrap();

        let item = make_test_item(dir.clone(), true);
        let report = clean_items(&[item], CleanMode::RecycleBin);

        assert!(
            !trash_target.exists(),
            "File should be moved to Recycle Bin (errors: {:?})",
            report.errors
        );
        assert!(dir.exists(), "Parent dir should be preserved");
        assert_eq!(report.files_deleted, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

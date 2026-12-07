use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use crossbeam_channel::Sender;
use directories::{BaseDirs, UserDirs};
use jwalk::WalkDir;
use rayon::prelude::*;

use crate::models::{PriorityLevel, ScanCategory, ScanItem, ScanProgress};
use crate::size::actual_on_disk_size;

struct ScanTarget {
    category: ScanCategory,
    priority: PriorityLevel,
    display_name: String,
    path: PathBuf,
    delete_contents_only: bool,
}

/// Computes `(on_disk_bytes, logical_bytes, file_count)` for all files under `path`
/// using parallel directory traversal (`jwalk`) and `rayon` + Windows `GetCompressedFileSizeW`.
pub fn scan_directory_stats(path: &Path) -> (u64, u64, u64) {
    if !path.exists() {
        return (0, 0, 0);
    }
    if path.is_file() {
        let (on_disk, logical) = actual_on_disk_size(path);
        return (on_disk, logical, 1);
    }

    let file_paths: Vec<PathBuf> = WalkDir::new(path)
        .skip_hidden(false)
        .follow_links(false)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.path())
        .collect();

    file_paths
        .par_iter()
        .map(|p| {
            let (on_disk, logical) = actual_on_disk_size(p);
            (on_disk, logical, 1u64)
        })
        .reduce(
            || (0, 0, 0),
            |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2),
        )
}

/// Discovers `node_modules` and `.venv` directories under `root`, pruning recursion
/// inside matched folders and `.git` for maximum speed.
pub fn find_project_dep_dirs(root: &Path) -> Vec<PathBuf> {
    if !root.is_dir() {
        return Vec::new();
    }

    let mut matches = Vec::new();
    for entry in WalkDir::new(root)
        .skip_hidden(false)
        .follow_links(false)
        .process_read_dir(|_depth, _path, _read_dir_state, children| {
            for child in children.iter_mut().flatten() {
                if child.file_type().is_dir() {
                    let name = child.file_name().to_string_lossy();
                    if name == "node_modules" || name == ".venv" || name == ".git" {
                        // Do not descend into matched dependency/git trees.
                        child.read_children_path = None;
                    }
                }
            }
        })
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_dir() {
            let name = entry.file_name().to_string_lossy();
            if name == "node_modules" || name == ".venv" {
                matches.push(entry.path());
            }
        }
    }

    matches
}

fn collect_standard_targets() -> Vec<ScanTarget> {
    let mut targets = Vec::new();

    let base_dirs = BaseDirs::new();
    let user_dirs = UserDirs::new();

    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| base_dirs.as_ref().map(|b| b.data_local_dir().to_path_buf()));

    let roaming_app_data = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| base_dirs.as_ref().map(|b| b.data_dir().to_path_buf()));

    // 1. User Temp
    let temp_dir = std::env::temp_dir();
    targets.push(ScanTarget {
        category: ScanCategory::UserTemp,
        priority: PriorityLevel::Safe,
        display_name: "Tệp tạm người dùng (%TEMP%)".to_string(),
        path: temp_dir,
        delete_contents_only: true,
    });

    if let Some(ref local) = local_app_data {
        // 2. CrashDumps
        targets.push(ScanTarget {
            category: ScanCategory::CrashDumps,
            priority: PriorityLevel::Safe,
            display_name: "Bản ghi lỗi (CrashDumps)".to_string(),
            path: local.join("CrashDumps"),
            delete_contents_only: true,
        });

        // 3. Chrome Cache + Code Cache
        let chrome_profile = local.join(r"Google\Chrome\User Data\Default");
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: "Chrome — Bộ nhớ đệm (Cache)".to_string(),
            path: chrome_profile.join("Cache"),
            delete_contents_only: true,
        });
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: "Chrome — Code Cache".to_string(),
            path: chrome_profile.join("Code Cache"),
            delete_contents_only: true,
        });

        // 4. Edge Cache + Code Cache
        let edge_profile = local.join(r"Microsoft\Edge\User Data\Default");
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: "Edge — Bộ nhớ đệm (Cache)".to_string(),
            path: edge_profile.join("Cache"),
            delete_contents_only: true,
        });
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: "Edge — Code Cache".to_string(),
            path: edge_profile.join("Code Cache"),
            delete_contents_only: true,
        });

        // 5. pip Cache
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Python pip Cache".to_string(),
            path: local.join(r"pip\Cache"),
            delete_contents_only: true,
        });

        // 6. npm Cache (LocalAppData or AppData)
        let local_npm = local.join("npm-cache");
        let npm_path = if local_npm.exists() {
            local_npm
        } else if let Some(ref roaming) = roaming_app_data {
            roaming.join("npm-cache")
        } else {
            local_npm
        };
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Node.js npm Cache".to_string(),
            path: npm_path,
            delete_contents_only: true,
        });

        // 7. NVIDIA DXCache
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "NVIDIA DirectX Shader Cache".to_string(),
            path: local.join(r"NVIDIA\DXCache"),
            delete_contents_only: true,
        });

        // 8. Direct3D Shader Cache
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "Windows Direct3D Shader Cache".to_string(),
            path: local.join("D3DSCache"),
            delete_contents_only: true,
        });
    }

    // 9. Downloads folder (PriorityLevel::Review)
    if let Some(downloads) = user_dirs
        .as_ref()
        .and_then(|u| u.download_dir().map(Path::to_path_buf))
    {
        targets.push(ScanTarget {
            category: ScanCategory::Downloads,
            priority: PriorityLevel::Review,
            display_name: "Thư mục Tải xuống (Downloads)".to_string(),
            path: downloads,
            delete_contents_only: true,
        });
    }

    targets
}

/// Runs a full scan synchronously and streams results through `tx`, calling `on_update`
/// after each event (e.g., to wake the CPUI event loop).
pub fn run_scan(
    custom_dev_dir: Option<PathBuf>,
    tx: &Sender<ScanProgress>,
    on_update: &(dyn Fn() + Send + Sync),
) {
    let start = Instant::now();
    let mut targets = collect_standard_targets();

    // 10. Optional node_modules / .venv scan in user-selected directory
    if let Some(ref dev_root) = custom_dev_dir {
        if dev_root.is_dir() {
            let _ = tx.send(ScanProgress::CategoryScanning {
                category: ScanCategory::ProjectDeps,
                current_path: dev_root.clone(),
            });
            on_update();

            for dep_dir in find_project_dep_dirs(dev_root) {
                let folder_name = dep_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "deps".to_string());
                let parent_name = dep_dir
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let display_name = if parent_name.is_empty() {
                    folder_name
                } else {
                    format!("{parent_name}\\{folder_name}")
                };
                targets.push(ScanTarget {
                    category: ScanCategory::ProjectDeps,
                    priority: PriorityLevel::Review,
                    display_name,
                    path: dep_dir,
                    delete_contents_only: false,
                });
            }
        } else {
            let _ = tx.send(ScanProgress::Error(format!(
                "Thư mục không hợp lệ: {}",
                dev_root.display()
            )));
            on_update();
        }
    }

    let existing_targets: Vec<ScanTarget> =
        targets.into_iter().filter(|t| t.path.exists()).collect();

    let _ = tx.send(ScanProgress::Started {
        total_categories: existing_targets.len(),
    });
    on_update();

    let next_id = AtomicUsize::new(1);
    let mut total_items = 0usize;
    let mut total_on_disk_bytes = 0u64;

    for target in existing_targets {
        let _ = tx.send(ScanProgress::CategoryScanning {
            category: target.category,
            current_path: target.path.clone(),
        });
        on_update();

        let (on_disk_bytes, logical_bytes, file_count) = scan_directory_stats(&target.path);
        let item = ScanItem {
            id: next_id.fetch_add(1, Ordering::Relaxed),
            category: target.category,
            priority: target.priority,
            display_name: target.display_name,
            path: target.path,
            on_disk_bytes,
            logical_bytes,
            file_count,
            selected: false,
            delete_contents_only: target.delete_contents_only,
        };

        total_items += 1;
        total_on_disk_bytes += on_disk_bytes;
        let _ = tx.send(ScanProgress::ItemFound(item));
        on_update();
    }

    let _ = tx.send(ScanProgress::Completed {
        duration: start.elapsed(),
        total_items,
        total_on_disk_bytes,
    });
    on_update();
}

/// Spawns `run_scan` on a background OS thread.
pub fn spawn_scan(
    custom_dev_dir: Option<PathBuf>,
    tx: Sender<ScanProgress>,
    on_update: Box<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        run_scan(custom_dev_dir, &tx, on_update.as_ref());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_find_project_dep_dirs_and_stats() {
        let root = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-scanner",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let nm = root.join("proj_a").join("node_modules");
        let nested_nm = nm.join("pkg").join("node_modules");
        let venv = root.join("proj_b").join(".venv");
        let git_nm = root.join("proj_c").join(".git").join("node_modules");

        std::fs::create_dir_all(&nested_nm).unwrap();
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::create_dir_all(&git_nm).unwrap();

        let mut f1 = std::fs::File::create(nm.join("index.js")).unwrap();
        f1.write_all(&vec![b'x'; 2048]).unwrap();
        let mut f2 = std::fs::File::create(venv.join("pyvenv.cfg")).unwrap();
        f2.write_all(&vec![b'y'; 1024]).unwrap();

        let found = find_project_dep_dirs(&root);
        assert_eq!(found.len(), 2, "Expected 2 top-level dep dirs, got {found:?}");
        assert!(found.contains(&nm));
        assert!(found.contains(&venv));

        let (on_disk, logical, count) = scan_directory_stats(&nm);
        assert_eq!(count, 1);
        assert_eq!(logical, 2048);
        assert!(on_disk > 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}

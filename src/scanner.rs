use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::Sender;
use directories::{BaseDirs, UserDirs};
use jwalk::WalkDir;
use rayon::prelude::*;

use crate::models::{PriorityLevel, ScanCategory, ScanItem, ScanProgress, TopEntry};
use crate::size::actual_on_disk_size;

const LARGE_FILE_THRESHOLD_BYTES: u64 = 100 * 1024 * 1024;
const NON_SYSTEM_DRIVE_LARGE_FILES_CAP: usize = 25;
const TOP_ENTRIES_LIMIT: usize = 30;
const PROJECT_DEP_DIR_NAMES: [&str; 6] =
    ["node_modules", ".venv", "target", "bin", "obj", ".next"];

struct ScanTarget {
    category: ScanCategory,
    priority: PriorityLevel,
    display_name: String,
    path: PathBuf,
    delete_contents_only: bool,
    requires_admin: bool,
}

fn normalize_windows_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

fn extract_drive_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('/', "\\");
    let mut chars = trimmed.chars();
    let drive_letter = chars.next()?;
    let colon = chars.next()?;
    if drive_letter.is_ascii_alphabetic() && colon == ':' {
        Some(format!("{}:", drive_letter.to_ascii_lowercase()))
    } else {
        None
    }
}

fn system_drive_prefix() -> String {
    std::env::var("SystemDrive")
        .ok()
        .and_then(|s| extract_drive_prefix(&s))
        .unwrap_or_else(|| "c:".to_string())
}

/// Returns `true` if `selected_drives` is empty (all drives) or `path` resides on one of `selected_drives`.
pub fn matches_selected_drives(path: &Path, selected_drives: &[String]) -> bool {
    if selected_drives.is_empty() {
        return true;
    }
    let Some(path_drive) = extract_drive_prefix(&path.to_string_lossy()) else {
        return false;
    };
    selected_drives
        .iter()
        .filter_map(|d| extract_drive_prefix(d))
        .any(|sd| sd == path_drive)
}

/// Returns `true` if `path` matches or is inside any path in `whitelist` (case-insensitive on Windows).
pub fn is_whitelisted(path: &Path, whitelist: &[PathBuf]) -> bool {
    if whitelist.is_empty() {
        return false;
    }
    let target = normalize_windows_path(path);
    if target.is_empty() {
        return false;
    }
    whitelist.iter().any(|w| {
        let base = normalize_windows_path(w);
        if base.is_empty() {
            return false;
        }
        target == base
            || target
                .strip_prefix(&base)
                .is_some_and(|rest| rest.starts_with('\\'))
    })
}

/// Computes `(on_disk_bytes, logical_bytes, file_count)` for all files under `path`
/// using parallel directory traversal (`jwalk`) and `rayon` + Windows `GetCompressedFileSizeW`.
pub fn scan_directory_stats(path: &Path) -> (u64, u64, u64) {
    let cancel = AtomicBool::new(false);
    scan_directory_with_top_entries(path, &cancel)
        .map(|(on_disk, logical, count, _)| (on_disk, logical, count))
        .unwrap_or((0, 0, 0))
}

fn scan_directory_with_top_entries(
    path: &Path,
    cancel: &AtomicBool,
) -> Option<(u64, u64, u64, Vec<TopEntry>)> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    if !path.exists() {
        return Some((0, 0, 0, Vec::new()));
    }
    if path.is_file() {
        let (on_disk, logical) = actual_on_disk_size(path);
        return Some((on_disk, logical, 1, Vec::new()));
    }

    let mut file_paths: Vec<PathBuf> = Vec::new();
    for (idx, entry) in WalkDir::new(path)
        .skip_hidden(false)
        .follow_links(false)
        .into_iter()
        .enumerate()
    {
        if idx % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if let Ok(entry) = entry {
            if entry.file_type().is_file() {
                file_paths.push(entry.path());
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mut sized_files: Vec<(PathBuf, u64, u64)> = file_paths
        .into_par_iter()
        .map(|p| {
            let (on_disk, logical) = actual_on_disk_size(&p);
            (p, on_disk, logical)
        })
        .collect();

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let mut total_on_disk = 0u64;
    let mut total_logical = 0u64;
    let file_count = sized_files.len() as u64;
    for (_, on_disk, logical) in &sized_files {
        total_on_disk += *on_disk;
        total_logical += *logical;
    }

    sized_files.retain(|(_, on_disk, _)| *on_disk > 0);
    if sized_files.len() > TOP_ENTRIES_LIMIT {
        sized_files.select_nth_unstable_by(TOP_ENTRIES_LIMIT - 1, |a, b| b.1.cmp(&a.1));
        sized_files.truncate(TOP_ENTRIES_LIMIT);
    }
    sized_files.sort_unstable_by(|a, b| b.1.cmp(&a.1));

    let top_entries = sized_files
        .into_iter()
        .map(|(p, on_disk_bytes, _)| TopEntry {
            name: p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string()),
            path: p,
            on_disk_bytes,
            is_dir: false,
        })
        .collect();

    Some((total_on_disk, total_logical, file_count, top_entries))
}

/// Discovers `node_modules`, `.venv`, `target`, `bin`, `obj`, and `.next` directories under `root`,
/// pruning recursion inside matched folders and `.git` for maximum speed.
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
                    if name == ".git" || PROJECT_DEP_DIR_NAMES.contains(&name.as_ref()) {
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
            if PROJECT_DEP_DIR_NAMES.contains(&name.as_ref()) {
                matches.push(entry.path());
            }
        }
    }

    matches
}

fn collect_chromium_browser_targets(
    user_data_dir: &Path,
    browser_label: &str,
    targets: &mut Vec<ScanTarget>,
) {
    let Ok(entries) = std::fs::read_dir(user_data_dir) else {
        return;
    };

    for entry in entries.flatten() {
        let profile_path = entry.path();
        if !profile_path.is_dir() {
            continue;
        }
        let profile_name = entry.file_name().to_string_lossy().to_string();
        if profile_name != "Default" && !profile_name.starts_with("Profile ") {
            continue;
        }

        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: format!("{browser_label} ({profile_name}) — Cache"),
            path: profile_path.join("Cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: format!("{browser_label} ({profile_name}) — Code Cache"),
            path: profile_path.join("Code Cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
    }
}

fn collect_firefox_targets(profiles_root: &Path, targets: &mut Vec<ScanTarget>) {
    let Ok(entries) = std::fs::read_dir(profiles_root) else {
        return;
    };

    for entry in entries.flatten() {
        let profile_path = entry.path();
        if !profile_path.is_dir() {
            continue;
        }
        let profile_name = entry.file_name().to_string_lossy().to_string();
        targets.push(ScanTarget {
            category: ScanCategory::BrowserCache,
            priority: PriorityLevel::Safe,
            display_name: format!("Firefox ({profile_name}) — Cache"),
            path: profile_path.join("cache2"),
            delete_contents_only: true,
            requires_admin: false,
        });
    }
}

fn collect_standard_targets() -> (Vec<ScanTarget>, Option<PathBuf>) {
    let mut targets = Vec::new();

    let base_dirs = BaseDirs::new();
    let user_dirs = UserDirs::new();

    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| base_dirs.as_ref().map(|b| b.data_local_dir().to_path_buf()));

    let roaming_app_data = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| base_dirs.as_ref().map(|b| b.data_dir().to_path_buf()));

    let user_profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| base_dirs.as_ref().map(|b| b.home_dir().to_path_buf()));

    // Level 1 (Safe): User Temp
    targets.push(ScanTarget {
        category: ScanCategory::UserTemp,
        priority: PriorityLevel::Safe,
        display_name: "Tệp tạm người dùng (%TEMP%)".to_string(),
        path: std::env::temp_dir(),
        delete_contents_only: true,
        requires_admin: false,
    });

    if let Some(ref local) = local_app_data {
        // Level 1 (Safe): CrashDumps
        targets.push(ScanTarget {
            category: ScanCategory::CrashDumps,
            priority: PriorityLevel::Safe,
            display_name: "Bản ghi lỗi (CrashDumps)".to_string(),
            path: local.join("CrashDumps"),
            delete_contents_only: true,
            requires_admin: false,
        });

        // Level 1 (Safe): Multi-profile Browser Caches
        collect_chromium_browser_targets(
            &local.join(r"Google\Chrome\User Data"),
            "Chrome",
            &mut targets,
        );
        collect_chromium_browser_targets(
            &local.join(r"Microsoft\Edge\User Data"),
            "Edge",
            &mut targets,
        );
        collect_chromium_browser_targets(
            &local.join(r"BraveSoftware\Brave-Browser\User Data"),
            "Brave",
            &mut targets,
        );
        collect_chromium_browser_targets(
            &local.join(r"CocCoc\Browser\User Data"),
            "Cốc Cốc",
            &mut targets,
        );
        collect_firefox_targets(&local.join(r"Mozilla\Firefox\Profiles"), &mut targets);

        // Level 1 (Safe): Dev Caches (LocalAppData)
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Python pip Cache".to_string(),
            path: local.join(r"pip\Cache"),
            delete_contents_only: true,
            requires_admin: false,
        });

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
            requires_admin: false,
        });

        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "pnpm Store Cache".to_string(),
            path: local.join(r"pnpm\store"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "pnpm Cache".to_string(),
            path: local.join("pnpm-cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Yarn Cache".to_string(),
            path: local.join(r"Yarn\Cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Python uv Cache".to_string(),
            path: local.join(r"uv\cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Go Build Cache".to_string(),
            path: local.join("go-build"),
            delete_contents_only: true,
            requires_admin: false,
        });

        // Level 1 (Safe): Windows Thumbnail Cache & WER
        targets.push(ScanTarget {
            category: ScanCategory::SystemCache,
            priority: PriorityLevel::Safe,
            display_name: "Bộ nhớ đệm hình thu nhỏ (Thumbnail Cache)".to_string(),
            path: local.join(r"Microsoft\Windows\Explorer"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::SystemCache,
            priority: PriorityLevel::Safe,
            display_name: "Báo cáo lỗi Windows (WER)".to_string(),
            path: local.join(r"Microsoft\Windows\WER"),
            delete_contents_only: true,
            requires_admin: false,
        });

        // Level 2 (Medium): GPU Shader Caches
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "NVIDIA DirectX Shader Cache".to_string(),
            path: local.join(r"NVIDIA\DXCache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "AMD DirectX Shader Cache".to_string(),
            path: local.join(r"AMD\DxCache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "Intel Shader Cache".to_string(),
            path: local.join(r"Intel\ShaderCache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::ShaderCache,
            priority: PriorityLevel::Medium,
            display_name: "Windows Direct3D Shader Cache".to_string(),
            path: local.join("D3DSCache"),
            delete_contents_only: true,
            requires_admin: false,
        });
    }

    if let Some(ref home) = user_profile {
        // Level 1 (Safe): Dev Caches (UserProfile)
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Rust Cargo Registry Cache".to_string(),
            path: home.join(r".cargo\registry\cache"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "NuGet Packages Cache".to_string(),
            path: home.join(r".nuget\packages"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Gradle Caches".to_string(),
            path: home.join(r".gradle\caches"),
            delete_contents_only: true,
            requires_admin: false,
        });
        targets.push(ScanTarget {
            category: ScanCategory::DevCache,
            priority: PriorityLevel::Safe,
            display_name: "Maven Local Repository".to_string(),
            path: home.join(r".m2\repository"),
            delete_contents_only: true,
            requires_admin: false,
        });
    }

    // Level 2 (Medium): System Caches (requires Admin)
    let win_dir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    targets.push(ScanTarget {
        category: ScanCategory::SystemCache,
        priority: PriorityLevel::Medium,
        display_name: "Windows Delivery Optimization".to_string(),
        path: win_dir.join(r"SoftwareDistribution\DeliveryOptimization"),
        delete_contents_only: true,
        requires_admin: true,
    });
    targets.push(ScanTarget {
        category: ScanCategory::SystemCache,
        priority: PriorityLevel::Medium,
        display_name: "Windows Update Cache".to_string(),
        path: win_dir.join(r"SoftwareDistribution\Download"),
        delete_contents_only: true,
        requires_admin: true,
    });

    // Level 3 (Review): Downloads folder
    let downloads_dir = user_dirs
        .as_ref()
        .and_then(|u| u.download_dir().map(Path::to_path_buf));
    if let Some(ref downloads) = downloads_dir {
        targets.push(ScanTarget {
            category: ScanCategory::Downloads,
            priority: PriorityLevel::Review,
            display_name: "Thư mục Tải xuống (Downloads)".to_string(),
            path: downloads.clone(),
            delete_contents_only: true,
            requires_admin: false,
        });
    }

    (targets, downloads_dir)
}

fn find_large_files_in_dir(
    dir: &Path,
    whitelist: &[PathBuf],
    cancel: &AtomicBool,
) -> Vec<(PathBuf, u64, u64)> {
    if !dir.is_dir() || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let mut candidates = Vec::new();
    for (idx, entry) in WalkDir::new(dir)
        .skip_hidden(false)
        .follow_links(false)
        .into_iter()
        .enumerate()
    {
        if idx % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if let Ok(entry) = entry {
            if entry.file_type().is_file() {
                let p = entry.path();
                if !is_whitelisted(&p, whitelist) {
                    candidates.push(p);
                }
            }
        }
    }

    candidates
        .into_par_iter()
        .filter_map(|p| {
            let (on_disk, logical) = actual_on_disk_size(&p);
            if on_disk >= LARGE_FILE_THRESHOLD_BYTES {
                Some((p, on_disk, logical))
            } else {
                None
            }
        })
        .collect()
}

fn find_large_files_on_non_system_drive(
    drive_root: &Path,
    whitelist: &[PathBuf],
    cancel: &AtomicBool,
) -> Vec<(PathBuf, u64, u64)> {
    if !drive_root.is_dir() || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let mut candidates = Vec::new();
    for (idx, entry) in WalkDir::new(drive_root)
        .max_depth(3)
        .skip_hidden(false)
        .follow_links(false)
        .process_read_dir(|_depth, _path, _read_dir_state, children| {
            for child in children.iter_mut().flatten() {
                if child.file_type().is_dir() {
                    let name = child.file_name().to_string_lossy();
                    if name.eq_ignore_ascii_case("$RECYCLE.BIN")
                        || name.eq_ignore_ascii_case("System Volume Information")
                        || name.eq_ignore_ascii_case("Windows")
                        || name == ".git"
                    {
                        child.read_children_path = None;
                    }
                }
            }
        })
        .into_iter()
        .enumerate()
    {
        if idx % 256 == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if let Ok(entry) = entry {
            if entry.file_type().is_file() {
                let p = entry.path();
                if !is_whitelisted(&p, whitelist) {
                    candidates.push(p);
                }
            }
        }
    }

    let mut large: Vec<(PathBuf, u64, u64)> = candidates
        .into_par_iter()
        .filter_map(|p| {
            let (on_disk, logical) = actual_on_disk_size(&p);
            if on_disk >= LARGE_FILE_THRESHOLD_BYTES {
                Some((p, on_disk, logical))
            } else {
                None
            }
        })
        .collect();

    large.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    large.truncate(NON_SYSTEM_DRIVE_LARGE_FILES_CAP);
    large
}

/// Runs a full scan synchronously and streams results through `tx`, calling `on_update`
/// after each event (e.g., to wake the CPUI event loop).
pub fn run_scan(
    selected_drives: &[String],
    custom_dev_dirs: &[PathBuf],
    whitelist: &[PathBuf],
    cancel: &Arc<AtomicBool>,
    tx: &Sender<ScanProgress>,
    on_update: &(dyn Fn() + Send + Sync),
) {
    let start = Instant::now();
    let (mut targets, downloads_dir) = collect_standard_targets();

    // Multi-root Project Deps
    for dev_root in custom_dev_dirs {
        if !matches_selected_drives(dev_root, selected_drives) {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(ScanProgress::Completed {
                duration: start.elapsed(),
                total_items: 0,
                total_on_disk_bytes: 0,
                cancelled: true,
            });
            on_update();
            return;
        }

        if dev_root.is_dir() {
            let _ = tx.send(ScanProgress::CategoryScanning {
                category: ScanCategory::ProjectDeps,
                current_path: dev_root.clone(),
            });
            on_update();

            for dep_dir in find_project_dep_dirs(dev_root) {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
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
                    requires_admin: false,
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

    let existing_targets: Vec<ScanTarget> = targets
        .into_iter()
        .filter(|t| {
            matches_selected_drives(&t.path, selected_drives)
                && t.path.exists()
                && !is_whitelisted(&t.path, whitelist)
        })
        .collect();

    let sys_prefix = system_drive_prefix();
    let sys_root = PathBuf::from(format!("{}\\", sys_prefix.to_ascii_uppercase()));
    let (rb_bytes, rb_count) = if selected_drives.is_empty()
        || matches_selected_drives(&sys_root, selected_drives)
    {
        crate::win_native::query_recycle_bin()
    } else {
        (0, 0)
    };
    let rb_path = PathBuf::from("Recycle Bin");
    let has_recycle_bin = (rb_bytes > 0 || rb_count > 0) && !is_whitelisted(&rb_path, whitelist);

    let mut non_system_drives: Vec<PathBuf> = Vec::new();
    for drive_str in selected_drives {
        if let Some(prefix) = extract_drive_prefix(drive_str) {
            if prefix != sys_prefix {
                let root = PathBuf::from(format!("{}\\", prefix.to_ascii_uppercase()));
                if root.is_dir() && !non_system_drives.contains(&root) && !is_whitelisted(&root, whitelist) {
                    non_system_drives.push(root);
                }
            }
        }
    }

    let scan_downloads_large = downloads_dir
        .as_ref()
        .is_some_and(|d| matches_selected_drives(d, selected_drives));

    let total_categories = existing_targets.len()
        + usize::from(has_recycle_bin)
        + usize::from(scan_downloads_large)
        + non_system_drives.len();

    let _ = tx.send(ScanProgress::Started { total_categories });
    on_update();

    let next_id = AtomicUsize::new(1);
    let mut total_items = 0usize;
    let mut total_on_disk_bytes = 0u64;
    let mut was_cancelled = cancel.load(Ordering::Relaxed);

    if !was_cancelled && has_recycle_bin {
        let _ = tx.send(ScanProgress::CategoryScanning {
            category: ScanCategory::RecycleBin,
            current_path: rb_path.clone(),
        });
        on_update();

        let item = ScanItem {
            id: next_id.fetch_add(1, Ordering::Relaxed),
            category: ScanCategory::RecycleBin,
            priority: PriorityLevel::Safe,
            display_name: "Thùng rác Windows (Recycle Bin)".to_string(),
            path: rb_path,
            on_disk_bytes: rb_bytes,
            logical_bytes: rb_bytes,
            file_count: rb_count,
            selected: false,
            delete_contents_only: true,
            requires_admin: false,
            top_entries: Vec::new(),
        };
        total_items += 1;
        total_on_disk_bytes += rb_bytes;
        let _ = tx.send(ScanProgress::ItemFound(item));
        on_update();
    }

    for target in existing_targets {
        if cancel.load(Ordering::Relaxed) {
            was_cancelled = true;
            break;
        }

        let _ = tx.send(ScanProgress::CategoryScanning {
            category: target.category,
            current_path: target.path.clone(),
        });
        on_update();

        let Some((on_disk_bytes, logical_bytes, file_count, top_entries)) =
            scan_directory_with_top_entries(&target.path, cancel)
        else {
            was_cancelled = true;
            break;
        };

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
            requires_admin: target.requires_admin,
            top_entries,
        };

        total_items += 1;
        total_on_disk_bytes += on_disk_bytes;
        let _ = tx.send(ScanProgress::ItemFound(item));
        on_update();
    }

    // Large Files (> 100 MB) in Downloads
    if !was_cancelled && scan_downloads_large {
        if let Some(ref downloads) = downloads_dir {
            if !is_whitelisted(downloads, whitelist) {
                let _ = tx.send(ScanProgress::CategoryScanning {
                    category: ScanCategory::LargeFiles,
                    current_path: downloads.clone(),
                });
                on_update();

                let large_files = find_large_files_in_dir(downloads, whitelist, cancel);
                if cancel.load(Ordering::Relaxed) {
                    was_cancelled = true;
                } else {
                    for (file_path, on_disk_bytes, logical_bytes) in large_files {
                        if cancel.load(Ordering::Relaxed) {
                            was_cancelled = true;
                            break;
                        }
                        let file_name = file_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| file_path.display().to_string());
                        let item = ScanItem {
                            id: next_id.fetch_add(1, Ordering::Relaxed),
                            category: ScanCategory::LargeFiles,
                            priority: PriorityLevel::Review,
                            display_name: format!("Tệp lớn: {file_name}"),
                            path: file_path,
                            on_disk_bytes,
                            logical_bytes,
                            file_count: 1,
                            selected: false,
                            delete_contents_only: false,
                            requires_admin: false,
                            top_entries: Vec::new(),
                        };
                        total_items += 1;
                        total_on_disk_bytes += on_disk_bytes;
                        let _ = tx.send(ScanProgress::ItemFound(item));
                        on_update();
                    }
                }
            }
        }
    }

    // Large Files (> 100 MB) on selected non-system drives (max depth 3, top 25 per drive)
    if !was_cancelled {
        for drive_root in non_system_drives {
            if cancel.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
            let _ = tx.send(ScanProgress::CategoryScanning {
                category: ScanCategory::LargeFiles,
                current_path: drive_root.clone(),
            });
            on_update();

            let large_files = find_large_files_on_non_system_drive(&drive_root, whitelist, cancel);
            if cancel.load(Ordering::Relaxed) {
                was_cancelled = true;
                break;
            }
            let drive_label = drive_root.to_string_lossy().to_string();
            for (file_path, on_disk_bytes, logical_bytes) in large_files {
                if cancel.load(Ordering::Relaxed) {
                    was_cancelled = true;
                    break;
                }
                let file_name = file_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| file_path.display().to_string());
                let item = ScanItem {
                    id: next_id.fetch_add(1, Ordering::Relaxed),
                    category: ScanCategory::LargeFiles,
                    priority: PriorityLevel::Review,
                    display_name: format!("Tệp lớn ({drive_label}): {file_name}"),
                    path: file_path,
                    on_disk_bytes,
                    logical_bytes,
                    file_count: 1,
                    selected: false,
                    delete_contents_only: false,
                    requires_admin: false,
                    top_entries: Vec::new(),
                };
                total_items += 1;
                total_on_disk_bytes += on_disk_bytes;
                let _ = tx.send(ScanProgress::ItemFound(item));
                on_update();
            }
        }
    }

    let _ = tx.send(ScanProgress::Completed {
        duration: start.elapsed(),
        total_items,
        total_on_disk_bytes,
        cancelled: was_cancelled,
    });
    on_update();
}

/// Spawns `run_scan` on a background OS thread.
pub fn spawn_scan(
    selected_drives: Vec<String>,
    custom_dev_dirs: Vec<PathBuf>,
    whitelist: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
    tx: Sender<ScanProgress>,
    on_update: Box<dyn Fn() + Send + Sync>,
) {
    std::thread::spawn(move || {
        run_scan(
            &selected_drives,
            &custom_dev_dirs,
            &whitelist,
            &cancel,
            &tx,
            on_update.as_ref(),
        );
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
        let target = root.join("proj_d").join("target");
        let next_dir = root.join("proj_e").join(".next");
        let git_nm = root.join("proj_c").join(".git").join("node_modules");

        std::fs::create_dir_all(&nested_nm).unwrap();
        std::fs::create_dir_all(&venv).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&next_dir).unwrap();
        std::fs::create_dir_all(&git_nm).unwrap();

        let mut f1 = std::fs::File::create(nm.join("index.js")).unwrap();
        f1.write_all(&vec![b'x'; 2048]).unwrap();
        let mut f2 = std::fs::File::create(venv.join("pyvenv.cfg")).unwrap();
        f2.write_all(&vec![b'y'; 1024]).unwrap();

        let found = find_project_dep_dirs(&root);
        assert_eq!(found.len(), 4, "Expected 4 top-level dep dirs, got {found:?}");
        assert!(found.contains(&nm));
        assert!(found.contains(&venv));
        assert!(found.contains(&target));
        assert!(found.contains(&next_dir));

        let (on_disk, logical, count) = scan_directory_stats(&nm);
        assert_eq!(count, 1);
        assert_eq!(logical, 2048);
        assert!(on_disk > 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_whitelist_filtering_case_insensitive() {
        let whitelist = vec![
            PathBuf::from(r"C:\Temp\KeepMe"),
            PathBuf::from(r"D:\Projects\app\node_modules\"),
        ];

        assert!(is_whitelisted(Path::new(r"c:\temp\keepme"), &whitelist));
        assert!(is_whitelisted(Path::new(r"C:\Temp\KeepMe\sub\file.txt"), &whitelist));
        assert!(is_whitelisted(Path::new(r"d:\projects\APP\node_modules"), &whitelist));
        assert!(!is_whitelisted(Path::new(r"C:\Temp\KeepMe2"), &whitelist));
        assert!(!is_whitelisted(Path::new(r"C:\Temp\Other"), &whitelist));
    }

    #[test]
    fn test_matches_selected_drives() {
        let all: Vec<String> = Vec::new();
        assert!(matches_selected_drives(Path::new(r"C:\Temp"), &all));
        assert!(matches_selected_drives(Path::new(r"D:\Games\big.iso"), &all));

        let only_d = vec![r"D:\".to_string()];
        assert!(!matches_selected_drives(Path::new(r"C:\Temp"), &only_d));
        assert!(matches_selected_drives(Path::new(r"d:\Projects\foo"), &only_d));

        let c_short = vec!["c:".to_string()];
        assert!(matches_selected_drives(Path::new(r"C:\Users\test"), &c_short));
        assert!(!matches_selected_drives(Path::new(r"E:\Data"), &c_short));
    }

    #[test]
    fn test_scan_cancellation_stops_cleanly() {
        let cancel = Arc::new(AtomicBool::new(true));
        let (tx, rx) = crossbeam_channel::unbounded();
        run_scan(&[], &[], &[], &cancel, &tx, &|| {});

        let events: Vec<ScanProgress> = rx.try_iter().collect();
        let completed = events.iter().find_map(|e| match e {
            ScanProgress::Completed { cancelled, .. } => Some(*cancelled),
            _ => None,
        });
        assert_eq!(completed, Some(true));
    }
}

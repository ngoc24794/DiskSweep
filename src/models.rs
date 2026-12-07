use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Information about a mounted disk/volume on Windows.
#[derive(Debug, Clone)]
pub struct DiskInfo {
    pub name: String,
    pub mount_point: PathBuf,
    pub file_system: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
}

/// Priority/safety level for a cleanable category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PriorityLevel {
    /// Level 1: Safe to delete (Temp, Browser Cache, Dev Cache, Recycle Bin).
    Safe,
    /// Level 2: Medium risk (Shader Cache, Windows Update Cache, Delivery Optimization).
    Medium,
    /// Level 3: Requires careful review (Downloads, Large Files, node_modules, .venv, target).
    Review,
}

impl PriorityLevel {
    pub fn label_vi(self) -> &'static str {
        match self {
            PriorityLevel::Safe => "Mức 1 (An toàn)",
            PriorityLevel::Medium => "Mức 2 (Trung bình)",
            PriorityLevel::Review => "Mức 3 (Cần xem kỹ)",
        }
    }
}

/// Logical category of junk or reviewable files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScanCategory {
    UserTemp,
    CrashDumps,
    BrowserCache,
    DevCache,
    RecycleBin,
    SystemCache,
    ShaderCache,
    Downloads,
    LargeFiles,
    ProjectDeps,
}

impl ScanCategory {
    pub fn label_vi(self) -> &'static str {
        match self {
            ScanCategory::UserTemp => "Tệp tạm người dùng (Temp)",
            ScanCategory::CrashDumps => "Bản ghi lỗi (CrashDumps)",
            ScanCategory::BrowserCache => "Bộ nhớ đệm trình duyệt",
            ScanCategory::DevCache => "Bộ nhớ đệm lập trình",
            ScanCategory::RecycleBin => "Thùng rác Windows (Recycle Bin)",
            ScanCategory::SystemCache => "Bộ nhớ đệm hệ thống Windows",
            ScanCategory::ShaderCache => "Bộ nhớ đệm đồ họa (Shader Cache)",
            ScanCategory::Downloads => "Thư mục Tải xuống (Downloads)",
            ScanCategory::LargeFiles => "Tệp dung lượng lớn (> 100 MB)",
            ScanCategory::ProjectDeps => "Thư mục phụ thuộc dự án",
        }
    }

    pub fn default_priority(self) -> PriorityLevel {
        match self {
            ScanCategory::UserTemp
            | ScanCategory::CrashDumps
            | ScanCategory::BrowserCache
            | ScanCategory::DevCache
            | ScanCategory::RecycleBin => PriorityLevel::Safe,
            ScanCategory::ShaderCache | ScanCategory::SystemCache => PriorityLevel::Medium,
            ScanCategory::Downloads
            | ScanCategory::LargeFiles
            | ScanCategory::ProjectDeps => PriorityLevel::Review,
        }
    }
}

/// A top largest file or child entry inside a scanned category for previewing before deletion.
#[derive(Debug, Clone)]
pub struct TopEntry {
    pub name: String,
    pub path: PathBuf,
    pub on_disk_bytes: u64,
    pub is_dir: bool,
}

/// A scanned item/directory entry presented in the review table.
#[derive(Debug, Clone)]
pub struct ScanItem {
    pub id: usize,
    pub category: ScanCategory,
    pub priority: PriorityLevel,
    pub display_name: String,
    pub path: PathBuf,
    /// Actual on-disk size in bytes (accounting for compressed/sparse/cloud placeholders).
    pub on_disk_bytes: u64,
    /// Logical file size in bytes.
    pub logical_bytes: u64,
    pub file_count: u64,
    pub selected: bool,
    /// If true, clean only the children inside `path` while keeping the root directory itself.
    /// If false, delete `path` itself (e.g. `node_modules`, `.venv`, or a standalone large file).
    pub delete_contents_only: bool,
    /// True if cleaning this item typically requires Administrator (elevated) privileges.
    pub requires_admin: bool,
    /// Top largest files/subfolders inside this item (up to 10) for user inspection.
    pub top_entries: Vec<TopEntry>,
}

/// Progress update streamed from the background scanner thread via crossbeam-channel.
#[derive(Debug, Clone)]
pub enum ScanProgress {
    Started {
        total_categories: usize,
    },
    CategoryScanning {
        category: ScanCategory,
        current_path: PathBuf,
    },
    ItemFound(ScanItem),
    Completed {
        duration: Duration,
        total_items: usize,
        total_on_disk_bytes: u64,
        cancelled: bool,
    },
    Error(String),
}

/// Deletion mode selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CleanMode {
    /// Simulate deletion without modifying the filesystem (default ON).
    DryRun,
    /// Move files/folders to the Windows Recycle Bin via `trash`.
    RecycleBin,
    /// Permanently delete files/folders via `std::fs`.
    Permanent,
}

/// Summary report produced after a clean or dry-run operation.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CleanReport {
    pub mode: Option<CleanMode>,
    pub items_processed: usize,
    pub files_deleted: u64,
    pub files_skipped: u64,
    pub bytes_freed: u64,
    pub errors: Vec<String>,
}

/// Persisted user preferences saved to `%APPDATA%\DiskSweep\config.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub dark_mode: bool,
    pub dry_run: bool,
    /// Selected drive mount points to scan (e.g. `["C:\\", "D:\\"]`). Empty means all drives.
    pub selected_drives: Vec<String>,
    pub custom_dev_dirs: Vec<PathBuf>,
    pub whitelist: Vec<PathBuf>,
    pub window_width: u32,
    pub window_height: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            dark_mode: false,
            dry_run: true,
            selected_drives: Vec::new(),
            custom_dev_dirs: Vec::new(),
            whitelist: Vec::new(),
            window_width: 1200,
            window_height: 780,
        }
    }
}

/// Persisted scan history record saved to `%APPDATA%\DiskSweep\scan_history.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanHistoryRecord {
    pub id: u64,
    pub timestamp: String,
    pub drives: Vec<String>,
    pub items_found: usize,
    pub total_on_disk_bytes: u64,
    pub duration_ms: u64,
    pub cancelled: bool,
}

/// Persisted cleanup history record saved to `%APPDATA%\DiskSweep\history.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: u64,
    pub timestamp: String,
    pub report: CleanReport,
}

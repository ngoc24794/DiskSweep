use std::path::PathBuf;
use std::time::Duration;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PriorityLevel {
    /// Level 1: Safe to delete (Temp, Browser Cache, Dev Cache).
    Safe,
    /// Level 2: Medium risk (Shader Cache, etc.).
    Medium,
    /// Level 3: Requires careful review (Downloads, node_modules, .venv).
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanCategory {
    UserTemp,
    CrashDumps,
    BrowserCache,
    DevCache,
    ShaderCache,
    Downloads,
    ProjectDeps,
}

impl ScanCategory {
    pub fn label_vi(self) -> &'static str {
        match self {
            ScanCategory::UserTemp => "Tệp tạm người dùng (Temp)",
            ScanCategory::CrashDumps => "Bản ghi lỗi (CrashDumps)",
            ScanCategory::BrowserCache => "Bộ nhớ đệm trình duyệt",
            ScanCategory::DevCache => "Bộ nhớ đệm lập trình (pip/npm)",
            ScanCategory::ShaderCache => "Bộ nhớ đệm đồ họa (Shader Cache)",
            ScanCategory::Downloads => "Thư mục Tải xuống (Downloads)",
            ScanCategory::ProjectDeps => "Thư mục phụ thuộc (node_modules / .venv)",
        }
    }

    pub fn default_priority(self) -> PriorityLevel {
        match self {
            ScanCategory::UserTemp
            | ScanCategory::CrashDumps
            | ScanCategory::BrowserCache
            | ScanCategory::DevCache => PriorityLevel::Safe,
            ScanCategory::ShaderCache => PriorityLevel::Medium,
            ScanCategory::Downloads | ScanCategory::ProjectDeps => PriorityLevel::Review,
        }
    }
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
    /// If true, clean children inside `path` while preserving the root `path` directory itself.
    pub delete_contents_only: bool,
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
    },
    Error(String),
}

/// Deletion mode selected by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanMode {
    /// Simulate deletion without modifying the filesystem (default ON).
    DryRun,
    /// Move files/folders to the Windows Recycle Bin via `trash`.
    RecycleBin,
    /// Permanently delete files/folders via `std::fs`.
    Permanent,
}

/// Summary report produced after a clean or dry-run operation.
#[derive(Debug, Clone, Default)]
pub struct CleanReport {
    pub mode: Option<CleanMode>,
    pub items_processed: usize,
    pub files_deleted: u64,
    pub files_skipped: u64,
    pub bytes_freed: u64,
    pub errors: Vec<String>,
}

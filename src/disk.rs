use crate::models::DiskInfo;
use sysinfo::Disks;

/// Returns mounted disks/volumes sorted by mount point (e.g., `C:\`, `D:\`).
pub fn list_disks() -> Vec<DiskInfo> {
    let disks = Disks::new_with_refreshed_list();
    let mut result: Vec<DiskInfo> = disks
        .list()
        .iter()
        .map(|d| {
            let total_bytes = d.total_space();
            let available_bytes = d.available_space();
            let used_bytes = total_bytes.saturating_sub(available_bytes);
            let raw_name = d.name().to_string_lossy().trim().to_string();
            let mount_str = d.mount_point().to_string_lossy().to_string();
            let name = if raw_name.is_empty() {
                mount_str
            } else {
                format!("{raw_name} ({mount_str})")
            };
            DiskInfo {
                name,
                mount_point: d.mount_point().to_path_buf(),
                file_system: d.file_system().to_string_lossy().to_string(),
                total_bytes,
                available_bytes,
                used_bytes,
            }
        })
        .collect();

    result.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    result
}

/// Formats a byte count into a human-readable string (`B`, `KB`, `MB`, `GB`, `TB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats an unsigned integer with comma thousand separators (e.g. `1420` -> `"1,420"`).
pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_list_disks_returns_at_least_one_drive() {
        let disks = list_disks();
        assert!(!disks.is_empty(), "Expected at least one mounted disk");
        assert!(
            disks.iter().any(|d| d.total_bytes > 0),
            "Expected at least one disk with total_bytes > 0"
        );
    }

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(10 * 1024 * 1024), "10.00 MB");
    }

    #[test]
    fn test_format_count() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1420), "1,420");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }
}

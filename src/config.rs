use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::BaseDirs;

use crate::models::{AppConfig, CleanMode, CleanReport, HistoryRecord, ScanHistoryRecord};

const MAX_HISTORY_RECORDS: usize = 100;

fn app_data_dir() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.config_dir().join("DiskSweep"))
}

fn config_file_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("config.json"))
}

fn history_file_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("history.json"))
}

fn scan_history_file_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("scan_history.json"))
}

fn atomic_write_bytes(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Không thể tạo thư mục cấu hình {}: {e}", parent.display()))?;
    }

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "data".to_string());
    let tmp_path = path.with_file_name(format!("{file_name}.tmp"));

    std::fs::write(&tmp_path, data)
        .map_err(|e| format!("Không thể ghi tệp tạm {}: {e}", tmp_path.display()))?;

    if let Err(rename_err) = std::fs::rename(&tmp_path, path) {
        // Fallback if rename across existing file fails on some filesystems
        let write_res = std::fs::write(path, data);
        let _ = std::fs::remove_file(&tmp_path);
        write_res.map_err(|e| {
            format!(
                "Không thể lưu tệp {}: {rename_err}; {e}",
                path.display()
            )
        })?;
    }

    Ok(())
}

fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}:{second:02} UTC")
}

fn load_config_from(path: &Path) -> AppConfig {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AppConfig::default();
    };
    serde_json::from_str::<AppConfig>(&raw).unwrap_or_default()
}

fn save_config_to(cfg: &AppConfig, path: &Path) -> Result<(), String> {
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Lỗi tuần tự hóa cấu hình: {e}"))?;
    atomic_write_bytes(path, json.as_bytes())
}

fn load_history_from(path: &Path) -> Vec<HistoryRecord> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut records = serde_json::from_str::<Vec<HistoryRecord>>(&raw).unwrap_or_default();
    if records.len() > MAX_HISTORY_RECORDS {
        records.truncate(MAX_HISTORY_RECORDS);
    }
    records
}

fn append_history_to(report: CleanReport, path: &Path) -> Vec<HistoryRecord> {
    let mut records = load_history_from(path);
    let next_id = records.iter().map(|r| r.id).max().unwrap_or(0) + 1;
    let record = HistoryRecord {
        id: next_id,
        timestamp: format_utc_timestamp(SystemTime::now()),
        report,
    };
    records.insert(0, record);
    if records.len() > MAX_HISTORY_RECORDS {
        records.truncate(MAX_HISTORY_RECORDS);
    }

    if let Ok(json) = serde_json::to_string_pretty(&records) {
        let _ = atomic_write_bytes(path, json.as_bytes());
    }
    records
}

fn clear_history_at(path: &Path) -> Result<(), String> {
    if path.exists() {
        std::fs::remove_file(path)
            .map_err(|e| format!("Không thể xóa lịch sử {}: {e}", path.display()))?;
    }
    Ok(())
}

fn load_scan_history_from(path: &Path) -> Vec<ScanHistoryRecord> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut records = serde_json::from_str::<Vec<ScanHistoryRecord>>(&raw).unwrap_or_default();
    if records.len() > MAX_HISTORY_RECORDS {
        records.truncate(MAX_HISTORY_RECORDS);
    }
    records
}

fn append_scan_history_to(mut record: ScanHistoryRecord, path: &Path) -> Vec<ScanHistoryRecord> {
    let mut records = load_scan_history_from(path);
    let next_id = records.iter().map(|r| r.id).max().unwrap_or(0) + 1;
    record.id = next_id;
    if record.timestamp.is_empty() {
        record.timestamp = format_utc_timestamp(SystemTime::now());
    }
    records.insert(0, record);
    if records.len() > MAX_HISTORY_RECORDS {
        records.truncate(MAX_HISTORY_RECORDS);
    }

    if let Ok(json) = serde_json::to_string_pretty(&records) {
        let _ = atomic_write_bytes(path, json.as_bytes());
    }
    records
}

/// Loads user preferences from `%APPDATA%\DiskSweep\config.json`, falling back to `AppConfig::default()`.
pub fn load_config() -> AppConfig {
    match config_file_path() {
        Some(path) => load_config_from(&path),
        None => AppConfig::default(),
    }
}

/// Saves user preferences to `%APPDATA%\DiskSweep\config.json` as pretty-printed JSON.
pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_file_path()
        .ok_or_else(|| "Không xác định được thư mục AppData để lưu cấu hình".to_string())?;
    save_config_to(cfg, &path)
}

/// Loads cleanup history from `%APPDATA%\DiskSweep\history.json` (capped to latest 100 entries).
pub fn load_history() -> Vec<HistoryRecord> {
    match history_file_path() {
        Some(path) => load_history_from(&path),
        None => Vec::new(),
    }
}

/// Prepends a new `HistoryRecord` to `%APPDATA%\DiskSweep\history.json`, capped to 100 entries.
pub fn append_history(report: CleanReport) -> Vec<HistoryRecord> {
    let Some(path) = history_file_path() else {
        return vec![HistoryRecord {
            id: 1,
            timestamp: format_utc_timestamp(SystemTime::now()),
            report,
        }];
    };
    append_history_to(report, &path)
}

/// Clears `%APPDATA%\DiskSweep\history.json`.
pub fn clear_history() -> Result<(), String> {
    let Some(path) = history_file_path() else {
        return Ok(());
    };
    clear_history_at(&path)
}

/// Loads scan history from `%APPDATA%\DiskSweep\scan_history.json` (capped to latest 100 entries).
pub fn load_scan_history() -> Vec<ScanHistoryRecord> {
    match scan_history_file_path() {
        Some(path) => load_scan_history_from(&path),
        None => Vec::new(),
    }
}

/// Prepends a new `ScanHistoryRecord` to `%APPDATA%\DiskSweep\scan_history.json`, capped to 100 entries.
pub fn append_scan_history(mut record: ScanHistoryRecord) -> Vec<ScanHistoryRecord> {
    let Some(path) = scan_history_file_path() else {
        record.id = 1;
        if record.timestamp.is_empty() {
            record.timestamp = format_utc_timestamp(SystemTime::now());
        }
        return vec![record];
    };
    append_scan_history_to(record, &path)
}

/// Clears `%APPDATA%\DiskSweep\scan_history.json`.
pub fn clear_scan_history() -> Result<(), String> {
    let Some(path) = scan_history_file_path() else {
        return Ok(());
    };
    clear_history_at(&path)
}

/// Sums `bytes_freed` across all non-DryRun cleanup history records.
pub fn total_lifetime_bytes_freed(history: &[HistoryRecord]) -> u64 {
    history
        .iter()
        .filter(|r| r.report.mode != Some(CleanMode::DryRun))
        .map(|r| r.report.bytes_freed)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(suffix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-config-{suffix}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_config_save_load_and_fallback() {
        let dir = test_dir("cfg");
        let cfg_path = dir.join("config.json");

        // Missing file -> default
        let default_cfg = load_config_from(&cfg_path);
        assert!(default_cfg.dry_run);
        assert!(!default_cfg.dark_mode);

        // Save custom config and reload
        let custom = AppConfig {
            dark_mode: true,
            dry_run: false,
            selected_drives: vec![r"C:\".to_string()],
            custom_dev_dirs: vec![PathBuf::from(r"C:\Projects")],
            whitelist: vec![PathBuf::from(r"C:\Temp\keep")],
            window_width: 1400,
            window_height: 900,
        };
        save_config_to(&custom, &cfg_path).unwrap();
        let loaded = load_config_from(&cfg_path);
        assert!(loaded.dark_mode);
        assert!(!loaded.dry_run);
        assert_eq!(loaded.selected_drives, custom.selected_drives);
        assert_eq!(loaded.custom_dev_dirs, custom.custom_dev_dirs);
        assert_eq!(loaded.whitelist, custom.whitelist);
        assert_eq!(loaded.window_width, 1400);
        assert_eq!(loaded.window_height, 900);

        // Invalid JSON -> default
        std::fs::write(&cfg_path, b"{ invalid json").unwrap();
        let fallback = load_config_from(&cfg_path);
        assert!(fallback.dry_run);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_history_append_cap_clear_and_lifetime_bytes() {
        let dir = test_dir("hist");
        let hist_path = dir.join("history.json");

        let dry = CleanReport {
            mode: Some(CleanMode::DryRun),
            items_processed: 2,
            files_deleted: 10,
            files_skipped: 0,
            bytes_freed: 500_000,
            errors: Vec::new(),
        };
        let real = CleanReport {
            mode: Some(CleanMode::RecycleBin),
            items_processed: 1,
            files_deleted: 4,
            files_skipped: 0,
            bytes_freed: 123_456,
            errors: Vec::new(),
        };

        append_history_to(dry, &hist_path);
        let records = append_history_to(real, &hist_path);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, 2);
        assert_eq!(records[1].id, 1);
        assert!(records[0].timestamp.ends_with("UTC"));
        assert_eq!(total_lifetime_bytes_freed(&records), 123_456);

        // Verify 100-entry cap
        for i in 0..105 {
            append_history_to(
                CleanReport {
                    mode: Some(CleanMode::Permanent),
                    bytes_freed: i as u64,
                    ..Default::default()
                },
                &hist_path,
            );
        }
        let capped = load_history_from(&hist_path);
        assert_eq!(capped.len(), MAX_HISTORY_RECORDS);

        clear_history_at(&hist_path).unwrap();
        assert!(load_history_from(&hist_path).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_history_append_and_clear() {
        let dir = test_dir("scanhist");
        let scan_hist_path = dir.join("scan_history.json");

        let rec1 = ScanHistoryRecord {
            id: 0,
            timestamp: String::new(),
            drives: vec![r"C:\".to_string()],
            items_found: 12,
            total_on_disk_bytes: 2_000_000,
            duration_ms: 450,
            cancelled: false,
        };
        let rec2 = ScanHistoryRecord {
            id: 0,
            timestamp: "2026-12-08 00:00:00 UTC".to_string(),
            drives: vec![r"D:\".to_string()],
            items_found: 3,
            total_on_disk_bytes: 500_000_000,
            duration_ms: 1200,
            cancelled: true,
        };

        append_scan_history_to(rec1, &scan_hist_path);
        let records = append_scan_history_to(rec2, &scan_hist_path);
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].id, 2);
        assert_eq!(records[0].timestamp, "2026-12-08 00:00:00 UTC");
        assert!(records[0].cancelled);
        assert_eq!(records[1].id, 1);
        assert!(records[1].timestamp.ends_with("UTC"));

        clear_history_at(&scan_hist_path).unwrap();
        assert!(load_scan_history_from(&scan_hist_path).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_format_utc_timestamp_epoch() {
        assert_eq!(format_utc_timestamp(UNIX_EPOCH), "1970-01-01 00:00:00 UTC");
    }
}

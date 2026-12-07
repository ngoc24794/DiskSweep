use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Foundation::{GetLastError, NO_ERROR};
use windows_sys::Win32::Storage::FileSystem::{
    GetCompressedFileSizeW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_OFFLINE, INVALID_FILE_ATTRIBUTES, INVALID_FILE_SIZE,
};

const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

/// Converts a `Path` to a null-terminated UTF-16 buffer for Windows APIs.
fn to_wide_null(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    wide
}

/// Returns `(on_disk_bytes, logical_bytes)` for a single file on Windows.
///
/// - Detects OneDrive / Cloud-only placeholders (`FILE_ATTRIBUTE_OFFLINE`,
///   `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `FILE_ATTRIBUTE_RECALL_ON_OPEN`) and
///   reports `on_disk_bytes = 0` so cloud-only files are never miscounted as local disk usage.
/// - Uses `GetCompressedFileSizeW` for NTFS-compressed and sparse files.
/// - Never panics on missing, locked, or inaccessible files; returns `(0, 0)` gracefully.
pub fn actual_on_disk_size(path: &Path) -> (u64, u64) {
    let logical_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let wide = to_wide_null(path);

    // SAFETY: `wide` is a valid null-terminated UTF-16 string.
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return (0, logical_bytes);
    }

    if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
        return (0, 0);
    }

    let is_cloud_placeholder = (attrs
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN))
        != 0;
    if is_cloud_placeholder {
        return (0, logical_bytes);
    }

    let mut high: u32 = 0;
    // SAFETY: `wide` is a valid null-terminated UTF-16 string and `high` is a valid out-pointer.
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == INVALID_FILE_SIZE {
        // SAFETY: Reading thread-local Win32 last-error code.
        let err = unsafe { GetLastError() };
        if err != NO_ERROR {
            return (logical_bytes, logical_bytes);
        }
    }

    let on_disk_bytes = ((high as u64) << 32) | (low as u64);
    (on_disk_bytes, logical_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_actual_on_disk_size_temp_file() {
        let dir = std::env::temp_dir().join(format!(
            "disksweep-poc-test-{}-size",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("sample.bin");

        let payload = vec![b'A'; 8192];
        {
            let mut f = std::fs::File::create(&file_path).expect("create temp file");
            f.write_all(&payload).expect("write payload");
            f.sync_all().expect("sync temp file");
        }

        let (on_disk, logical) = actual_on_disk_size(&file_path);
        assert_eq!(logical, 8192);
        assert!(on_disk > 0, "Expected on_disk_bytes > 0, got {on_disk}");

        let missing = dir.join("does-not-exist.bin");
        assert_eq!(actual_on_disk_size(&missing), (0, 0));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

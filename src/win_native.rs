use std::ffi::{c_void, OsStr};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
};
use windows_sys::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, ShellExecuteW, SHERB_NOCONFIRMATION,
    SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHQUERYRBINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Returns `true` if the current process is running with elevated administrator privileges.
/// Returns `false` on any Win32 API error.
pub fn is_elevated_admin() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle that does not need to be closed.
    // OpenProcessToken writes a valid handle into `token` on success.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 || token.is_null() {
        return false;
    }

    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut return_len: u32 = 0;
    // SAFETY: `token` is a valid process token handle opened with TOKEN_QUERY,
    // and `elevation` is a properly sized and aligned TOKEN_ELEVATION buffer.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_len,
        )
    };

    // SAFETY: `token` was successfully opened by OpenProcessToken and must be closed.
    unsafe {
        CloseHandle(token);
    }

    ok != 0 && elevation.TokenIsElevated != 0
}

/// Relaunches the current executable with UAC elevation (`runas`).
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe_path =
        std::env::current_exe().map_err(|e| format!("Failed to locate current executable: {e}"))?;
    let runas_wide = to_wide_null(OsStr::new("runas"));
    let exe_wide = to_wide_null(exe_path.as_os_str());

    // SAFETY: `runas_wide` and `exe_wide` are null-terminated UTF-16 strings that
    // remain valid for the duration of the ShellExecuteW call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            runas_wide.as_ptr(),
            exe_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    let code = result as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed with code {code}"))
    }
}

/// Opens `path` in Windows Explorer (selecting the file if `path` is a file).
pub fn open_in_explorer(path: &Path) -> Result<(), String> {
    if path.is_file() {
        Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to open Explorer for '{}': {e}", path.display()))
    } else if path.exists() {
        Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Failed to open Explorer for '{}': {e}", path.display()))
    } else {
        Err(format!("Path does not exist: {}", path.display()))
    }
}

/// Shows a native Windows folder-picker dialog with the given title.
pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

/// Queries the Windows Recycle Bin for `(total_bytes, item_count)`.
/// Returns `(0, 0)` on failure.
pub fn query_recycle_bin() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };

    // SAFETY: `pszRootPath` is null to query all drives, and `info` has `cbSize`
    // initialized to `size_of::<SHQUERYRBINFO>()`.
    let hr = unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) };
    if hr >= 0 {
        (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
    } else {
        (0, 0)
    }
}

/// Empties the Windows Recycle Bin silently without confirmation, progress UI, or sound.
/// Treats `E_UNEXPECTED` (`0x8000FFFF`, returned when already empty) as `Ok(())`.
pub fn empty_recycle_bin() -> Result<(), String> {
    // SAFETY: Passing null hwnd and null root path empties the Recycle Bin on all drives.
    let hr = unsafe {
        SHEmptyRecycleBinW(
            std::ptr::null_mut(),
            std::ptr::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    };

    if hr == 0 || hr as u32 == 0x8000_FFFF {
        Ok(())
    } else {
        Err(format!(
            "SHEmptyRecycleBinW failed with HRESULT 0x{:08X}",
            hr as u32
        ))
    }
}

/// Attaches to the parent console process if launched from a CLI (e.g. `--self-test`)
/// when compiled with `windows_subsystem = "windows"`.
pub fn attach_parent_console_if_cli() {
    // SAFETY: AttachConsole with ATTACH_PARENT_PROCESS is safe to call at startup;
    // failure simply means there is no parent console (e.g. launched from Explorer).
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

struct MainHwndSearch {
    pid: u32,
    found: windows_sys::Win32::Foundation::HWND,
}

unsafe extern "system" fn find_main_hwnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::BOOL {
    use windows_sys::Win32::Foundation::{RECT, TRUE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
    };

    let state = &mut *(lparam as *mut MainHwndSearch);
    if IsWindowVisible(hwnd) == 0 {
        return TRUE;
    }
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return TRUE;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != state.pid {
        return TRUE;
    }
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetWindowRect(hwnd, &mut rect) != 0
        && (rect.right - rect.left) >= 200
        && (rect.bottom - rect.top) >= 200
    {
        state.found = hwnd;
        return 0;
    }
    TRUE
}

fn find_main_hwnd() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows;

    unsafe {
        let mut state = MainHwndSearch {
            pid: GetCurrentProcessId(),
            found: std::ptr::null_mut(),
        };
        EnumWindows(
            Some(find_main_hwnd_proc),
            (&mut state as *mut MainHwndSearch) as LPARAM,
        );
        if state.found.is_null() {
            None
        } else {
            Some(state.found)
        }
    }
}

fn window_dpi_scale(hwnd: windows_sys::Win32::Foundation::HWND) -> f32 {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 {
            1.0
        } else {
            dpi as f32 / 96.0
        }
    }
}

/// Returns the current main window's logical `(x, y, width, height)` for restore-after-maximize.
pub fn current_window_logical_rect() -> Option<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

    let hwnd = find_main_hwnd()?;
    unsafe {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return None;
        }
        let scale = window_dpi_scale(hwnd);
        Some((
            rect.left as f32 / scale,
            rect.top as f32 / scale,
            (rect.right - rect.left) as f32 / scale,
            (rect.bottom - rect.top) as f32 / scale,
        ))
    }
}

/// Returns the logical `(x, y, width, height)` of the current monitor's work area (excluding Taskbar).
/// Used for work-area maximize on `transparent(true)` frameless windows so `cpui`'s `softbuffer`
/// resizes cleanly without hitting Windows' `WS_EX_LAYERED` + `SW_MAXIMIZE` clipping bug.
pub fn current_monitor_work_area() -> Option<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    let hwnd = find_main_hwnd()?;
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            rcWork: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dwFlags: 0,
        };
        if GetMonitorInfoW(hmon, &mut info) == 0 {
            return None;
        }
        let scale = window_dpi_scale(hwnd);
        let w = (info.rcWork.right - info.rcWork.left) as f32 / scale;
        let h = (info.rcWork.bottom - info.rcWork.top) as f32 / scale;
        Some((
            info.rcWork.left as f32 / scale,
            info.rcWork.top as f32 / scale,
            w.max(960.0),
            h.max(620.0),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_elevated_admin_runs_without_panic() {
        let _ = is_elevated_admin();
    }

    #[test]
    fn query_recycle_bin_runs_without_panic() {
        let (_bytes, _items) = query_recycle_bin();
    }

    #[test]
    fn open_in_explorer_missing_path_returns_err() {
        let missing = Path::new("C:\\__disksweep_nonexistent_path_12345__");
        assert!(open_in_explorer(missing).is_err());
    }
}

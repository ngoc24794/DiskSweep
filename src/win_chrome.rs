use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, EnumWindows, GetSystemMetrics, GetWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, IsZoomed, SetWindowLongPtrW,
    SetWindowPos, GWLP_WNDPROC, GWL_STYLE, GW_OWNER, NCCALCSIZE_PARAMS, SM_CXFRAME,
    SM_CXPADDEDBORDER, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SWP_NOSIZE,
    WM_NCCALCSIZE, WNDPROC, WS_CAPTION, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: u32 = 2;

static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);

struct FindWindowState {
    target_pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam as *mut FindWindowState);
    if IsWindowVisible(hwnd) == 0 {
        return TRUE;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != state.target_pid {
        return TRUE;
    }
    // Skip owned/helper windows and tiny 0x0/1x1 IME or message windows.
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return TRUE;
    }
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetWindowRect(hwnd, &mut rect) == 0 {
        return TRUE;
    }
    if (rect.right - rect.left) < 200 || (rect.bottom - rect.top) < 200 {
        return TRUE;
    }
    state.found = hwnd;
    0
}

fn find_current_process_hwnd() -> Option<HWND> {
    unsafe {
        let mut state = FindWindowState {
            target_pid: GetCurrentProcessId(),
            found: std::ptr::null_mut(),
        };
        EnumWindows(
            Some(enum_windows_proc),
            (&mut state as *mut FindWindowState) as LPARAM,
        );
        if state.found.is_null() {
            None
        } else {
            Some(state.found)
        }
    }
}

unsafe extern "system" fn frameless_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCALCSIZE && wparam != 0 && lparam != 0 {
        if IsZoomed(hwnd) != 0 {
            let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
            let frame = GetSystemMetrics(SM_CXFRAME) + GetSystemMetrics(SM_CXPADDEDBORDER);
            params.rgrc[0].left += frame;
            params.rgrc[0].top += frame;
            params.rgrc[0].right -= frame;
            params.rgrc[0].bottom -= frame;
        }
        return 0;
    }

    let orig = ORIG_WNDPROC.load(Ordering::Acquire);
    if orig != 0 {
        let proc: WNDPROC = Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(orig));
        return CallWindowProcW(proc, hwnd, msg, wparam, lparam);
    }
    0
}

/// Applies true Windows 11 rounded corners (`DWMWCP_ROUND`), native DWM shadow, and
/// Light/Dark DWM border color to a frameless `winit` window by restoring standard
/// `WS_THICKFRAME | WS_CAPTION` frame styles and suppressing the Win32 non-client
/// titlebar via `WM_NCCALCSIZE`.
pub fn apply_win11_rounded_corners(dark_mode: bool) -> bool {
    let Some(hwnd) = find_current_process_hwnd() else {
        return false;
    };

    unsafe {
        let hwnd_val = hwnd as isize;
        if SUBCLASSED_HWND.load(Ordering::Acquire) != hwnd_val {
            // 1. Ensure standard Win11 frame styles so DWM applies DWMWCP_ROUND + shadow
            let cur_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let desired_bits =
                (WS_THICKFRAME | WS_CAPTION | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU) as isize;
            let new_style = (cur_style & !(WS_POPUP as isize)) | desired_bits;
            if new_style != cur_style {
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
            }

            // 2. Subclass WNDPROC once to handle WM_NCCALCSIZE (return 0)
            let prev_proc = SetWindowLongPtrW(
                hwnd,
                GWLP_WNDPROC,
                frameless_wndproc as *const () as isize,
            );
            if prev_proc != 0 && prev_proc != (frameless_wndproc as *const () as isize) {
                ORIG_WNDPROC.store(prev_proc, Ordering::Release);
            }
            SUBCLASSED_HWND.store(hwnd_val, Ordering::Release);

            // 3. Extend 1px frame into client area for native DWM drop shadow
            let margins = MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        }

        // 4. Apply Windows 11 rounded corners, immersive dark mode, and subtle border
        let corner_pref: u32 = DWMWCP_ROUND;
        let corner_hr = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner_pref as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );

        let immersive_dark: u32 = if dark_mode { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&immersive_dark as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );

        let border_color: u32 = if dark_mode { 0x0037_291F } else { 0x00EB_E7E5 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&border_color as *const u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        );

        // 5. Notify Win32/DWM to recompute the non-client frame immediately
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );

        corner_hr >= 0
    }
}

//! A custom title bar. On Windows the native frame is removed by handling
//! WM_NCCALCSIZE, while the window keeps its resize borders, shadow, rounded
//! corners and Aero Snap. WM_NCHITTEST tells Windows which part of our own
//! title bar moves the window, so dragging, double click to maximize, snapping
//! and the system menu all behave natively. The buttons stay ordinary client
//! area, drawn and clicked through rust-glass.

/// Title bar height in points.
#[cfg(windows)]
pub const HEIGHT: f32 = 44.0;
/// Other systems keep their own title bar (macOS's traffic lights, the
/// window manager's bar on Linux), so the app draws none.
#[cfg(not(windows))]
pub const HEIGHT: f32 = 0.0;

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};

    use rust_glass::winit;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    static HWND_: AtomicIsize = AtomicIsize::new(0);
    /// Height of the draggable strip, in pixels.
    static CAPTION: AtomicI32 = AtomicI32::new(0);
    /// Width at the right end of the strip that belongs to the buttons, in pixels.
    static BUTTONS: AtomicI32 = AtomicI32::new(0);

    fn hwnd() -> HWND {
        HWND_.load(Ordering::Relaxed) as HWND
    }

    pub fn install(window: &winit::window::Window) {
        let Ok(handle) = window.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        let hwnd = h.hwnd.get() as HWND;
        HWND_.store(hwnd as isize, Ordering::Relaxed);
        unsafe {
            SetWindowSubclass(hwnd, Some(subclass), 0x6c61_7373, 0);
            let pref = DWMWCP_ROUND;
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &pref as *const _ as _, 4);
            // Have Windows measure the frame again, now without a title bar.
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn set_layout(caption_px: i32, buttons_px: i32) {
        CAPTION.store(caption_px, Ordering::Relaxed);
        BUTTONS.store(buttons_px, Ordering::Relaxed);
    }

    pub fn is_maximized() -> bool {
        let h = hwnd();
        !h.is_null() && unsafe { IsZoomed(h) != 0 }
    }

    pub fn minimize() {
        let h = hwnd();
        if !h.is_null() {
            unsafe { ShowWindow(h, SW_MINIMIZE) };
        }
    }

    pub fn toggle_maximize() {
        let h = hwnd();
        if !h.is_null() {
            unsafe { ShowWindow(h, if IsZoomed(h) != 0 { SW_RESTORE } else { SW_MAXIMIZE }) };
        }
    }

    unsafe fn frame(hwnd: HWND) -> (i32, i32) {
        unsafe {
            let dpi = GetDpiForWindow(hwnd);
            let pad = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
            (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + pad, GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + pad)
        }
    }

    unsafe extern "system" fn subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_NCCALCSIZE if wparam != 0 => {
                    // The whole window is client area. A maximized window hangs
                    // over the screen edge by its frame, so pull that back in.
                    if IsZoomed(hwnd) != 0 {
                        let (fx, fy) = frame(hwnd);
                        let p = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
                        let r = &mut p.rgrc[0];
                        r.left += fx;
                        r.right -= fx;
                        r.top += fy;
                        r.bottom -= fy;
                    }
                    return 0;
                }
                WM_NCHITTEST => {
                    let mut pt =
                        POINT { x: (lparam & 0xFFFF) as i16 as i32, y: ((lparam >> 16) & 0xFFFF) as i16 as i32 };
                    ScreenToClient(hwnd, &mut pt);
                    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    GetClientRect(hwnd, &mut rc);
                    let (w, h) = (rc.right, rc.bottom);
                    if IsZoomed(hwnd) == 0 {
                        let (fx, fy) = frame(hwnd);
                        let top_edge = (fy / 2).max(4);
                        let (l, r) = (pt.x < fx, pt.x >= w - fx);
                        let (t, b) = (pt.y < top_edge, pt.y >= h - fy);
                        let corner_t = pt.y < fy * 2;
                        let hit = match (l, r, t || (corner_t && (l || r)), b) {
                            (true, _, true, _) => Some(HTTOPLEFT),
                            (_, true, true, _) => Some(HTTOPRIGHT),
                            (true, _, _, true) => Some(HTBOTTOMLEFT),
                            (_, true, _, true) => Some(HTBOTTOMRIGHT),
                            (true, _, _, _) => Some(HTLEFT),
                            (_, true, _, _) => Some(HTRIGHT),
                            (_, _, true, _) => Some(HTTOP),
                            (_, _, _, true) => Some(HTBOTTOM),
                            _ => None,
                        };
                        if let Some(hit) = hit {
                            return hit as LRESULT;
                        }
                    }
                    let caption = CAPTION.load(Ordering::Relaxed);
                    let buttons = BUTTONS.load(Ordering::Relaxed);
                    if pt.y >= 0 && pt.y < caption && pt.x < w - buttons {
                        return HTCAPTION as LRESULT;
                    }
                    return HTCLIENT as LRESULT;
                }
                _ => {}
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn install(_: &rust_glass::winit::window::Window) {}
    pub fn set_layout(_: i32, _: i32) {}
    pub fn is_maximized() -> bool {
        false
    }
    pub fn minimize() {}
    pub fn toggle_maximize() {}
}

pub use imp::{install, is_maximized, minimize, set_layout, toggle_maximize};

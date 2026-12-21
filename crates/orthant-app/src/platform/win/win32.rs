//! The real [`Desktop`] and [`Placer`], over Win32 and DWM. It decides
//! nothing: which window to capture is `capture.rs`, how to place it is
//! `place.rs` (1.2.0's `windows_win32_ops.dart`, as `FfiWin32WindowOps`).
//!
//! The queries and placement calls never wait on the target window:
//! `GetClassNameW`, `IsWindowVisible`, `IsIconic`, `IsZoomed`, `IsWindow`,
//! `GetWindowLongW`, `GetWindowRect`, `GetDpiForWindow` and `GetWindowDpiAwarenessContext` read
//! window-manager state; `MonitorFromRect`, `MonitorFromWindow` and
//! `GetDpiForMonitor` read display state; `DwmGetWindowAttribute` asks DWM;
//! `ShowWindowAsync` and `SetWindowPos` with `SWP_ASYNCWINDOWPOS` post.

use super::dpi;
use orthant_core::win::capture::{Desktop, PxRect, WindowFacts, WindowId};
use orthant_core::win::place::{Placer, SetPos};
use std::ffi::c_void;
use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect, MonitorFromWindow};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext, GetDpiForWindow,
    GetWindowDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetTopWindow,
    GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, MB_OK, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindowAsync, WS_CAPTION,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_THICKFRAME,
};
use windows::core::PWSTR;

/// The desktop and the placer, as Win32 reports them.
pub struct SysWin32;

/// Queue the default system alert sound. True if Windows accepted it.
pub(super) fn beep() -> bool {
    // SAFETY: MB_OK is a documented sound type and no handles or pointers are passed.
    unsafe { MessageBeep(MB_OK) }.is_ok()
}

fn hwnd_of(hwnd: WindowId) -> HWND {
    HWND(hwnd.0 as *mut c_void)
}

fn px(r: RECT) -> PxRect {
    PxRect::new(r.left, r.top, r.right, r.bottom)
}

/// The Win32 error inside an `HRESULT_FROM_WIN32`, as GetLastError said it
/// (`hotkeys.rs`'s rule): access denied reads 5, not `0x80070005`.
fn win32_code(error: &windows::core::Error) -> u32 {
    let hr = error.code().0 as u32;
    if hr & 0xFFFF_0000 == 0x8007_0000 {
        hr & 0xFFFF
    } else {
        hr
    }
}

/// DWM's frame: None, never a zero rect, for a window that has gone or that
/// DWM will not describe. A zero rect sits at the origin, so it would pass the
/// origin check for a target there and read as placed.
fn extended_frame(hwnd: HWND) -> Option<PxRect> {
    let mut r = RECT::default();
    let size = std::mem::size_of::<RECT>() as u32;
    // SAFETY: an out-pointer to a local RECT, of the size given.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            size,
        )
    }
    .ok()
    .map(|()| px(r))
}

/// Unreadable only when DWM itself is not answering, and then the frame is
/// unreadable too and the window not placeable whatever this says.
fn cloaked(hwnd: HWND) -> bool {
    let mut v = 0u32;
    let size = std::mem::size_of::<u32>() as u32;
    // SAFETY: an out-pointer to a local u32, of the size given.
    unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut v as *mut u32 as *mut c_void, size) }
        .is_ok()
        && v != 0
}

fn facts(hwnd: WindowId) -> WindowFacts {
    let h = hwnd_of(hwnd);
    let mut pid = 0u32;
    // SAFETY: an out-pointer to a local; any HWND, a gone one gives 0.
    let _ = unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let mut name = [0u16; 256];
    // SAFETY: a buffer of this function's own.
    let len = unsafe { GetClassNameW(h, &mut name) }.max(0) as usize;
    // SAFETY: both style slots are 32-bit values. A gone HWND gives zero.
    let (style, ex_style) = unsafe {
        (
            GetWindowLongW(h, GWL_STYLE) as u32,
            GetWindowLongW(h, GWL_EXSTYLE) as u32,
        )
    };
    WindowFacts {
        hwnd,
        pid,
        class_name: String::from_utf16_lossy(&name[..len]),
        // SAFETY: plain queries on any HWND; false for a gone one.
        visible: unsafe { IsWindowVisible(h) }.as_bool(),
        cloaked: cloaked(h),
        // SAFETY: as above.
        iconic: unsafe { IsIconic(h) }.as_bool(),
        // SAFETY: as above.
        zoomed: unsafe { IsZoomed(h) }.as_bool(),
        tool_window: ex_style & WS_EX_TOOLWINDOW.0 != 0,
        topmost: ex_style & WS_EX_TOPMOST.0 != 0,
        // A border alone is only half of WS_CAPTION.
        framed: style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_THICKFRAME.0 != 0,
        frame: extended_frame(h),
    }
}

/// The display id of the monitor holding most of `hwnd`, or the nearest: its
/// GDI device name's number, as `dpi::monitors` lists it.
pub fn monitor_id(hwnd: WindowId) -> Option<u32> {
    // SAFETY: a plain query on any HWND.
    let monitor = unsafe { MonitorFromWindow(hwnd_of(hwnd), MONITOR_DEFAULTTONEAREST) };
    let (_, device) = dpi::monitor_info(monitor)?;
    dpi::device_number(&device)
}

impl Desktop for SysWin32 {
    fn own_pid(&self) -> u32 {
        std::process::id()
    }

    fn foreground(&self) -> WindowId {
        // SAFETY: a plain query; a null handle when there is none.
        WindowId(unsafe { GetForegroundWindow() }.0 as isize)
    }

    fn facts(&self, hwnd: WindowId) -> WindowFacts {
        facts(hwnd)
    }

    fn z_order(&self) -> Vec<WindowId> {
        // Windows can reorder or vanish during the walk. Bound it even if
        // a handle comes around again.
        // SAFETY: plain queries. A vanished handle or end of list stops us.
        unsafe {
            std::iter::successors(GetTopWindow(None).ok(), |&hwnd| {
                GetWindow(hwnd, GW_HWNDNEXT).ok()
            })
            .take(1024)
            .map(|hwnd| WindowId(hwnd.0 as isize))
            .collect()
        }
    }

    fn set_foreground(&self, hwnd: WindowId) -> bool {
        // SAFETY: an opaque handle. Windows may refuse the activation.
        unsafe { SetForegroundWindow(hwnd_of(hwnd)) }.as_bool()
    }

    fn process_name(&self, pid: u32) -> Option<String> {
        // SAFETY: plain values; an elevated or gone process refuses.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        // SAFETY: the process handle just opened, a buffer of this function's
        // own and its length in characters, which the call sets to the path's.
        let read = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )
        };
        // SAFETY: the handle opened above, closed once.
        let _ = unsafe { CloseHandle(process) };
        read.ok()?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        std::path::Path::new(&path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    }
}

impl Placer for SysWin32 {
    fn facts(&self, hwnd: WindowId) -> Option<WindowFacts> {
        // SAFETY: a plain query on any HWND.
        unsafe { IsWindow(Some(hwnd_of(hwnd))) }
            .as_bool()
            .then(|| facts(hwnd))
    }

    fn is_zoomed(&self, hwnd: WindowId) -> bool {
        // SAFETY: a plain query on a window handle, false if gone.
        unsafe { IsZoomed(hwnd_of(hwnd)) }.as_bool()
    }

    fn restore_async(&self, hwnd: WindowId) -> bool {
        // SAFETY: the captured HWND is an opaque handle. This posts a
        // documented show command and retains no caller-owned pointers.
        unsafe { ShowWindowAsync(hwnd_of(hwnd), SW_RESTORE) }.as_bool()
    }

    fn beep(&self) -> bool {
        beep()
    }

    fn window_rect(&self, hwnd: WindowId) -> Option<PxRect> {
        let mut r = RECT::default();
        // SAFETY: an out-pointer to a local.
        unsafe { GetWindowRect(hwnd_of(hwnd), &mut r) }
            .ok()
            .map(|()| px(r))
    }

    fn extended_frame(&self, hwnd: WindowId) -> Option<PxRect> {
        extended_frame(hwnd_of(hwnd))
    }

    fn window_dpi(&self, hwnd: WindowId) -> u32 {
        // SAFETY: any window handle; 0 for one that is gone.
        unsafe { GetDpiForWindow(hwnd_of(hwnd)) }
    }

    fn monitor_dpi(&self, rect: PxRect) -> u32 {
        let r = RECT {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        };
        // SAFETY: a pointer to a local RECT; names no window.
        let monitor = unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) };
        if monitor.0.is_null() {
            0
        } else {
            dpi::monitor_dpi(monitor)
        }
    }

    fn per_monitor_aware(&self, hwnd: WindowId) -> bool {
        // SAFETY: plain queries; a gone window's context reads as unaware.
        let awareness = unsafe {
            GetAwarenessFromDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd_of(hwnd)))
        };
        awareness == DPI_AWARENESS_PER_MONITOR_AWARE
    }

    fn set_window_pos_async(
        &self,
        hwnd: WindowId,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        touch_only: bool,
    ) -> SetPos {
        let mut flags = SWP_NOACTIVATE | SWP_NOZORDER | SWP_ASYNCWINDOWPOS;
        if touch_only {
            flags = flags | SWP_NOMOVE | SWP_NOSIZE;
        }
        // SAFETY: any window handle and plain values; posted to the window's
        // thread, never waited on.
        match unsafe { SetWindowPos(hwnd_of(hwnd), None, x, y, w, h, flags) } {
            Ok(()) => SetPos { ok: true, error: 0 },
            Err(error) => SetPos {
                ok: false,
                error: win32_code(&error),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::displays::DisplayWatch;
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SetWindowLongW, WS_BORDER, WS_POPUP,
    };

    #[test]
    fn desktop_walk_includes_the_hidden_watch_and_reads_its_actual_styles() {
        let (tx, _rx) = async_channel::unbounded();
        let watch = DisplayWatch::new(tx, "OrthantDevQuitRequest").unwrap();
        let hwnd = watch.hwnd();
        let id = WindowId(hwnd.0 as isize);
        let order = SysWin32.z_order();
        assert!(order.contains(&id));
        assert!(order.len() <= 1024);
        let popup = Desktop::facts(&SysWin32, id);
        assert!(popup.tool_window);
        assert!(!popup.topmost);
        assert!(!popup.framed);
        // SAFETY: only our own hidden window. Neither show nor activate it.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .unwrap();
            assert!(Desktop::facts(&SysWin32, id).topmost);
            for (style, framed) in [
                (WS_BORDER, false),
                (WS_CAPTION, true),
                (WS_THICKFRAME, true),
            ] {
                SetWindowLongW(hwnd, GWL_STYLE, (WS_POPUP | style).0 as i32);
                assert_eq!(Desktop::facts(&SysWin32, id).framed, framed, "{style:?}");
            }
        }
    }
}

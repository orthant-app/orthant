//! Monitors, and a panel's placement at its monitor's DPI.
//!
//! Rects here are physical pixels with a top-left origin, Orthant's units on
//! Windows (`rcWork`). GPUI's are logical: physical over that display's scale.
//!
//! GPUI creates every window at `CW_USEDEFAULT`, so a panel can start on
//! a different monitor at its DPI. Moved to a monitor at another scale, Windows
//! sends `WM_DPICHANGED`, and GPUI's handler moves the window to the rect
//! Windows suggests, which keeps its logical size, not the work area
//! (gpui_platform_windows 0.3.0 `events.rs:877-949`). The panel's subclass fits it
//! back once GPUI has handled the message (`refit`), as Orthant's
//! `OnPanelDpiChanged` does.

use crate::platform::Rect;

/// Logical pixels per DIP at a DPI.
pub fn scale_of(dpi: u32) -> f64 {
    f64::from(dpi) / 96.0
}

/// `rect`, physical, in GPUI's logical units for a display at `scale`.
pub fn logical(rect: Rect, scale: f64) -> Rect {
    Rect {
        x: rect.x / scale,
        y: rect.y / scale,
        w: rect.w / scale,
        h: rect.h / scale,
    }
}

/// The display number in a GDI device name (`\\.\DISPLAY3` is 3): the app's
/// display id on Windows, stable while the monitor stays attached.
pub fn device_number(device: &str) -> Option<u32> {
    device.strip_prefix(r"\\.\DISPLAY")?.parse().ok()
}

/// The display ids of every attached monitor, from their GDI device names, in
/// order. Refused, rather than guessed, when a name does not read as
/// `\\.\DISPLAY<n>` or two monitors would share an id: a panel opened on the
/// wrong monitor, or none, would fail every check on it for the wrong reason.
pub fn display_ids(devices: &[String]) -> Result<Vec<u32>, String> {
    let mut ids = Vec::with_capacity(devices.len());
    for d in devices {
        let id = device_number(d)
            .ok_or_else(|| format!("monitor device name {d:?} has no display number"))?;
        if ids.contains(&id) {
            return Err(format!("display {id} is named twice ({d:?})"));
        }
        ids.push(id);
    }
    Ok(ids)
}

/// Whether Windows still holds a panel at another DPI than its monitor's.
/// Windows re-reads a window's DPI only when its rect changes (Orthant's
/// `Fit`, measured), so the panel is then nudged by a pixel and back.
pub fn needs_nudge(window_dpi: u32, monitor_dpi: u32) -> bool {
    monitor_dpi != 0 && window_dpi != monitor_dpi
}

/// `WS_CAPTION | WS_SYSMENU`: the frame bits a panel's style loses.
pub const STYLE_CLEARED: u32 = 0x00C0_0000 | 0x0008_0000;
/// `WS_POPUP`: Orthant's panel style (`windows_overlay_set.cpp:383`).
pub const STYLE_SET: u32 = 0x8000_0000;

/// A panel's window style from the one GPUI gave it: `WS_POPUP`, with no
/// caption and no system menu, every other bit kept. GPUI creates a PopUp
/// with style 0 (gpui_platform_windows 0.3.0 `window.rs:501-502`), which Windows
/// makes captioned, and GPUI's no-titlebar `WM_NCCALCSIZE` then keeps that
/// frame on the left, right and bottom (`events.rs:779-800`), so the client
/// sat inside the work area `place` puts the window on. Frameless, the client
/// is the window rect, as Orthant's is.
pub fn popup_style(style: isize) -> isize {
    // GWL_STYLE is a 32-bit value: WS_POPUP is its sign bit.
    ((style as u32 & !STYLE_CLEARED) | STYLE_SET) as i32 as isize
}

/// Whether two `GWL_STYLE` values are the same style: their low 32 bits, since
/// a 64-bit `GetWindowLongPtrW` need not extend the sign as `popup_style` does.
pub fn same_style(a: isize, b: isize) -> bool {
    a as u32 == b as u32
}

#[cfg(target_os = "windows")]
pub use win32::*;

#[cfg(target_os = "windows")]
mod win32 {
    use super::*;
    use crate::platform::DisplayInfo;
    use orthant_core::session::DisplayId;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MONITORINFOEXW, MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };
    use windows::core::BOOL;

    /// One attached monitor, as the shell reports it.
    #[derive(Clone, Debug)]
    pub struct Monitor {
        pub handle: HMONITOR,
        pub device: String,
        /// `GetDpiForMonitor`'s effective DPI.
        pub dpi: u32,
        /// `id` is [`device_number`]; `frame` the monitor, `visible` its work
        /// area, physical; `scale` its DPI over 96.
        pub info: DisplayInfo,
    }

    fn rect_of(r: RECT) -> Rect {
        Rect {
            x: f64::from(r.left),
            y: f64::from(r.top),
            w: f64::from(r.right - r.left),
            h: f64::from(r.bottom - r.top),
        }
    }

    pub fn monitor_dpi(handle: HMONITOR) -> u32 {
        let (mut x, mut y) = (0u32, 0u32);
        // SAFETY: a monitor handle and two out-pointers to locals.
        match unsafe { GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut x, &mut y) } {
            Ok(()) => x,
            Err(_) => 0,
        }
    }

    pub fn window_dpi(hwnd: HWND) -> u32 {
        // SAFETY: any window handle; 0 for one that is gone.
        unsafe { GetDpiForWindow(hwnd) }
    }

    pub fn window_rect(hwnd: HWND) -> Option<Rect> {
        let mut r = RECT::default();
        // SAFETY: an out-pointer to a local.
        unsafe { GetWindowRect(hwnd, &mut r) }
            .ok()
            .map(|()| rect_of(r))
    }

    pub fn monitor_info(handle: HMONITOR) -> Option<(MONITORINFOEXW, String)> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: a MONITORINFOEXW whose cbSize says so, as the API allows.
        if !unsafe { GetMonitorInfoW(handle, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) }
            .as_bool()
        {
            return None;
        }
        let len = info
            .szDevice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szDevice.len());
        let device = String::from_utf16_lossy(&info.szDevice[..len]);
        Some((info, device))
    }

    /// Direct shortcuts can query the cursor monitor even if enumerating
    /// the complete desktop failed.
    pub fn display_info(handle: HMONITOR) -> Option<DisplayInfo> {
        let monitor = info_of(handle)?;
        Some(DisplayInfo {
            id: DisplayId(device_number(&monitor.device)?),
            ..monitor.info
        })
    }

    fn info_of(handle: HMONITOR) -> Option<Monitor> {
        let (info, device) = monitor_info(handle)?;
        let dpi = monitor_dpi(handle);
        if dpi == 0 {
            return None;
        }
        Some(Monitor {
            handle,
            dpi,
            info: DisplayInfo {
                // Set by `monitors` from `display_ids`, which refuses rather
                // than guesses.
                id: DisplayId(0),
                frame: rect_of(info.monitorInfo.rcMonitor),
                visible: rect_of(info.monitorInfo.rcWork),
                scale: scale_of(dpi),
            },
            device,
        })
    }

    /// # Safety
    /// Called synchronously by EnumDisplayMonitors with an exclusive pointer to the result vector.
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the Vec `monitors_without_ids` passes, alive for the call.
        let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        list.push(handle);
        BOOL(1)
    }

    /// Settings can be placed on any monitor, even one without a display number.
    pub fn monitors_without_ids() -> Result<Vec<Monitor>, String> {
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: the callback only pushes onto `handles`, which outlives it.
        if !unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(collect),
                LPARAM(&mut handles as *mut _ as isize),
            )
        }
        .as_bool()
        {
            return Err("EnumDisplayMonitors failed".into());
        }
        let n = handles.len();
        let list: Vec<Monitor> = handles.into_iter().filter_map(info_of).collect();
        if list.len() != n {
            return Err(format!(
                "{} of {n} monitors could not be read",
                n - list.len()
            ));
        }
        Ok(list)
    }

    /// Every attached monitor, in the shell's order, each with its display
    /// id. Err, never a partial list, when a monitor cannot be read or its id
    /// is unreadable or repeated (`display_ids`).
    pub fn monitors() -> Result<Vec<Monitor>, String> {
        let mut list = monitors_without_ids()?;
        let ids = display_ids(&list.iter().map(|m| m.device.clone()).collect::<Vec<_>>())?;
        for (m, id) in list.iter_mut().zip(ids) {
            m.info.id = DisplayId(id);
        }
        Ok(list)
    }

    /// What placing a panel did.
    #[derive(Clone, Copy, Debug)]
    pub struct Placed {
        pub nudged: bool,
    }

    /// Puts `hwnd` exactly on `work` (physical), topmost, without activating
    /// it, then nudges it if Windows kept another monitor's DPI for it. The
    /// first move also recomputes the frame for the style `panel::configure`
    /// set (`popup_style`), so the client is the work area too.
    pub fn place(hwnd: HWND, work: Rect) -> Result<Placed, String> {
        let (x, y, w, h) = (work.x as i32, work.y as i32, work.w as i32, work.h as i32);
        // SAFETY: a live window handle and plain values.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )
        }
        .map_err(|e| format!("SetWindowPos: {e}"))?;
        // SAFETY: a live window handle.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let nudged = needs_nudge(window_dpi(hwnd), monitor_dpi(monitor));
        if nudged {
            // SAFETY: as above. The first call delivers the WM_DPICHANGED.
            unsafe {
                let _ = SetWindowPos(hwnd, None, x, y, w, h - 1, SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
        Ok(Placed { nudged })
    }

    /// Fits `hwnd` back to its monitor's work area: after GPUI has moved it to
    /// the rect a `WM_DPICHANGED` suggested.
    pub fn refit(hwnd: HWND) {
        // SAFETY: a live window handle.
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let Some(m) = info_of(monitor) else { return };
        let work = m.info.visible;
        if window_rect(hwnd) == Some(work) {
            return;
        }
        // SAFETY: a live window handle and plain values; the rect is on the
        // same monitor, so no further DPI change follows.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                work.x as i32,
                work.y as i32,
                work.w as i32,
                work.h as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_and_units() {
        assert_eq!(scale_of(96), 1.0);
        assert_eq!(scale_of(144), 1.5);
        assert_eq!(scale_of(192), 2.0);
        let work = Rect {
            x: 2560.0,
            y: 0.0,
            w: 2294.0,
            h: 1392.0,
        };
        assert_eq!(
            logical(work, 2.0),
            Rect {
                x: 1280.0,
                y: 0.0,
                w: 1147.0,
                h: 696.0
            }
        );
        assert_eq!(device_number(r"\\.\DISPLAY3"), Some(3));
        assert_eq!(device_number(r"\\.\DISPLAY12"), Some(12));
        assert_eq!(device_number("DISPLAY3"), None);
        assert!(needs_nudge(96, 192));
        assert!(!needs_nudge(192, 192));
        assert!(
            !needs_nudge(96, 0),
            "a monitor whose DPI cannot be read is left alone"
        );
    }

    /// GPUI creates a PopUp with style 0 (gpui_platform_windows
    /// 0.3.0 `window.rs:501-502`), which Windows makes captioned
    /// (`WS_CAPTION | WS_CLIPSIBLINGS`); the panel becomes Orthant's frameless
    /// `WS_POPUP` (`windows_overlay_set.cpp:383`), every other bit kept.
    #[test]
    fn the_panel_style_is_orthants_frameless_popup() {
        let created = 0x04C0_0000u32 as i32 as isize; // WS_CLIPSIBLINGS | WS_CAPTION, as GPUI's PopUp reads back
        assert_eq!(
            popup_style(created),
            0x8400_0000u32 as i32 as isize,
            "WS_POPUP | WS_CLIPSIBLINGS"
        );
        let with_menu = created | 0x0008_0000 | 0x1000_0000; // WS_SYSMENU, WS_VISIBLE
        assert_eq!(
            popup_style(with_menu),
            0x9400_0000u32 as i32 as isize,
            "the system menu goes, WS_VISIBLE stays"
        );
        assert_eq!(
            popup_style(popup_style(created)),
            popup_style(created),
            "idempotent"
        );
        assert_eq!(
            popup_style(0),
            0x8000_0000u32 as i32 as isize,
            "no caption to clear: WS_POPUP alone"
        );
    }

    /// The style change takes effect only with a frame change, so the first
    /// `SetWindowPos` in `place` carries `SWP_FRAMECHANGED`; without it Windows
    /// keeps the captioned client until the next one.
    #[test]
    fn place_recomputes_the_frame() {
        let src = include_str!("dpi.rs");
        let body = src
            .split("    pub fn place(")
            .nth(1)
            .and_then(|b| b.split("\n    }\n").next())
            .unwrap();
        let first = body
            .split(concat!("SetWindow", "Pos("))
            .nth(1)
            .expect("the check no longer reads place");
        let args = first.split(';').next().unwrap();
        assert!(
            args.contains("SWP_FRAMECHANGED"),
            "place's first SetWindowPos({args})"
        );
    }

    /// A style written as `popup_style` gives (sign-extended)
    /// can read back zero-extended, so the read-back compares the 32 bits a
    /// style occupies.
    #[test]
    fn a_style_reads_back_the_same_either_extension() {
        let written = popup_style(0x04C0_0000);
        assert!(
            same_style(0x8400_0000u32 as isize, written),
            "zero-extended read of a sign-extended write"
        );
        assert!(same_style(written, written));
        assert!(!same_style(0x04C0_0000, written), "the caption still set");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_style_bits_are_win32s() {
        use windows::Win32::UI::WindowsAndMessaging::{WS_CAPTION, WS_POPUP, WS_SYSMENU};
        assert_eq!(STYLE_CLEARED, (WS_CAPTION | WS_SYSMENU).0);
        assert_eq!(STYLE_SET, WS_POPUP.0);
    }

    #[test]
    fn display_ids_refuse_a_name_they_cannot_read_or_a_repeat() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            display_ids(&names(&[r"\\.\DISPLAY1", r"\\.\DISPLAY3"])),
            Ok(vec![1, 3])
        );
        let unreadable = display_ids(&names(&[r"\\.\DISPLAY1", r"\\.\WEIRD"]));
        assert!(
            unreadable.as_ref().is_err_and(|e| e.contains("WEIRD")),
            "{unreadable:?}"
        );
        let twice = display_ids(&names(&[r"\\.\DISPLAY2", r"\\.\DISPLAY2"]));
        assert!(
            twice.as_ref().is_err_and(|e| e.contains("twice")),
            "{twice:?}"
        );
    }
}

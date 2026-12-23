//! The overlay panel's overrides on Windows, applied per instance to GPUI
//! `WindowKind::PopUp` windows the overlay opens, and nothing else; and a
//! read-back of what they left.
//!
//! GPUI opens a PopUp with `WS_EX_TOOLWINDOW | WS_EX_TOPMOST` and no
//! `WS_EX_NOACTIVATE` (gpui_platform_windows 0.3.0 `window.rs:501-524`), and
//! answers `WM_MOUSEACTIVATE` with `MA_ACTIVATE` (`events.rs:97`): a click
//! would activate the panel and take the foreground from the app in front.
//! Orthant's panels have neither (`windows_overlay_set.cpp:329, 382`).

use crate::platform::{Rect, Workaround};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindowLongPtrW, HTCLIENT, IsWindowVisible,
    SendMessageW, SetWindowLongPtrW, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WS_EX_NOACTIVATE,
};

pub use super::register::*;

/// The HWND behind a GPUI window, through the `HasWindowHandle` GPUI
/// implements (its inherent `window_handle` is GPUI's own handle).
pub fn hwnd_of(window: &gpui::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Applies the focus overrides and the frameless style to one panel,
/// `no-activate-style` first, and returns them. None with `--no-overrides`.
pub fn configure(hwnd: HWND, flags: &crate::flags::Flags) -> Result<Vec<Workaround>, String> {
    if flags.no_overrides {
        return Ok(Vec::new());
    }
    let mut applied = Vec::new();
    // SAFETY: the panel's own live HWND, on this thread.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_NOACTIVATE.0 as isize);
        if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_NOACTIVATE.0 as isize == 0 {
            return Err("panel refused WS_EX_NOACTIVATE".into());
        }
    }
    applied.push(NO_ACTIVATE_STYLE);
    // Orthant's frameless WS_POPUP for GPUI's captioned PopUp, so the client
    // is the window rect `dpi::place` puts on the work area; the placement's
    // SWP_FRAMECHANGED makes Windows recompute the frame.
    // SAFETY: as above.
    let styled = unsafe {
        let want = super::dpi::popup_style(GetWindowLongPtrW(hwnd, GWL_STYLE));
        SetWindowLongPtrW(hwnd, GWL_STYLE, want);
        super::dpi::same_style(GetWindowLongPtrW(hwnd, GWL_STYLE), want)
    };
    if !styled {
        return Err("panel refused WS_POPUP".into());
    }
    applied.push(POPUP_STYLE);
    if !super::subclass::install(hwnd) {
        return Err("panel subclass installation failed".into());
    }
    applied.extend([MOUSE_ACTIVATE_SUBCLASS, REFIT_AFTER_DPI_CHANGE]);
    Ok(applied)
}

/// What a panel is, read back from Windows (and its scale from GPUI).
#[derive(Clone, Debug)]
pub struct Facts {
    pub class: String,
    pub frame: Option<Rect>,
    pub ex_style: isize,
    pub no_activate: bool,
    pub subclass: bool,
    /// The panel's own answer to a `WM_MOUSEACTIVATE` for a left click: 1 is
    /// `MA_ACTIVATE`, 3 `MA_NOACTIVATE`.
    pub mouse_activate: isize,
    pub dpi: u32,
    pub monitor_dpi: u32,
    pub visible: bool,
}

pub fn facts(hwnd: HWND) -> Facts {
    let mut name = [0u16; 64];
    // SAFETY: queries on a live HWND of this thread. The WM_MOUSEACTIVATE
    // carries no pointer and only reads the answer: activation is the
    // system's, after a real click, never a sent message's.
    unsafe {
        let len = GetClassNameW(hwnd, &mut name).max(0) as usize;
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let lparam = LPARAM(((WM_LBUTTONDOWN as isize) << 16) | HTCLIENT as isize);
        let answer = SendMessageW(
            hwnd,
            WM_MOUSEACTIVATE,
            Some(WPARAM(hwnd.0 as usize)),
            Some(lparam),
        )
        .0;
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        Facts {
            class: String::from_utf16_lossy(&name[..len]),
            frame: super::dpi::window_rect(hwnd),
            ex_style: ex,
            no_activate: ex & WS_EX_NOACTIVATE.0 as isize != 0,
            subclass: super::subclass::installed(hwnd),
            mouse_activate: answer,
            dpi: super::dpi::window_dpi(hwnd),
            monitor_dpi: super::dpi::monitor_dpi(monitor),
            visible: IsWindowVisible(hwnd).as_bool(),
        }
    }
}

pub use win32::{hide, reveal, show};

/// The raw-handle calls of the register's `resident-hide` and `resident-show`
/// (class A): public Win32 and DWM calls on the HWND GPUI exposes through
/// `HasWindowHandle`, on overlay panels only.
mod win32 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowPos, ShowWindow,
    };
    use windows::core::BOOL;

    fn cloak(hwnd: HWND, on: bool) -> windows::core::Result<()> {
        let value = BOOL::from(on);
        // SAFETY: a BOOL of this function's own, its size given, on a live HWND.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                (&value as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
        }
    }

    /// `resident-hide`: cloaked, so the frame it holds is never seen again,
    /// then hidden. False, with the panel left as it was, when DWM refused the
    /// cloak: a panel that would show its last session's frame is not kept.
    pub fn hide(hwnd: HWND) -> bool {
        if cloak(hwnd, true).is_err() {
            return false;
        }
        // SAFETY: the panel's own HWND, on this thread.
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        true
    }

    /// `resident-show`: on top of the topmost band, neither moved nor sized,
    /// then shown without activation, still cloaked until [`reveal`].
    pub fn show(hwnd: HWND) -> Result<(), String> {
        // SAFETY: the panel's own HWND and plain values.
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
        }
        .map_err(|e| format!("SetWindowPos: {e}"))?;
        // SAFETY: as above.
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(())
    }

    /// Lifts the cloak once GPUI has presented the panel's first frame since
    /// [`show`]. A panel hidden again before that stays cloaked.
    pub fn reveal(window: &gpui::Window) -> Result<(), String> {
        let hwnd = super::hwnd_of(window).ok_or("no HWND behind the resident panel")?;
        // SAFETY: the current view's live window, on the owning thread.
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return Err("resident panel hidden before reveal".into());
        }
        cloak(hwnd, false).map_err(|error| format!("DWM refused resident reveal: {error}"))
    }
}

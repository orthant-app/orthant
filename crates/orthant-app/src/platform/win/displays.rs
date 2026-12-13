//! Display changes on Windows, read as Orthant's runner reads them: its main
//! window ends any session on `WM_DISPLAYCHANGE` (a monitor came, went, or
//! changed mode or scale) and on `WM_SETTINGCHANGE` with `SPI_SETWORKAREA` (a
//! work area moved, which also follows a scale change by about 200 ms with no
//! `WM_DISPLAYCHANGE`), in `windows/runner/flutter_window.cpp:281-294`, then
//! `OnDisplayChange` (`windows_overlay_set.cpp:771`). A panel's own
//! `WM_DPICHANGED` is the panel subclass's (`subclass.rs`).
//!
//! The app has no main window, and its hotkey window is message-only, which
//! no broadcast reaches. So [`DisplayWatch`] is a window of the app's own
//! for these two broadcasts: top-level, never shown, not GPUI's and not an
//! overlay panel, so it is no override of anything and is in every mode.
//!
//! The decision is plain data, compiled everywhere so its test runs on any
//! machine; the window is `cfg(windows)`.

/// `WM_SETTINGCHANGE` (WinUser.h).
pub const WM_SETTINGCHANGE: u32 = 0x001A;
/// `WM_DISPLAYCHANGE` (WinUser.h).
pub const WM_DISPLAYCHANGE: u32 = 0x007E;
/// `SPI_SETWORKAREA` (WinUser.h): `WM_SETTINGCHANGE`'s `wParam` when a work area moved.
pub const SPI_SETWORKAREA: usize = 0x002F;

/// The `reason=` of `displays: changed` for a message that ends a session, as
/// Orthant names it; None for any other message.
pub fn reason_for(msg: u32, wparam: usize) -> Option<&'static str> {
    match msg {
        WM_DISPLAYCHANGE => Some("WM_DISPLAYCHANGE"),
        WM_SETTINGCHANGE if wparam == SPI_SETWORKAREA => Some("SPI_SETWORKAREA"),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
pub use win32::DisplayWatch;

#[cfg(target_os = "windows")]
mod win32 {
    use super::super::event_window::EventWindow;
    use super::reason_for;
    use crate::platform::NativeEvent;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;

    type Events = async_channel::Sender<NativeEvent>;

    /// A hidden top-level window whose procedure turns the two display
    /// broadcasts into `NativeEvent::DisplaysChanged`, and decides nothing.
    pub struct DisplayWatch {
        _window: EventWindow,
    }

    /// # Safety
    /// Called by Windows with live message parameters for the owning thread.
    unsafe extern "system" fn watch_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if let Some(reason) = reason_for(msg, wparam.0) {
            EventWindow::send(hwnd, NativeEvent::DisplaysChanged { reason });
        }
        // Passed on whatever it was: the window takes nothing from anyone.
        // SAFETY: the message this window was sent.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    impl DisplayWatch {
        pub fn new(events: Events) -> Result<Self, String> {
            let class = w!("OrthantDisplays");
            // SAFETY: a class and a hidden window of the app's own; the
            // returned HWND is owned by EventWindow for this thread.
            unsafe {
                let hinstance =
                    GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(watch_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                // 0 when already registered (a second watch), which is fine.
                RegisterClassW(&wc);
                // Top-level (no parent), so broadcasts reach it; never shown,
                // never activated, never on the taskbar.
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    class,
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(hinstance.into()),
                    None,
                )
                .map_err(|e| format!("CreateWindowExW: {e}"))?;
                Ok(DisplayWatch {
                    _window: EventWindow::new(hwnd, events),
                })
            }
        }

        /// The window, for tests that send it messages.
        #[cfg(test)]
        pub fn hwnd(&self) -> HWND {
            self._window.handle()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_broadcasts_end_a_session_and_nothing_else_does() {
        assert_eq!(reason_for(WM_DISPLAYCHANGE, 0), Some("WM_DISPLAYCHANGE"));
        assert_eq!(
            reason_for(WM_DISPLAYCHANGE, 32),
            Some("WM_DISPLAYCHANGE"),
            "whatever the depth"
        );
        assert_eq!(
            reason_for(WM_SETTINGCHANGE, SPI_SETWORKAREA),
            Some("SPI_SETWORKAREA")
        );
        // Another setting (the theme's "ImmersiveColorSet" comes with 0).
        assert_eq!(reason_for(WM_SETTINGCHANGE, 0), None);
        assert_eq!(
            reason_for(WM_SETTINGCHANGE, 0x0014),
            None,
            "SPI_SETDESKWALLPAPER"
        );
        // WM_DPICHANGED (0x02E0) is a panel's, read by its subclass.
        assert_eq!(reason_for(0x02E0, 0), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_constants_are_windows_own() {
        use windows::Win32::UI::WindowsAndMessaging as wm;
        assert_eq!(WM_SETTINGCHANGE, wm::WM_SETTINGCHANGE);
        assert_eq!(WM_DISPLAYCHANGE, wm::WM_DISPLAYCHANGE);
        assert_eq!(SPI_SETWORKAREA as u32, wm::SPI_SETWORKAREA.0);
    }

    /// A real window of the watch's, sent the messages a broadcast delivers.
    /// Runs in the SSH session too: session 0 has windows, though no desktop.
    #[cfg(target_os = "windows")]
    #[test]
    fn the_watch_window_says_so_for_each_broadcast() {
        use crate::platform::NativeEvent;
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::SendMessageW;
        let (tx, rx) = async_channel::unbounded();
        let watch = DisplayWatch::new(tx).unwrap();
        let send = |msg: u32, wparam: usize| {
            // SAFETY: messages with no pointers in them, to a window of this thread.
            unsafe { SendMessageW(watch.hwnd(), msg, Some(WPARAM(wparam)), Some(LPARAM(0))) };
        };
        send(WM_DISPLAYCHANGE, 32);
        send(WM_SETTINGCHANGE, 0);
        send(WM_SETTINGCHANGE, SPI_SETWORKAREA);
        let reasons: Vec<&str> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|e| match e {
                NativeEvent::DisplaysChanged { reason } => reason,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(reasons, ["WM_DISPLAYCHANGE", "SPI_SETWORKAREA"]);
    }
}

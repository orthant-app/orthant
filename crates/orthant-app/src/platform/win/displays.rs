//! Display changes on Windows, read as Orthant's runner reads them: its main
//! window ends any session on `WM_DISPLAYCHANGE` (a monitor came, went, or
//! changed mode or scale) and on `WM_SETTINGCHANGE` with `SPI_SETWORKAREA` (a
//! work area moved, which also follows a scale change by about 200 ms with no
//! `WM_DISPLAYCHANGE`), in `windows/runner/flutter_window.cpp:281-294`, then
//! `OnDisplayChange` (`windows_overlay_set.cpp:771`). A panel's own
//! `WM_DPICHANGED` is the panel subclass's (`subclass.rs`).
//!
//! The settings window is created on demand. The hotkey window is message-only, which
//! no broadcast reaches. So [`DisplayWatch`] is a window of the app's own
//! for these broadcasts, the installer's quit request and second launches:
//! top-level, never shown, not GPUI's and not an
//! overlay panel, so it is no override of anything and is in every mode.
//! It also forwards any `WM_INPUTLANGCHANGE` it receives. A layout change in
//! another app can miss this window, so tray clicks refresh labels too.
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
    use crate::platform::{
        NativeEvent,
        single_instance::{WATCH_CLASS, reopen_message},
    };
    use orthant_core::identity::AppIdentity;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateWindowExW, DefWindowProcW, EndMenu, MSGFLT_ALLOW,
        RegisterClassW, RegisterWindowMessageW, WM_INPUTLANGCHANGE, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::HSTRING;

    type Events = async_channel::Sender<NativeEvent>;

    /// A hidden top-level window receiving display and quit broadcasts.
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
        if EventWindow::request_reopen(hwnd, msg) {
            return LRESULT(0);
        }
        if EventWindow::request_quit(hwnd, msg, || {
            // SAFETY: this watch and the tray menu share the UI thread.
            // EndMenu only dismisses the calling thread's active menu.
            let _ = unsafe { EndMenu() };
        }) {
            return LRESULT(0);
        }
        if msg == WM_INPUTLANGCHANGE {
            EventWindow::send(hwnd, NativeEvent::KeyboardLayoutChanged);
        } else if let Some(reason) = reason_for(msg, wparam.0) {
            EventWindow::send(hwnd, NativeEvent::DisplaysChanged { reason });
        }
        // Passed on whatever it was: the window takes nothing from anyone.
        // SAFETY: the message this window was sent.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    impl DisplayWatch {
        pub fn for_identity(events: Events, identity: &AppIdentity) -> Result<Self, String> {
            Self::create(
                events,
                WATCH_CLASS,
                identity.display_name,
                identity.win_quit_message,
            )
        }

        #[cfg(test)]
        pub fn new(events: Events, quit_message: &str) -> Result<Self, String> {
            Self::create(events, WATCH_CLASS, quit_message, quit_message)
        }

        pub(super) fn create(
            events: Events,
            class: &str,
            name: &str,
            quit_message: &str,
        ) -> Result<Self, String> {
            let class = HSTRING::from(class);
            // SAFETY: names are NUL-terminated and the hidden window is
            // owned by EventWindow on this thread, including on filter error.
            unsafe {
                let reopen_msg = reopen_message(name);
                if reopen_msg == 0 {
                    return Err(format!(
                        "RegisterWindowMessageW: {}",
                        windows::core::Error::from_thread()
                    ));
                }
                let quit_msg = RegisterWindowMessageW(&HSTRING::from(quit_message));
                if quit_msg == 0 {
                    return Err(format!(
                        "RegisterWindowMessageW: {}",
                        windows::core::Error::from_thread()
                    ));
                }
                let hinstance =
                    GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(watch_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: windows::core::PCWSTR(class.as_ptr()),
                    ..Default::default()
                };
                // 0 when already registered (a second watch), which is fine.
                RegisterClassW(&wc);
                // Top-level (no parent), so broadcasts reach it; never shown,
                // never activated, never on the taskbar.
                let hwnd = CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    &class,
                    &HSTRING::from(name),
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
                let window = EventWindow::with_messages(hwnd, events, quit_msg, reopen_msg);
                // An ordinary installer or second launch can reach an elevated agent.
                for message in [quit_msg, reopen_msg] {
                    ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None)
                        .map_err(|e| format!("ChangeWindowMessageFilterEx: {e}"))?;
                }
                Ok(DisplayWatch { _window: window })
            }
        }

        pub fn hwnd(&self) -> HWND {
            self._window.handle()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn the_second_copy_asks_only_its_own_kind() {
        use crate::platform::{NativeEvent, single_instance::ask_to_reopen};
        use orthant_core::identity::AppIdentity;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, RegisterWindowMessageW, SendMessageW,
        };
        use windows::core::HSTRING;

        let identity = AppIdentity {
            display_name: format!("OrthantWatchTest-{}", std::process::id()).leak(),
            ..AppIdentity::dev()
        };
        let (tx, rx) = async_channel::unbounded();
        let watch = DisplayWatch::for_identity(tx.clone(), &identity).unwrap();
        let other = DisplayWatch::new(tx.clone(), "OrthantWatchOtherQuit").unwrap();
        // This process owns the decoy. Its unique test title cannot match a running app.
        let legacy = DisplayWatch::create(
            tx,
            "FLUTTER_RUNNER_WIN32_WINDOW",
            identity.display_name,
            "OrthantTestLegacyQuit",
        )
        .unwrap();
        let mut lines = Vec::new();
        assert_eq!(
            crate::second_copy(&identity, &mut lines),
            std::process::ExitCode::SUCCESS
        );
        assert_eq!(lines, ["[orthant] instance: already-running"]);
        assert!(
            rx.is_empty(),
            "posting must not enter the watch synchronously"
        );
        // SAFETY: read only this thread's queue, dispatch only to our own watch.
        unsafe {
            let id = RegisterWindowMessageW(&HSTRING::from(format!(
                "{}ReopenRequest",
                identity.display_name
            )));
            assert_ne!(id, 0);
            let mut msg = MSG::default();
            assert!(PeekMessageW(&mut msg, None, id, id, PM_REMOVE).as_bool());
            assert_eq!(msg.hwnd, watch.hwnd());
            DispatchMessageW(&msg);
            assert!(matches!(rx.try_recv(), Ok(NativeEvent::Reopen)));
            assert!(!PeekMessageW(&mut msg, None, id, id, PM_REMOVE).as_bool());
            SendMessageW(other.hwnd(), id, None, None);
            assert!(rx.is_empty(), "wrong registered name");
            drop(watch);
            assert!(!ask_to_reopen(&identity));
            assert!(!PeekMessageW(&mut msg, Some(other.hwnd()), id, id, PM_REMOVE).as_bool());
            assert!(!PeekMessageW(&mut msg, Some(legacy.hwnd()), id, id, PM_REMOVE).as_bool());
        }
    }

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
        assert_eq!(0x0051, wm::WM_INPUTLANGCHANGE);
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
        let watch = DisplayWatch::new(tx, "OrthantDevQuitRequest").unwrap();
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

        send(0x0051, 0); // WM_INPUTLANGCHANGE
        assert!(matches!(
            rx.try_recv(),
            Ok(NativeEvent::KeyboardLayoutChanged)
        ));
        assert!(rx.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn only_the_matching_quit_ends_tracking_and_blocks_a_buffered_second_click() {
        use super::super::event_window::EventWindow;
        use crate::platform::NativeEvent;
        use std::cell::Cell;
        use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_NULL};
        use windows::core::w;

        let (tx, rx) = async_channel::unbounded();
        let watch = DisplayWatch::new(tx.clone(), "OrthantDevQuitRequest").unwrap();
        let hwnd = watch.hwnd();
        // SAFETY: a static, terminated message name.
        let quit = unsafe { RegisterWindowMessageW(w!("OrthantDevQuitRequest")) };
        assert_ne!(quit, 0);
        let ended = Cell::new(false);
        EventWindow::track_menu(Some(hwnd), || {
            for msg in [WM_NULL, WM_DISPLAYCHANGE, 0x0051, quit + 1] {
                assert!(!EventWindow::request_quit(hwnd, msg, || panic!(
                    "wrong message"
                )));
            }
            assert!(rx.is_empty());
            tx.try_send(NativeEvent::TrayClicked).unwrap();
            assert!(EventWindow::request_quit(hwnd, quit, || {
                assert_eq!(rx.len(), 2, "queue quit before dismissing the menu");
                ended.set(true);
            }));
        });
        assert!(ended.get(), "the active menu still blocks the event pump");
        assert!(matches!(rx.try_recv(), Ok(NativeEvent::TrayClicked)));
        EventWindow::track_menu(Some(hwnd), || panic!("opened over a pending quit"));
        assert!(matches!(rx.try_recv(), Ok(NativeEvent::QuitRequested)));
        assert!(rx.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_quit_before_tracking_skips_the_pending_click_only_for_this_watch() {
        use super::super::event_window::EventWindow;
        use crate::platform::NativeEvent;
        use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, SendMessageW};
        use windows::core::w;

        let (tx, rx) = async_channel::unbounded();
        let watch = DisplayWatch::new(tx.clone(), "OrthantDevQuitRequest").unwrap();
        let other = DisplayWatch::new(tx.clone(), "OrthantDevTestOtherRequest").unwrap();
        tx.try_send(NativeEvent::TrayClicked).unwrap();
        // SAFETY: static name, no message pointers, our own hidden window.
        unsafe {
            let quit = RegisterWindowMessageW(w!("OrthantDevQuitRequest"));
            assert_ne!(quit, 0);
            SendMessageW(watch.hwnd(), quit, None, None);
        }
        assert!(matches!(rx.try_recv(), Ok(NativeEvent::TrayClicked)));
        EventWindow::track_menu(Some(watch.hwnd()), || panic!("opened over a pending quit"));
        let mut shown = 0;
        for _ in 0..2 {
            EventWindow::track_menu(Some(other.hwnd()), || shown += 1);
        }
        assert_eq!(shown, 2);
        assert!(matches!(rx.try_recv(), Ok(NativeEvent::QuitRequested)));
        assert!(rx.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn only_the_configured_quit_message_reaches_each_watch() {
        use crate::platform::NativeEvent;
        use orthant_core::identity::AppIdentity;
        use windows::Win32::UI::WindowsAndMessaging::{
            RegisterWindowMessageW, SendMessageW, WM_NULL,
        };
        use windows::core::w;

        let (tx, rx) = async_channel::unbounded();
        let watch = DisplayWatch::new(tx.clone(), AppIdentity::dev().win_quit_message).unwrap();
        let other = DisplayWatch::new(tx, "OrthantDevTestOtherRequest").unwrap();
        // SAFETY: static terminated names, no pointers in the messages and
        // only this thread's two test windows as recipients.
        unsafe {
            let quit = RegisterWindowMessageW(w!("OrthantDevQuitRequest"));
            let second = RegisterWindowMessageW(w!("OrthantDevTestOtherRequest"));
            assert_ne!(quit, 0);
            assert_ne!(second, 0);
            SendMessageW(watch.hwnd(), WM_NULL, None, None);
            SendMessageW(watch.hwnd(), second, None, None);
            SendMessageW(other.hwnd(), quit, None, None);
            assert!(rx.is_empty());
            SendMessageW(watch.hwnd(), quit, None, None);
            assert!(matches!(rx.try_recv(), Ok(NativeEvent::QuitRequested)));
            SendMessageW(other.hwnd(), second, None, None);
            assert!(matches!(rx.try_recv(), Ok(NativeEvent::QuitRequested)));
            assert!(rx.is_empty());
        }
    }
}

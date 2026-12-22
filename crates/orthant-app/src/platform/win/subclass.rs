//! The overlay panel's HWND subclass (class B): it answers messages before
//! GPUI's window procedure does, on overlay panels only.
//!
//! - `WM_MOUSEACTIVATE`: GPUI answers `MA_ACTIVATE` for every window, on
//!   purpose, so a click handler never runs while another window is active
//!   (gpui_platform_windows 0.3.0 `events.rs:91-97`). A panel must never activate,
//!   so the subclass answers `MA_NOACTIVATE` and GPUI never sees the message,
//!   as Orthant's own panel class does (`windows_overlay_set.cpp:329`).
//! - `WM_DPICHANGED`: GPUI handles it first (its scale factor, then a move to
//!   the rect Windows suggests); the subclass then fits the panel back to its
//!   monitor's work area (`dpi::refit`), as Orthant's `OnPanelDpiChanged` does.
//!   Once the panel is placed ([`mark_placed`]), a DPI change is a live scale
//!   change, and like Orthant's `OnPanelDpiChanged` it ends the session ("A
//!   live session was laid out at the old scale"): the subclass sends
//!   `NativeEvent::DisplaysChanged`. The DPI change the placement itself
//!   raises (GPUI starts at CW_USEDEFAULT) comes before that mark,
//!   and ends nothing.
//! - `WM_MOVE`: until the panel is marked placed, held back from GPUI and
//!   replayed from the message loop. The moved callback runs synchronously
//!   while the app is borrowed, even though display changes are deferred.

use crate::platform::NativeEvent;
use orthant_core::win::held_move::{self, Move};
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Shell::{
    DefSubclassProc, GetWindowSubclass, RemoveWindowSubclass, SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MA_NOACTIVATE, PostMessageW, WM_DPICHANGED, WM_MOUSEACTIVATE, WM_MOVE, WM_NCDESTROY,
};

/// This subclass's id among any others on the window.
const ID: usize = 0x4F53_5031;

/// The `reason=` a panel's live scale change gives, Orthant's own name for it.
pub const DPI_CHANGED: &str = "WM_DPICHANGED";

thread_local! {
    /// Where a placed panel's DPI change is sent: the app's foreground task.
    static EVENTS: RefCell<Option<async_channel::Sender<NativeEvent>>> = const { RefCell::new(None) };
}

/// Sets where display changes the panels see are sent (None to stop).
pub fn set_events(events: Option<async_channel::Sender<NativeEvent>>) {
    EVENTS.with(|e| *e.borrow_mut() = events);
}

/// # Safety
/// Called by comctl32 in a live subclass chain. Forward the original parameters
/// to DefSubclassProc only for the duration of the callback.
unsafe extern "system" fn panel_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOVE => {
            let (action, held) = held_move::on_move(data);
            match action {
                Move::Pass => {}
                Move::Hold { post } => {
                    // The data is updated only once the post is in, so a failed
                    // post leaves the next move to post again.
                    if !post
                        // SAFETY: the replay carries no pointers and targets our own HWND.
                        || unsafe {
                            PostMessageW(Some(hwnd), held_move::REPLAY, WPARAM(0), LPARAM(0))
                        }
                        .is_ok()
                    {
                        // SAFETY: changing this subclass's reference data on its own window.
                        let _ = unsafe { SetWindowSubclass(hwnd, Some(panel_proc), ID, held) };
                    }
                    return LRESULT(0);
                }
            }
        }
        held_move::REPLAY => {
            // SAFETY: as above.
            let _ = unsafe {
                SetWindowSubclass(hwnd, Some(panel_proc), ID, held_move::on_replay(data))
            };
            // GPUI's WM_MOVE reads the client origin, in screen coordinates.
            let mut origin = POINT::default();
            // SAFETY: an in-out pointer to a local, on a live window.
            if unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool() {
                let lparam = LPARAM(held_move::move_lparam(origin.x, origin.y));
                // SAFETY: a WM_MOVE with no pointers, handed to the procedures below this one.
                unsafe { DefSubclassProc(hwnd, WM_MOVE, WPARAM(0), lparam) };
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            // SAFETY: the message this subclass was handed, passed on unchanged.
            let answer = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            super::dpi::refit(hwnd);
            if held_move::is_placed(data) {
                // try_borrow: a send re-entered from inside one is dropped
                // rather than panicking inside a window procedure.
                EVENTS.with(|e| {
                    if let Ok(events) = e.try_borrow()
                        && let Some(events) = events.as_ref()
                    {
                        let _ = events.try_send(NativeEvent::DisplaysChanged {
                            reason: DPI_CHANGED,
                        });
                    }
                });
            }
            return answer;
        }
        WM_NCDESTROY => {
            // SAFETY: removing this subclass from the window it is on.
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(panel_proc), ID) };
        }
        _ => {}
    }
    // SAFETY: as above.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Installs the subclass on `hwnd`. False if comctl32 refused.
pub fn install(hwnd: HWND) -> bool {
    // SAFETY: a live window of this thread, a static procedure, no data.
    unsafe { SetWindowSubclass(hwnd, Some(panel_proc), ID, 0) }.as_bool()
}

/// Whether the subclass is on `hwnd`.
pub fn installed(hwnd: HWND) -> bool {
    // SAFETY: a query; no data is read back.
    unsafe { GetWindowSubclass(hwnd, Some(panel_proc), ID, None) }.as_bool()
}

/// Marks the panel placed: from now on a DPI change ends the session, and a
/// move reaches GPUI at once. False when the subclass is not on `hwnd`
/// (`--no-overrides`, or comctl32 refused). `SetWindowSubclass` on a subclass
/// already installed only replaces its reference data; a replay already
/// posted stays owed.
pub fn mark_placed(hwnd: HWND) -> bool {
    let mut data = 0usize;
    // SAFETY: a query into a local.
    if !unsafe { GetWindowSubclass(hwnd, Some(panel_proc), ID, Some(&mut data)) }.as_bool() {
        return false;
    }
    // SAFETY: as `install`.
    unsafe { SetWindowSubclass(hwnd, Some(panel_proc), ID, held_move::mark_placed(data)) }.as_bool()
}

/// Whether the panel is marked placed.
#[cfg(test)]
pub fn placed(hwnd: HWND) -> bool {
    let mut data = 0usize;
    // SAFETY: a query into a local.
    unsafe { GetWindowSubclass(hwnd, Some(panel_proc), ID, Some(&mut data)) }.as_bool()
        && held_move::is_placed(data)
}

#[cfg(test)]
mod tests {
    //! These make plain windows and send them messages, so they run in the SSH
    //! session too (session 0 has windows, though no desktop to show them on).

    use super::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, HTCLIENT, MA_ACTIVATE, RegisterClassW,
        SendMessageW, WINDOW_EX_STYLE, WM_LBUTTONDOWN, WNDCLASSW, WS_POPUP,
    };
    use windows::core::w;

    thread_local! {
        /// The lParam of every WM_MOVE the window procedure saw, on this
        /// test's thread.
        static MOVES: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    }

    fn moves() -> Vec<isize> {
        MOVES.with(|m| m.borrow().clone())
    }

    /// A window procedure that answers as GPUI's does.
    /// # Safety
    /// Called by Windows with valid message parameters on the owning test thread.
    unsafe extern "system" fn gpui_like(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_ACTIVATE as isize);
        }
        if msg == windows::Win32::UI::WindowsAndMessaging::WM_MOVE {
            MOVES.with(|m| m.borrow_mut().push(l.0));
            return LRESULT(0);
        }
        // SAFETY: the message this window was sent.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    fn gpui_like_window() -> HWND {
        // SAFETY: a class and a hidden window of this test's own.
        unsafe {
            let hinstance = GetModuleHandleW(None).unwrap();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(gpui_like),
                hInstance: hinstance.into(),
                lpszClassName: w!("OrthantSubclassTest"),
                ..Default::default()
            };
            RegisterClassW(&wc);
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("OrthantSubclassTest"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .unwrap()
        }
    }

    fn mouse_activate(hwnd: HWND) -> isize {
        let lparam = LPARAM(((WM_LBUTTONDOWN as isize) << 16) | HTCLIENT as isize);
        // SAFETY: a message with no pointers in it, to a window of this thread.
        unsafe {
            SendMessageW(
                hwnd,
                WM_MOUSEACTIVATE,
                Some(WPARAM(hwnd.0 as usize)),
                Some(lparam),
            )
        }
        .0
    }

    fn dpi_changed(hwnd: HWND) {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED;
        // Windows' suggested rect, which GPUI's handler reads.
        let suggested = RECT {
            left: 0,
            top: 0,
            right: 10,
            bottom: 10,
        };
        // SAFETY: lparam points at a RECT that outlives the synchronous send.
        unsafe {
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                Some(WPARAM(144 | (144 << 16))),
                Some(LPARAM(&suggested as *const _ as isize)),
            )
        };
    }

    #[test]
    fn only_a_placed_panels_dpi_change_ends_the_session() {
        let (tx, rx) = async_channel::unbounded();
        set_events(Some(tx));
        let hwnd = gpui_like_window();
        assert!(!mark_placed(hwnd), "no subclass, nothing to mark");
        assert!(install(hwnd));
        assert!(!placed(hwnd));
        // The placement's own scale change: GPUI moved it, nothing ends.
        dpi_changed(hwnd);
        assert!(
            rx.try_recv().is_err(),
            "a DPI change while placing ends nothing"
        );
        assert!(mark_placed(hwnd));
        assert!(
            placed(hwnd) && installed(hwnd),
            "the mark keeps the subclass"
        );
        assert_eq!(
            mouse_activate(hwnd),
            MA_NOACTIVATE as isize,
            "and its answers"
        );
        dpi_changed(hwnd);
        match rx.try_recv() {
            Ok(NativeEvent::DisplaysChanged { reason }) => assert_eq!(reason, DPI_CHANGED),
            other => panic!("{other:?}"),
        }
        assert!(rx.try_recv().is_err());
        set_events(None);
        // SAFETY: the test's own window; WM_NCDESTROY removes the subclass.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    /// Moves `hwnd` as a placement does; DefWindowProc's WM_WINDOWPOSCHANGED
    /// sends the WM_MOVE through the subclass.
    fn move_to(hwnd: HWND, x: i32, y: i32) {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos};
        // SAFETY: the test's own window and plain values.
        unsafe { SetWindowPos(hwnd, None, x, y, 10, 10, SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
    }

    /// Dispatches what is posted to `hwnd`, as GPUI's message loop does.
    fn pump(hwnd: HWND) {
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        };
        let mut msg = MSG::default();
        // SAFETY: an out-pointer to a local; messages for the test's window.
        while unsafe { PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: a message just taken from this thread's queue.
            unsafe { DispatchMessageW(&msg) };
        }
    }

    #[test]
    fn a_move_while_placing_reaches_the_window_only_from_the_message_loop() {
        use orthant_core::win::held_move::move_lparam;
        let hwnd = gpui_like_window();
        assert!(install(hwnd));
        MOVES.with(|m| m.borrow_mut().clear());
        move_to(hwnd, 40, 30);
        move_to(hwnd, -2704, 60);
        assert_eq!(
            moves(),
            Vec::<isize>::new(),
            "held from the window while the panel is placed"
        );
        pump(hwnd);
        assert_eq!(
            moves(),
            [move_lparam(-2704, 60)],
            "one replay, at the current origin, from the loop"
        );
        assert!(mark_placed(hwnd));
        move_to(hwnd, 70, 80);
        assert_eq!(
            moves(),
            [move_lparam(-2704, 60), move_lparam(70, 80)],
            "a placed panel's move passes at once"
        );
        pump(hwnd);
        assert_eq!(moves().len(), 2, "and posts nothing");
        // SAFETY: the test's own window; WM_NCDESTROY removes the subclass.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }

    #[test]
    fn the_subclass_answers_no_activate_before_the_window_does() {
        let hwnd = gpui_like_window();
        assert_eq!(
            mouse_activate(hwnd),
            MA_ACTIVATE as isize,
            "the control: the window's own answer"
        );
        assert!(!installed(hwnd));
        assert!(install(hwnd));
        assert!(installed(hwnd));
        assert_eq!(mouse_activate(hwnd), MA_NOACTIVATE as isize);
        // SAFETY: the test's own window; WM_NCDESTROY removes the subclass.
        unsafe { DestroyWindow(hwnd) }.unwrap();
    }
}

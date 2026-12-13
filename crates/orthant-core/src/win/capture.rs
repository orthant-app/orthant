//! Capture on Windows, decided over the [`Desktop`] trait: 1.2.0's
//! `decideCapture` (`lib/core/windows_capture.dart`), its foreground branch
//! only. There is no walk beneath the foreground: a summon with the taskbar,
//! the desktop or this app's own window in front captures nothing.
//!
//! Nothing here sends a window a message: [`Desktop::facts`] reads
//! window-manager state and DWM's, so a hung window cannot hang a summon.
//! `win32.rs` is the real desktop; the tests use a fake.

use super::foreground;
use crate::geometry::WinRect;
use crate::platform::DisplayInfo;
use crate::session::DisplayId;
use crate::target::{CaptureRefusal, Captured, display_of};
use std::fmt;

/// The native window handle captured at summon time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub isize);

/// A rectangle in physical pixels with Win32 `RECT` semantics: `right` and
/// `bottom` are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PxRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> PxRect {
        PxRect {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    /// In the seam's units: physical pixels on Windows.
    pub fn to_win_rect(self) -> WinRect {
        WinRect::new(
            f64::from(self.left),
            f64::from(self.top),
            f64::from(self.width()),
            f64::from(self.height()),
        )
    }
}

/// No spaces, so a trace's `key=value` tokens stay one token each.
impl fmt::Display for PxRect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{},{},{},{}]",
            self.left, self.top, self.right, self.bottom
        )
    }
}

/// What capture and placement need to know about one top-level window, every
/// field read without sending it a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowFacts {
    pub hwnd: WindowId,
    pub pid: u32,
    pub class_name: String,
    pub visible: bool,
    /// `DWMWA_CLOAKED`: on another virtual desktop, a suspended UWP host, or a
    /// shell surface "shown" but not on screen.
    pub cloaked: bool,
    pub iconic: bool,
    /// `IsZoomed`: maximized.
    pub zoomed: bool,
    /// `DWMWA_EXTENDED_FRAME_BOUNDS`, the frame the user sees; None when DWM
    /// will not describe it.
    pub frame: Option<PxRect>,
}

/// The part of the desktop capture reads.
pub trait Desktop {
    fn own_pid(&self) -> u32;
    /// `GetForegroundWindow`; 0 when there is none, as during an activation
    /// change.
    fn foreground(&self) -> WindowId;
    fn facts(&self, hwnd: WindowId) -> WindowFacts;
    /// The executable's file stem, or None when the process cannot be opened.
    fn process_name(&self, pid: u32) -> Option<String>;
}

/// Whether the app may move `w` (`isPlaceable`): another process's window, on
/// screen, not minimized, not the desktop, the taskbar or a shell surface, and
/// with a frame DWM will describe. A minimized window is refused rather than
/// restored: placing it would do nothing or un-minimize it. The classes are
/// 1.2.0's three sets and the click-away's shell surfaces, which add Alt+Tab's
/// `ForegroundStaging` and Task View.
pub fn is_placeable(w: &WindowFacts, own_pid: u32) -> bool {
    w.pid != own_pid
        && w.visible
        && !w.cloaked
        && !w.iconic
        && !foreground::is_unplaceable_class(&w.class_name)
        && !foreground::is_shell_surface(&w.class_name)
        && w.frame.is_some_and(|f| !f.is_empty())
}

/// The window a summon captures (`decideCapture`'s foreground branch): the
/// window in front, or a refusal saying why not. Only the foreground window's
/// facts are read.
pub fn decide_capture(desktop: &impl Desktop) -> Result<WindowFacts, CaptureRefusal> {
    let own_pid = desktop.own_pid();
    let fg = desktop.foreground();
    if fg == WindowId(0) {
        return Err(CaptureRefusal::NoWindow);
    }
    let front = desktop.facts(fg);
    if front.pid == own_pid {
        return Err(CaptureRefusal::OwnProcess);
    }
    // A maximized window's invisible border is not a restored one's, and
    // restoring it first is not this app's (1.2.0's placement step 2).
    if front.zoomed {
        return Err(CaptureRefusal::Unsupported("maximized"));
    }
    if !is_placeable(&front, own_pid) {
        return Err(CaptureRefusal::Unsupported("not-placeable"));
    }
    Ok(front)
}

/// A captured window: its handle, and the process and class it had at
/// capture, which placement checks before it writes anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinTarget {
    pub hwnd: WindowId,
    pub pid: u32,
    pub class_name: String,
}

/// The whole capture: [`decide_capture`], the window's app name (its
/// process's, else its class), its frame, and its display: `monitor_of`'s id
/// for the window when the summon's list holds it, else the display holding
/// its centre ([`display_of`]).
pub fn capture(
    desktop: &impl Desktop,
    displays: &[DisplayInfo],
    monitor_of: impl FnOnce(WindowId) -> Option<u32>,
) -> Result<Captured<WinTarget>, CaptureRefusal> {
    let w = decide_capture(desktop)?;
    // A placeable window has a frame.
    let frame = w
        .frame
        .ok_or(CaptureRefusal::FrameUnreadable)?
        .to_win_rect();
    let display = monitor_of(w.hwnd)
        .map(DisplayId)
        .filter(|id| displays.iter().any(|d| d.id == *id))
        .or_else(|| display_of(frame, displays))
        // None only for an empty list, which the controller never captures with.
        .ok_or(CaptureRefusal::Unsupported("no-display"))?;
    // An elevated process refuses to be opened: its window is still
    // captured, under its class, so its placement can say why it is refused.
    let app_name = desktop
        .process_name(w.pid)
        .unwrap_or_else(|| w.class_name.clone());
    Ok(Captured {
        target: WinTarget {
            hwnd: w.hwnd,
            pid: w.pid,
            class_name: w.class_name,
        },
        app_name,
        pid: w.pid,
        frame,
        display,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Rect;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const OWN: u32 = 1;

    /// A placeable 800x600 Notepad of another process, unless a test says
    /// otherwise (`windowFacts`).
    fn window(hwnd: WindowId) -> WindowFacts {
        WindowFacts {
            hwnd,
            pid: 200,
            class_name: "Notepad".into(),
            visible: true,
            cloaked: false,
            iconic: false,
            zoomed: false,
            frame: Some(PxRect::new(0, 0, 800, 600)),
        }
    }

    fn with(hwnd: WindowId, f: impl FnOnce(&mut WindowFacts)) -> WindowFacts {
        let mut w = window(hwnd);
        f(&mut w);
        w
    }

    /// A desktop as data (`FakeDesktop`), recording which handles it was
    /// asked about.
    struct FakeDesktop {
        foreground: WindowId,
        windows: Vec<WindowFacts>,
        names: HashMap<u32, String>,
        asked: RefCell<Vec<WindowId>>,
        named: RefCell<Vec<u32>>,
    }

    fn desktop(windows: Vec<WindowFacts>, foreground: WindowId) -> FakeDesktop {
        FakeDesktop {
            foreground,
            windows,
            names: HashMap::from([(200, "notepad".to_string())]),
            asked: RefCell::new(vec![]),
            named: RefCell::new(vec![]),
        }
    }

    impl Desktop for FakeDesktop {
        fn own_pid(&self) -> u32 {
            OWN
        }
        fn foreground(&self) -> WindowId {
            self.foreground
        }
        fn facts(&self, hwnd: WindowId) -> WindowFacts {
            self.asked.borrow_mut().push(hwnd);
            // What Win32 says of a window that is not there.
            self.windows
                .iter()
                .find(|w| w.hwnd == hwnd)
                .cloned()
                .unwrap_or(WindowFacts {
                    pid: 0,
                    visible: false,
                    frame: None,
                    ..window(hwnd)
                })
        }
        fn process_name(&self, pid: u32) -> Option<String> {
            self.named.borrow_mut().push(pid);
            self.names.get(&pid).cloned()
        }
    }

    fn display(id: u32, x: f64, w: f64) -> DisplayInfo {
        let r = Rect {
            x,
            y: 0.0,
            w,
            h: 1080.0,
        };
        DisplayInfo {
            id: DisplayId(id),
            frame: r,
            visible: r,
            scale: 1.0,
        }
    }

    // isPlaceable

    #[test]
    fn a_placeable_window_is_another_processs_on_screen_with_a_frame() {
        assert!(is_placeable(&window(WindowId(10)), OWN));
        assert!(
            !is_placeable(&with(WindowId(10), |w| w.pid = OWN), OWN),
            "this process's own"
        );
        assert!(
            !is_placeable(&with(WindowId(10), |w| w.visible = false), OWN),
            "not visible"
        );
        assert!(
            !is_placeable(&with(WindowId(10), |w| w.cloaked = true), OWN),
            "cloaked"
        );
        assert!(
            !is_placeable(&with(WindowId(10), |w| w.iconic = true), OWN),
            "minimized"
        );
        assert!(
            !is_placeable(&with(WindowId(10), |w| w.frame = None), OWN),
            "no frame from DWM"
        );
        assert!(
            !is_placeable(
                &with(WindowId(10), |w| w.frame = Some(PxRect::new(5, 5, 5, 400))),
                OWN
            ),
            "an empty frame"
        );
        assert!(
            !is_placeable(
                &with(WindowId(10), |w| w.frame = Some(PxRect::new(5, 5, 400, 5))),
                OWN
            ),
            "an empty frame"
        );
    }

    // decideCapture, the foreground branch

    #[test]
    fn a_placeable_foreground_window_is_captured_as_is() {
        let d = desktop(vec![window(WindowId(10))], WindowId(10));
        assert_eq!(decide_capture(&d), Ok(window(WindowId(10))));
        assert_eq!(
            *d.asked.borrow(),
            [WindowId(10)],
            "the foreground window only: no walk"
        );
    }

    #[test]
    fn the_desktop_is_never_captured_and_nothing_beneath_it_is_tried() {
        // macOS captured an empty Desktop as a window once (M5); the grid
        // then appeared over nothing.
        for class in ["WorkerW", "Progman"] {
            let d = desktop(
                vec![
                    with(WindowId(5), |w| w.class_name = class.into()),
                    window(WindowId(10)),
                ],
                WindowId(5),
            );
            assert_eq!(
                decide_capture(&d),
                Err(CaptureRefusal::Unsupported("not-placeable")),
                "{class}"
            );
            assert_eq!(
                *d.asked.borrow(),
                [WindowId(5)],
                "{class}: nothing beneath is read"
            );
        }
    }

    #[test]
    fn a_minimized_foreground_window_is_not_captured() {
        let d = desktop(vec![with(WindowId(10), |w| w.iconic = true)], WindowId(10));
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
    }

    #[test]
    fn a_cloaked_or_invisible_foreground_window_is_not_captured() {
        let d = desktop(vec![with(WindowId(10), |w| w.cloaked = true)], WindowId(10));
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
        let d = desktop(
            vec![with(WindowId(10), |w| w.visible = false)],
            WindowId(10),
        );
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
    }

    #[test]
    fn a_shell_surface_or_the_tray_in_front_is_not_captured() {
        // Start, Alt+Tab, a menu, the taskbar and its overflow: Orthant's
        // class sets, and the click-away's shell surfaces too.
        for class in foreground::NOT_PLACEABLE_CLASSES
            .iter()
            .chain(foreground::SHELL_SURFACES.iter())
        {
            let d = desktop(
                vec![with(WindowId(10), |w| w.class_name = (*class).into())],
                WindowId(10),
            );
            assert_eq!(
                decide_capture(&d),
                Err(CaptureRefusal::Unsupported("not-placeable")),
                "{class}"
            );
        }
    }

    #[test]
    fn a_foreground_window_dwm_will_not_describe_is_not_captured() {
        // An unreadable frame is not a frame at the origin: a zero rect sits
        // there, so it would pass the origin check for a target at the origin.
        let d = desktop(vec![with(WindowId(10), |w| w.frame = None)], WindowId(10));
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
        let d = desktop(
            vec![with(WindowId(10), |w| {
                w.frame = Some(PxRect::new(5, 5, 5, 400))
            })],
            WindowId(10),
        );
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
    }

    #[test]
    fn with_no_foreground_window_nothing_is_captured() {
        let d = desktop(vec![window(WindowId(10))], WindowId(0));
        assert_eq!(decide_capture(&d), Err(CaptureRefusal::NoWindow));
        assert!(d.asked.borrow().is_empty(), "no walk for a window beneath");
    }

    #[test]
    fn the_class_name_sets_hold_the_names_windows_uses_spelled_out() {
        // The tests above loop over the constants, so a deleted or misspelled
        // entry would leave them green; these literals would not.
        for class in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "NotifyIconOverflowWindow",
            "TopLevelWindowForOverflowXamlIsland",
            "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow",
            "#32768",
        ] {
            assert!(
                foreground::NOT_PLACEABLE_CLASSES.contains(&class),
                "{class}"
            );
            assert!(
                !is_placeable(&with(WindowId(10), |w| w.class_name = class.into()), OWN),
                "{class}"
            );
        }
    }

    #[test]
    fn a_maximized_foreground_window_is_refused() {
        let d = desktop(vec![with(WindowId(10), |w| w.zoomed = true)], WindowId(10));
        assert_eq!(
            decide_capture(&d),
            Err(CaptureRefusal::Unsupported("maximized"))
        );
        assert!(
            is_placeable(&with(WindowId(10), |w| w.zoomed = true), OWN),
            "placeable, but refused as maximized"
        );
    }

    #[test]
    fn the_foreground_being_this_process_captures_nothing() {
        // Visible or hidden, minimized or not: 1.2.0 walked beneath its own
        // window from here; this app captures nothing.
        for own in [
            with(WindowId(2), |w| w.pid = OWN),
            with(WindowId(2), |w| (w.pid, w.visible) = (OWN, false)),
        ] {
            let d = desktop(vec![own, window(WindowId(10))], WindowId(2));
            assert_eq!(decide_capture(&d), Err(CaptureRefusal::OwnProcess));
            assert_eq!(*d.asked.borrow(), [WindowId(2)], "nothing beneath is read");
        }
    }

    #[test]
    fn a_window_whose_process_cannot_be_named_is_still_captured() {
        // An elevated process refuses to be opened: the capture goes on, so
        // the placement can say `Refused elevated`, and the app's name is the
        // window's class.
        let mut d = desktop(vec![window(WindowId(10))], WindowId(10));
        d.names.clear();
        let c = capture(&d, &[display(1, 0.0, 1920.0)], |_| Some(1)).expect("captured");
        assert_eq!(c.app_name, "Notepad");
        assert_eq!(*d.named.borrow(), [200]);
        // Named, the process's name.
        let d = desktop(vec![window(WindowId(10))], WindowId(10));
        assert_eq!(
            capture(&d, &[display(1, 0.0, 1920.0)], |_| Some(1))
                .expect("captured")
                .app_name,
            "notepad"
        );
    }

    #[test]
    fn a_capture_holds_the_window_its_process_class_frame_and_display() {
        let w = with(WindowId(10), |w| {
            w.frame = Some(PxRect::new(2000, 100, 2800, 700))
        });
        let displays = [display(1, 0.0, 1920.0), display(3, 1920.0, 2560.0)];
        let d = desktop(vec![w], WindowId(10));
        let mut asked = None;
        let c = capture(&d, &displays, |hwnd| {
            asked = Some(hwnd);
            Some(3)
        })
        .expect("captured");
        assert_eq!(
            asked,
            Some(WindowId(10)),
            "the monitor of the captured window"
        );
        assert_eq!(
            c.target,
            WinTarget {
                hwnd: WindowId(10),
                pid: 200,
                class_name: "Notepad".into()
            }
        );
        assert_eq!(c.pid, 200);
        assert_eq!(
            c.frame,
            WinRect::new(2000.0, 100.0, 800.0, 600.0),
            "DWM's frame, in physical pixels"
        );
        assert_eq!(c.display, DisplayId(3));
        // The monitor's id, not the centre's display: a window across both,
        // its centre on the first, on the monitor Windows says.
        let d = desktop(
            vec![with(WindowId(10), |w| {
                w.frame = Some(PxRect::new(1000, 0, 2400, 600))
            })],
            WindowId(10),
        );
        assert_eq!(
            capture(&d, &displays, |_| Some(3))
                .expect("captured")
                .display,
            DisplayId(3)
        );
        // A monitor the summon's list does not hold, or none: the display
        // holding the window's centre.
        assert_eq!(
            capture(&d, &displays, |_| Some(9))
                .expect("captured")
                .display,
            DisplayId(1)
        );
        assert_eq!(
            capture(&d, &displays, |_| None).expect("captured").display,
            DisplayId(1)
        );
    }
}

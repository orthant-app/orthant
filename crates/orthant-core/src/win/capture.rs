//! Windows capture over the [`Desktop`] trait. [`decide_capture`] follows
//! 1.2.0's tray and foreground rules (`lib/core/windows_capture.dart`).
//! [`decide_foreground_capture`] never walks beneath the foreground.
//!
//! The decision reads window-manager and DWM state without sending a
//! message to the target. Reactivation is a separate best-effort step.

use super::foreground;
use crate::geometry::WinRect;
use crate::log::Sink;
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
    pub tool_window: bool,
    pub topmost: bool,
    /// Window styles indicate a frame, independently of the DWM bounds.
    pub framed: bool,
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
    /// Top-level windows from highest to lowest, including the foreground.
    fn z_order(&self) -> Vec<WindowId> {
        Vec::new()
    }
    fn set_foreground(&self, _hwnd: WindowId) -> bool {
        false
    }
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
pub fn decide_foreground_capture(desktop: &impl Desktop) -> Result<WindowFacts, CaptureRefusal> {
    let own_pid = desktop.own_pid();
    let fg = desktop.foreground();
    if fg == WindowId(0) {
        return Err(CaptureRefusal::NoWindow);
    }
    let front = desktop.facts(fg);
    if front.pid == own_pid {
        return Err(CaptureRefusal::OwnProcess);
    }
    if !is_placeable(&front, own_pid) {
        return Err(CaptureRefusal::Unsupported("not-placeable"));
    }
    Ok(front)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureBranch {
    Foreground,
    Beneath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureOutcome {
    pub window: WindowFacts,
    pub branch: CaptureBranch,
    pub reactivate: bool,
    pub reason: &'static str,
}

pub fn decide_capture(desktop: &impl Desktop) -> Result<CaptureOutcome, CaptureRefusal> {
    let own_pid = desktop.own_pid();
    let fg = desktop.foreground();
    let (reactivate, reason) = if fg == WindowId(0) {
        (true, "no-foreground")
    } else {
        let front = desktop.facts(fg);
        if front.pid == own_pid {
            if front.visible && !front.iconic {
                (false, "orthant-window-in-front")
            } else {
                (true, "orthant-hidden-window")
            }
        } else if foreground::is_tray_class(&front.class_name) {
            (true, "tray-holds-foreground")
        } else if is_placeable(&front, own_pid) {
            return Ok(CaptureOutcome {
                window: front,
                branch: CaptureBranch::Foreground,
                reactivate: false,
                reason: "foreground-placeable",
            });
        } else {
            return Err(CaptureRefusal::Unsupported("not-placeable"));
        }
    };
    Ok(CaptureOutcome {
        window: beneath(desktop, fg, own_pid).ok_or(CaptureRefusal::NoWindow)?,
        branch: CaptureBranch::Beneath,
        reactivate,
        reason,
    })
}

/// A pinned window can be above the user's app even when inactive. Keep
/// the first as a fallback, stopping at the first ordinary framed app.
fn beneath(desktop: &impl Desktop, fg: WindowId, own_pid: u32) -> Option<WindowFacts> {
    let mut pinned = None;
    for hwnd in desktop.z_order() {
        if hwnd == fg {
            continue;
        }
        let w = desktop.facts(hwnd);
        if w.tool_window || !w.framed || !is_placeable(&w, own_pid) {
            continue;
        }
        if !w.topmost {
            return Some(w);
        }
        pinned.get_or_insert(w);
    }
    pinned
}

/// A captured window: its handle, and the process and class it had at
/// capture, which placement checks before it writes anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WinTarget {
    pub hwnd: WindowId,
    pub pid: u32,
    pub class_name: String,
}

pub fn capture_with_beneath(
    desktop: &impl Desktop,
    displays: &[DisplayInfo],
    monitor_of: impl FnOnce(WindowId) -> Option<u32>,
    sink: &mut dyn Sink,
) -> Result<Captured<WinTarget>, CaptureRefusal> {
    let outcome = decide_capture(desktop).inspect_err(|refusal| {
        let reason = match refusal {
            CaptureRefusal::NoWindow => "nothing-placeable-beneath",
            _ => "foreground-not-placeable",
        };
        sink.line(
            "capture:",
            &[("branch", "none".into()), ("reason", reason.into())],
        );
    })?;
    let branch = match outcome.branch {
        CaptureBranch::Foreground => "foreground",
        CaptureBranch::Beneath => "beneath",
    };
    let (captured, frame) = capture_window(desktop, outcome.window, displays, monitor_of)?;
    let target = &captured.target;
    let reactivated = if !outcome.reactivate {
        "no"
    } else if desktop.set_foreground(target.hwnd) {
        "yes"
    } else {
        "refused"
    };
    sink.line(
        "capture:",
        &[
            ("branch", branch.into()),
            ("hwnd", format!("{:#x}", target.hwnd.0)),
            ("class", target.class_name.clone()),
            ("pid", target.pid.to_string()),
            ("frame", frame.to_string()),
            ("reactivated", reactivated.into()),
            ("reason", outcome.reason.into()),
        ],
    );
    Ok(captured)
}

/// The whole capture: [`decide_foreground_capture`], the window's app name (its
/// process's, else its class), its frame, and its display: `monitor_of`'s id
/// for the window when the summon's list holds it, else the display holding
/// its centre ([`display_of`]).
pub fn capture(
    desktop: &impl Desktop,
    displays: &[DisplayInfo],
    monitor_of: impl FnOnce(WindowId) -> Option<u32>,
) -> Result<Captured<WinTarget>, CaptureRefusal> {
    let w = decide_foreground_capture(desktop)?;
    capture_window(desktop, w, displays, monitor_of).map(|(captured, _)| captured)
}

/// Retain the original DWM edges for the Windows capture trace.
fn capture_window(
    desktop: &impl Desktop,
    w: WindowFacts,
    displays: &[DisplayInfo],
    monitor_of: impl FnOnce(WindowId) -> Option<u32>,
) -> Result<(Captured<WinTarget>, PxRect), CaptureRefusal> {
    let bounds = w.frame.ok_or(CaptureRefusal::FrameUnreadable)?;
    let frame = bounds.to_win_rect();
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
    Ok((
        Captured {
            target: WinTarget {
                hwnd: w.hwnd,
                pid: w.pid,
                class_name: w.class_name,
            },
            app_name,
            pid: w.pid,
            frame,
            display,
        },
        bounds,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Rect;
    use std::cell::{Cell, RefCell};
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
            tool_window: false,
            topmost: false,
            framed: true,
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
        walked: Cell<bool>,
        activations: RefCell<Vec<WindowId>>,
        allows_foreground: bool,
    }

    fn desktop(windows: Vec<WindowFacts>, foreground: WindowId) -> FakeDesktop {
        FakeDesktop {
            foreground,
            windows,
            names: HashMap::from([(200, "notepad".to_string())]),
            asked: RefCell::new(vec![]),
            named: RefCell::new(vec![]),
            walked: Cell::new(false),
            activations: RefCell::new(vec![]),
            allows_foreground: true,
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
        fn z_order(&self) -> Vec<WindowId> {
            self.walked.set(true);
            self.windows.iter().map(|w| w.hwnd).collect()
        }
        fn set_foreground(&self, hwnd: WindowId) -> bool {
            self.activations.borrow_mut().push(hwnd);
            self.allows_foreground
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
        assert_eq!(decide_foreground_capture(&d), Ok(window(WindowId(10))));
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
                decide_foreground_capture(&d),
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
            decide_foreground_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
    }

    #[test]
    fn a_cloaked_or_invisible_foreground_window_is_not_captured() {
        let d = desktop(vec![with(WindowId(10), |w| w.cloaked = true)], WindowId(10));
        assert_eq!(
            decide_foreground_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
        let d = desktop(
            vec![with(WindowId(10), |w| w.visible = false)],
            WindowId(10),
        );
        assert_eq!(
            decide_foreground_capture(&d),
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
                decide_foreground_capture(&d),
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
            decide_foreground_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
        let d = desktop(
            vec![with(WindowId(10), |w| {
                w.frame = Some(PxRect::new(5, 5, 5, 400))
            })],
            WindowId(10),
        );
        assert_eq!(
            decide_foreground_capture(&d),
            Err(CaptureRefusal::Unsupported("not-placeable"))
        );
    }

    #[test]
    fn with_no_foreground_window_nothing_is_captured() {
        let d = desktop(vec![window(WindowId(10))], WindowId(0));
        assert_eq!(decide_foreground_capture(&d), Err(CaptureRefusal::NoWindow));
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
    fn a_maximized_foreground_window_is_captured() {
        let front = with(WindowId(10), |w| w.zoomed = true);
        let d = desktop(vec![front.clone()], front.hwnd);
        assert!(is_placeable(&front, OWN));
        assert_eq!(decide_foreground_capture(&d), Ok(front));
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
            assert_eq!(
                decide_foreground_capture(&d),
                Err(CaptureRefusal::OwnProcess)
            );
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

    // Full capture, including the tray path.

    fn classified(id: isize, class: &str) -> WindowFacts {
        with(WindowId(id), |w| w.class_name = class.into())
    }

    #[test]
    fn full_capture_respects_the_chosen_foreground_even_if_borderless_tool_or_pinned() {
        for front in [
            window(WindowId(10)),
            with(WindowId(10), |w| w.framed = false),
            with(WindowId(10), |w| w.tool_window = true),
            with(WindowId(10), |w| w.topmost = true),
        ] {
            let d = desktop(vec![front.clone(), window(WindowId(11))], front.hwnd);
            assert_eq!(
                decide_capture(&d),
                Ok(CaptureOutcome {
                    window: front,
                    branch: CaptureBranch::Foreground,
                    reactivate: false,
                    reason: "foreground-placeable",
                })
            );
            assert!(!d.walked.get());
        }
    }

    #[test]
    fn full_capture_refuses_unplaceable_foregrounds_without_guessing() {
        for front in [
            with(WindowId(2), |w| w.iconic = true),
            with(WindowId(2), |w| w.cloaked = true),
            with(WindowId(2), |w| w.visible = false),
            with(WindowId(2), |w| w.frame = None),
            with(WindowId(2), |w| w.frame = Some(PxRect::new(5, 5, 5, 400))),
            classified(2, "Windows.UI.Core.CoreWindow"),
            classified(2, "XamlExplorerHostIslandWindow"),
            classified(2, "#32768"),
        ] {
            let d = desktop(vec![front, window(WindowId(10))], WindowId(2));
            assert_eq!(
                decide_capture(&d),
                Err(CaptureRefusal::Unsupported("not-placeable"))
            );
            assert!(!d.walked.get());
        }
    }

    #[test]
    fn absent_foreground_walks_without_reading_the_null_handle() {
        let d = desktop(vec![window(WindowId(10))], WindowId(0));
        assert_eq!(
            decide_capture(&d),
            Ok(CaptureOutcome {
                window: window(WindowId(10)),
                branch: CaptureBranch::Beneath,
                reactivate: true,
                reason: "no-foreground",
            })
        );
        assert_eq!(*d.asked.borrow(), [WindowId(10)]);
    }

    #[test]
    fn only_visible_non_minimized_orthant_windows_keep_focus() {
        for (visible, iconic, reactivate, reason) in [
            (true, false, false, "orthant-window-in-front"),
            (false, false, true, "orthant-hidden-window"),
            (true, true, true, "orthant-hidden-window"),
        ] {
            let front = WindowFacts {
                pid: OWN,
                visible,
                iconic,
                ..classified(2, "tray_icon_app")
            };
            let d = desktop(
                vec![front, window(WindowId(10)), window(WindowId(11))],
                WindowId(2),
            );
            assert_eq!(
                decide_capture(&d),
                Ok(CaptureOutcome {
                    window: window(WindowId(10)),
                    branch: CaptureBranch::Beneath,
                    reactivate,
                    reason,
                })
            );
            assert_eq!(*d.asked.borrow(), [WindowId(2), WindowId(10)]);
        }
    }

    #[test]
    fn taskbars_and_overflow_windows_return_focus_to_the_app_beneath() {
        for class in [
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "NotifyIconOverflowWindow",
            "TopLevelWindowForOverflowXamlIsland",
        ] {
            let d = desktop(
                vec![classified(2, class), window(WindowId(10))],
                WindowId(2),
            );
            assert_eq!(
                decide_capture(&d),
                Ok(CaptureOutcome {
                    window: window(WindowId(10)),
                    branch: CaptureBranch::Beneath,
                    reactivate: true,
                    reason: "tray-holds-foreground",
                }),
                "{class}"
            );
        }
    }

    #[test]
    fn beneath_skips_tools_borderless_popups_and_unplaceable_windows() {
        let d = desktop(
            vec![
                with(WindowId(2), |w| (w.pid, w.visible) = (OWN, false)),
                classified(20, "Shell_TrayWnd"),
                with(WindowId(21), |w| w.tool_window = true),
                with(WindowId(22), |w| w.framed = false),
                with(WindowId(23), |w| w.pid = OWN),
                with(WindowId(24), |w| w.cloaked = true),
                with(WindowId(25), |w| w.iconic = true),
                with(WindowId(26), |w| w.frame = None),
                classified(27, "Windows.UI.Core.CoreWindow"),
                with(WindowId(28), |w| w.visible = false),
                window(WindowId(30)),
            ],
            WindowId(2),
        );
        assert_eq!(decide_capture(&d).unwrap().window.hwnd, WindowId(30));
    }

    #[test]
    fn beneath_prefers_non_topmost_over_topmost_and_never_walks_beneath_desktop() {
        for class in ["Progman", "WorkerW"] {
            let d = desktop(
                vec![classified(2, class), window(WindowId(10))],
                WindowId(2),
            );
            assert_eq!(
                decide_capture(&d),
                Err(CaptureRefusal::Unsupported("not-placeable"))
            );
            assert!(!d.walked.get(), "{class}");
        }

        let tray = classified(2, "Shell_TrayWnd");
        let pinned = with(WindowId(15), |w| w.topmost = true);
        let d = desktop(
            vec![
                tray.clone(),
                pinned.clone(),
                window(WindowId(10)),
                window(WindowId(11)),
            ],
            WindowId(2),
        );
        assert_eq!(decide_capture(&d).unwrap().window.hwnd, WindowId(10));
        assert_eq!(*d.asked.borrow(), [WindowId(2), WindowId(15), WindowId(10)]);

        for below in [
            classified(5, "Progman"),
            with(WindowId(16), |w| w.topmost = true),
        ] {
            let d = desktop(vec![tray.clone(), pinned.clone(), below], WindowId(2));
            assert_eq!(decide_capture(&d).unwrap().window.hwnd, WindowId(15));
        }
    }

    #[test]
    fn nothing_placeable_beneath_refuses_without_attempting_activation() {
        let d = desktop(
            vec![
                with(WindowId(2), |w| (w.pid, w.visible) = (OWN, false)),
                classified(20, "Shell_TrayWnd"),
                classified(5, "Progman"),
            ],
            WindowId(2),
        );
        assert_eq!(decide_capture(&d), Err(CaptureRefusal::NoWindow));
        let mut log = Vec::new();
        let result = capture_with_beneath(&d, &[display(1, 0.0, 1920.0)], |_| None, &mut log);
        assert!(matches!(result, Err(CaptureRefusal::NoWindow)));
        assert!(d.activations.borrow().is_empty());
        assert_eq!(
            log,
            ["[orthant] capture: branch=none reason=nothing-placeable-beneath"]
        );
    }

    #[test]
    fn capture_log_uses_dwm_edges_for_offset_windows() {
        let w = with(WindowId(10), |w| {
            w.frame = Some(PxRect::new(-810, 20, -10, 620))
        });
        let d = desktop(vec![w], WindowId(10));
        let mut log = Vec::new();
        let c =
            capture_with_beneath(&d, &[display(1, -1920.0, 1920.0)], |_| None, &mut log).unwrap();
        assert_eq!(c.frame, WinRect::new(-810.0, 20.0, 800.0, 600.0));
        assert!(log[0].contains("frame=[-810,20,-10,620]"), "{log:?}");
    }

    #[test]
    fn reactivation_is_best_effort_and_uses_the_captured_handle() {
        for (allowed, outcome) in [(true, "yes"), (false, "refused")] {
            let mut d = desktop(
                vec![classified(2, "Shell_TrayWnd"), window(WindowId(10))],
                WindowId(2),
            );
            d.allows_foreground = allowed;
            let mut log = Vec::new();
            let displays = [display(1, 0.0, 1920.0), display(3, 1920.0, 2560.0)];
            let c = capture_with_beneath(
                &d,
                &displays,
                |hwnd| {
                    assert_eq!(hwnd, WindowId(10));
                    Some(3)
                },
                &mut log,
            )
            .expect("captured even if activation is refused");
            assert_eq!(c.target.hwnd, WindowId(10));
            assert_eq!(c.app_name, "notepad");
            assert_eq!(c.display, DisplayId(3));
            assert_eq!(*d.activations.borrow(), [WindowId(10)]);
            assert_eq!(
                log,
                [format!(
                    "[orthant] capture: branch=beneath hwnd=0xa class=Notepad pid=200 frame=[0,0,800,600] reactivated={outcome} reason=tray-holds-foreground"
                )]
            );
        }
    }

    #[test]
    fn foreground_and_visible_settings_capture_leave_focus_alone() {
        for (fg, branch, reason) in [
            (10, "foreground", "foreground-placeable"),
            (2, "beneath", "orthant-window-in-front"),
        ] {
            let d = desktop(
                vec![with(WindowId(2), |w| w.pid = OWN), window(WindowId(10))],
                WindowId(fg),
            );
            let mut log = Vec::new();
            let c =
                capture_with_beneath(&d, &[display(1, 0.0, 1920.0)], |_| None, &mut log).unwrap();
            assert_eq!(c.target.hwnd, WindowId(10));
            assert_eq!(c.display, DisplayId(1));
            assert!(d.activations.borrow().is_empty());
            assert_eq!(
                log,
                [format!(
                    "[orthant] capture: branch={branch} hwnd=0xa class=Notepad pid=200 frame=[0,0,800,600] reactivated=no reason={reason}"
                )]
            );
        }
    }
}

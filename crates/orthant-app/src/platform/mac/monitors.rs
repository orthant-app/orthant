//! Displays, from `NSScreen`; the click-away monitors; and the display-change
//! observer.
//!
//! NSScreen provides both the display frame and its visible work area.

use super::CGRect;
use crate::platform::{DisplayInfo, NativeEvent, Rect};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use orthant_core::session::DisplayId;
use std::cell::RefCell;
use std::rc::Rc;

/// The primary display's height: what turns AppKit's bottom-left frames into
/// top-left global points (`WindowControl.toTopLeft`).
pub fn primary_height() -> f64 {
    screens()
        .first()
        .map_or(0.0, |screen| frame(screen).size.height)
}

/// `NSRect` in AppKit's bottom-left space to top-left global points.
pub fn to_top_left(r: CGRect, primary_height: f64) -> Rect {
    orthant_core::mac::monitors::to_top_left(
        Rect {
            x: r.origin.x,
            y: r.origin.y,
            w: r.size.width,
            h: r.size.height,
        },
        primary_height,
    )
}

struct Screen(Retained<AnyObject>);

fn screens() -> Vec<Screen> {
    // SAFETY: AppKit class messages on the main thread, which is where the
    // platform layer runs.
    unsafe {
        let list: *mut AnyObject = msg_send![class!(NSScreen), screens];
        if list.is_null() {
            return Vec::new();
        }
        let count: usize = msg_send![list, count];
        (0..count)
            .filter_map(|i| Retained::retain(msg_send![list, objectAtIndex: i]).map(Screen))
            .collect()
    }
}

fn frame(screen: &Screen) -> CGRect {
    // SAFETY: `screen` is an NSScreen from `screens()`.
    unsafe { msg_send![&*screen.0, frame] }
}

fn screen_number(screen: &Screen) -> DisplayId {
    // SAFETY: `screen` is an NSScreen; NSScreenNumber is an NSNumber.
    unsafe {
        let description: *mut AnyObject = msg_send![&*screen.0, deviceDescription];
        let key: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: c"NSScreenNumber".as_ptr()];
        let number: *mut AnyObject = msg_send![description, objectForKey: key];
        DisplayId(if number.is_null() {
            0
        } else {
            msg_send![number, unsignedIntValue]
        })
    }
}

fn display_info(screen: &Screen, height: f64) -> DisplayInfo {
    // SAFETY: `screen` is an NSScreen.
    let (visible, scale): (CGRect, f64) = unsafe {
        (
            msg_send![&*screen.0, visibleFrame],
            msg_send![&*screen.0, backingScaleFactor],
        )
    };
    DisplayInfo {
        id: screen_number(screen),
        frame: to_top_left(frame(screen), height),
        visible: to_top_left(visible, height),
        scale,
    }
}

/// Every display `NSScreen` lists, primary first, in top-left global points.
pub fn displays() -> Vec<DisplayInfo> {
    let all = screens();
    let Some(primary) = all.first() else {
        return Vec::new();
    };
    let height = frame(primary).size.height;
    all.iter()
        .map(|screen| display_info(screen, height))
        .collect()
}

/// `NSMouseInRect(point, rect, NO)` in AppKit's bottom-left space: the left
/// and bottom edges out of it on y, in on x, as AppKit counts a point on the
/// seam between two displays.
pub fn mouse_in_rect(p: super::CGPoint, r: CGRect) -> bool {
    p.x >= r.origin.x
        && p.x < r.origin.x + r.size.width
        && p.y > r.origin.y
        && p.y <= r.origin.y + r.size.height
}

/// The display under the pointer: Orthant's `WindowControl.activeScreen()`,
/// `NSEvent.mouseLocation` against each screen's frame. None when no screen
/// holds it (Orthant then falls back to the main screen; the caller uses the
/// first).
pub fn pointer_display() -> Option<DisplayId> {
    active_display().map(|display| display.id)
}

/// Match in AppKit coordinates, then convert using the same screen
/// snapshot and primary height as the display inventory.
pub fn active_display() -> Option<DisplayInfo> {
    let all = screens();
    let height = frame(all.first()?).size.height;
    // SAFETY: an NSEvent class property on the main thread.
    let mouse: super::CGPoint = unsafe { msg_send![class!(NSEvent), mouseLocation] };
    all.iter()
        .find(|screen| mouse_in_rect(mouse, frame(screen)))
        .map(|screen| display_info(screen, height))
}

/// `NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown`.
const MOUSE_DOWNS: u64 = (1 << 1) | (1 << 3);

/// Orthant's two monitors (`OverlayPanelSet.installMonitors`), live only while
/// a session is: a global one for presses that go to other apps (the menu bar,
/// the Dock, which no panel covers), and a local one for presses on this app's
/// own windows other than the panels (its status item). Each sends
/// `NativeEvent::ClickAway`. Dropping it removes both.
pub struct ClickAway {
    global: Option<Retained<AnyObject>>,
    local: Option<Retained<AnyObject>>,
}

impl ClickAway {
    /// `panels` holds the live panels' `NSWindow` pointers, which the local
    /// monitor lets through.
    pub fn install(
        events: async_channel::Sender<NativeEvent>,
        panels: Rc<RefCell<Vec<usize>>>,
    ) -> ClickAway {
        let to_global = events.clone();
        let global_block = RcBlock::new(move |_: *mut AnyObject| {
            let _ = to_global.try_send(NativeEvent::ClickAway);
        });
        let local_block = RcBlock::new(move |event: *mut AnyObject| -> *mut AnyObject {
            // SAFETY: AppKit hands the monitor a live NSEvent.
            let window: *mut AnyObject = unsafe { msg_send![event, window] };
            // Never a panic inside an AppKit callback: an event that cannot be
            // classified is left alone rather than ending the session.
            let ends = panels
                .try_borrow()
                .map(|p| press_ends_session(window as usize, &p));
            if matches!(ends, Ok(true)) {
                let _ = events.try_send(NativeEvent::ClickAway);
            }
            event
        });
        // SAFETY: NSEvent class methods with a mask and a block AppKit copies;
        // each returns an autoreleased monitor object, retained here until
        // `drop` removes it.
        unsafe {
            let global: *mut AnyObject = msg_send![
                class!(NSEvent),
                addGlobalMonitorForEventsMatchingMask: MOUSE_DOWNS,
                handler: &*global_block
            ];
            let local: *mut AnyObject = msg_send![
                class!(NSEvent),
                addLocalMonitorForEventsMatchingMask: MOUSE_DOWNS,
                handler: &*local_block
            ];
            ClickAway {
                global: Retained::retain(global),
                local: Retained::retain(local),
            }
        }
    }
}

/// The local monitor's rule (`OverlayPanelSet.installMonitors`): a press on one
/// of this app's windows ends the session unless that window is an overlay
/// panel. `panels` holds every panel still on screen, a fading one included,
/// as Orthant's resident panels are always the overlay's.
pub fn press_ends_session(window: usize, panels: &[usize]) -> bool {
    !panels.contains(&window)
}

/// `NSApplicationDidChangeScreenParametersNotification`'s reason, in the
/// `displays: changed` line.
pub const SCREEN_PARAMETERS: &str = "screen-parameters";

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSApplicationDidChangeScreenParametersNotification: *const AnyObject;
}

/// Orthant's `screensChanged` observer (`OverlayPanelSet.init`): every
/// `NSApplicationDidChangeScreenParametersNotification` sends
/// `NativeEvent::DisplaysChanged`, whatever is up, for the life of the app.
/// Dropping it removes the observer.
pub struct ScreenWatch {
    observer: Option<Retained<AnyObject>>,
}

impl ScreenWatch {
    pub fn install(events: async_channel::Sender<NativeEvent>) -> ScreenWatch {
        let block = RcBlock::new(move |_: *mut AnyObject| {
            let _ = events.try_send(NativeEvent::DisplaysChanged {
                reason: SCREEN_PARAMETERS,
            });
        });
        let none: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: AppKit's own notification name, no sender filter, no queue
        // (the observer runs on the posting thread: the main thread, for
        // AppKit's notice), and a block the center copies. The observer it
        // returns is retained here until `drop` removes it.
        unsafe {
            let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
            let observer: *mut AnyObject = msg_send![
                center,
                addObserverForName: NSApplicationDidChangeScreenParametersNotification,
                object: none,
                queue: none,
                usingBlock: &*block
            ];
            ScreenWatch {
                observer: Retained::retain(observer),
            }
        }
    }
}

impl Drop for ScreenWatch {
    fn drop(&mut self) {
        if let Some(observer) = self.observer.take() {
            // SAFETY: the observer the center returned, removed once.
            unsafe {
                let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
                let _: () = msg_send![center, removeObserver: &*observer];
            }
        }
    }
}

impl Drop for ClickAway {
    fn drop(&mut self) {
        for monitor in [self.global.take(), self.local.take()]
            .into_iter()
            .flatten()
        {
            // SAFETY: a monitor object NSEvent returned, removed once.
            unsafe {
                let _: () = msg_send![class!(NSEvent), removeMonitor: &*monitor];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::mac::{CGPoint, CGSize};

    #[test]
    fn the_pointer_is_in_a_rect_as_appkit_counts_it() {
        let r = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 100.0,
                height: 50.0,
            },
        };
        let at = |x, y| mouse_in_rect(CGPoint { x, y }, r);
        assert!(at(0.0, 50.0), "left and top edges are in");
        assert!(!at(100.0, 25.0), "the right edge is out");
        assert!(!at(50.0, 0.0), "the bottom edge is out");
        assert!(at(99.9, 0.1));
    }

    #[test]
    fn only_a_press_on_none_of_the_panels_ends_the_session() {
        let panels = [0x1000, 0x2000];
        assert!(!press_ends_session(0x1000, &panels), "a live panel");
        assert!(
            !press_ends_session(0x2000, &panels),
            "a panel still fading out is still the overlay's"
        );
        assert!(
            press_ends_session(0x3000, &panels),
            "another of the app's windows (its status item's)"
        );
        assert!(press_ends_session(0, &panels), "a press with no window");
        assert!(press_ends_session(0x1000, &[]), "no panels left");
    }

    #[test]
    fn a_screen_change_says_so_until_the_watch_is_dropped() {
        // Posted here, off the main thread: an observer with no queue runs on
        // the posting thread, at once.
        // SAFETY: the default notification center accepts this notification with a nil object.
        let post = || unsafe {
            let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
            let none: *mut AnyObject = std::ptr::null_mut();
            let _: () = msg_send![
                center,
                postNotificationName: NSApplicationDidChangeScreenParametersNotification,
                object: none
            ];
        };
        let (tx, rx) = async_channel::unbounded();
        let watch = ScreenWatch::install(tx);
        post();
        match rx.try_recv() {
            Ok(NativeEvent::DisplaysChanged { reason }) => assert_eq!(reason, SCREEN_PARAMETERS),
            other => panic!("{other:?}"),
        }
        assert!(rx.try_recv().is_err(), "one notice per change");
        drop(watch);
        post();
        assert!(rx.try_recv().is_err(), "nothing after the watch is gone");
    }

    #[test]
    fn frames_flip_against_the_primary_height() {
        // The secondary display below a 1080-point primary, as this rig has it.
        let below = CGRect {
            origin: CGPoint {
                x: 586.0,
                y: -720.0,
            },
            size: CGSize {
                width: 1280.0,
                height: 690.0,
            },
        };
        assert_eq!(
            to_top_left(below, 1080.0),
            Rect {
                x: 586.0,
                y: 1110.0,
                w: 1280.0,
                h: 690.0
            }
        );
    }
}

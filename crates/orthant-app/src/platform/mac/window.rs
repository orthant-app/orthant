//! The app's ordinary, resizable window. Only the height can change.
use super::{CGPoint, CGRect, CGSize, MacOverlay, activation, announce, ns_string, panel};
use crate::window::{Native, Setup};
use gpui::{App, Bounds, TitlebarOptions, Window, WindowBounds, WindowOptions, px, size};
use objc2::{class, msg_send, runtime::AnyObject};
use orthant_core::identity::PlatformKind;
use std::cell::Cell;
use std::ptr;
use std::rc::Rc;

pub(crate) const SETUP: Setup = Setup {
    platform: PlatformKind::Mac,
    options,
    adopt,
};

const WIDTH: f64 = 560.;

fn options(cx: &App) -> Option<WindowOptions> {
    let strings = cx.try_global::<MacOverlay>()?.engine.strings();
    let minimum = size(px(WIDTH as f32), px(500.));
    Some(WindowOptions {
        show: false,
        focus: false,
        titlebar: Some(TitlebarOptions {
            title: Some(strings.app.into()),
            ..Default::default()
        }),
        is_resizable: true,
        is_minimizable: false,
        window_min_size: Some(minimum),
        // Start within both content limits so adoption cannot resize the view.
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            minimum,
        ))),
        ..WindowOptions::default()
    })
}

struct MacWindow {
    native: panel::NativePanel,
    placed: Cell<bool>,
}

fn adopt(window: &mut Window, cx: &mut App) -> Option<Rc<dyn Native>> {
    cx.try_global::<MacOverlay>()?;
    let native = panel::native_window(window).expect("GPUI window has an NSWindow");
    let window = native.raw();
    let maximum = CGSize {
        width: WIDTH,
        height: f64::MAX,
    };
    // SAFETY: a retained NSWindow on the main thread. GPUI registers the
    // window for file drops during creation, even when it starts hidden.
    unsafe {
        let _: () = msg_send![window, setContentMaxSize: maximum];
        let _: () = msg_send![window, setRestorable: false];
        let _: () = msg_send![window, unregisterDraggedTypes];
    }
    Some(Rc::new(MacWindow {
        native,
        placed: Cell::new(false),
    }))
}

// The opening height includes the title bar, unlike the resize limits.
fn first_frame(restored: bool, screen: CGRect) -> Option<CGRect> {
    let size = CGSize {
        width: WIDTH,
        height: 620.,
    };
    (!restored).then_some(CGRect {
        origin: CGPoint {
            x: screen.origin.x + (screen.size.width - size.width) / 2.,
            y: screen.origin.y + (screen.size.height - size.height) / 2.,
        },
        size,
    })
}

impl MacWindow {
    fn place(&self) -> bool {
        let window = self.native.raw();
        let name = ns_string("OrthantConfigWindow");
        // SAFETY: the retained window and the main screen belong to AppKit.
        // Either frame setter, including the autosave name, may synchronously
        // resize GPUI's view. Do this only once its App borrow has ended.
        unsafe {
            let restored: bool = msg_send![window, setFrameUsingName: &*name];
            // Name the window before setting its frame so the first frame is saved.
            let _: bool = msg_send![window, setFrameAutosaveName: &*name];
            let screen: *mut AnyObject = msg_send![class!(NSScreen), mainScreen];
            if !screen.is_null() {
                let bounds: CGRect = msg_send![screen, frame];
                if let Some(frame) = first_frame(restored, bounds) {
                    let _: () = msg_send![window, setFrame: frame, display: false];
                    return true;
                }
            }
            restored
        }
    }
}

impl Native for MacWindow {
    fn show_concealed(&self) {
        if !self.placed.get() {
            self.placed.set(self.place());
        }
        // SAFETY: the foreground receiver owns this live NSWindow.
        unsafe {
            let _: () = msg_send![self.native.raw(), setAlphaValue: 0.0_f64];
        }
        activation::enter_regular();
        self.bring_forward();
    }

    fn reveal(&self) {
        // SAFETY: the foreground receiver owns this live NSWindow.
        unsafe {
            let _: () = msg_send![self.native.raw(), setAlphaValue: 1.0_f64];
        }
    }

    fn bring_forward(&self) {
        // SAFETY: main thread, shared NSApplication and retained NSWindow.
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            if msg_send![app, isHidden] {
                let _: () = msg_send![app, unhide: ptr::null_mut::<AnyObject>()];
            }
            let _: () = msg_send![app, activateIgnoringOtherApps: true];
            let _: () =
                msg_send![self.native.raw(), makeKeyAndOrderFront: ptr::null_mut::<AnyObject>()];
        }
    }

    fn hide(&self) {
        // SAFETY: order the retained NSWindow out on the main thread before
        // restoring its alpha, even when closed during the wait for paint.
        unsafe {
            let _: () = msg_send![self.native.raw(), orderOut: ptr::null_mut::<AnyObject>()];
        }
        self.reveal();
        activation::maybe_return_to_accessory(false);
    }

    fn say(&self, text: &str) -> Result<(), String> {
        announce::post(Some(&self.native), text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_window_without_a_saved_frame_is_centred() {
        let mut screen = CGRect {
            origin: CGPoint::default(),
            size: CGSize {
                width: 1440.,
                height: 900.,
            },
        };
        let mut frame = CGRect {
            origin: CGPoint { x: 440., y: 140. },
            size: CGSize {
                width: 560.,
                height: 620.,
            },
        };
        assert_eq!(first_frame(false, screen), Some(frame));
        assert_eq!(first_frame(true, screen), None);
        screen.origin = CGPoint { x: -1440., y: 30. };
        frame.origin = CGPoint { x: -1000., y: 170. };
        assert_eq!(first_frame(false, screen), Some(frame));
    }
}

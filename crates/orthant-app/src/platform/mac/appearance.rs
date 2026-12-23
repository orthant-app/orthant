use super::ns_string;
use crate::platform::NativeEvent;
use crate::ui::theme::{AccentColors, Appearance};
use async_channel::Sender;
use block2::RcBlock;
use gpui::App;
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSSystemColorsDidChangeNotification: *const AnyObject;
    static NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification: *const AnyObject;
}

/// `accentARGB`'s packing: each component clamped to 0 to 1, times 255,
/// rounded, as `0xAARRGGBB`.
fn argb(r: f64, g: f64, b: f64, a: f64) -> u32 {
    let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    byte(a) << 24 | byte(r) << 16 | byte(g) << 8 | byte(b)
}

/// The accent in both appearances, or none when either has no sRGB form.
/// macOS draws no link in the accent, so the links are none.
fn accent() -> Option<AccentColors> {
    let light = in_appearance("NSAppearanceNameAqua")?;
    let dark = in_appearance("NSAppearanceNameDarkAqua")?;
    Some(AccentColors {
        light,
        dark,
        link_light: None,
        link_dark: None,
    })
}

fn in_appearance(name: &str) -> Option<u32> {
    use std::{cell::Cell, rc::Rc};
    let name = ns_string(name);
    let out: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));
    // SAFETY: the block runs synchronously with this drawing appearance.
    // Check the optional appearance and color conversions before use.
    unsafe {
        let appearance: *mut AnyObject = msg_send![class!(NSAppearance), appearanceNamed: &*name];
        if appearance.is_null() {
            return None;
        }
        let slot = out.clone();
        let block = RcBlock::new(move || {
            let accent: *mut AnyObject = msg_send![class!(NSColor), controlAccentColor];
            if accent.is_null() {
                return;
            }
            let srgb: *mut AnyObject = msg_send![class!(NSColorSpace), sRGBColorSpace];
            let c: *mut AnyObject = msg_send![accent, colorUsingColorSpace: srgb];
            if c.is_null() {
                return;
            }
            let (r, g, b, a): (f64, f64, f64, f64) = (
                msg_send![c, redComponent],
                msg_send![c, greenComponent],
                msg_send![c, blueComponent],
                msg_send![c, alphaComponent],
            );
            slot.set(Some(argb(r, g, b, a)));
        });
        let _: () = msg_send![appearance, performAsCurrentDrawingAppearance: &*block];
    }
    out.get()
}

pub(crate) fn read(cx: &App) -> Appearance {
    Appearance {
        dark: crate::platform::dark(cx),
        accent: accent(),
        text_scale: 1.0,
        reduce_motion: super::fade::reduce_motion(),
    }
}

pub(crate) fn apply(cx: &mut App) {
    crate::platform::apply_appearance(cx, read(cx));
}

struct Observer {
    center: Retained<AnyObject>,
    token: Retained<AnyObject>,
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: each token belongs to the retained center it came from.
        unsafe {
            let _: () = msg_send![&*self.center, removeObserver: &*self.token];
        }
    }
}

pub(crate) struct Watch {
    _observers: [Observer; 2],
}

impl Watch {
    pub fn install(events: Sender<NativeEvent>) -> Self {
        // A nil queue delivers on the posting thread. Only the event sender
        // crosses threads, and the foreground pump reads the new settings.
        let block = RcBlock::new(move |_: *mut AnyObject| {
            let _ = events.try_send(NativeEvent::AppearanceChanged);
        });
        let none = std::ptr::null_mut::<AnyObject>();
        // SAFETY: the two centers copy the block and return observer tokens
        // which stay alive until removed. AppKit owns the notification names.
        unsafe {
            let colors: Retained<AnyObject> =
                msg_send![class!(NSNotificationCenter), defaultCenter];
            let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
            let options: Retained<AnyObject> = msg_send![workspace, notificationCenter];
            let observe = |center: Retained<AnyObject>, name: *const AnyObject| {
                let token = msg_send![&*center, addObserverForName: name, object: none,
                    queue: none, usingBlock: &*block];
                Observer { center, token }
            };
            Self {
                _observers: [
                    observe(colors, NSSystemColorsDidChangeNotification),
                    observe(
                        options,
                        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                    ),
                ],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::rc::autoreleasepool;

    #[test]
    fn the_accent_reads() {
        autoreleasepool(|_| {
            let colors = accent().expect("control accent in both appearances");
            assert_eq!(colors.light >> 24, 255);
            assert_eq!(colors.dark >> 24, 255);
        });
    }

    #[test]
    fn a_colour_change_is_heard() {
        autoreleasepool(|_| {
            let (tx, rx) = async_channel::unbounded();
            let watch = Watch::install(tx);
            // SAFETY: both centers and notification names live throughout
            // these synchronous posts. Only this process receives them.
            unsafe {
                let center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
                let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
                let options: *mut AnyObject = msg_send![workspace, notificationCenter];
                let posts = [
                    (center, NSSystemColorsDidChangeNotification),
                    (
                        options,
                        NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
                    ),
                ];
                for (center, name) in posts {
                    let _: () = msg_send![center, postNotificationName: name, object: std::ptr::null_mut::<AnyObject>()];
                    assert!(matches!(rx.try_recv(), Ok(NativeEvent::AppearanceChanged)));
                    assert!(rx.is_empty());
                }
                drop(watch);
                for (center, name) in posts {
                    let _: () = msg_send![center, postNotificationName: name, object: std::ptr::null_mut::<AnyObject>()];
                }
                assert!(rx.is_empty());
                assert!(rx.is_closed());
            }
        });
    }
}

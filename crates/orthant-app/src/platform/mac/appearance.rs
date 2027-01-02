use super::ns_string;
use crate::platform::NativeEvent;
use crate::ui::theme::{AccentColors, Appearance};
use async_channel::Sender;
use block2::RcBlock;
use gpui::App;
use objc2::{
    AnyThread, DefinedClass, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObject},
};
use std::ffi::c_void;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static mut NSApp: *mut AnyObject;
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

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and this one
    // implements no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Sender<NativeEvent>]
    struct LightDarkObserver;

    impl LightDarkObserver {
        // NSObject's own method raises, so it is not called. Nothing but the
        // registration in `LightDark` can reach this one.
        // SAFETY: the selector's own signature, four pointers and no result.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _key: *mut AnyObject,
            _object: *mut AnyObject,
            _change: *mut AnyObject,
            _context: *mut c_void,
        ) {
            let _ = self.ivars().try_send(NativeEvent::AppearanceChanged);
        }
    }
);

/// Light and dark. AppKit posts no notification for a switch, only the
/// application's `effectiveAppearance` changes, and it is made to be
/// observed. That works without a window too. The same appearance can be
/// reported again, which changes nothing in the theme.
///
/// Removing an observer that isn't there, or under another key, raises. So
/// `observe` is the only way to make this, its drop the only removal, and both
/// use `key`.
struct LightDark {
    app: Retained<AnyObject>,
    observer: Retained<LightDarkObserver>,
}

impl LightDark {
    /// None before there is an application, as in most tests. Asking for the
    /// shared one here would create it, and as the wrong class: GPUI has its
    /// own.
    fn observe(events: Sender<NativeEvent>) -> Option<Self> {
        let observer = LightDarkObserver::alloc().set_ivars(events);
        // SAFETY: AppKit sets NSApp once, to an NSApplication that is never
        // freed, and that has this key. NSObject's `init` takes nothing. The
        // application doesn't retain the observer, so `Self` does until the
        // removal. No option is set (0): the pump reads the new value. The
        // observer's address is a context no other watch can have.
        unsafe {
            let app = Retained::retain(NSApp)?;
            let observer: Retained<LightDarkObserver> = msg_send![super(observer), init];
            let watch = Self { app, observer };
            let _: () = msg_send![&*watch.app, addObserver: &*watch.observer,
                forKeyPath: &*Self::key(), options: 0_usize, context: watch.context()];
            Some(watch)
        }
    }

    fn key() -> Retained<AnyObject> {
        ns_string("effectiveAppearance")
    }

    fn context(&self) -> *mut c_void {
        Retained::as_ptr(&self.observer).cast_mut().cast()
    }
}

impl Drop for LightDark {
    fn drop(&mut self) {
        // SAFETY: `observe` added exactly this observer, key and context, and
        // a value is dropped once. Both objects are released only after this.
        unsafe {
            let _: () = msg_send![&*self.app, removeObserver: &*self.observer,
                forKeyPath: &*Self::key(), context: self.context()];
        }
    }
}

pub(crate) struct Watch {
    _light_dark: Option<LightDark>,
    _observers: [Observer; 2],
}

impl Watch {
    pub fn install(events: Sender<NativeEvent>) -> Self {
        let light_dark = LightDark::observe(events.clone());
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
                _light_dark: light_dark,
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

    /// The application's appearance, put back when this goes.
    struct PutBack {
        app: Retained<AnyObject>,
        appearance: Option<Retained<AnyObject>>,
    }

    impl Drop for PutBack {
        fn drop(&mut self) {
            // SAFETY: both are retained. Nil means to follow the system.
            unsafe {
                let _: () = msg_send![&*self.app, setAppearance: self.appearance.as_deref()];
            }
        }
    }

    /// Only this process changes its appearance, never the system's setting.
    fn switch_and_listen() {
        // SAFETY: NSApplication is shared, and a named appearance lives on.
        let app: Retained<AnyObject> =
            unsafe { msg_send![class!(NSApplication), sharedApplication] };
        let own = || -> Option<Retained<AnyObject>> {
            // SAFETY: a nullable property of the retained application.
            unsafe { msg_send![&*app, appearance] }
        };
        let switch = |name: &str| {
            let name = ns_string(name);
            // SAFETY: AppKit knows both names used below, and nil is allowed.
            unsafe {
                let to: *mut AnyObject = msg_send![class!(NSAppearance), appearanceNamed: &*name];
                let _: () = msg_send![&*app, setAppearance: to];
            }
        };
        let before = own();
        let put_back = PutBack {
            app: app.clone(),
            appearance: before.clone(),
        };
        let heard = |rx: &async_channel::Receiver<NativeEvent>| {
            let mut count = 0;
            while let Ok(event) = rx.try_recv() {
                assert!(matches!(event, NativeEvent::AppearanceChanged));
                count += 1;
            }
            count
        };
        // The first switch must be one, whatever the system shows now.
        switch("NSAppearanceNameAqua");
        let (tx, rx) = async_channel::unbounded();
        let watch = Watch::install(tx);
        let (other_tx, other_rx) = async_channel::unbounded();
        let other = Watch::install(other_tx);
        for name in ["NSAppearanceNameDarkAqua", "NSAppearanceNameAqua"] {
            switch(name);
            assert!(heard(&rx) > 0, "nothing arrived for {name}");
            assert!(heard(&other_rx) > 0, "the other watch missed {name}");
        }
        drop(watch);
        assert!(rx.is_closed(), "a dropped watch still holds the sender");
        switch("NSAppearanceNameDarkAqua");
        assert_eq!(heard(&rx), 0, "a dropped watch still hears");
        assert!(heard(&other_rx) > 0, "dropping one watch ended the other");
        drop(other);
        switch("NSAppearanceNameAqua");
        assert_eq!(heard(&other_rx), 0, "the other watch still hears");
        drop(put_back);
        let address = |of: Option<Retained<AnyObject>>| of.map(|of| Retained::as_ptr(&of));
        assert_eq!(address(own()), address(before), "not put back");
    }

    /// The application belongs to the whole process: every watch in it hears
    /// a switch, and once there is one, AppKit answers the second post of
    /// `a_colour_change_is_heard` with one more of its own. So the switches
    /// happen in a process of their own: this binary again, with this test
    /// only. AppKit reports them on whatever thread makes them.
    #[test]
    fn a_switch_between_light_and_dark_is_heard() {
        const ALONE: &str = "ORTHANT_TEST_APPEARANCE_ALONE";
        if std::env::var_os(ALONE).is_some() {
            autoreleasepool(|_| switch_and_listen());
            return;
        }
        let module = module_path!().split_once("::").unwrap().1;
        let name = format!("{module}::a_switch_between_light_and_dark_is_heard");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

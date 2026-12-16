//! AppKit activation policy changes for regular windows and modal alerts.

use super::{ns_string, rust_string};
use objc2::{
    MainThreadMarker, class, msg_send,
    runtime::{AnyClass, AnyObject},
};
use orthant_core::mac::activation::{WindowActivationFact, may_return_to_accessory};

#[link(name = "Foundation", kind = "framework")]
unsafe extern "C" {
    fn NSStringFromClass(class: *const AnyClass) -> *const AnyObject;
}

const REGULAR: isize = 0;
const ACCESSORY: isize = 1;

// Keep the private transitions type-checked until Settings owns a window.
const _: fn() = enter_regular;
const _: fn(bool) -> bool = maybe_return_to_accessory;

pub fn enter_regular() {
    let _main = MainThreadMarker::new().expect("activation requires the main thread");
    // SAFETY: NSApplication on the main thread, with NSApplicationActivationPolicyRegular.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let _: bool = msg_send![app, setActivationPolicy: REGULAR];
    }
}

fn window_fact(name: &str, visible: bool, miniaturized: bool) -> WindowActivationFact {
    // NSStringFromClass qualifies Swift classes with the module name.
    WindowActivationFact {
        class_name: name.rsplit('.').next().unwrap_or(name).into(),
        visible,
        miniaturized,
    }
}

pub fn maybe_return_to_accessory(modal_alert_on_screen: bool) -> bool {
    let _main = MainThreadMarker::new().expect("activation requires the main thread");
    // SAFETY: NSApplication.windows is a snapshot of live NSWindows. Read
    // each class name and window property synchronously on the main thread.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let windows: *mut AnyObject = msg_send![app, windows];
        let count: usize = msg_send![windows, count];
        let facts: Vec<_> = (0..count)
            .map(|index| {
                let window: *mut AnyObject = msg_send![windows, objectAtIndex: index];
                let class: *const AnyClass = msg_send![window, class];
                let name = rust_string(NSStringFromClass(class)).unwrap_or_default();
                window_fact(
                    &name,
                    msg_send![window, isVisible],
                    msg_send![window, isMiniaturized],
                )
            })
            .collect();
        may_return_to_accessory(&facts, modal_alert_on_screen)
            && msg_send![app, setActivationPolicy: ACCESSORY]
    }
}

pub fn open_accessibility_settings() -> bool {
    let _main = MainThreadMarker::new().expect("opening settings requires the main thread");
    let address =
        ns_string("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
    // SAFETY: the shared workspace accepts an NSURL. A failed URL conversion
    // short-circuits before the openURL: call.
    unsafe {
        let url: *mut AnyObject = msg_send![class!(NSURL), URLWithString: &*address];
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        !url.is_null() && msg_send![workspace, openURL: url]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_window_names_use_the_same_exemptions_as_objc_names() {
        for (name, exempt) in [
            ("GPUIPanel", true),
            ("Orthant.OverlayPanel", true),
            ("NSStatusBarWindow", true),
            ("Orthant.SettingsWindow", false),
        ] {
            let fact = window_fact(name, true, false);
            assert_eq!(may_return_to_accessory(&[fact], false), exempt, "{name}");
        }
        assert!(may_return_to_accessory(
            &[
                window_fact("SettingsWindow", true, true),
                window_fact("Other", false, false)
            ],
            false
        ));
    }
}

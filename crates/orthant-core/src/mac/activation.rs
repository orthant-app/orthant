//! When the app can safely relinquish its Dock icon and app switcher entry.

pub struct WindowActivationFact {
    pub class_name: String,
    pub visible: bool,
    pub miniaturized: bool,
}

pub const EXEMPT_FROM_REGULAR: [&str; 3] = ["GPUIPanel", "OverlayPanel", "NSStatusBarWindow"];

/// A modal alert may already need regular activation before it appears
/// in the window list. Unknown visible windows also keep the Dock entry.
pub fn may_return_to_accessory(
    windows: &[WindowActivationFact],
    modal_alert_on_screen: bool,
) -> bool {
    !modal_alert_on_screen
        && windows.iter().all(|w| {
            !w.visible || w.miniaturized || EXEMPT_FROM_REGULAR.contains(&w.class_name.as_str())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible(class: &str) -> WindowActivationFact {
        WindowActivationFact {
            class_name: class.into(),
            visible: true,
            miniaturized: false,
        }
    }

    #[test]
    fn modal_alert_blocks_even_before_its_window_exists_until_dismissed() {
        assert!(may_return_to_accessory(&[], false));
        assert!(!may_return_to_accessory(&[], true));
        assert!(!may_return_to_accessory(
            &[visible("NSStatusBarWindow")],
            true
        ));
        assert!(may_return_to_accessory(&[], false));
    }

    #[test]
    fn hidden_or_miniaturized_windows_allow_accessory_regardless_of_class() {
        let hidden = [
            "MainFlutterWindow",
            "OverlayPanel",
            "NSStatusBarWindow",
            "UnknownWindow",
        ]
        .map(|class| WindowActivationFact {
            visible: false,
            ..visible(class)
        });
        assert!(may_return_to_accessory(&hidden, false));
        let minimized = WindowActivationFact {
            miniaturized: true,
            ..visible("NSWindow")
        };
        assert!(may_return_to_accessory(&[minimized], false));
    }

    #[test]
    fn status_item_and_summoned_panels_never_pin_regular_activation() {
        let windows = ["NSStatusBarWindow", "OverlayPanel", "GPUIPanel"].map(visible);
        for count in 1..=windows.len() {
            assert!(may_return_to_accessory(&windows[..count], false));
        }
    }

    #[test]
    fn one_visible_regular_or_unknown_window_blocks_even_among_exempt_windows() {
        for class in ["MainFlutterWindow", "SUUpdateAlert", "SomeUpdaterWindow"] {
            let windows = [
                visible("OverlayPanel"),
                visible("NSStatusBarWindow"),
                visible(class),
            ];
            assert!(!may_return_to_accessory(&windows, false), "{class}");
        }
    }

    #[test]
    fn closing_settings_does_not_hide_an_updaters_dock_entry() {
        let windows = [
            WindowActivationFact {
                visible: false,
                ..visible("MainFlutterWindow")
            },
            visible("NSStatusBarWindow"),
            visible("SUStatusController"),
        ];
        assert!(!may_return_to_accessory(&windows, false));
    }
}

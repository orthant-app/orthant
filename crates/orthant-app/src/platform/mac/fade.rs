//! The overlay's fade on macOS, as Orthant's `OverlayPanel` does it
//! (`macos/Runner/OverlayPanel.swift:160-201`): each panel comes in from alpha 0
//! to 1 over 100 ms as it is shown, and goes back to 0 over 100 ms before it is
//! taken off screen. Under Reduce Motion both are instant. Orthant reads Reduce
//! Motion once when a summon shows its panels and again when a dismissal fades
//! them (`OverlayPanelSet.swift:175, 377`), from
//! `NSWorkspace.accessibilityDisplayShouldReduceMotion`
//! (`macos/Runner/Accessibility.swift:18-20`), and so does this.
//!
//! The ramp is AppKit's, on the window: `alphaValue` through
//! `NSAnimationContext` and the window's `animator`, as Orthant's is. GPUI
//! never sets a window's alpha (no `alphaValue` anywhere in gpui_platform_macos
//! 0.3.0), so nothing of GPUI's fights it, and what `build/probe` reads as a
//! window's alpha is this ramp.

use crate::platform::Workaround;
use block2::RcBlock;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use std::cell::Cell;

/// Orthant's ramp, each way (`ctx.duration = 0.10`).
pub const FADE_MS: u32 = 100;

/// How long a fade out may take before the panel is removed anyway: AppKit's
/// completion normally comes at `FADE_MS`. Orthant has no such deadline; the
/// app's is a fallback, so a lost completion never leaves a panel up.
pub const FADE_DEADLINE_MS: u32 = 5 * FADE_MS;

/// Whether one panel fades, and how Reduce Motion stood when it was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fade {
    /// The build fades: false with `--no-overrides`, which leaves GPUI's
    /// stock window, and GPUI has no fade.
    pub fades: bool,
    pub reduce_motion: bool,
}

impl Fade {
    pub fn new(fades: bool, reduce_motion: bool) -> Fade {
        Fade {
            fades,
            reduce_motion,
        }
    }

    /// How long the ramp takes: Orthant's 100 ms, or nothing under Reduce
    /// Motion or in a build that does not fade.
    pub fn ms(&self) -> u32 {
        if self.fades && !self.reduce_motion {
            FADE_MS
        } else {
            0
        }
    }
}

/// Reduce Motion, read now: `NSWorkspace.shared.accessibilityDisplayShouldReduceMotion`.
pub fn reduce_motion() -> bool {
    // SAFETY: an NSWorkspace class property and a BOOL getter, main thread.
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        if workspace.is_null() {
            return false;
        }
        let on: Bool = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
        on.as_bool()
    }
}

fn seconds(ms: u32) -> f64 {
    f64::from(ms) / 1000.0
}

/// Starts `panel`'s fade in: `alphaValue` 0, then animated to 1 over `fade`'s
/// ramp (Orthant's `show(onBottomLeftFrame:reduceMotion:)`). With no ramp the
/// panel stays at alpha 1, which GPUI leaves it at, as Orthant's
/// `alphaValue = reduceMotion ? 1 : 0` does.
pub fn fade_in(panel: &super::panel::NativePanel, fade: Fade) {
    let ms = fade.ms();
    if ms == 0 {
        return;
    }
    let target = panel.clone();
    let changes = RcBlock::new(move |context: *mut AnyObject| {
        // SAFETY: AppKit hands the group its live context; `target` is the
        // panel, alive while the overlay holds it, and the animator proxy is
        // the window's own.
        unsafe {
            let _: () = msg_send![context, setDuration: seconds(ms)];
            let animator: *mut AnyObject = msg_send![target.raw(), animator];
            let _: () = msg_send![animator, setAlphaValue: 1.0f64];
        }
    });
    // SAFETY: a live NSWindow on the main thread, and a block AppKit copies.
    unsafe {
        let _: () = msg_send![panel.raw(), setAlphaValue: 0.0f64];
        let _: () = msg_send![class!(NSAnimationContext), runAnimationGroup: &*changes];
    }
}

/// Fades `panel` out over `ms`, then calls `done` once (Orthant's `fadeOut`,
/// whose completion hides the panel). The caller takes it off screen in
/// `done`, or at once, without calling this, when `ms` is 0.
pub fn fade_out(panel: &super::panel::NativePanel, ms: u32, done: impl FnOnce() + 'static) {
    let target = panel.clone();
    let changes = RcBlock::new(move |context: *mut AnyObject| {
        // SAFETY: AppKit supplies a live context and the block retains the window.
        unsafe {
            let _: () = msg_send![context, setDuration: seconds(ms)];
            let animator: *mut AnyObject = msg_send![target.raw(), animator];
            let _: () = msg_send![animator, setAlphaValue: 0.0f64];
        }
    });
    let done = Cell::new(Some(done));
    let completion = RcBlock::new(move || {
        if let Some(done) = done.take() {
            done();
        }
    });
    // SAFETY: a class method with two blocks AppKit copies; main thread.
    unsafe {
        let _: () = msg_send![
            class!(NSAnimationContext),
            runAnimationGroup: &*changes,
            completionHandler: &*completion
        ];
    }
}

/// Which windows the fade touches.
const OVERLAY_PANELS: &str = "each overlay panel: one GPUIPanel per display per summon, opened by \
    PanelHost::open as WindowKind::PopUp; no other window";

pub const FADE_IN: Workaround = Workaround {
    name: "fade-in",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "setAlphaValue: 0, then NSAnimationContext runAnimationGroup: animating the window's \
        animator to alpha 1 over 100 ms, both public AppKit on the NSWindow GPUI's HasWindowHandle \
        gives, sent inside open_window's build closure: GPUI has ordered the panel front (show: true, \
        focus: false is orderFront:, gpui_platform_macos 0.3.0 window.rs:1379-1384) but drawn \
        nothing, so the panel is never seen at full alpha first. GPUI never sets a window's alpha \
        (no alphaValue in gpui_platform_macos 0.3.0), and each summon opens new panels, so \
        nothing resets it. Under Reduce Motion, read at the summon, it sends nothing and the panel \
        shows at once (Orthant's alphaValue = reduceMotion ? 1 : 0).",
};

pub const FADE_OUT: Workaround = Workaround {
    name: "fade-out",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "Applied at the dismissal, not at open: the host animates the window's alpha to 0 over \
        100 ms (runAnimationGroup:completionHandler:) and calls GPUI's public Window::remove_window \
        from the completion, so GPUI keeps the window, and draws and delivers events to it, for those \
        100 ms after its session ended. The session's keys and click-away monitors are already gone \
        by then (Orthant's order), a press on a fading panel is checked against the live session and \
        dropped, and the local monitor still counts the panel as the overlay's until it is removed, \
        as Orthant's resident panel is. Under Reduce Motion, read at the dismissal, the window is \
        removed at once.",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fade_is_orthants_100_ms_each_way() {
        let f = Fade::new(true, false);
        assert_eq!(f.ms(), FADE_MS);
        assert_eq!(FADE_MS, 100);
    }

    #[test]
    fn the_deadline_falls_well_after_the_ramp() {
        // Long enough that AppKit's completion always wins on a working
        // system, short enough that a lost one is not seen for long.
        const {
            assert!(FADE_DEADLINE_MS >= 3 * FADE_MS);
        }
        const {
            assert!(FADE_DEADLINE_MS <= 1000);
        }
    }

    #[test]
    fn reduce_motion_makes_it_instant() {
        assert_eq!(Fade::new(true, true).ms(), 0);
    }

    #[test]
    fn a_build_without_overrides_does_not_fade() {
        assert_eq!(Fade::new(false, false).ms(), 0);
        assert_eq!(Fade::new(false, true).ms(), 0);
    }

    #[test]
    fn the_fade_rows_are_class_a_and_say_what_they_rest_on() {
        for w in [FADE_IN, FADE_OUT] {
            assert_eq!(w.class, 'A', "{}", w.name);
            assert!(w.windows.starts_with("each overlay panel"), "{}", w.name);
            assert!(w.assumes.contains("Reduce Motion"), "{}", w.name);
        }
        assert!(
            FADE_IN.assumes.contains("window.rs:"),
            "cites GPUI's source"
        );
        assert!(FADE_OUT.assumes.contains("remove_window"));
    }
}

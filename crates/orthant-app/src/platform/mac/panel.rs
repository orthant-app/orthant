//! The overlay panel's overrides. GPUI opens every `WindowKind::PopUp` as its
//! private class `GPUIPanel`, which answers yes to `canBecomeKeyWindow` and
//! `canBecomeMainWindow` (gpui_platform_macos 0.3.0 `window.rs:423-430`), titled,
//! at level 101. Orthant's panel refuses key and main status, is borderless,
//! and floats (`macos/Runner/OverlayPanel.swift`).
//!
//! Class A only, each on one overlay instance, never on the class: AppKit's
//! public setters, sent to the `NSWindow` behind the view GPUI's public
//! `HasWindowHandle` gives. They are applied inside `open_window`'s build
//! closure: GPUI has already ordered the panel front (`show: true` with
//! `focus: false` is `orderFront:`, never `makeKeyAndOrderFront:`,
//! `window.rs:1379-1384`), but it has drawn nothing and no event can reach it
//! before the closure returns to the run loop.

use super::CGRect;
use super::fade::{self, FADE_IN, FADE_OUT, Fade};
use super::monitors;
use crate::flags::Flags;
use crate::log;
use crate::platform::{PanelSetup, Rect, Workaround};
use gpui::Window;
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Which windows every override here touches.
const OVERLAY_PANELS: &str = "each overlay panel: one GPUIPanel per display per summon, opened by \
    PanelHost::open as WindowKind::PopUp; no other window";

pub const KEY_ONLY_IF_NEEDED: Workaround = Workaround {
    name: "becomes-key-only-if-needed",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI opens WindowKind::PopUp as an NSPanel subclass, and GPUIView defines no \
        needsPanelToBecomeKey (configure checks the first with isKindOfClass: NSPanel and skips \
        this override, logged, when it fails). \
        A click makes a panel key only when the view hit needs it (NSPanel \
        becomesKeyOnlyIfNeeded): GPUIView defines no needsPanelToBecomeKey, so NSView's NO \
        applies. GPUI never makes a PopUp it opened with focus: false key on its own: only \
        Window::activate_window, simple fullscreen and moving a tab call makeKeyAndOrderFront \
        (window.rs:646, 1596, 1899), and the app calls none. Set once after open, before the \
        first event; GPUI never sets it, and panels are never re-shown, since each summon opens \
        new ones.",
};

/// `NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel`.
const STYLE_BORDERLESS_NONACTIVATING: usize = 1 << 7;

pub const BORDERLESS: Workaround = Workaround {
    name: "borderless-style",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI opens WindowKind::PopUp as an NSPanel subclass, and GPUIView defines no \
        needsPanelToBecomeKey (configure checks the first with isKindOfClass: NSPanel and skips \
        this override, logged, when it fails: the non-activating bit is valid only on an NSPanel). \
        GPUI opens a PopUp titled, full-size-content and non-activating, and reads the \
        style mask for fullscreen and content layout (window.rs:936, 957, 1353, 2144, 3874), \
        which do not require a titlebar. The traffic-light code finds no buttons and \
        returns. The non-activating bit is kept, never toggled after init.",
};

/// `NSFloatingWindowLevel`, Orthant's `level = .floating`.
const NS_FLOATING_WINDOW_LEVEL: isize = 3;

pub const LEVEL_FLOATING: Workaround = Workaround {
    name: "level-floating",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI sets a PopUp's level once, at open (NSPopUpWindowLevel 101, window.rs:1323), \
        and never again.",
};

/// `canJoinAllSpaces | transient | stationary | fullScreenAuxiliary`.
const COLLECTION: usize = (1 << 0) | (1 << 3) | (1 << 4) | (1 << 8);

pub const COLLECTION_BEHAVIOR: Workaround = Workaround {
    name: "collection-behavior",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI sets a PopUp's collection behaviour once, at open (canJoinAllSpaces and \
        fullScreenAuxiliary, window.rs:1328), and never again; this adds stationary and \
        transient, which keep it out of Mission Control.",
};

pub const NO_SHADOW: Workaround = Workaround {
    name: "no-shadow",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI never sets a window's shadow.",
};

pub const KEEP_ON_DEACTIVATE: Workaround = Workaround {
    name: "hides-on-deactivate-off",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI never sets hidesOnDeactivate, whose NSPanel default (YES) would hide the \
        panels whenever the app resigns active.",
};

pub const NO_FILE_DROPS: Workaround = Workaround {
    name: "no-file-drops",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "gpui_platform_macos 0.3.0 registers file drops once on the window at creation \
        (window.rs:1129-1133). A Finder drop sends Submit (window.rs:4092-4100), which calls \
        cx.activate(true) even on nonactivating panels (gpui 0.3.0 window.rs:6697-6699). \
        Unregister on this window before AppKit can deliver the drag.",
};

/// Orthant's panel is non-opaque with a clear background, and never sets
/// `ignoresMouseEvents` (OverlayPanel.swift:68-70): AppKit's default decides
/// where a press on a transparent pixel goes, the same window state on both.
pub const CLEAR_BACKGROUND: Workaround = Workaround {
    name: "clear-background",
    class: 'A',
    windows: OVERLAY_PANELS,
    assumes: "GPUI sets a transparent window's opacity and background once, in \
        set_background_appearance from Window::new (gpui 0.3.0 window.rs:2037; \
        gpui_platform_macos 0.3.0 window.rs:1958-1974): setOpaque NO and a black background at \
        alpha 0.0001 rather than clearColor, \"to avoid broken shadow\". It sets them again only \
        through Window::set_background_appearance, which the app never calls, and these panels \
        have no shadow (no-shadow). This sets setOpaque NO and [NSColor clearColor], Orthant's \
        isOpaque = false and backgroundColor = .clear, after GPUI's setting, on the instance. \
        Like Orthant it leaves ignoresMouseEvents unset, so AppKit's default for a non-opaque \
        window decides whether a press on a clear pixel reaches the panel; the facts line reads \
        all three back. The renderer's own transparency (update_transparency) is untouched.",
};

/// Own a retain for the entire live and fading lifetime. Only a GPUI
/// AppKit view on the main thread can supply the window. AnyObject is !Send.
#[derive(Clone)]
pub(super) struct NativePanel(objc2::rc::Retained<AnyObject>);

impl NativePanel {
    pub(super) fn raw(&self) -> *mut AnyObject {
        objc2::rc::Retained::as_ptr(&self.0).cast_mut()
    }
    pub(super) fn address(&self) -> usize {
        self.raw() as usize
    }
}

/// The `NSWindow` behind a GPUI window, through its public handle: the view
/// GPUI hands out, then that view's window.
pub(super) fn native_window(window: &Window) -> Option<NativePanel> {
    // The trait's method: `Window` has an inherent `window_handle()` of its own,
    // GPUI's handle to the window, which says nothing native.
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let view = appkit.ns_view.as_ptr() as *mut AnyObject;
    // SAFETY: `ns_view` is the live GPUIView of this window.
    let native: *mut AnyObject = unsafe { msg_send![view, window] };
    // SAFETY: the borrowed GPUI view holds this window live during lookup.
    unsafe { objc2::rc::Retained::retain(native) }.map(NativePanel)
}

/// Which overrides a window gets, in order, and which it must skip: on an
/// `NSPanel` all of them, `becomes-key-only-if-needed` first and the fade last;
/// on any other window,
/// not the two only an `NSPanel` answers (`setBecomesKeyOnlyIfNeeded:`, and the
/// non-activating style bit), which would raise an Objective-C exception across
/// the Rust boundary, an abort, rather than a refusal.
pub fn plan(is_panel: bool) -> (Vec<Workaround>, Vec<Workaround>) {
    let all = [
        KEY_ONLY_IF_NEEDED,
        BORDERLESS,
        LEVEL_FLOATING,
        COLLECTION_BEHAVIOR,
        NO_SHADOW,
        KEEP_ON_DEACTIVATE,
        NO_FILE_DROPS,
        CLEAR_BACKGROUND,
        FADE_IN,
        FADE_OUT,
    ];
    let panel_only =
        |w: &Workaround| w.name == KEY_ONLY_IF_NEEDED.name || w.name == BORDERLESS.name;
    if is_panel {
        (all.to_vec(), Vec::new())
    } else {
        all.into_iter().partition(|w| !panel_only(w))
    }
}

/// Of the overrides `plan` gives a window, the ones sent at open, which are
/// the ones logged: `fade-out` is the host's, sent (and logged) at the
/// dismissal; `fade-in` sends nothing under Reduce Motion, so it is neither
/// sent nor logged then.
pub fn sent_at_open(apply: &[Workaround], setup: &PanelSetup) -> Vec<Workaround> {
    let fades_in = Fade::new(true, setup.reduce_motion).ms() > 0;
    apply
        .iter()
        .copied()
        .filter(|w| *w != FADE_OUT && (*w != FADE_IN || fades_in))
        .collect()
}

/// Whether `window` is an `NSPanel` (GPUI's `GPUIPanel` is one).
fn is_panel(panel: &NativePanel) -> bool {
    let window = panel.raw();
    // SAFETY: `isKindOfClass:` on a live object, with a class AppKit defines.
    let answer: Bool = unsafe { msg_send![window, isKindOfClass: class!(NSPanel)] };
    answer.as_bool()
}

/// Applies the overrides to `window`, unless `--no-overrides`. An override this
/// window cannot take is skipped and logged as `workaround: skipped`. The fade
/// in starts here, last, with Reduce Motion as the summon read it; the fade out
/// is the host's, at the dismissal.
pub(super) fn configure(
    native: &NativePanel,
    flags: &Flags,
    setup: &PanelSetup,
) -> Vec<Workaround> {
    if flags.no_overrides {
        return Vec::new();
    }
    let panel = native.raw();
    let (planned, skip) = plan(is_panel(native));
    let apply = sent_at_open(&planned, setup);
    for w in &skip {
        // SAFETY: the class name of a live object.
        let kind = unsafe { (*panel).class().name().to_string_lossy().into_owned() };
        log::line(
            "workaround: skipped",
            &[
                ("name", w.name.into()),
                ("class", w.class.to_string()),
                ("reason", "not-an-NSPanel".into()),
                ("window-class", kind),
            ],
        );
    }
    for w in &apply {
        // SAFETY: NSPanel setters only on an NSPanel (plan keeps them off any
        // other window), NSWindow setters on any window; main thread.
        unsafe {
            match w.name {
                "becomes-key-only-if-needed" => {
                    let _: () = msg_send![panel, setBecomesKeyOnlyIfNeeded: Bool::YES];
                }
                "borderless-style" => {
                    let _: () = msg_send![panel, setStyleMask: STYLE_BORDERLESS_NONACTIVATING];
                }
                "level-floating" => {
                    let _: () = msg_send![panel, setLevel: NS_FLOATING_WINDOW_LEVEL];
                }
                "collection-behavior" => {
                    let _: () = msg_send![panel, setCollectionBehavior: COLLECTION];
                }
                "no-shadow" => {
                    let _: () = msg_send![panel, setHasShadow: Bool::NO];
                }
                "hides-on-deactivate-off" => {
                    let _: () = msg_send![panel, setHidesOnDeactivate: Bool::NO];
                }
                "no-file-drops" => {
                    let _: () = msg_send![panel, unregisterDraggedTypes];
                }
                "clear-background" => {
                    let clear: *mut AnyObject = msg_send![class!(NSColor), clearColor];
                    let _: () = msg_send![panel, setOpaque: Bool::NO];
                    let _: () = msg_send![panel, setBackgroundColor: clear];
                }
                "fade-in" => fade::fade_in(native, Fade::new(true, setup.reduce_motion)),
                other => unreachable!("plan names no override {other}"),
            }
        }
    }
    apply
}

/// What a panel is, read back from AppKit after the overrides: evidence of the
/// class the overrides worked on and of what they set.
pub struct Facts {
    pub class: String,
    pub can_become_key: bool,
    pub can_become_main: bool,
    /// None on a window that is not an NSPanel, which has no such property.
    pub key_only_if_needed: Option<bool>,
    pub level: isize,
    pub style: usize,
    pub collection: usize,
    pub shadow: bool,
    pub hides_on_deactivate: bool,
    pub frame: Rect,
    pub opaque: bool,
    /// The window background colour's alpha: 0.0001 as GPUI leaves it, 0
    /// once cleared.
    pub background_alpha: f64,
    pub ignores_mouse_events: bool,
}

pub(super) fn facts(native: &NativePanel) -> Facts {
    let panel = native.raw();
    let key_only_if_needed = is_panel(native).then(|| {
        // SAFETY: an NSPanel getter on an NSPanel.
        let value: Bool = unsafe { msg_send![panel, becomesKeyOnlyIfNeeded] };
        value.as_bool()
    });
    // SAFETY: NSWindow getters on a live window, on the main thread.
    unsafe {
        let class = (*panel).class().name().to_string_lossy().into_owned();
        let can_become_key: Bool = msg_send![panel, canBecomeKeyWindow];
        let can_become_main: Bool = msg_send![panel, canBecomeMainWindow];
        let level: isize = msg_send![panel, level];
        let style: usize = msg_send![panel, styleMask];
        let collection: usize = msg_send![panel, collectionBehavior];
        let shadow: Bool = msg_send![panel, hasShadow];
        let hides: Bool = msg_send![panel, hidesOnDeactivate];
        let frame: CGRect = msg_send![panel, frame];
        let opaque: Bool = msg_send![panel, isOpaque];
        let background: *mut AnyObject = msg_send![panel, backgroundColor];
        let background_alpha: f64 = if background.is_null() {
            -1.0
        } else {
            msg_send![background, alphaComponent]
        };
        let ignores: Bool = msg_send![panel, ignoresMouseEvents];
        Facts {
            class,
            can_become_key: can_become_key.as_bool(),
            can_become_main: can_become_main.as_bool(),
            key_only_if_needed,
            level,
            style,
            collection,
            shadow: shadow.as_bool(),
            hides_on_deactivate: hides.as_bool(),
            frame: monitors::to_top_left(frame, monitors::primary_height()),
            opaque: opaque.as_bool(),
            background_alpha,
            ignores_mouse_events: ignores.as_bool(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[Workaround]) -> Vec<&'static str> {
        list.iter().map(|w| w.name).collect()
    }

    #[test]
    fn a_window_that_is_not_a_panel_skips_the_panel_only_overrides() {
        // A GPUI that opened a PopUp as a plain NSWindow must get a logged
        // refusal for the two NSPanel-only messages, never the messages.
        let (apply, skip) = plan(false);
        assert_eq!(
            names(&apply),
            [
                "level-floating",
                "collection-behavior",
                "no-shadow",
                "hides-on-deactivate-off",
                "no-file-drops",
                "clear-background",
                "fade-in",
                "fade-out",
            ]
        );
        assert_eq!(
            names(&skip),
            ["becomes-key-only-if-needed", "borderless-style"]
        );
    }

    #[test]
    fn a_panel_gets_every_override_key_status_first() {
        let (apply, skip) = plan(true);
        assert_eq!(
            names(&apply),
            [
                "becomes-key-only-if-needed",
                "borderless-style",
                "level-floating",
                "collection-behavior",
                "no-shadow",
                "hides-on-deactivate-off",
                "no-file-drops",
                "clear-background",
                "fade-in",
                "fade-out",
            ]
        );
        assert!(skip.is_empty());
        assert!(apply.iter().all(|w| w.class == 'A'));
        for w in [KEY_ONLY_IF_NEEDED, BORDERLESS] {
            assert!(
                w.assumes.starts_with(
                    "GPUI opens WindowKind::PopUp as an NSPanel subclass, and GPUIView defines no \
                     needsPanelToBecomeKey"
                ),
                "{}: {}",
                w.name,
                w.assumes
            );
        }
    }

    #[test]
    fn only_what_is_sent_at_open_is_logged_at_open() {
        // The log never names an override that was not done (spec).
        let (apply, _) = plan(true);
        let moving = sent_at_open(
            &apply,
            &PanelSetup {
                reduce_motion: false,
            },
        );
        assert!(moving.contains(&FADE_IN), "the fade in is sent");
        assert!(
            !moving.contains(&FADE_OUT),
            "the fade out is the dismissal's"
        );
        let still = sent_at_open(
            &apply,
            &PanelSetup {
                reduce_motion: true,
            },
        );
        for sent in [&moving, &still] {
            assert!(
                names(sent).contains(&"no-file-drops"),
                "a Finder drop would activate the app"
            );
        }
        assert!(
            !still.contains(&FADE_IN) && !still.contains(&FADE_OUT),
            "under Reduce Motion no fade is sent"
        );
        let rest: Vec<Workaround> = apply
            .iter()
            .copied()
            .filter(|w| *w != FADE_IN && *w != FADE_OUT)
            .collect();
        assert_eq!(
            &still[..],
            &rest[..],
            "every other override is sent either way"
        );
        assert_eq!(
            &moving[..rest.len()],
            &rest[..],
            "in plan order, the fade in last"
        );
    }

    #[test]
    fn the_background_is_cleared_as_orthants_is() {
        // Orthant's panel: isOpaque = false, backgroundColor = .clear
        // (OverlayPanel.swift:68-69), and ignoresMouseEvents never set. The
        // override says what it assumes about GPUI's own setting.
        let w = CLEAR_BACKGROUND;
        assert_eq!(w.class, 'A');
        assert!(
            w.assumes.contains("set_background_appearance"),
            "{}",
            w.assumes
        );
        assert!(w.assumes.contains("ignoresMouseEvents"), "{}", w.assumes);
        assert!(plan(true).0.contains(&w) && plan(false).0.contains(&w));
    }
}

//! GPUI assumptions behind the Windows panels and the Settings window.

use crate::platform::Workaround;

const PANELS: &str = "each overlay panel at creation, one GPUI PopUp per monitor";

pub const NO_ACTIVATE_STYLE: Workaround = Workaround {
    name: "no-activate-style",
    class: 'A',
    windows: PANELS,
    assumes: "On the public HWND add WS_EX_NOACTIVATE to WS_EX_TOOLWINDOW | WS_EX_TOPMOST \
        (gpui_platform_windows 0.3.0 window.rs:501-524). GPUI never rewrites GWL_EXSTYLE. \
        Only fullscreen rewrites GWL_STYLE (window.rs:313-359). The style survives parking.",
};

pub const POPUP_STYLE: Workaround = Workaround {
    name: "popup-style",
    class: 'A',
    windows: PANELS,
    assumes: "A PopUp has style zero (gpui_platform_windows 0.3.0 window.rs:501-502). \
        Windows supplies a caption and GPUI restores only the top after DefWindowProcW \
        (events.rs:779-800), insetting the client. Set WS_POPUP and clear WS_CAPTION | WS_SYSMENU \
        like windows_overlay_set.cpp, then SWP_FRAMECHANGED. GPUI caches that old frame \
        (window.rs:1420-1437) until events.rs:888 or 1233. No stale readers apply. Initial \
        placement (window.rs:589) precedes restyling and is never activated. We never resize \
        (window.rs:678) or call calculate_window_bounds (window.rs:230) for fullscreen \
        or a cascade (explicit bounds, gpui 0.3.0 window.rs:1967-1985). WM_GETMINMAXINFO \
        returns early without window_min_size (events.rs:211-221).",
};

pub const MOUSE_ACTIVATE_SUBCLASS: Workaround = Workaround {
    name: "mouse-activate-subclass",
    class: 'B',
    windows: PANELS,
    assumes: "The subclass pre-empts the intentional MA_ACTIVATE in \
        gpui_platform_windows 0.3.0 events.rs:91-97 with MA_NOACTIVATE. GPUI keeps its own \
        window procedure and GWLP_USERDATA (window.rs:1453-1512). Remove on WM_NCDESTROY.",
};

pub const REFIT_AFTER_DPI_CHANGE: Workaround = Workaround {
    name: "refit-after-dpi-change",
    class: 'B',
    windows: PANELS,
    assumes: "DefSubclassProc lets gpui_platform_windows 0.3.0 events.rs:877-949 set \
        the scale and apply the non-maximized suggested rectangle first. Then refit the \
        work area. WM_SIZE updates renderer and logical size synchronously (events.rs:226-274). \
        The initial placement needs bounds_changed after show.",
};

pub const PLACE_ON_WORK_AREA: Workaround = Workaround {
    name: "place-on-work-area",
    class: 'B',
    windows: PANELS,
    assumes: "gpui_platform_windows 0.3.0 window.rs:558-601 creates at CW_USEDEFAULT and \
        saves show=false placement for activate, which calls SendInput and SetForegroundWindow \
        (window.rs:835-886). Use SetWindowPos with SWP_NOACTIVATE and HWND_TOPMOST. Resize and \
        move callbacks can miss the borrowed app in open_window (gpui 0.3.0 window.rs:2461-2482, \
        app/async_context.rs:88-98). After show call bounds_changed (window.rs:3451-3472). \
        The backend now defers display changes (events.rs:962-976), but moved still runs \
        synchronously (events.rs:177-208). Replay only the final WM_MOVE from the message \
        loop after placement (held_move.rs).",
};

pub const SHOW_NO_ACTIVATE: Workaround = Workaround {
    name: "show-no-activate",
    class: 'A',
    windows: PANELS,
    assumes: "ShowWindow(SW_SHOWNOACTIVATE) after overrides and placement matches \
        the focus=false command in gpui_platform_windows 0.3.0 window.rs:590-601. Never activate.",
};

pub const DISMISS_ON_DPI_CHANGE: Workaround = Workaround {
    name: "dismiss-on-dpi-change",
    class: 'B',
    windows: PANELS,
    assumes: "Observes only after gpui_platform_windows 0.3.0 events.rs:877-949 and refit. \
        WM_DPICHANGED during initial placement precedes the placed mark. Later changes invalidate \
        the layout and end the session, including when the host must rebuild parked windows.",
};

/// Not a panel override, and so not in `ALL` (nothing is applied to the
/// window, and no panel logs it): the overlay view's compensation for a GPUI
/// bug, recorded here beside the overrides because it rests on GPUI's Windows
/// backend in the same way.
#[cfg(test)]
pub const HOVER_EDGE_ENTRY: Workaround = Workaround {
    name: "hover-edge-entry",
    class: 'A',
    windows: "each overlay panel: read in the panel view's paint and before its press handler \
        (overlay/view.rs, overlay/input.rs hover_entered); Windows only",
    assumes: "gpui_platform_windows 0.3.0 suppresses identical moves without a button \
        (events.rs:376-383), yet the position survives a leave (events.rs:399-413). \
        Work around this upstream bug with the rising edge of is_window_hovered, set first \
        (events.rs:355,1468-1488, gpui 0.3.0 window.rs:2565-2581,3667-3680).",
};

const RESIDENT_PANELS: &str = "each overlay panel by default, unless --per-summon-panels is set";

/// Not in `ALL`: logged as a resident panel is parked, not as a panel opens.
pub const RESIDENT_HIDE: Workaround = Workaround {
    name: "resident-hide",
    class: 'A',
    windows: RESIDENT_PANELS,
    assumes: "DWMWA_CLOAK then ShowWindow(SW_HIDE) hides the last composition frame \
        (gpui_renderer_d3d11 0.3.0 directx_renderer.rs:1413). Close on cloak failure. \
        gpui_platform_windows 0.3.0 hides on destruction (window.rs:634), shows only at creation \
        or activation (window.rs:590-601,835-886). It reads DWMWA_CLOAKED (window.rs:1733-1751). \
        Vsync still invalidates hidden windows (platform.rs:488-515) but drops frame signals.",
};

/// Not in `ALL`: logged as a parked panel is shown again, in place of the
/// rows a new panel logs.
pub const RESIDENT_SHOW: Workaround = Workaround {
    name: "resident-show",
    class: 'A',
    windows: RESIDENT_PANELS,
    assumes: "After matching monitor set, work area, HWND rect and DPI, replace_root \
        (gpui 0.3.0 window.rs:3000-3013) refreshes a new view. SetWindowPos with \
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE then ShowWindow(SW_SHOWNOACTIVATE). \
        gpui_platform_windows 0.3.0 events.rs:1283-1293 asks for a draw on show. A borrowed app \
        cannot be updated (app/async_context.rs:93). Vsync still invalidates cloaked windows \
        (platform.rs:488-515), which can request a frame without a signal (events.rs:1409-1418). \
        Signal after draw and present (window.rs:2372-2374,3268-3273). Lift DWMWA_CLOAK \
        only for the same root. Remove on failure or timeout before rollback \
        (app.rs:3562-3566).",
};

/// All seven, in the order a panel logs them.
#[cfg(test)]
pub const ALL: [Workaround; 7] = [
    NO_ACTIVATE_STYLE,
    POPUP_STYLE,
    MOUSE_ACTIVATE_SUBCLASS,
    REFIT_AFTER_DPI_CHANGE,
    PLACE_ON_WORK_AREA,
    SHOW_NO_ACTIVATE,
    DISMISS_ON_DPI_CHANGE,
];

// Separate from ALL: no panel applies or logs these.
#[cfg(test)]
const SETTINGS: &[Workaround] = &[
    Workaround {
        name: "settings-frame",
        class: 'A',
        windows: "the Settings window only",
        assumes: "gpui_platform_windows 0.3.0 window.rs:487-520 gives a resizable normal \
            window WS_THICKFRAME and WS_MAXIMIZEBOX together. Clear only WS_MAXIMIZEBOX. \
            Set both icons with WM_SETICON on the public HWND (window.rs:607-615), leaving \
            the shared class icon alone (window.rs:1453-1468).",
    },
    Workaround {
        name: "settings-subclass",
        class: 'B',
        windows: "the Settings window only",
        assumes: "Keep gpui_platform_windows 0.3.0 window.rs:1471-1514 and GWLP_USERDATA. \
            Answer WM_GETMINMAXINFO without a GPUI minimum (events.rs:211-223). Map the \
            system title bar's hit after GPUI (events.rs:978-1008). Pass WM_EXITSIZEMOVE \
            and GPUI's timer 1 through (events.rs:34,295-312), and WM_CLOSE for the \
            should_close callback (events.rs:318-325). Remove on WM_NCDESTROY.",
    },
    Workaround {
        name: "settings-place",
        class: 'B',
        windows: "the Settings window only",
        assumes: "gpui_platform_windows 0.3.0 window.rs:558-601 leaves show=false at \
            CW_USEDEFAULT. Leave initial_placement unused (window.rs:597-600). Calling \
            activate_window would apply it (window.rs:841,376-399) and move the window. \
            Let WM_DPICHANGED take the suggested frame before final sizing \
            (events.rs:877-949). WM_MOVE and WM_SIZE call back synchronously \
            (events.rs:177-208,226-274). Place outside the App borrow so bounds_changed \
            reaches the window (gpui 0.3.0 window.rs:2461-2478, app/async_context.rs:88-98).",
    },
    Workaround {
        name: "settings-activate-after-a11y",
        class: 'A',
        windows: "the Settings window only",
        assumes: "Upstream race in gpui_platform_windows 0.3.0: activation during creation \
            (window.rs:590-601) loses WM_ACTIVATE before the adapter exists (events.rs:802-813). \
            a11y_init seeds focus from one GetForegroundWindow snapshot (window.rs:1109-1127). \
            Open without focus. Post SetForegroundWindow after adapter creation (gpui 0.3.0 \
            window.rs:2045-2066), without waiting for a tree or using GPUI activation \
            (SendInput for Alt, gpui_platform_windows window.rs:835-886).",
    },
    Workaround {
        name: "settings-show",
        class: 'A',
        windows: "the Settings window only",
        assumes: "Show under DWMWA_CLOAK with SW_SHOWNA to keep the arranged frame. Restore \
            a minimized window with SW_SHOWNOACTIVATE before placing it. Windows 11 puts off a \
            change of scale for a hidden or cloaked window. Before placing one again, show it \
            twice as an icon with SW_SHOWMINNOACTIVE, not yet cloaked. gpui_platform_windows \
            0.3.0 parks request_frame on SIZE_MINIMIZED and a second one would erase it \
            (events.rs:231-253). It draws on show (events.rs:1283-1293). Vsync invalidates cloaked windows \
            (platform.rs:488-515), which can request frames without a signal (events.rs:1409-1418). \
            Reveal after present (gpui 0.3.0 window.rs:2372-2374) or the shared deadline.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_window_has_its_own_register() {
        let classes: Vec<_> = SETTINGS.iter().map(|w| (w.name, w.class)).collect();
        assert_eq!(
            classes,
            [
                ("settings-frame", 'A'),
                ("settings-subclass", 'B'),
                ("settings-place", 'B'),
                ("settings-activate-after-a11y", 'A'),
                ("settings-show", 'A'),
            ]
        );
        for w in SETTINGS {
            assert_eq!(w.windows, "the Settings window only");
            assert!(!ALL.iter().any(|panel| panel.name == w.name));
            assert!(
                w.assumes.contains("0.3.0") && w.assumes.contains(".rs:"),
                "{}",
                w.name
            );
        }
        let activation = SETTINGS[3].assumes;
        for detail in [
            "WM_ACTIVATE",
            "a11y_init",
            "SetForegroundWindow",
            "SendInput",
        ] {
            assert!(activation.contains(detail), "{detail}");
        }
        for detail in ["initial_placement", "activate_window"] {
            assert!(SETTINGS[2].assumes.contains(detail), "{detail}");
        }
        for detail in [
            "request_frame",
            "SIZE_MINIMIZED",
            "SW_SHOWNA",
            "SW_SHOWNOACTIVATE",
            "SW_SHOWMINNOACTIVE",
        ] {
            assert!(SETTINGS[4].assumes.contains(detail), "{detail}");
        }
    }

    #[test]
    fn every_workaround_says_what_it_rests_on() {
        // class is pinned here, so a label cannot drift back.
        let classes: Vec<(&str, char)> = ALL.iter().map(|w| (w.name, w.class)).collect();
        assert_eq!(
            classes,
            [
                ("no-activate-style", 'A'),
                ("popup-style", 'A'),
                ("mouse-activate-subclass", 'B'),
                ("refit-after-dpi-change", 'B'),
                ("place-on-work-area", 'B'),
                ("show-no-activate", 'A'),
                ("dismiss-on-dpi-change", 'B'),
            ]
        );
        for w in ALL {
            assert!(w.assumes.contains(".rs:"), "{} cites GPUI's source", w.name);
            assert!(w.windows.starts_with("each overlay panel"), "{}", w.name);
        }
        assert!(MOUSE_ACTIVATE_SUBCLASS.assumes.contains("pre-empts"));
        assert!(PLACE_ON_WORK_AREA.assumes.contains("bounds_changed"));
        assert!(
            PLACE_ON_WORK_AREA.assumes.contains("held_move.rs"),
            "the held WM_MOVE is on the record"
        );
        assert!(DISMISS_ON_DPI_CHANGE.assumes.contains("Observes only"));
    }

    #[test]
    fn register_assumptions_reference_pinned_gpui_version() {
        let registered = ALL
            .into_iter()
            .chain([HOVER_EDGE_ENTRY, RESIDENT_HIDE, RESIDENT_SHOW]);
        for row in registered {
            assert!(row.assumes.contains("0.3.0"), "{}", row.name);
            assert!(!row.name.contains("settings"));
            assert!(row.windows.starts_with("each overlay panel"));
        }
    }

    #[test]
    fn the_popup_style_says_why_the_client_was_inset() {
        // WM_NCCALCSIZE that keeps the frame on three sides, and Orthant's
        // WS_POPUP, each cited; public Win32 on the exposed HWND, class A.
        let w = POPUP_STYLE;
        assert_eq!((w.name, w.class), ("popup-style", 'A'));
        assert!(w.assumes.contains("window.rs:501-502") && w.assumes.contains("events.rs:779-800"));
        assert!(w.assumes.contains("WS_POPUP") && w.assumes.contains("WS_CAPTION | WS_SYSMENU"));
        assert!(
            w.assumes.contains("windows_overlay_set.cpp") && w.assumes.contains("SWP_FRAMECHANGED")
        );
        // named, each with why the panels never reach it.
        for reader in [
            "window.rs:678",
            "window.rs:230",
            "events.rs:211",
            "window.rs:589",
        ] {
            assert!(w.assumes.contains(reader), "popup-style names {reader}");
        }
        assert!(w.assumes.contains("resize") && w.assumes.contains("calculate_window_bounds"));
        assert!(w.assumes.contains("WM_GETMINMAXINFO") && w.assumes.contains("window_min_size"));
    }

    #[test]
    fn the_hover_edge_entry_is_recorded_and_not_applied() {
        // it compensates for, and not a panel override, so no panel logs it.
        let w = HOVER_EDGE_ENTRY;
        assert_eq!((w.name, w.class), ("hover-edge-entry", 'A'));
        assert!(w.windows.starts_with("each overlay panel"));
        assert!(w.assumes.contains("events.rs:376-383") && w.assumes.contains("events.rs:399-413"));
        assert!(w.assumes.contains("is_window_hovered") && w.assumes.contains("upstream bug"));
        assert!(
            !ALL.iter().any(|a| a.name == w.name),
            "not a panel override"
        );
    }

    /// The resident lifecycle's two rows, class A (public OS API on
    /// the exposed handle, and GPUI's public replace_root), each with its
    /// lifecycle assumption and the GPUI lines it rests on; not in ALL, which
    /// holds what every panel logs as it opens, since a resident panel logs
    /// them as it is hidden and as it is shown again.
    #[test]
    fn the_resident_rows_are_class_a_and_say_their_lifecycle() {
        assert_eq!(
            (RESIDENT_HIDE.name, RESIDENT_HIDE.class),
            ("resident-hide", 'A')
        );
        assert_eq!(
            (RESIDENT_SHOW.name, RESIDENT_SHOW.class),
            ("resident-show", 'A')
        );
        for w in [RESIDENT_HIDE, RESIDENT_SHOW] {
            assert!(
                w.windows.starts_with("each overlay panel")
                    && w.windows.contains("--per-summon-panels"),
                "{}",
                w.name
            );
            assert!(w.assumes.contains(".rs:"), "{} cites GPUI's source", w.name);
            assert!(
                w.assumes.contains("DWMWA_CLOAK"),
                "{}: the cloak that hides the last frame",
                w.name
            );
            assert!(
                !ALL.iter().any(|a| a.name == w.name),
                "{} is not logged by every panel",
                w.name
            );
        }
        let hide = RESIDENT_HIDE.assumes;
        assert!(
            hide.contains("ShowWindow(SW_HIDE)") && hide.contains("window.rs:634"),
            "GPUI hides only as it destroys"
        );
        assert!(
            hide.contains("platform.rs:488-515"),
            "the vsync thread, which draws no hidden window"
        );
        let show = RESIDENT_SHOW.assumes;
        assert!(
            show.contains("SetWindowPos") && show.contains("SWP_NOMOVE | SWP_NOSIZE"),
            "no move, no size"
        );
        assert!(show.contains("ShowWindow(SW_SHOWNOACTIVATE)"));
        assert!(
            show.find("SetWindowPos") < show.find("ShowWindow(SW_SHOWNOACTIVATE)"),
            "SetWindowPos, then the show"
        );
        assert!(
            show.contains("replace_root") && show.contains("window.rs:2372-2374"),
            "a fresh view, uncloaked after its present"
        );
        assert!(
            show.contains("events.rs:1283-1293"),
            "the show's WM_SHOWWINDOW, which draws nothing while the app is borrowed"
        );
    }
}

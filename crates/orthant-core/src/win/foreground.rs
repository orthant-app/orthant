//! Which foreground changes end a session: Orthant's click-away on Windows
//! (`ClassifyForegroundMove`, `windows/runner/overlay_rules.cpp`, and the shell
//! surfaces of `windows_overlay_set.cpp:197`). A panel covers its monitor's
//! work area, so a click outside every panel lands on the taskbar, which takes
//! the foreground; so do Alt+Tab, Start and a notification.
//!
//! A session has a captured window, whose process keeps it: the `owner`,
//! taken from the capture (`PanelHost::watch_clicks`), never read from the
//! foreground.

/// Where the foreground went while a session is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForegroundMove {
    /// A window of the app's own thread (its panels, which in the negative
    /// control can take the foreground when clicked), or one of the owner's
    /// own: the session stays.
    Stays,
    /// The taskbar, Start, Alt+Tab or another of the shell's surfaces.
    Shell,
    /// Another thread of this process owns the foreground window.
    OwnProcess,
    /// Another app's window.
    OtherApp,
}

/// `ClassifyForegroundMove`, unchanged: `pid` and `thread` own the new
/// foreground window, `shell` says whether it is one of [`SHELL_SURFACES`].
pub fn classify(
    pid: u32,
    thread: u32,
    shell: bool,
    own_pid: u32,
    own_thread: u32,
    owner: u32,
) -> ForegroundMove {
    if pid == own_pid && thread == own_thread {
        return ForegroundMove::Stays;
    }
    if pid == owner && !shell {
        return ForegroundMove::Stays;
    }
    if shell {
        return ForegroundMove::Shell;
    }
    if pid == own_pid {
        return ForegroundMove::OwnProcess;
    }
    ForegroundMove::OtherApp
}

/// The `to` of an `overlay foreground moved:` line, in Orthant's words
/// (`OnForeground`): `shell`, or `process <pid>`.
pub fn describe(change: ForegroundMove, pid: u32) -> String {
    match change {
        ForegroundMove::Shell => "shell".into(),
        ForegroundMove::OwnProcess => "own process".into(),
        _ => format!("process {pid}"),
    }
}

/// Taskbars and overflow flyouts that can take focus during a tray click.
pub const TRAY_CLASSES: [&str; 4] = [
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
];

pub fn is_tray_class(class: &str) -> bool {
    TRAY_CLASSES.contains(&class)
}

/// `kShellSurfaces`: the desktop (Win+D), the taskbars, the tray's overflow,
/// Start and Search, Alt+Tab (whose first foreground window is a
/// ForegroundStaging) and Task View. They end a session whatever their process.
pub const SHELL_SURFACES: [&str; 10] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "ForegroundStaging",
    "MultitaskingViewFrame",
];

pub fn is_shell_surface(class: &str) -> bool {
    SHELL_SURFACES.contains(&class)
}

/// The window classes Orthant's `isPlaceable` refuses whatever the window's
/// state, exactly: `kDesktopClasses`, `kTrayClasses` and
/// `kShellSurfaceClasses` (`lib/core/windows_capture.dart:5,10-15,22-26`),
/// with `#32768`, a menu. [`SHELL_SURFACES`] stays the click-away's list,
/// `windows_overlay_set.cpp:197`'s, which has no `#32768`: the captured app's
/// own menu is not the user going elsewhere (`:190-196`).
pub const NOT_PLACEABLE_CLASSES: [&str; 9] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "#32768",
];

pub fn is_unplaceable_class(class: &str) -> bool {
    NOT_PLACEABLE_CLASSES.contains(&class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_moves_follow_orthants_rule() {
        // overlay_rules_test.cpp, ForegroundMoves(), case for case.
        let (own, runner, sparkle, captured, other) = (10, 1, 2, 20, 30);
        assert_eq!(
            classify(own, runner, false, own, runner, captured),
            ForegroundMove::Stays,
            "own thread"
        );
        assert_eq!(
            classify(own, sparkle, false, own, runner, captured),
            ForegroundMove::OwnProcess,
            "own process"
        );
        assert_eq!(
            classify(captured, 7, false, own, runner, captured),
            ForegroundMove::Stays,
            "the owner's window"
        );
        assert_eq!(
            classify(captured, 7, true, own, runner, captured),
            ForegroundMove::Shell,
            "a shell surface"
        );
        assert_eq!(
            classify(other, 7, true, own, runner, captured),
            ForegroundMove::Shell,
            "the taskbar"
        );
        assert_eq!(
            classify(other, 7, false, own, runner, captured),
            ForegroundMove::OtherApp,
            "another app"
        );
    }
}

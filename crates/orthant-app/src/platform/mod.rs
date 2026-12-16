//! Native window adapters and workaround metadata.
use orthant_core::log::Sink;
pub(crate) use orthant_core::platform::*;
use orthant_core::session::DisplayId;

#[cfg(target_os = "macos")]
pub(crate) mod mac;
pub(crate) mod single_instance;
pub(crate) mod tray;
#[cfg(any(target_os = "windows", test))]
mod win;

#[cfg(target_os = "macos")]
pub(crate) use mac::{finish_open, handle, native_left_mouse, start};
#[cfg(target_os = "windows")]
pub(crate) use win::{finish_open, handle, start};
#[cfg(target_os = "windows")]
pub(crate) fn native_left_mouse() -> bool {
    false
}

/// One workaround, as the spec's workaround register needs it. Logged as
/// `workaround: name=<name> class=<A|B|C|D> display=<id>` once per window it
/// is applied to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Workaround {
    pub name: &'static str,
    /// A, B, C or D (spec, "Workaround register").
    pub class: char,
    /// Which windows it touches.
    pub windows: &'static str,
    /// What it assumes about GPUI's window lifecycle.
    pub assumes: &'static str,
}

impl Workaround {
    pub fn log(&self, sink: &mut dyn Sink, display: DisplayId) {
        sink.line(
            "workaround:",
            &[
                ("name", self.name.to_string()),
                ("class", self.class.to_string()),
                ("display", display.to_string()),
            ],
        );
    }
}

#[cfg(target_os = "macos")]
/// What one summon decided once for all its panels, which an override needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelSetup {
    /// macOS: Reduce Motion was on at the summon (Orthant's
    /// `Accessibility.reduceMotionEnabled()`, read once in `show()`), so the
    /// panels appear without a fade. Unread on Windows, which has no fade.
    pub reduce_motion: bool,
}

// Remove these private signature checks as the shell wires the host calls.
const _: () = {
    use orthant_core::identity::AppIdentity;
    use orthant_core::tray::TrayEntry;
    use single_instance::{SingleInstanceError, SingleInstanceGuard};
    use tray::AppTray;
    let _: fn(&AppIdentity, &std::path::Path) -> Result<SingleInstanceGuard, SingleInstanceError> =
        SingleInstanceGuard::acquire;
    type CreateTray = fn(
        &AppIdentity,
        &[TrayEntry],
        Option<&str>,
        async_channel::Sender<NativeEvent>,
    ) -> Result<AppTray, String>;
    let _: CreateTray = AppTray::new;
    let _: fn(&mut AppTray, &[TrayEntry]) -> Result<(), String> = AppTray::sync_menu;
    #[cfg(target_os = "macos")]
    let _: fn(&AppTray) = AppTray::show_menu;
};

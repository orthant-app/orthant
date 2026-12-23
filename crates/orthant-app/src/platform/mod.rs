//! Native window adapters and workaround metadata.
use crate::ui::theme::{Appearance, Theme};
use crate::{log, overlay, store::Store};
use gpui::{App, Global};
use orthant_core::engine::{AppState, HotkeySummary};
use orthant_core::identity::{AppIdentity, PlatformKind};
use orthant_core::languages::Lang;
use orthant_core::log::Sink;
use orthant_core::login_item::LoginItemStatus;
pub(crate) use orthant_core::platform::*;
use orthant_core::session::DisplayId;
use orthant_core::strings::Strings;
use orthant_core::tray::{TrayEntry, tray_tooltip};
use tray::AppTray;

#[cfg(target_os = "macos")]
pub(crate) mod mac;
pub(crate) mod single_instance;
#[cfg_attr(target_os = "macos", path = "mac/storage.rs")]
#[cfg_attr(target_os = "windows", path = "win/storage.rs")]
pub(crate) mod storage;
pub(crate) mod tray;
#[cfg(any(target_os = "windows", test))]
pub(crate) mod win;

fn dark(cx: &App) -> bool {
    matches!(
        cx.window_appearance(),
        gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
    )
}

pub(crate) fn apply_appearance(cx: &mut App, appearance: Appearance) {
    Theme::set_appearance(cx, appearance);
    let theme = Theme::get(cx);
    log::line(
        "appearance:",
        &[
            ("dark", theme.dark.to_string()),
            ("accent", format!("{:08X}", theme.tokens.accent)),
            ("text", format!("{:.2}", theme.text_scale)),
            ("motion", theme.reduce_motion.to_string()),
        ],
    );
}

/// Consume this event here so it never enters the shortcut queue.
pub(crate) fn handle_appearance<H: Hotkeys, P, T>(
    event: NativeEvent,
    cx: &mut App,
    engine: &mut orthant_core::engine::AppEngine<H, P, T>,
    apply: impl FnOnce(&mut App),
) -> bool {
    if !matches!(event, NativeEvent::AppearanceChanged) {
        return false;
    }
    apply(cx);
    engine.set_text_scale(f64::from(Theme::get(cx).text_scale));
    true
}

#[cfg(target_os = "macos")]
pub(crate) use mac::{finish_open, handle, native_left_mouse, start, track_menu};
#[cfg(target_os = "windows")]
pub(crate) use win::{finish_open, handle, start, track_menu};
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

/// Resources shared by both UI-thread hosts. Only the initial menu sync
/// creates the tray. Its native handlers are process-wide and install once.
struct Shell {
    store: Store,
    tray: Option<AppTray>,
    initial_identity: Option<AppIdentity>,
    quit_reason: Option<&'static str>,
}

impl Shell {
    fn new(identity: AppIdentity, store: Store) -> Self {
        Self {
            store,
            tray: None,
            initial_identity: Some(identity),
            quit_reason: None,
        }
    }

    fn sync_tray(&mut self, entries: &[TrayEntry], events: &async_channel::Sender<NativeEvent>) {
        if let Some(identity) = self.initial_identity.take() {
            let tooltip = tray_tooltip(
                identity,
                PlatformKind::current(),
                None,
                Strings {
                    lang: Lang::En,
                    app: identity.display_name,
                },
            );
            match AppTray::new(&identity, entries, tooltip.as_deref(), events.clone()) {
                Ok(tray) => self.tray = Some(tray),
                Err(error) => log::line("tray: failed", &[("error", error)]),
            }
        } else if let Some(tray) = &mut self.tray
            && let Err(error) = tray.sync_menu(entries)
        {
            log::line("tray: sync failed", &[("error", error)]);
        }
    }

    fn ready(&self, summary: HotkeySummary) {
        log::line(
            "ready",
            &[
                ("registered", summary.registered.to_string()),
                ("refused", summary.refused.to_string()),
                (
                    "tray",
                    if self.tray.is_some() { "ok" } else { "failed" }.into(),
                ),
            ],
        );
    }

    fn persist_state(&mut self, state: &AppState) {
        if let Err(error) = self.store.save(state, &mut log::Stdout) {
            log::line("store: save failed", &[("error", error)]);
        }
    }

    fn request_quit(&mut self, reason: &'static str, events: &async_channel::Sender<NativeEvent>) {
        events.close();
        // In particular, send NIM_DELETE before the quit log and exit.
        drop(self.tray.take());
        self.quit_reason = Some(reason);
    }
}

/// The host global can only be removed once update_global has returned.
fn finish_update<G: Global>(
    cx: &mut App,
    events: Vec<overlay::OverlayEvent>,
    quit: Option<&'static str>,
) {
    overlay::publish(cx, events);
    if let Some(reason) = quit {
        drop(cx.remove_global::<G>());
        log::line("quit:", &[("reason", reason.into())]);
        cx.quit();
    }
}

fn log_login_status(status: LoginItemStatus) {
    let label = match status {
        LoginItemStatus::Disabled => "disabled",
        LoginItemStatus::Enabled => "enabled",
        LoginItemStatus::RequiresApproval => "requires-approval",
        LoginItemStatus::Unsupported => "unsupported",
    };
    log::line("login-item:", &[("status", label.into())]);
}

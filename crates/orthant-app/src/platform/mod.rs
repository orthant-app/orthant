//! Native window adapters and workaround metadata.
use crate::ui::theme::{Appearance, Theme};
use crate::{log, overlay, store::Store};
use async_channel::{Receiver, Sender};
use gpui::{App, Global};
use orthant_core::engine::{AppState, HotkeySummary};
use orthant_core::identity::{AppIdentity, PlatformKind};
use orthant_core::log::Sink;
use orthant_core::login_item::LoginItemStatus;
pub(crate) use orthant_core::platform::*;
use orthant_core::recovery::StoreProblem;
use orthant_core::screens::WindowView;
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
    apply_appearance_with(cx, appearance, &mut log::Stdout);
}

fn apply_appearance_with(cx: &mut App, appearance: Appearance, sink: &mut dyn Sink) {
    // The language may have installed a theme before the first system read.
    struct AppearanceLogged;
    impl Global for AppearanceLogged {}

    let previous = cx.try_global::<Theme>().copied();
    Theme::set_appearance(cx, appearance);
    if !cx.has_global::<AppearanceLogged>() {
        cx.set_global(AppearanceLogged);
    } else if previous.as_ref() == Some(Theme::get(cx)) {
        return;
    }
    let theme = Theme::get(cx);
    sink.line(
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
use mac::LoginItemWorker;
#[cfg(target_os = "macos")]
pub(crate) use mac::{finish_open, handle, languages, native_left_mouse, start, track_menu};
#[cfg(target_os = "windows")]
use win::LoginItemWorker;
#[cfg(target_os = "windows")]
pub(crate) use win::{finish_open, handle, languages, start, track_menu};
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

fn schedule_save(task: &mut Option<gpui::Task<()>>, events: &Sender<NativeEvent>, cx: &mut App) {
    let events = events.clone();
    let timer = cx
        .background_executor()
        .timer(std::time::Duration::from_millis(300));
    // Replacing the task cancels the previous wait.
    *task = Some(cx.spawn(async move |_| {
        timer.await;
        let _ = events.try_send(NativeEvent::SaveDue);
    }));
}

// Await replies in submission order even if GPUI resumes after several
// operations have already finished on the login worker.
fn login_replies(cx: &mut App, events: Sender<NativeEvent>) -> Sender<Receiver<LoginItemStatus>> {
    let (tx, rx) = async_channel::unbounded::<Receiver<LoginItemStatus>>();
    cx.spawn(async move |_| {
        while let Ok(reply) = rx.recv().await {
            let status = reply.recv().await.unwrap_or(LoginItemStatus::Unsupported);
            log_login_status(status);
            if events.try_send(NativeEvent::LoginStatus(status)).is_err() {
                break;
            }
        }
    })
    .detach();
    tx
}

pub(crate) fn show_screen(cx: &mut App, view: &WindowView, apply: impl FnOnce(&mut App)) {
    apply(cx);
    crate::window::show(cx, crate::window::Content::Screen(Box::new(view.clone())));
}

/// Resources shared by both UI-thread hosts. Only the initial menu sync
/// creates the tray. Its native handlers are process-wide and install once.
struct Shell {
    store: Store,
    tray: Option<AppTray>,
    initial_identity: Option<(AppIdentity, Strings)>,
    choice: languages::Choice,
    login: LoginItemWorker,
    replies: Sender<Receiver<LoginItemStatus>>,
    save_timer: Option<gpui::Task<()>>,
    launching_dev_page: bool,
    quit_reason: Option<&'static str>,
}

impl Shell {
    fn new(
        identity: AppIdentity,
        store: Store,
        strings: Strings,
        dev_page: bool,
        cx: &mut App,
        events: &Sender<NativeEvent>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        let login = LoginItemWorker::new();
        #[cfg(target_os = "windows")]
        let login = LoginItemWorker::new(identity);
        let replies = login_replies(cx, events.clone());
        let _ = replies.try_send(login.status());
        Self {
            store,
            tray: None,
            initial_identity: Some((identity, strings)),
            choice: languages::Choice::of(&identity),
            login,
            replies,
            save_timer: None,
            launching_dev_page: dev_page,
            quit_reason: None,
        }
    }

    fn sync_tray(&mut self, entries: &[TrayEntry], events: &async_channel::Sender<NativeEvent>) {
        if let Some((identity, strings)) = self.initial_identity.take() {
            let tooltip = tray_tooltip(identity, PlatformKind::current(), None, strings);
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

    fn ready(&mut self, summary: HotkeySummary) {
        self.launching_dev_page = false;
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

    fn persist_state(&mut self, state: &AppState) -> Option<StoreProblem> {
        // Retry on another change, hide or quit, never in a timer loop.
        self.save_timer = None;
        let previous = self.store.problem();
        if self.store.is_write_protected() {
            return previous;
        }
        if let Err(error) = self.store.save(state, &mut log::Stdout)
            && self.store.problem() != previous
        {
            log::line("store: save failed", &[("error", error)]);
        }
        self.store.problem()
    }

    fn adopt_reread(&mut self) {
        self.store.adopt();
        if self.store.problem().is_none() {
            self.save_timer = None;
        }
    }

    fn keep_state(&mut self, state: &AppState) -> Result<(), StoreProblem> {
        self.store.keep(state, &mut log::Stdout)?;
        self.save_timer = None;
        Ok(())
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

#[cfg(test)]
#[gpui::test]
fn appearance_is_logged_at_start_and_only_on_change(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.set_global(Theme::default());
        let mut lines = Vec::new();
        let mut appearance = Appearance {
            dark: false,
            accent: None,
            text_scale: 1.0,
            reduce_motion: false,
        };
        apply_appearance_with(cx, appearance, &mut lines);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("[orthant] appearance: dark=false accent="));
        apply_appearance_with(cx, appearance, &mut lines);
        assert_eq!(lines.len(), 1);
        appearance.reduce_motion = true;
        apply_appearance_with(cx, appearance, &mut lines);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with(" text=1.00 motion=true"));
        apply_appearance_with(cx, appearance, &mut lines);
        assert_eq!(lines.len(), 2);
    });
}

#[cfg(test)]
#[gpui::test]
fn only_the_last_save_timer_fires(cx: &mut gpui::TestAppContext) {
    use std::time::Duration;
    let (tx, rx) = async_channel::unbounded();
    let mut task = None;
    for _ in 0..5 {
        cx.update(|cx| schedule_save(&mut task, &tx, cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(299));
        cx.run_until_parked();
        assert!(rx.try_recv().is_err());
    }
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(matches!(rx.try_recv(), Ok(NativeEvent::SaveDue)));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
}

#[cfg(test)]
#[gpui::test]
fn login_answers_reach_the_engine_in_request_order(cx: &mut gpui::TestAppContext) {
    use LoginItemStatus::*;
    let (tx, rx) = async_channel::unbounded();
    let replies = cx.update(|cx| login_replies(cx, tx));
    let (first, a) = async_channel::bounded(1);
    let (second, b) = async_channel::bounded(1);
    let _ = replies.try_send(a);
    let _ = replies.try_send(b);
    second.try_send(Enabled).unwrap();
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    first.try_send(Disabled).unwrap();
    cx.run_until_parked();
    assert!(matches!(
        rx.try_recv(),
        Ok(NativeEvent::LoginStatus(Disabled))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(NativeEvent::LoginStatus(Enabled))
    ));
    assert!(rx.try_recv().is_err());
}

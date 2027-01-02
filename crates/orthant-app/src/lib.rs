//! GPUI shell and native event pump.
pub mod flags;
pub mod log;
pub mod overlay;
mod platform;
pub mod store;
mod ui;
mod window;
pub use ui::icons::Icons;

use flags::Flags;
use gpui::App;
use orthant_core::engine::{AppState, Launch};
use orthant_core::identity::{AppIdentity, PlatformKind};
use orthant_core::platform::NativeEvent;
use orthant_core::session::SessionId;
use overlay::{OpenBatch, OpenResult};
use platform::single_instance::{SingleInstanceError, SingleInstanceGuard};
use store::{OsBaseDirs, Store, StorePaths};

#[cfg(target_os = "macos")]
pub use platform::mac::{accessibility_trusted, reopen, request_accessibility};

/// Keep this owner in the outer scope until the GPUI run loop exits.
pub struct Instance {
    _guard: SingleInstanceGuard,
}

pub fn acquire_instance(
    identity: AppIdentity,
    paths: &mut StorePaths,
) -> Result<Option<Instance>, String> {
    match SingleInstanceGuard::acquire(&identity, paths) {
        Ok(guard) => Ok(Some(Instance { _guard: guard })),
        Err(SingleInstanceError::AlreadyRunning) => Ok(None),
        Err(SingleInstanceError::Io(error)) => Err(error),
    }
}

pub fn second_copy(_identity: &AppIdentity, sink: &mut dyn log::Sink) -> std::process::ExitCode {
    #[cfg(target_os = "windows")]
    platform::single_instance::ask_to_reopen(_identity);
    sink.line("instance: already-running", &[]);
    std::process::ExitCode::SUCCESS
}

fn on_system_quit(
    cx: &mut App,
    events: async_channel::Sender<NativeEvent>,
    dispatch: impl Fn(NativeEvent, &mut App) + 'static,
) {
    // The system can terminate us before the pump runs again. An explicit
    // quit has already closed the channel and removed the host.
    cx.on_app_quit(move |cx| {
        if !events.is_closed() {
            dispatch(NativeEvent::QuitRequested, cx);
        }
        std::future::ready(())
    })
    .detach();
}

pub fn load_store(
    identity: AppIdentity,
    paths: StorePaths,
    _dirs: &OsBaseDirs,
) -> (Store, AppState) {
    // Only the store can decide whether automatic migration applies.
    #[cfg(target_os = "macos")]
    let legacy = || {
        Ok(platform::mac::read_persistent_domain(
            identity.mac_bundle_id,
        ))
    };
    #[cfg(target_os = "windows")]
    let legacy = || store::legacy::read_windows_defaults(_dirs);
    let (store, state, _) = Store::load(
        &identity,
        PlatformKind::current(),
        paths,
        legacy,
        &mut log::Stdout,
    );
    (store, state)
}

fn version(source: Option<&str>) -> String {
    orthant_core::screens::version_line(
        "",
        env!("CARGO_PKG_VERSION"),
        source.and_then(|hash| hash.get(..7)).unwrap_or_default(),
    )
}

/// Read system preferences once, before the first menu or window.
pub fn launch(identity: AppIdentity) -> Launch {
    Launch {
        problem: None,
        languages: platform::languages::system(),
        language_choice: platform::languages::Choice::of(&identity).read(),
        #[cfg(target_os = "macos")]
        mac_version: platform::mac::major_version(),
        #[cfg(target_os = "windows")]
        mac_version: None,
        version: version(SOURCE),
    }
}

/// Run one native event at a time, including all of its asynchronous opens.
pub fn start(
    cx: &mut App,
    flags: &Flags,
    identity: AppIdentity,
    store: Store,
    state: AppState,
    mut launch: Launch,
) -> bool {
    launch.problem = store.problem();
    let (tx, rx) = async_channel::unbounded::<NativeEvent>();
    let events = tx.clone();
    let send: ui::Send = std::rc::Rc::new(move |event, _| {
        let _ = events.try_send(NativeEvent::Ui(event));
    });
    #[cfg(target_os = "macos")]
    window::install(cx, platform::mac::window::SETUP, send);
    #[cfg(target_os = "windows")]
    window::install(cx, platform::win::window::SETUP, send);
    // Arm the receiver before the host announces readiness. No callback
    // runs until this launch update returns to GPUI.
    cx.spawn(async move |cx| {
        event_pump(rx, |step| match step {
            PumpStep::Native(event) => {
                let batch = cx.update(|cx| platform::handle(event, cx));
                if matches!(event, NativeEvent::TrayClicked) {
                    platform::track_menu(cx);
                }
                batch
            }
            PumpStep::Finished(session, result) => {
                cx.update(|cx| platform::finish_open(session, result, cx))
            }
        })
        .await;
    })
    .detach();
    on_system_quit(cx, tx.clone(), |event, cx| {
        platform::handle(event, cx);
    });
    let started = platform::start(cx, flags, identity, store, state, launch, tx);
    if started && flags.dev_page {
        window::show(cx, window::Content::Dev(0));
    }
    started
}

enum PumpStep {
    Native(NativeEvent),
    Finished(SessionId, OpenResult),
}

async fn event_pump(
    rx: async_channel::Receiver<NativeEvent>,
    mut dispatch: impl FnMut(PumpStep) -> OpenBatch,
) {
    while let Ok(event) = rx.recv().await {
        let batch = dispatch(PumpStep::Native(event));
        drain_open_batches(batch, |id, result| dispatch(PumpStep::Finished(id, result))).await;
        if rx.is_closed() {
            break;
        }
    }
}

async fn drain_open_batches(
    mut batch: OpenBatch,
    mut finish_open: impl FnMut(SessionId, OpenResult) -> OpenBatch,
) {
    while let Some(session) = batch.session() {
        let result = batch.finish().await;
        batch = finish_open(session, result);
    }
}

/// The `machine=` field of the `started` line, from the target OS.
pub const MACHINE: &str = if cfg!(target_os = "windows") {
    "windows"
} else if cfg!(target_os = "macos") {
    "mac"
} else {
    "other"
};

/// The source commit `build.rs` embedded, when git was available at build time.
pub const SOURCE: Option<&str> = option_env!("ORTHANT_SOURCE");

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::session::DisplayId;

    #[test]
    fn the_second_copy_still_says_one_line() {
        let identity = AppIdentity {
            display_name: format!("OrthantMissing-{}", std::process::id()).leak(),
            ..AppIdentity::dev()
        };
        let mut lines = Vec::new();
        let code = second_copy(&identity, &mut lines);
        assert_eq!(lines, ["[orthant] instance: already-running"]);
        assert_eq!(code, std::process::ExitCode::SUCCESS);
    }

    #[gpui::test]
    fn system_quit_reaches_the_engine_once(cx: &mut gpui::TestAppContext) {
        let (tx, _rx) = async_channel::unbounded();
        let (closed, _closed_rx) = async_channel::unbounded();
        closed.close();
        let (record, seen) = async_channel::unbounded();
        cx.update(|cx| {
            on_system_quit(cx, closed, |_, _| panic!("host already removed"));
            on_system_quit(cx, tx, move |event, _| record.try_send(event).unwrap());
        });
        cx.quit();
        assert!(matches!(seen.try_recv(), Ok(NativeEvent::QuitRequested)));
        assert!(seen.is_empty());
    }

    #[gpui::test]
    async fn event_pump_awaits_chained_open_batches(cx: &mut gpui::TestAppContext) {
        let first = overlay::tests::panel_batch(cx, SessionId(1), Err("failed".into()));
        let mut completed = Vec::new();
        drain_open_batches(first, |id, result| {
            completed.push((id, result));
            if id == SessionId(1) {
                overlay::tests::panel_batch(cx, SessionId(2), Ok(()))
            } else {
                OpenBatch::default()
            }
        })
        .await;
        assert_eq!(
            completed,
            [
                (SessionId(1), Err((DisplayId(1), "failed".into()))),
                (SessionId(2), Ok(())),
            ]
        );
    }

    #[test]
    fn the_dev_version_includes_only_the_short_source() {
        assert_eq!(version(Some("4aaac8a1234567")), "0.0.0 (4aaac8a)");
        assert_eq!(version(None), "");
    }

    #[test]
    fn tray_png_matches_original() {
        let png: &[u8] = include_bytes!("../assets/tray_icon.png");
        assert!(png == include_bytes!("../../../assets/tray_icon.png"));
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[test]
    fn tray_ico_matches_original() {
        let ico: &[u8] = include_bytes!("../assets/tray_icon.ico");
        assert!(ico == include_bytes!("../../../assets/tray_icon.ico"));
        assert!(ico.starts_with(&[0, 0, 1, 0]));
    }

    #[test]
    fn app_ico_matches_original() {
        let ico: &[u8] = include_bytes!("../assets/app_icon.ico");
        assert!(ico == include_bytes!("../../../windows/runner/resources/app_icon.ico"));
        assert!(ico.starts_with(&[0, 0, 1, 0]));
    }
}

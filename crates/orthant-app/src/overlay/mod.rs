//! Foreground bridge between the controller and GPUI's asynchronous panel opens.
pub(crate) mod input;
pub(crate) mod view;

use gpui::{App, Entity, Global, Task, Window, WindowOptions};
use orthant_core::{
    log::Sink,
    session::{DisplayId, SessionId},
};
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

pub(crate) use orthant_core::{
    a11y,
    controller::{
        OverlayEvent, PanelHost, PanelOpen, SharedSession, fade_fields, placement_scale,
        summon_fields,
    },
};
use view::PanelView;

pub(crate) type PanelSlot<P> = Rc<OnceCell<P>>;
pub(crate) type OpenResult = Result<(), (DisplayId, String)>;

type PanelTask = Task<Result<(), String>>;

/// A batch is drained before the event loop takes another native event. An
/// immediate failure drops the controller's slots before their tasks run.
#[derive(Default)]
pub(crate) struct OpenBatch {
    tasks: Vec<(SessionId, DisplayId, PanelTask)>,
    #[cfg(any(target_os = "windows", test))]
    reveal_deadline: Option<std::time::Instant>,
}

impl OpenBatch {
    /// Called after closing every panel for the session. A synchronous
    /// failure on a later display can leave earlier tasks queued. Drop
    /// them and their shared deadline before another summon in this update.
    pub(crate) fn cancel(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn session(&self) -> Option<SessionId> {
        self.tasks.first().map(|entry| entry.0)
    }

    pub(crate) fn open<P: 'static>(
        &mut self,
        cx: &mut App,
        open: &PanelOpen,
        options: WindowOptions,
        build: impl FnOnce(&mut Window, &mut App) -> (Entity<PanelView>, Result<P, String>) + 'static,
    ) -> PanelSlot<P> {
        let slot = Rc::new(OnceCell::new());
        let weak = Rc::downgrade(&slot);
        let task = cx.spawn(async move |cx| {
            if weak.strong_count() == 0 {
                return Err("summon cancelled".into());
            }
            let error = Rc::new(Cell::new(None));
            let failed = error.clone();
            let handle = cx
                .open_window(options, move |window, cx| {
                    let (view, result) = build(window, cx);
                    match (weak.upgrade(), result) {
                        (Some(slot), Ok(panel)) => {
                            let _ = slot.set(panel);
                        }
                        (None, _) => failed.set(Some("summon cancelled".into())),
                        (_, Err(reason)) => failed.set(Some(reason)),
                    }
                    view
                })
                .await
                .map_err(|error| error.to_string())?;
            if let Some(reason) = error.take() {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
                return Err(reason);
            }
            Ok(())
        });
        self.tasks.push((open.session, open.display.id, task));
        slot
    }

    /// The view signals presentation only. Reacquire the window through GPUI
    /// so no deferred callback can act on a recycled HWND or a newer root.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn reveal(
        &mut self,
        open: &PanelOpen,
        window: &Window,
        cx: &mut gpui::Context<PanelView>,
        reveal: impl FnOnce(&Window) -> Result<(), String> + 'static,
    ) -> async_channel::Sender<()> {
        use std::{future::poll_fn, pin::pin, task::Poll, time::Duration};

        let handle = window.window_handle();
        let root = cx.entity_id();
        let shared = open.shared.clone();
        let cx: &mut App = cx;
        // Bound the time a missed frame can keep the session keys grabbed.
        // All displays use the same deadline, even in a mixed batch.
        let now = cx.background_executor().now();
        let deadline = self
            .reveal_deadline
            .get_or_insert(now + Duration::from_millis(750));
        let timeout = cx
            .background_executor()
            .timer(deadline.saturating_duration_since(now));
        let (signal, presented) = async_channel::bounded(1);
        let task = cx.spawn(async move |cx| {
            if shared.borrow().is_ended() {
                return Err("summon cancelled".into());
            }
            let mut frame = pin!(presented.recv());
            let mut timeout = pin!(timeout);
            let ready = poll_fn(|cx| {
                if timeout.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err("resident reveal timed out".into()));
                }
                frame
                    .as_mut()
                    .poll(cx)
                    .map_err(|_| "resident view closed".into())
            })
            .await;
            handle
                .update(cx, |view, window, _| {
                    if shared.borrow().is_ended() || view.entity_id() != root {
                        return Err("summon cancelled".into());
                    }
                    let result = ready.and_then(|()| reveal(window));
                    if result.is_err() {
                        // Remove it before rollback so the host cannot park it.
                        window.remove_window();
                    }
                    result
                })
                .map_err(|error| error.to_string())?
        });
        self.tasks.push((open.session, open.display.id, task));
        signal
    }

    /// Dropping an already completed GPUI task leaves the window open. Wait
    /// for every outcome so rollback can close all successfully built panels.
    pub(crate) async fn finish(self) -> OpenResult {
        let mut result = Ok(());
        for (_, display, task) in self.tasks {
            if let Err(error) = task.await
                && result.is_ok()
            {
                result = Err((display, error));
            }
        }
        result
    }
}

/// Apply the optional startup delay once per summon, before any panel opens.
pub(crate) fn seed_delay(
    session: &SharedSession,
    flags: &crate::flags::Flags,
    sink: &mut dyn Sink,
) {
    if let Some(ms) = flags.seed_delay_ms.filter(|ms| *ms > 0) {
        let id = session.borrow().id();
        sink.line(
            "seed: delay",
            &[("id", id.to_string()), ("ms", ms.to_string())],
        );
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

#[derive(Default)]
struct Outbox {
    senders: Vec<async_channel::Sender<OverlayEvent>>,
}

impl Global for Outbox {}

/// Every [`OverlayEvent`] from now on.
pub fn subscribe(cx: &mut App) -> async_channel::Receiver<OverlayEvent> {
    let (tx, rx) = async_channel::unbounded();
    cx.default_global::<Outbox>().senders.push(tx);
    rx
}

/// Hands events to the subscribers; the platform layer calls this after each
/// event it routes through the controller.
pub fn publish(cx: &mut App, events: Vec<OverlayEvent>) {
    if events.is_empty() || !cx.has_global::<Outbox>() {
        return;
    }
    let outbox = cx.global_mut::<Outbox>();
    outbox
        .senders
        .retain(|tx| events.iter().all(|e| tx.try_send(*e).is_ok()));
}

pub fn init(cx: &mut App) {
    view::init(cx);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn panel_batch(
        cx: &mut gpui::TestAppContext,
        id: SessionId,
        result: Result<(), String>,
    ) -> OpenBatch {
        let task = cx.spawn(async move |_| result);
        OpenBatch {
            tasks: vec![(id, DisplayId(1), task)],
            ..OpenBatch::default()
        }
    }

    #[gpui::test]
    async fn drain_panel_tasks_even_after_an_earlier_panel_fails(cx: &mut gpui::TestAppContext) {
        let polled = Rc::new(Cell::new(false));
        let done = polled.clone();
        let late = cx.spawn(async move |_| {
            done.set(true);
            Err("late".into())
        });
        let result = OpenBatch {
            tasks: vec![
                (SessionId(1), DisplayId(1), Task::ready(Ok(()))),
                (
                    SessionId(1),
                    DisplayId(2),
                    Task::ready(Err("window".into())),
                ),
                (SessionId(1), DisplayId(3), late),
            ],
            ..OpenBatch::default()
        }
        .finish()
        .await;
        assert_eq!(result, Err((DisplayId(2), "window".to_string())));
        assert!(polled.get(), "the late panel must finish before rollback");
    }

    fn panel_open(id: u32) -> PanelOpen {
        session_panel(SessionId(42), id)
    }

    fn session_panel(session: SessionId, id: u32) -> PanelOpen {
        use crate::platform::{DisplayInfo, Rect};
        use orthant_core::{controller::session_display, session::Session, timing::Press};
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        let display = DisplayInfo {
            id: DisplayId(id),
            frame: bounds,
            visible: bounds,
            scale: 1.0,
        };
        let shared = Rc::new(std::cell::RefCell::new(Session::new(
            session,
            vec![session_display(&display)],
            display.id,
        )));
        PanelOpen {
            session,
            display,
            shared,
            press: Press::now(),
            active: true,
            app_name: "Editor".into(),
        }
    }

    /// Exercise the real GPUI async bridge against the in-memory TestPlatform.
    fn request(
        cx: &mut App,
        batch: &mut OpenBatch,
        id: u32,
        fail: bool,
    ) -> PanelSlot<gpui::AnyWindowHandle> {
        use gpui::AppContext;
        let open = panel_open(id);
        let request = open.clone();
        let (events, _) = async_channel::unbounded();
        let notifier = cx.new(|_| view::Notifier);
        batch.open(cx, &open, WindowOptions::default(), move |window, cx| {
            let view = cx.new(|cx| PanelView::new(&request, notifier, events, cx));
            let result = if fail {
                Err("setup".into())
            } else {
                Ok(window.window_handle())
            };
            (view, result)
        })
    }

    fn replace(
        cx: &mut gpui::TestAppContext,
        batch: &mut OpenBatch,
        open: &PanelOpen,
        reveal: impl Fn() -> Result<(), String> + 'static,
    ) -> gpui::AnyWindowHandle {
        use gpui::AppContext;
        let handle = cx.add_window(|_, _| gpui::Empty);
        let (events, _) = async_channel::unbounded();
        cx.update(|cx| {
            let notifier = cx.new(|_| view::Notifier);
            handle
                .update(cx, |_, window, cx| {
                    window.replace_root(cx, |window, cx| {
                        let presented = batch.reveal(open, window, cx, move |_| reveal());
                        PanelView::new(open, notifier, events, cx).on_first_present(presented)
                    });
                })
                .unwrap()
        });
        handle.into()
    }

    mod pump {
        use super::*;
        use crate::platform::{DisplayInfo, HotkeyId, Hotkeys, NativeEvent, RegisterError};
        use orthant_core::{
            bindings::default_bindings,
            chord::KeyChord,
            engine::{AppEngine, AppState, EngineHost},
            geometry::WinRect,
            identity::{AppIdentity, PlatformKind},
            recovery::{Reread, StoreProblem},
            target::{CaptureRefusal, Captured, PlaceOutcome, WindowControl},
            tray::TrayEntry,
        };
        use std::time::Instant;

        struct Keys(Rc<Cell<bool>>);

        impl Hotkeys for Keys {
            fn register(&mut self, _: HotkeyId, _: &KeyChord) -> Result<(), RegisterError> {
                Ok(())
            }
            fn unregister(&mut self, _: HotkeyId) {}
            fn unregister_all_shortcuts(&mut self) {}
            fn grab_overlay_keys(&mut self) -> bool {
                !self.0.replace(true)
            }
            fn release_overlay_keys(&mut self) {
                self.0.set(false);
            }
        }

        struct Host<'a> {
            cx: &'a mut gpui::TestAppContext,
            opens: OpenBatch,
            disconnect: bool,
            captures: usize,
            placements: Vec<(SessionId, usize, WinRect)>,
            window_calls: Vec<&'static str>,
        }

        impl PanelHost for Host<'_> {
            type Panel = gpui::AnyWindowHandle;
            fn displays(&mut self) -> Vec<DisplayInfo> {
                vec![panel_open(1).display, panel_open(2).display]
            }
            fn opens_async(&self) -> bool {
                self.opens.session().is_some()
            }
            fn open(&mut self, open: &PanelOpen, _: &mut dyn Sink) -> Result<Self::Panel, String> {
                if self.disconnect
                    && open.session == SessionId(2)
                    && open.display.id == DisplayId(2)
                {
                    return Err("disconnected".into());
                }
                Ok(replace(self.cx, &mut self.opens, open, || Ok(())))
            }
            fn close(&mut self, panel: Self::Panel) {
                self.cx
                    .update(|cx| panel.update(cx, |_, window, _| window.remove_window()))
                    .unwrap();
            }
            fn end(&mut self) {
                self.opens.cancel();
            }
            fn watch_clicks(&mut self, _: Option<u32>) {}
            fn beep(&mut self) {}
        }

        const FRAME: WinRect = WinRect::new(0., 0., 720., 900.);
        impl WindowControl for Host<'_> {
            type Target = usize;
            fn capture(&mut self, _: &[DisplayInfo]) -> Result<Captured<usize>, CaptureRefusal> {
                assert!(self.cx.windows().is_empty(), "captured before dismissal");
                self.captures += 1;
                Ok(Captured {
                    target: self.captures,
                    app_name: "Editor".into(),
                    pid: 42,
                    frame: FRAME,
                    display: DisplayId(1),
                })
            }
            fn place(&mut self, id: SessionId, target: usize, want: WinRect) {
                self.placements.push((id, target, want));
            }
        }

        impl EngineHost for Host<'_> {
            fn show_window(&mut self, _: &orthant_core::screens::WindowView) {
                self.window_calls.push("show");
            }
            fn update_window(&mut self, _: &orthant_core::screens::WindowView) {
                self.window_calls.push("update");
            }
            fn hide_window(&mut self) {
                self.window_calls.push("hide");
            }
            fn say(&mut self, _: &str) {
                self.window_calls.push("say");
            }
            fn read_login_status(&mut self) {
                self.window_calls.push("read login");
            }
            fn set_login_item(&mut self, _: bool) {
                self.window_calls.push("set login");
            }
            fn open_login_settings(&mut self) {
                self.window_calls.push("open login");
            }
            fn store_language(&mut self, _: Option<&str>) -> bool {
                self.window_calls.push("language");
                true
            }
            fn schedule_save(&mut self) {
                self.window_calls.push("schedule");
            }
            fn active_display(&mut self) -> Option<DisplayInfo> {
                None
            }
            fn is_accessibility_trusted(&mut self) -> bool {
                true
            }
            fn sync_tray(&mut self, _: &[TrayEntry]) {}
            fn show_tray_menu(&mut self) {}
            fn set_ax_polling(&mut self, _: bool) {}
            fn request_or_open_accessibility(&mut self, _: bool) -> bool {
                false
            }
            fn read_keyboard_labels(&mut self) -> std::collections::HashMap<u64, String> {
                Default::default()
            }
            fn persist_state(&mut self, _: &AppState) -> Option<StoreProblem> {
                self.window_calls.push("save");
                None
            }
            fn reread_state(&mut self) -> Result<Reread, StoreProblem> {
                self.window_calls.push("read");
                Ok(Reread::Nothing)
            }
            fn adopt_reread(&mut self) {
                self.window_calls.push("adopt");
            }
            fn keep_state(&mut self, _: &AppState) -> Result<(), StoreProblem> {
                self.window_calls.push("keep");
                Ok(())
            }
            fn request_quit(&mut self, _: &'static str) {}
        }

        fn engine(grabbed: &Rc<Cell<bool>>) -> AppEngine<Keys, gpui::AnyWindowHandle, usize> {
            let identity = AppIdentity::dev();
            let platform = PlatformKind::current();
            let state = AppState {
                settings: Default::default(),
                bindings: default_bindings(platform, identity.hotkey_profile),
                regions: Vec::new(),
                onboarding: Default::default(),
            };
            AppEngine::new(
                identity,
                platform,
                state,
                Keys(grabbed.clone()),
                0.,
                a11y::AnnouncePath::Off,
            )
        }

        #[gpui::test]
        fn a_change_reaches_the_theme_and_the_grid(cx: &mut gpui::TestAppContext) {
            use crate::ui::theme::{AccentColors, Appearance, Theme};
            let mut engine = engine(&Rc::new(Cell::new(false)));
            let mut host = Host {
                cx,
                opens: OpenBatch::default(),
                disconnect: false,
                captures: 0,
                placements: Vec::new(),
                window_calls: Vec::new(),
            };
            let mut lines = Vec::<String>::new();
            engine.start(&mut host, &mut lines);
            host.cx.update(|cx| {
                cx.set_global(Theme::default());
                let changed = Appearance {
                    dark: true,
                    accent: Some(AccentColors {
                        light: 0xff123456,
                        dark: 0xffabcdef,
                        link_light: None,
                        link_dark: None,
                    }),
                    text_scale: 1.75,
                    reduce_motion: true,
                };
                assert!(crate::platform::handle_appearance(
                    NativeEvent::AppearanceChanged,
                    cx,
                    &mut engine,
                    |cx| crate::platform::apply_appearance(cx, changed)
                ));
                assert_eq!(Theme::get(cx).tokens.accent, 0xffabcdef);
                assert_eq!(Theme::get(cx).text_scale, 1.75);
                assert!(Theme::get(cx).reduce_motion);
            });
            engine.on_event(
                NativeEvent::Hotkey {
                    id: HotkeyId(0),
                    pressed: Instant::now(),
                },
                &mut host,
                Instant::now,
                &mut lines,
            );
            assert_eq!(host.cx.windows().len(), 2);
            for panel in host.cx.windows() {
                let scale = panel
                    .update(host.cx, |_, window, cx| {
                        window
                            .root::<PanelView>()
                            .flatten()
                            .unwrap()
                            .read(cx)
                            .text_scale()
                    })
                    .unwrap();
                assert_eq!(scale, 1.75);
            }
        }

        #[gpui::test]
        async fn direct_channel_presses_respect_the_shown_boundary(cx: &mut gpui::TestAppContext) {
            use crate::PumpStep;
            use std::time::Duration;

            for case in ["failed", "post", "during", "chained"] {
                let (tx, rx) = async_channel::unbounded();
                let grabbed = Rc::new(Cell::new(false));
                let mut engine = engine(&grabbed);
                let mut host = Host {
                    cx,
                    opens: OpenBatch::default(),
                    disconnect: false,
                    captures: 0,
                    placements: Vec::new(),
                    window_calls: Vec::new(),
                };
                let mut lines = Vec::<String>::new();
                engine.start(&mut host, &mut lines);
                let mut now = Instant::now();
                let hotkey = |id, pressed| NativeEvent::Hotkey {
                    id: HotkeyId(id),
                    pressed,
                };
                let chained = case == "chained";
                if chained {
                    // A direct holds two summons. The failed first open starts the next.
                    for id in [1, 0, 0] {
                        tx.try_send(hotkey(id, now)).unwrap();
                    }
                    tx.try_send(NativeEvent::Placed {
                        session: SessionId(1),
                        outcome: PlaceOutcome::Placed { landed: FRAME },
                    })
                    .unwrap();
                } else {
                    tx.try_send(hotkey(0, now)).unwrap();
                }
                let last_open = if chained { SessionId(3) } else { SessionId(1) };
                let mut trace = Vec::new();
                crate::event_pump(rx, |step| {
                    match step {
                        PumpStep::Native(event) => {
                            match event {
                                NativeEvent::KeyboardLayoutChanged => trace.push("layout"),
                                NativeEvent::Hotkey {
                                    id: HotkeyId(1), ..
                                } => trace.push("direct"),
                                NativeEvent::ClickAway => {
                                    trace.push("away");
                                    tx.close();
                                }
                                _ => {}
                            }
                            engine.on_event(event, &mut host, || now, &mut lines);
                        }
                        PumpStep::Finished(id, result) => {
                            trace.push("finished");
                            now += Duration::from_millis(10);
                            engine.finish_open(id, result, &mut host, || now, &mut lines);
                            if id == last_open {
                                if case == "post" {
                                    tx.try_send(hotkey(1, now + Duration::from_millis(1)))
                                        .unwrap();
                                }
                                tx.try_send(NativeEvent::ClickAway).unwrap();
                            }
                        }
                    }
                    let mut batch = std::mem::take(&mut host.opens);
                    if let Some(id) = batch.session() {
                        let tx = tx.clone();
                        let pressed = now + Duration::from_millis(5);
                        // This task runs while the pump is awaiting the batch.
                        let task = host.cx.spawn(async move |_| {
                            if id == last_open {
                                tx.try_send(NativeEvent::KeyboardLayoutChanged).unwrap();
                                if case != "post" {
                                    tx.try_send(hotkey(1, pressed)).unwrap();
                                }
                            }
                            if case == "failed" || id != last_open {
                                Err("failed".into())
                            } else {
                                Ok(())
                            }
                        });
                        batch.tasks.push((id, DisplayId(1), task));
                    }
                    batch
                })
                .await;
                if chained {
                    assert_eq!(
                        trace,
                        ["direct", "finished", "finished", "layout", "direct", "away"]
                    );
                    assert_eq!(
                        host.placements,
                        [(SessionId(1), 1, FRAME), (SessionId(4), 4, FRAME)]
                    );
                } else {
                    assert_eq!(trace, ["finished", "layout", "direct", "away"]);
                    if case == "post" {
                        assert!(host.placements.is_empty());
                        assert!(
                            lines
                                .iter()
                                .any(|s| s.contains("direct: suppressed reason=overlay-live"))
                        );
                    } else {
                        assert_eq!(
                            host.placements,
                            [(SessionId(2), 2, FRAME)],
                            "{case}: {lines:?}"
                        );
                    }
                }
                assert!(!grabbed.get());
                assert!(host.cx.windows().is_empty());
            }
        }

        #[gpui::test]
        async fn partial_sync_failure_cannot_strand_the_next_queued_summon(
            cx: &mut gpui::TestAppContext,
        ) {
            let grabbed = Rc::new(Cell::new(false));
            let mut engine = engine(&grabbed);
            let mut host = Host {
                cx,
                opens: OpenBatch::default(),
                disconnect: true,
                captures: 0,
                placements: Vec::new(),
                window_calls: Vec::new(),
            };
            let mut lines = Vec::<String>::new();
            engine.start(&mut host, &mut lines);
            let now = Instant::now();
            // Both summons queue behind a direct placement. Its answer runs
            // both opens in the same host update, before the pump can await.
            for id in [1, 0, 0] {
                engine.on_event(
                    NativeEvent::Hotkey {
                        id: HotkeyId(id),
                        pressed: now,
                    },
                    &mut host,
                    || now,
                    &mut lines,
                );
            }
            assert!(host.cx.windows().is_empty());
            engine.on_event(
                NativeEvent::Placed {
                    session: SessionId(1),
                    outcome: PlaceOutcome::Placed { landed: FRAME },
                },
                &mut host,
                || now,
                &mut lines,
            );
            assert!(
                lines
                    .iter()
                    .any(|s| s.contains("summon: outcome=failed id=2 display=2"))
            );
            assert_eq!(
                host.cx.windows().len(),
                2,
                "rollback left the first panel open"
            );
            crate::drain_open_batches(std::mem::take(&mut host.opens), |id, result| {
                engine.finish_open(id, result, &mut host, || now, &mut lines);
                std::mem::take(&mut host.opens)
            })
            .await;
            assert!(
                lines
                    .iter()
                    .any(|s| s.contains("summon: outcome=shown id=3 panels=2")),
                "{lines:?}"
            );
            engine.on_event(NativeEvent::ClickAway, &mut host, || now, &mut lines);
            assert!(!grabbed.get());
            assert!(host.cx.windows().is_empty());
        }
    }

    #[gpui::test]
    async fn cancelled_reveal_does_not_shorten_the_next_sessions_deadline(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::Duration;
        cx.skip_drawing();
        let mut batch = OpenBatch::default();
        let first = panel_open(1);
        replace(cx, &mut batch, &first, || panic!("no frame"));
        first.shared.borrow_mut().end();
        batch.cancel();
        let executor = cx.executor();
        executor.advance_clock(Duration::from_millis(100));
        let start = executor.now();
        let second = session_panel(SessionId(43), 2);
        replace(cx, &mut batch, &second, || panic!("no frame"));
        let result = batch.finish().await;
        assert_eq!(executor.now() - start, Duration::from_millis(750));
        assert_eq!(
            result,
            Err((DisplayId(2), "resident reveal timed out".into()))
        );
    }

    #[gpui::test]
    async fn failed_resident_reveal_discards_the_window_and_fails_the_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut batch = OpenBatch::default();
        replace(cx, &mut batch, &panel_open(2), || Err("DWM refused".into()));
        let result = batch.finish().await;
        assert!(
            cx.windows().is_empty(),
            "failed window still available to park"
        );
        assert_eq!(result, Err((DisplayId(2), "DWM refused".into())));
    }

    #[gpui::test]
    async fn a_dismissed_session_cannot_reveal_a_parked_panel(cx: &mut gpui::TestAppContext) {
        let open = panel_open(2);
        let revealed = Rc::new(Cell::new(false));
        let observed = revealed.clone();
        let mut batch = OpenBatch::default();
        replace(cx, &mut batch, &open, move || {
            observed.set(true);
            Ok(())
        });
        open.shared.borrow_mut().end();
        let _ = batch.finish().await;
        assert!(!revealed.get(), "uncloaked after dismissal");
        assert_eq!(cx.windows().len(), 1, "destroyed the parked window");
    }

    #[gpui::test]
    async fn a_late_present_cannot_reveal_or_close_a_replacement_root(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut batch = OpenBatch::default();
        replace(cx, &mut batch, &panel_open(1), || Err("DWM refused".into()));
        let handle = cx.windows()[0];
        cx.update(|cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.replace_root(cx, |_, _| gpui::Empty);
                })
                .unwrap();
        });
        let result = batch.finish().await;
        assert_eq!(cx.windows(), [handle], "removed the newer root");
        assert_eq!(result, Err((DisplayId(1), "summon cancelled".into())));
    }

    #[gpui::test]
    async fn resident_reuse_waits_for_a_successful_reveal(cx: &mut gpui::TestAppContext) {
        let mut batch = OpenBatch::default();
        let shown = Rc::new(Cell::new(0));
        let observed = shown.clone();
        replace(cx, &mut batch, &panel_open(1), move || {
            observed.set(observed.get() + 1);
            Ok(())
        });
        assert_eq!(batch.session(), Some(SessionId(42)));
        assert_eq!(batch.finish().await, Ok(()));
        assert_eq!(shown.get(), 1);
        assert_eq!(cx.windows().len(), 1);
    }

    #[gpui::test]
    async fn stalled_resident_panels_share_one_deadline(cx: &mut gpui::TestAppContext) {
        use std::time::Duration;
        cx.skip_drawing();
        let mut batch = OpenBatch::default();
        let executor = cx.executor();
        let start = executor.now();
        replace(cx, &mut batch, &panel_open(1), || panic!("no frame"));
        executor.advance_clock(Duration::from_millis(100));
        replace(cx, &mut batch, &panel_open(2), || panic!("no frame"));
        let result = batch.finish().await;
        assert_eq!(
            result,
            Err((DisplayId(1), "resident reveal timed out".into()))
        );
        assert_eq!(executor.now() - start, Duration::from_millis(750));
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    async fn a_failed_native_setup_removes_its_window_and_leaves_only_rollback_handles(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut batch = OpenBatch::default();
        let (first, failed, last) = cx.update(|cx| {
            (
                request(cx, &mut batch, 1, false),
                request(cx, &mut batch, 2, true),
                request(cx, &mut batch, 3, false),
            )
        });
        assert!(first.get().is_none());
        assert_eq!(batch.session(), Some(SessionId(42)));
        assert_eq!(batch.finish().await, Err((DisplayId(2), "setup".into())));
        assert!(failed.get().is_none());
        assert_eq!(cx.windows().len(), 2);
        for slot in [first, last] {
            let panel = Rc::into_inner(slot)
                .unwrap()
                .into_inner()
                .expect("completed before rollback");
            cx.update(|cx| panel.update(cx, |_, window, _| window.remove_window()))
                .unwrap();
        }
        assert!(cx.windows().is_empty());
    }

    #[gpui::test]
    async fn dropping_a_slot_before_submission_opens_no_window(cx: &mut gpui::TestAppContext) {
        let mut batch = OpenBatch::default();
        cx.update(|cx| drop(request(cx, &mut batch, 1, false)));
        assert_eq!(
            batch.finish().await,
            Err((DisplayId(1), "summon cancelled".into()))
        );
        assert!(cx.windows().is_empty());
    }
}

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
        Controller, ControllerConfig, OverlayEvent, PanelHost, PanelOpen, SharedSession,
        fade_fields, placement_scale, summon_fields,
    },
};
use view::PanelView;

pub(crate) type PanelSlot<P> = Rc<OnceCell<P>>;
pub(crate) type OpenResult = Result<(), (DisplayId, String)>;

type PanelTask = Task<Result<(), String>>;

/// A batch is drained before the event loop takes another native event. An
/// immediate failure drops the controller's slots before their tasks run.
#[derive(Default)]
pub(crate) struct OpenBatch(Vec<(SessionId, DisplayId, PanelTask)>);

impl OpenBatch {
    pub(crate) fn session(&self) -> Option<SessionId> {
        self.0.first().map(|entry| entry.0)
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
        self.0.push((open.session, open.display.id, task));
        slot
    }

    /// Dropping an already completed GPUI task leaves the window open. Wait
    /// for every outcome so rollback can close all successfully built panels.
    pub(crate) async fn finish(self) -> OpenResult {
        let mut result = Ok(());
        for (_, display, task) in self.0 {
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
mod tests {
    use super::*;

    #[gpui::test]
    async fn drain_panel_tasks_even_after_an_earlier_panel_fails(cx: &mut gpui::TestAppContext) {
        let polled = Rc::new(Cell::new(false));
        let done = polled.clone();
        let late = cx.spawn(async move |_| {
            done.set(true);
            Err("late".into())
        });
        let result = OpenBatch(vec![
            (SessionId(1), DisplayId(1), Task::ready(Ok(()))),
            (
                SessionId(1),
                DisplayId(2),
                Task::ready(Err("window".into())),
            ),
            (SessionId(1), DisplayId(3), late),
        ])
        .finish()
        .await;
        assert_eq!(result, Err((DisplayId(2), "window".to_string())));
        assert!(polled.get(), "the late panel must finish before rollback");
    }

    /// Exercise the real GPUI async bridge against the in-memory TestPlatform.
    fn request(
        cx: &mut App,
        batch: &mut OpenBatch,
        id: u32,
        fail: bool,
    ) -> PanelSlot<gpui::AnyWindowHandle> {
        use crate::platform::{DisplayInfo, Rect};
        use gpui::AppContext;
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
        let session = SessionId(42);
        let shared = Rc::new(std::cell::RefCell::new(Session::new(
            session,
            vec![session_display(&display)],
            display.id,
        )));
        let open = PanelOpen {
            session,
            display,
            shared,
            press: Press::now(),
            active: true,
            app_name: "Editor".into(),
        };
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

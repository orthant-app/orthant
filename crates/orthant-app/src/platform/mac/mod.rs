//! The macOS platform layer: Carbon hotkeys (`hotkeys`), displays, the
//! click-away monitors and the display-change observer (`monitors`), the
//! overlay panel's overrides (`panel`) and its fade (`fade`), joined here into
//! the grid overlay's host, with the native announcement (`announce`), and
//! capture and placement over the Accessibility API (`windows`, deciding over
//! the `ax` trait, which `ax_sys` implements).

mod announce;
mod ax_sys;
mod fade;
mod hotkeys;
mod monitors;
mod panel;

use crate::flags::Flags;
use crate::log::{self, Sink};
use crate::overlay::view::{Notifier, PanelView};
use crate::overlay::{
    self, Controller, ControllerConfig, OpenBatch, OpenResult, PanelHost, PanelOpen, PanelSlot,
    SharedSession, fade_fields, placement_scale, summon_fields,
};
use crate::platform::{DisplayInfo, HotkeyId, Hotkeys, NativeEvent, PanelSetup, Rect};
pub use ax_sys::{request_trust as request_accessibility, trusted as accessibility_trusted};
use gpui::{
    AnyWindowHandle, App, AppContext, BorrowAppContext, Bounds, DisplayId as GpuiDisplayId, Entity,
    Global, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use hotkeys::CarbonHotkeys;
use objc2::encode::{Encode, Encoding};
use orthant_core::fading::{self, Fading, Removal};
use orthant_core::geometry::WinRect;
use orthant_core::mac::{ax::Ax, windows};
use orthant_core::session::{DisplayId, SessionId};
use orthant_core::target::{CaptureRefusal, Captured, WindowControl};
use std::cell::RefCell;
use std::rc::Rc;

/// AppKit's geometry, for messages that return it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

// SAFETY: each matches its C struct field for field, f64 being CGFloat on the
// 64-bit Macs this runs on.
unsafe impl Encode for CGPoint {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: repr(C) width and height are both 64-bit CGFloat.
unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}
// SAFETY: repr(C) uses CGPoint followed by CGSize as in AppKit.
unsafe impl Encode for CGRect {
    const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
}

/// One open panel.
pub struct MacPanel {
    handle: AnyWindowHandle,
    native: panel::NativePanel,
    session: SessionId,
    display: DisplayId,
    /// The build fades (not `--no-overrides`): it fades out unless Reduce
    /// Motion is on at the dismissal, whatever it was at the summon.
    fades: bool,
}

/// A panel of an ended session, fading out.
struct FadingPanel {
    handle: AnyWindowHandle,
    native: panel::NativePanel,
    session: SessionId,
    display: DisplayId,
}

type FadingPanels = Rc<RefCell<Fading<FadingPanel>>>;

/// The overlay, for the life of the app.
struct MacOverlay {
    controller: Controller<CarbonHotkeys, PanelSlot<MacPanel>, Target>,
    events: async_channel::Sender<NativeEvent>,
    flags: Flags,
    clicks: Option<monitors::ClickAway>,
    /// The NSWindow pointers of every panel still on screen, a fading one
    /// included, which the local monitor lets through.
    panels: Rc<RefCell<Vec<usize>>>,
    /// The live session's panels observe it.
    notifier: Option<Entity<Notifier>>,
    /// Panels of ended sessions still fading out.
    fading: FadingPanels,
    /// Display changes, for the life of the app (Orthant's `screensChanged`).
    _screens: monitors::ScreenWatch,
}

impl Global for MacOverlay {}

/// Logs the display lists, registers the summon chord, and keeps the overlay
/// as a global.
/// Returns whether the summon chord registered.
pub fn start(cx: &mut App, flags: &Flags, events: async_channel::Sender<NativeEvent>) -> bool {
    // Once, before any capture: a hung target then costs one timeout per
    // message, not macOS's default.
    let timeout = ax_sys::set_messaging_timeout(windows::MESSAGING_TIMEOUT_S);
    if timeout != 0 {
        log::line(
            "ax: messaging timeout refused",
            &[("code", timeout.to_string())],
        );
    }
    log::line(
        "displays:",
        &[
            ("nsscreen", monitors::displays().len().to_string()),
            ("gpui", cx.displays().len().to_string()),
        ],
    );
    let mut hotkeys = match CarbonHotkeys::new(events.clone()) {
        Ok(hotkeys) => hotkeys,
        Err(status) => {
            log::line("hotkey: handler failed", &[("status", status.to_string())]);
            return false;
        }
    };
    let summon_registered = register_global(&mut hotkeys);
    let screens = monitors::ScreenWatch::install(events.clone());
    let panels: Rc<RefCell<Vec<usize>>> = Rc::default();
    cx.set_global(MacOverlay {
        controller: Controller::with_config(
            hotkeys,
            ControllerConfig {
                rect_offset: flags.seed_rect_offset,
            },
        )
        .with_announce(overlay::a11y::announce_path()),
        events,
        flags: flags.clone(),
        clicks: None,
        panels,
        notifier: None,
        fading: FadingPanels::default(),
        _screens: screens,
    });
    summon_registered
}

/// Registers the summon chord, logging it, at start-up. True when it
/// registered.
fn register_global(hotkeys: &mut CarbonHotkeys) -> bool {
    let mut summon_registered = false;
    let chords = [(HotkeyId::SUMMON, "summon", hotkeys::summon_chord())];
    for (id, name, chord) in chords {
        let code = orthant_core::chord::carbon_key_code(chord.physical).map_or(-1, i64::from);
        match hotkeys.register(id, &chord) {
            Ok(()) => {
                summon_registered |= id == HotkeyId::SUMMON;
                log::line(
                    "hotkey: registered",
                    &[
                        ("id", name.into()),
                        ("code", code.to_string()),
                        ("mask", chord.mods.carbon_mask().to_string()),
                    ],
                )
            }
            Err(error) => log::line(
                "hotkey: refused",
                &[("id", name.into()), ("error", error.describe())],
            ),
        }
    }
    summon_registered
}

/// Runs `f` on the controller with the real host, then hands what the
/// overlay said to its subscribers.
fn with_host(
    cx: &mut App,
    f: impl FnOnce(&mut Controller<CarbonHotkeys, PanelSlot<MacPanel>, Target>, &mut MacHost),
) -> OpenBatch {
    let mut opens = OpenBatch::default();
    if !cx.has_global::<MacOverlay>() {
        return opens;
    }
    let events = cx.update_global::<MacOverlay, _>(|overlay, cx| {
        let MacOverlay {
            controller,
            events,
            flags,
            clicks,
            panels,
            notifier,
            fading,
            ..
        } = overlay;
        let mut host = MacHost {
            cx,
            opens: &mut opens,
            flags,
            events,
            clicks,
            panels,
            notifier,
            fading,
            setup: PanelSetup::default(),
        };
        f(controller, &mut host);
        controller.take_events()
    });
    overlay::publish(cx, events);
    opens
}

pub(crate) fn handle(event: NativeEvent, cx: &mut App) -> OpenBatch {
    with_host(cx, |controller, host| {
        controller.on_event(event, host, &mut log::Stdout)
    })
}

pub(crate) fn finish_open(id: SessionId, result: OpenResult, cx: &mut App) {
    with_host(cx, |controller, host| {
        controller.finish_open(id, result, host, &mut log::Stdout);
    });
}

/// Whether the event AppKit is dispatching is a left mouse-down or mouse-up:
/// `[NSApp currentEvent]`, the native event behind the GPUI event being
/// handled (GPUI's view handles `mouseDown:` and `mouseUp:` synchronously).
pub fn native_left_mouse() -> bool {
    /// `NSEventTypeLeftMouseDown`, `NSEventTypeLeftMouseUp`.
    const LEFT_MOUSE_DOWN: usize = 1;
    const LEFT_MOUSE_UP: usize = 2;
    // SAFETY: AppKit messages on the main thread; a nil event answers false.
    unsafe {
        let app: *mut objc2::runtime::AnyObject =
            objc2::msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let event: *mut objc2::runtime::AnyObject = objc2::msg_send![app, currentEvent];
        if event.is_null() {
            return false;
        }
        let kind: usize = objc2::msg_send![event, type];
        kind == LEFT_MOUSE_DOWN || kind == LEFT_MOUSE_UP
    }
}

struct MacHost<'a> {
    cx: &'a mut App,
    opens: &'a mut OpenBatch,
    flags: &'a Flags,
    events: &'a async_channel::Sender<NativeEvent>,
    clicks: &'a mut Option<monitors::ClickAway>,
    panels: &'a Rc<RefCell<Vec<usize>>>,
    notifier: &'a mut Option<Entity<Notifier>>,
    fading: &'a FadingPanels,
    /// What this summon read once for all its panels (`begin`).
    setup: PanelSetup,
}

/// A panel off screen at once (`orderOut:`), sent only from inside the panel's
/// window update, which runs only while the window lives: GPUI closes a removed window
/// only on a later turn of its executor (gpui-pre-macos 0.3.16
/// `window.rs:1491-1501`, `Drop` spawns the `close`), and a panel still
/// ordered in until then can be made key if the app activates meanwhile.
fn order_out(native: &panel::NativePanel) {
    // SAFETY: the panel's own NSWindow, still live (its GPUI window has not
    // been removed yet), on the main thread.
    unsafe {
        let _: () = objc2::msg_send![native.raw(), orderOut: std::ptr::null_mut::<objc2::runtime::AnyObject>()];
    }
}

/// Takes a faded panel off screen: off the local monitor's list, ordered
/// out, then out of GPUI, and says how it went.
fn remove_faded(cx: &mut App, panels: &Rc<RefCell<Vec<usize>>>, panel: FadingPanel, by: Removal) {
    panels.borrow_mut().retain(|&p| p != panel.native.address());
    let native = panel.native;
    let _ = panel.handle.update(cx, |_, window, _| {
        order_out(&native);
        window.remove_window()
    });
    log::line(
        "overlay fade out: removed",
        &[
            ("id", panel.session.to_string()),
            ("display", panel.display.to_string()),
            ("by", by.label().into()),
        ],
    );
}

impl PanelHost for MacHost<'_> {
    type Panel = PanelSlot<MacPanel>;
    fn opens_async(&self) -> bool {
        self.opens.session().is_some()
    }
    fn beep(&mut self) {
        ax_sys::beep();
    }

    fn displays(&mut self) -> Vec<DisplayInfo> {
        monitors::displays()
    }

    fn pointer_display(&mut self) -> Option<DisplayId> {
        monitors::pointer_display()
    }

    fn end_fades(&mut self) {
        let fading = self.fading.borrow_mut().take_all();
        for panel in fading {
            remove_faded(self.cx, self.panels, panel, Removal::Summon);
        }
    }

    fn begin(&mut self, shared: &SharedSession) {
        overlay::seed_delay(shared, self.flags, &mut log::Stdout);
        *self.notifier = Some(self.cx.new(|_| Notifier));
        // Once per summon, before any panel shows, as Orthant's show() reads it.
        self.setup = PanelSetup {
            reduce_motion: fade::reduce_motion(),
        };
    }

    fn end(&mut self) {
        *self.notifier = None;
    }

    fn changed(&mut self) {
        if let Some(n) = self.notifier.as_ref() {
            n.update(self.cx, |_, cx| cx.notify());
        }
    }

    fn open(&mut self, open: &PanelOpen, _: &mut dyn Sink) -> Result<Self::Panel, String> {
        let session = open.session;
        let display = &open.display;
        let layout = open
            .shared
            .borrow()
            .panel(display.id)
            .map(|p| p.layout)
            .ok_or("the session has no panel for this display")?;
        let notifier = match self.notifier.as_ref() {
            Some(n) => n.clone(),
            None => self.cx.new(|_| Notifier),
        };
        let display_id = Some(GpuiDisplayId::new(u64::from(display.id.0)));
        if !self
            .cx
            .displays()
            .iter()
            .any(|d| Some(d.id()) == display_id)
        {
            return Err(format!("GPUI does not list display {}", display.id));
        }
        let origin = (
            display.visible.x - display.frame.x,
            display.visible.y - display.frame.y,
        );
        let v = display.visible;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(origin.0 as f32), px(origin.1 as f32)),
                size: size(px(v.w as f32), px(v.h as f32)),
            })),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id,
            window_background: WindowBackgroundAppearance::Transparent,
            // A panel is never active, and the default would cap it near 30 fps.
            inactive_frame_interval: None,
            ..WindowOptions::default()
        };
        let flags = self.flags.clone();
        let events = self.events.clone();
        let setup = self.setup;
        let panels = self.panels.clone();
        let request = open.clone();
        Ok(self.opens.open(self.cx, open, options, move |window, cx| {
            let open = &request;
            let display = &open.display;
            let result = panel::native_window(window)
                .ok_or_else(|| "no native window behind the panel".to_string())
                .map(|native| {
                    let sink = &mut log::Stdout;
                    let applied = panel::configure(&native, &flags, &setup);
                    let dpr = window.scale_factor();
                    for workaround in &applied {
                        workaround.log(sink, display.id);
                    }
                    let facts = panel::facts(&native);
                    // Where the panel's card, chip and cells are, globally: from the frame
                    // AppKit reports, so a harness press lands on the panel as it is.
                    let k = placement_scale(display);
                    let global = |r: orthant_core::geometry::WinRect| Rect {
                        x: facts.frame.x + r.x * k,
                        y: facts.frame.y + r.y * k,
                        w: r.width * k,
                        h: r.height * k,
                    };
                    sink.line(
                        "overlay summon:",
                        &summon_fields(session, open.active, dpr, k, display.id),
                    );
                    // The panel facts line keeps the probe panel's name and fields, which
                    // `run.facts` reads on both platforms; `press=` is now the cell area,
                    // where a primary press begins a selection.
                    sink.line(
                        "probe panel:",
                        &[
                            ("id", session.to_string()),
                            ("display", display.id.to_string()),
                            ("frame", facts.frame.describe()),
                            ("press", global(layout.cells).describe()),
                            ("class", facts.class),
                            ("can-become-key", facts.can_become_key.to_string()),
                            ("can-become-main", facts.can_become_main.to_string()),
                            (
                                "key-only-if-needed",
                                facts
                                    .key_only_if_needed
                                    .map_or("n/a".into(), |v| v.to_string()),
                            ),
                            ("level", facts.level.to_string()),
                            ("style", facts.style.to_string()),
                            ("collection", facts.collection.to_string()),
                            ("shadow", facts.shadow.to_string()),
                            ("hides-on-deactivate", facts.hides_on_deactivate.to_string()),
                            ("opaque", facts.opaque.to_string()),
                            ("background-alpha", facts.background_alpha.to_string()),
                            (
                                "ignores-mouse-events",
                                facts.ignores_mouse_events.to_string(),
                            ),
                            ("card", global(layout.card).describe()),
                            ("chip", global(layout.chip).describe()),
                        ],
                    );
                    // Whether this panel fades, and for how long, as the summon decided:
                    // Orthant's 100 ms each way, none under Reduce Motion, none in a
                    // build without overrides. The suite's `run.fade` row reads this line.
                    let fades = !flags.no_overrides;
                    let ramp = fade::Fade::new(fades, setup.reduce_motion).ms();
                    sink.line(
                        "overlay fade:",
                        &fade_fields(
                            session,
                            display.id,
                            ramp,
                            ramp,
                            Some(setup.reduce_motion),
                            fades,
                        ),
                    );
                    panels.borrow_mut().push(native.address());
                    MacPanel {
                        handle: window.window_handle(),
                        native,
                        session,
                        display: display.id,
                        fades,
                    }
                });
            (
                cx.new(|cx| PanelView::new(open, notifier, events, cx)),
                result,
            )
        }))
    }

    fn close(&mut self, panel: Self::Panel) {
        let Some(panel) = Rc::into_inner(panel).and_then(|cell| cell.into_inner()) else {
            return;
        };
        // Reduce Motion is read again here, as Orthant's dismiss() does.
        let reduce_motion = fade::reduce_motion();
        let ms = fade::Fade::new(panel.fades, reduce_motion).ms();
        let MacPanel {
            handle,
            native,
            session,
            display,
            fades,
        } = panel;
        if fades {
            log::line(
                "overlay fade out:",
                &[
                    ("id", session.to_string()),
                    ("display", display.to_string()),
                    ("out-ms", ms.to_string()),
                    ("reduce-motion", reduce_motion.to_string()),
                ],
            );
        }
        if ms == 0 {
            self.panels.borrow_mut().retain(|&p| p != native.address());
            // No fade (Reduce Motion) in a build with the overrides: off
            // screen at once, as a faded one is (`order_out`), from inside the
            // window's update (so only while it lives). A stock build
            // (`--no-overrides`) keeps GPUI's own close.
            let _ = handle.update(self.cx, |_, window, _| {
                if fades {
                    order_out(&native);
                }
                window.remove_window()
            });
            return;
        }
        // Logged only now that it is sent.
        fade::FADE_OUT.log(&mut log::Stdout, display);
        // Off screen once the ramp ends, from AppKit's completion, or at the
        // deadline if that never comes, or at the next summon, whichever is
        // first. Until then the panel is still listed, so a press on it is not
        // a click-away, and its session is over, so it takes nothing.
        // Keyed by the fade, never by the address, which AppKit may reuse.
        let id = self.fading.borrow_mut().start(FadingPanel {
            handle,
            native: native.clone(),
            session,
            display,
        });
        let (done_tx, done_rx) = async_channel::bounded::<()>(1);
        fade::fade_out(&native, ms, move || {
            let _ = done_tx.try_send(());
        });
        // Each wait ends in `fading::after`, which takes the panel only for
        // the first of them to come.
        let (fading, panels) = (self.fading.clone(), self.panels.clone());
        self.cx
            .spawn(async move |cx| {
                let completion = async move {
                    let _ = done_rx.recv().await;
                };
                if let Some(panel) = fading::after(completion, fading, id).await {
                    cx.update(|cx| remove_faded(cx, &panels, panel, Removal::Completion));
                }
            })
            .detach();
        let (fading, panels) = (self.fading.clone(), self.panels.clone());
        let deadline = std::time::Duration::from_millis(u64::from(fade::FADE_DEADLINE_MS));
        self.cx
            .spawn(async move |cx| {
                let timer = cx.background_executor().timer(deadline);
                if let Some(panel) = fading::after(timer, fading, id).await {
                    cx.update(|cx| remove_faded(cx, &panels, panel, Removal::Deadline));
                }
            })
            .detach();
    }

    fn announce(
        &mut self,
        panels: &[Self::Panel],
        display: orthant_core::session::DisplayId,
        text: &str,
    ) -> String {
        match panels
            .iter()
            .filter_map(|p| p.get())
            .find(|p| p.display == display)
        {
            Some(p) => match announce::post(Some(&p.native), text) {
                Ok(()) => "posted".into(),
                Err(why) => format!("error:{why}"),
            },
            None => "error:no-panel".into(),
        }
    }

    /// The process is not needed: every press outside the panels ends the
    /// session (Orthant's event monitors).
    fn watch_clicks(&mut self, watch: Option<u32>) {
        if watch.is_some() {
            if self.clicks.is_none() {
                *self.clicks = Some(monitors::ClickAway::install(
                    self.events.clone(),
                    self.panels.clone(),
                ));
            }
        } else {
            *self.clicks = None;
        }
    }
}

/// What a summon captures and a commit places on macOS.
pub type Target = windows::MacTarget<ax_sys::Element>;

/// Capture and placement over the Accessibility API (`windows`), on the main
/// thread, each message bounded by the messaging timeout `start` set.
impl WindowControl for MacHost<'_> {
    type Target = Target;

    fn capture(&mut self, displays: &[DisplayInfo]) -> Result<Captured<Target>, CaptureRefusal> {
        // pid_t, which std hands over as a u32.
        windows::capture(&ax_sys::SysAx, std::process::id() as i32, displays)
    }

    /// Placed now, and answered once on the host's event channel, on every
    /// path; the controller hears it on its next event.
    fn place(&mut self, session: SessionId, target: Target, rect: orthant_core::geometry::WinRect) {
        place_and_answer(&mut ax_sys::SysAx, session, target, rect, self.events);
    }
}
/// One placement and its one answer: `apply_frame`'s outcome, sent once as
/// `NativeEvent::Placed` for `session`. The controller refuses every summon
/// until that answer arrives. The target is released when this returns.
fn place_and_answer<A: Ax>(
    ax: &mut A,
    session: SessionId,
    target: windows::MacTarget<A::El>,
    rect: WinRect,
    events: &async_channel::Sender<NativeEvent>,
) {
    let outcome = windows::apply_frame(ax, &target, rect);
    if let Err(error) = events.try_send(NativeEvent::Placed { session, outcome }) {
        log::line(
            "place: unsent",
            &[("id", session.to_string()), ("error", error.to_string())],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::{
        mac::ax::{
            AxError::{CannotComplete, InvalidElement, Other},
            FAILURE,
            fake::FakeAx,
        },
        target::{PlaceFailure, PlaceOutcome},
    };
    const WANT: WinRect = WinRect::new(0.0, 25.0, 720.0, 875.0);
    const NO_VALUE: i32 = -25212;
    #[test]
    fn every_placement_answers_once_whatever_fails_where() {
        // Each error at each call of the healthy path (eight calls) and of the
        // longest (twelve): exactly one answer for the session, in bounded calls.
        for frozen in [false, true] {
            for at in 0..13 {
                for error in [
                    CannotComplete,
                    InvalidElement,
                    Other(FAILURE),
                    Other(NO_VALUE),
                ] {
                    let mut ax = FakeAx::with_window(
                        4242,
                        "Text Editor",
                        10,
                        WinRect::new(1600.0, 100.0, 800.0, 600.0),
                    );
                    ax.frozen = frozen;
                    ax.fail_at = Some((at, error));
                    let (tx, rx) = async_channel::unbounded();
                    place_and_answer(
                        &mut ax,
                        SessionId(7),
                        windows::MacTarget {
                            app: FakeAx::APP,
                            window: 10,
                            pid: 4242,
                        },
                        WANT,
                        &tx,
                    );
                    let case = format!("frozen={frozen} at={at} {error:?}");
                    let answers: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
                    assert_eq!(answers.len(), 1, "{case}");
                    let NativeEvent::Placed { session, outcome } = answers[0] else {
                        panic!("{case}: {:?}", answers[0]);
                    };
                    assert_eq!(session, SessionId(7), "{case}");
                    let calls = ax.calls();
                    assert!(
                        calls.len() <= 12 && ax.writes().len() <= 8,
                        "{case}: {calls:?}"
                    );
                    let reached = at < calls.len();
                    match error {
                        CannotComplete if reached => {
                            assert_eq!(
                                outcome,
                                PlaceOutcome::Failed {
                                    reason: PlaceFailure::NotAnswering,
                                    landed: None
                                },
                                "{case}"
                            );
                            assert_eq!(calls.len(), at + 1, "{case}");
                        }
                        InvalidElement if reached => {
                            assert_eq!(
                                outcome,
                                PlaceOutcome::Failed {
                                    reason: PlaceFailure::TargetGone,
                                    landed: None
                                },
                                "{case}"
                            );
                            assert_eq!(calls.len(), at + 1, "{case}");
                        }
                        _ => {}
                    }
                    match outcome {
                        PlaceOutcome::Placed { landed } => {
                            assert_eq!(
                                ax.last_frame_ok.get(),
                                Some(true),
                                "{case}: placed from a read frame only"
                            );
                            assert!(windows::origin_matches(landed, WANT), "{case}");
                        }
                        PlaceOutcome::Refused(_) => assert!(ax.writes().is_empty(), "{case}"),
                        PlaceOutcome::Failed { .. } => {}
                    }
                }
            }
        }
    }
}

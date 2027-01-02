//! The grid controller owns the captured target and the overlay session
//! shared by all panels until dismissal or placement.

use crate::a11y::{self, A11yAction, AnnounceKind, AnnouncePath, Words};
use crate::geometry::{DEFAULT_GRID_COLS, DEFAULT_GRID_ROWS, WinRect};
use crate::languages::Lang;
use crate::log::{Sink, format_rect};
use crate::platform::{self, Direction, HotkeyId, Hotkeys, NativeEvent, OverlayKey};
use crate::selection::GridDirection;
pub use crate::session::{Commit, DismissReason, DisplayId, PressOutcome, Session, SessionId};
use crate::strings::Strings;
use crate::target::{CaptureRefusal, Captured, PlaceOutcome, PlaceRefusal, WindowControl};
use crate::timing::Press;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct ControllerConfig {
    /// Applied to both coordinates of the requested placement.
    pub rect_offset: f64,
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub gap: f64,
}

impl Default for ControllerConfig {
    fn default() -> Self {
        Self {
            rect_offset: 0.0,
            grid_cols: DEFAULT_GRID_COLS,
            grid_rows: DEFAULT_GRID_ROWS,
            gap: 0.0,
        }
    }
}

/// The session every panel of one summon reads and feeds.
pub type SharedSession = Rc<RefCell<Session>>;

/// What the overlay tells the rest of the app.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OverlayEvent {
    /// A selection was placed: by a release or the place key.
    Commit(Commit),
    /// A session ended.
    Dismissed(DismissReason),
}

/// What a summon did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Summon {
    Shown {
        id: SessionId,
        panels: usize,
    },
    /// The host will report the batch result through finish_open.
    Opening {
        id: SessionId,
    },
    /// A session was already live, as Orthant's re-entrancy guard refuses.
    Busy,
    /// The last session's placement has not been answered yet.
    Placing,
    /// No window was captured: nothing grabbed, nothing shown.
    NoTarget(CaptureRefusal),
    /// No display to cover.
    NoDisplays,
    /// Esc or Return could not be grabbed: nothing opened, nothing left
    /// grabbed, the captured window let go.
    Refused,
    /// A panel would not open: everything opened was closed again, the
    /// captured window let go.
    Failed,
}

/// What the host needs to open one panel.
#[derive(Clone)]
pub struct PanelOpen {
    pub session: SessionId,
    /// The display as the platform lists it (its visible frame or work area,
    /// and its own scale).
    pub display: platform::DisplayInfo,
    pub shared: SharedSession,
    pub press: Press,
    /// Whether this panel is the active one at the summon.
    pub active: bool,
    /// The captured window's app, which the chip and the grid's label name.
    pub app_name: String,
}

/// Opens and closes the real panels, and watches for presses outside them.
pub trait PanelHost {
    type Panel;
    fn beep(&mut self);
    /// If true, the host queues panel requests and reports the batch result
    /// via Controller::finish_open before dispatching the next event.
    fn opens_async(&self) -> bool {
        false
    }
    fn displays(&mut self) -> Vec<platform::DisplayInfo>;
    /// The display under the pointer, whose panel starts active.
    fn pointer_display(&mut self) -> Option<DisplayId> {
        None
    }
    /// A new summon is about to open its panels: any panel of an earlier
    /// session still on screen (fading out on macOS) goes now, so the new
    /// panels never open over an old selection (Orthant reuses one panel per
    /// display, and a show outranks its fade).
    fn end_fades(&mut self) {}
    /// A session's panels are about to open.
    fn begin(&mut self, _shared: &SharedSession) {}
    fn open(&mut self, panel: &PanelOpen, sink: &mut dyn Sink) -> Result<Self::Panel, String>;
    fn close(&mut self, panel: Self::Panel);
    /// Every panel of the session has closed.
    fn end(&mut self) {}
    /// A display notice, after any live panels have closed. Resident hosts
    /// retain it for their next summon even when nothing is currently live.
    fn displays_changed(&mut self, _reason: &'static str) {}
    /// The session changed other than through a panel's own pointer handler
    /// (an arrow): every panel redraws.
    fn changed(&mut self) {}
    /// Starts watching for presses outside the panels, with `Some` of the
    /// captured window's process, or stops with `None`. A press in that
    /// process's own windows keeps the session up on Windows; macOS ignores it.
    fn watch_clicks(&mut self, watch: Option<u32>);
    /// The native announcement (`ORTHANT_ANNOUNCE=native`): speak
    /// `text` from the panel of `display`, one of `panels`, the platform's own
    /// way. Returns the `result=` of the `overlay announce:` line.
    fn announce(&mut self, _panels: &[Self::Panel], _display: DisplayId, _text: &str) -> String {
        "unsupported".into()
    }
}

/// Global placement units per panel logical pixel: 1 on macOS, where a
/// panel's points are the display's, and the monitor's DPI scale on Windows
/// (Orthant's summon payload, `"scale"`).
pub fn placement_scale(display: &platform::DisplayInfo) -> f64 {
    if cfg!(target_os = "windows") {
        display.scale
    } else {
        1.0
    }
}

/// A platform display as the session sees it: its visible frame or work area.
pub fn session_display(display: &platform::DisplayInfo) -> crate::session::DisplayInfo {
    let v = display.visible;
    crate::session::DisplayInfo {
        id: display.id,
        frame: WinRect::new(v.x, v.y, v.w, v.h),
        scale: placement_scale(display),
    }
}

pub(crate) fn offset_rect(rect: WinRect, offset: f64) -> WinRect {
    WinRect::new(rect.x + offset, rect.y + offset, rect.width, rect.height)
}

/// The logged rectangle includes the same offset as the requested frame.
pub fn placement_fields(
    id: SessionId,
    commit: &Commit,
    offset: f64,
) -> Vec<(&'static str, String)> {
    let b = commit.block;
    vec![
        ("id", id.to_string()),
        ("rect", format_rect(offset_rect(commit.rect, offset))),
        ("block", format!("[{},{},{},{}]", b.c0, b.r0, b.c1, b.r1)),
    ]
}

/// The fields of a `place:` line: what the host was asked for, and what it
/// answered.
fn place_fields(
    outcome: &str,
    id: SessionId,
    want: WinRect,
    landed: Option<WinRect>,
    why: Option<&str>,
) -> Vec<(&'static str, String)> {
    vec![
        ("outcome", outcome.into()),
        ("id", id.to_string()),
        ("want", format_rect(want)),
        ("landed", landed.map_or("none".into(), format_rect)),
        ("why", why.unwrap_or("none").into()),
    ]
}

/// The fields of an `overlay summon:` line, one per panel at open.
pub fn summon_fields(
    session: SessionId,
    active: bool,
    dpr: f32,
    scale: f64,
    display: DisplayId,
) -> Vec<(&'static str, String)> {
    vec![
        ("session", session.to_string()),
        ("active", active.to_string()),
        ("dpr", dpr.to_string()),
        ("scale", scale.to_string()),
        ("display", display.to_string()),
    ]
}

/// The fields of an `overlay fade:` line, one per panel at open: how long it
/// fades in and out, whether Reduce Motion was on at the summon (`n/a` where
/// the platform does not read it: Windows, which has no fade), and whether
/// this build fades at all.
pub fn fade_fields(
    session: SessionId,
    display: DisplayId,
    in_ms: u32,
    out_ms: u32,
    reduce_motion: Option<bool>,
    fades: bool,
) -> Vec<(&'static str, String)> {
    vec![
        ("id", session.to_string()),
        ("display", display.to_string()),
        ("in-ms", in_ms.to_string()),
        ("out-ms", out_ms.to_string()),
        (
            "reduce-motion",
            reduce_motion.map_or("n/a".into(), |on| on.to_string()),
        ),
        ("fades", fades.to_string()),
    ]
}

fn grid_direction(dir: Direction) -> GridDirection {
    match dir {
        Direction::Left => GridDirection::Left,
        Direction::Right => GridDirection::Right,
        Direction::Up => GridDirection::Up,
        Direction::Down => GridDirection::Down,
    }
}

/// One summon's session, and the window it captured.
struct Live<P, T> {
    id: SessionId,
    panels: Vec<P>,
    /// Captured PID and app name until all panels are ready.
    opening: Option<(u32, String)>,
    shared: SharedSession,
    rect_offset: f64,
    /// The captured window, until a commit hands it to the host. Any other
    /// ending lets it go.
    target: Option<T>,
}

/// A placement handed to the host and not yet answered.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    pub id: SessionId,
    /// The rect the host was asked for.
    pub want: WinRect,
}

impl Pending {
    /// The native placer already beeps on fullscreen and elevated refusals.
    pub(crate) fn finish(
        self,
        event: &str,
        outcome: PlaceOutcome,
        host: &mut impl PanelHost,
        sink: &mut dyn Sink,
    ) {
        let (name, landed, why) = match outcome {
            PlaceOutcome::Placed { landed } => ("placed", Some(landed), None),
            PlaceOutcome::Refused(reason @ (PlaceRefusal::Fullscreen | PlaceRefusal::Elevated)) => {
                ("refused", None, Some(reason.label()))
            }
            PlaceOutcome::Failed { reason, landed } => {
                host.beep();
                ("failed", landed, Some(reason.label()))
            }
        };
        sink.line(
            event,
            &place_fields(name, self.id, self.want, landed, why.as_deref()),
        );
    }
}

pub(crate) fn stale_windows_press(pressed: Instant, now: Instant) -> bool {
    now.checked_duration_since(pressed)
        .is_none_or(|age| age > Duration::from_secs(1))
}

/// The overlay: at most one session live at a time, and at most one
/// placement in flight, never both.
pub struct Controller<H, P, T> {
    hotkeys: H,
    config: ControllerConfig,
    live: Option<Live<P, T>>,
    /// No summon until the host answers this.
    pending: Option<Pending>,
    last_id: SessionId,
    outbox: Vec<OverlayEvent>,
    /// How a selection change is spoken (`ORTHANT_ANNOUNCE`).
    announce: AnnouncePath,
    strings: Strings,
    text_scale: f64,
}

impl<H: Hotkeys, P, T> Controller<H, P, T> {
    pub fn new(hotkeys: H) -> Self {
        Controller::with_config(hotkeys, ControllerConfig::default())
    }

    /// The run's config, which a summon from a chord uses.
    pub fn with_config(hotkeys: H, config: ControllerConfig) -> Self {
        Controller {
            hotkeys,
            config,
            live: None,
            pending: None,
            last_id: SessionId(0),
            outbox: Vec::new(),
            announce: AnnouncePath::default(),
            strings: Strings {
                lang: Lang::En,
                app: "Orthant",
            },
            text_scale: 1.0,
        }
    }

    /// How this controller speaks a selection change.
    pub fn with_announce(mut self, path: AnnouncePath) -> Self {
        self.announce = path;
        self
    }

    pub fn hotkeys(&self) -> &H {
        &self.hotkeys
    }

    /// The registrations, for the recorder, which suspends the
    /// global chords around a recording and registers a recorded one.
    pub fn hotkeys_mut(&mut self) -> &mut H {
        &mut self.hotkeys
    }

    pub fn config(&self) -> &ControllerConfig {
        &self.config
    }

    /// Updates the settings for subsequent summons.
    pub fn set_grid(&mut self, cols: u32, rows: u32, gap: f64) {
        self.config.grid_cols = cols;
        self.config.grid_rows = rows;
        self.config.gap = gap;
    }

    pub fn set_strings(&mut self, strings: Strings) {
        self.strings = strings;
    }

    pub fn set_text_scale(&mut self, scale: f64) {
        self.text_scale = scale;
    }

    pub fn is_placing(&self) -> bool {
        self.pending.is_some()
    }

    pub fn is_opening(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| live.opening.is_some())
    }

    /// Reserves an id from the sequence shared by summons and direct placements.
    pub fn next_session_id(&mut self) -> SessionId {
        self.last_id.0 += 1;
        self.last_id
    }

    /// The live session's id, if one is up.
    pub fn live_session(&self) -> Option<SessionId> {
        self.live.as_ref().map(|live| live.id)
    }

    /// The live session's state, if one is up.
    pub fn session(&self) -> Option<SharedSession> {
        self.live.as_ref().map(|live| live.shared.clone())
    }

    /// What the overlay said since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<OverlayEvent> {
        std::mem::take(&mut self.outbox)
    }

    /// Shows a panel on every display, timed from `press`, with the run's
    /// own config: what the summon chord and the tray's Open Grid both do.
    pub fn summon_now<X>(&mut self, host: &mut X, press: Press, sink: &mut dyn Sink) -> Summon
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        let config = self.config;
        self.summon(host, press, &config, sink)
    }

    /// Captures the window in front, then shows a panel on every display,
    /// timed from `press`. In order: a live session is `Busy`; a placement
    /// not yet answered is `Placing`; no displays; the capture; the key grab;
    /// the session and its panels. A summon that fails after the capture lets
    /// the captured window go.
    pub fn summon<X>(
        &mut self,
        host: &mut X,
        press: Press,
        config: &ControllerConfig,
        sink: &mut dyn Sink,
    ) -> Summon
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        if let Some(id) = self.live_session() {
            sink.line("summon: outcome=busy", &[("id", id.to_string())]);
            return Summon::Busy;
        }
        if let Some(pending) = self.pending {
            sink.line(
                "summon: outcome=busy-placing",
                &[("id", pending.id.to_string())],
            );
            return Summon::Placing;
        }
        let displays = host.displays();
        if displays.is_empty() {
            sink.line("summon: outcome=no-displays", &[]);
            host.beep();
            return Summon::NoDisplays;
        }
        // The window in front, captured once, before anything is grabbed or
        // shown, as Orthant's `show()` captures first
        // (`WindowControl.captureFrontmostWindow`), and never looked up again:
        // a commit places this window or nothing.
        let captured = match host.capture(&displays) {
            Ok(captured) => captured,
            Err(refusal) => {
                let reason = refusal.label().to_string();
                sink.line("capture: outcome=refused", &[("reason", reason.clone())]);
                sink.line("summon: outcome=refused-capture", &[("reason", reason)]);
                host.beep();
                return Summon::NoTarget(refusal);
            }
        };
        let id = self.next_session_id();
        sink.line(
            "capture: outcome=captured",
            &[
                ("id", id.to_string()),
                ("app", captured.app_name.clone()),
                ("pid", captured.pid.to_string()),
                ("frame", format_rect(captured.frame)),
                ("display", captured.display.0.to_string()),
            ],
        );
        let Captured {
            target,
            app_name,
            pid,
            ..
        } = captured;
        // The session keys are grabbed before anything is on screen, so a
        // refusal aborts with nothing to tear down, and whatever was taken is
        // released (`OverlayPanelSet.show()`, OverlayPanelSet.swift:158-167).
        if !self.hotkeys.grab_overlay_keys() {
            self.hotkeys.release_overlay_keys();
            sink.line("overlay keys refused", &[]);
            clear(id, "keys-refused", target, sink);
            host.beep();
            return Summon::Refused;
        }
        let pointer = host.pointer_display();
        let active = pointer
            .filter(|p| displays.iter().any(|d| d.id == *p))
            .unwrap_or(displays[0].id);
        let session = Session::with_grid(
            id,
            displays.iter().map(session_display).collect(),
            active,
            config.grid_cols,
            config.grid_rows,
            config.gap,
        )
        .with_words(self.strings, self.text_scale);
        let shared = Rc::new(RefCell::new(session));
        // How the active panel was chosen; hover changes it later
        // (`overlay active: ... via=hover`, from the panel).
        sink.line(
            "overlay active:",
            &[
                ("id", id.to_string()),
                ("display", active.to_string()),
                ("via", "summon".into()),
            ],
        );
        // An earlier session's panels still fading go before any new one opens.
        host.end_fades();
        host.begin(&shared);
        let mut panels = Vec::with_capacity(displays.len());
        let mut result = Ok(());
        for display in &displays {
            let open = PanelOpen {
                session: id,
                display: *display,
                shared: shared.clone(),
                press,
                active: display.id == active,
                app_name: app_name.clone(),
            };
            match host.open(&open, sink) {
                Ok(panel) => panels.push(panel),
                Err(error) => {
                    result = Err((display.id, error));
                    break;
                }
            }
        }
        self.live = Some(Live {
            id,
            panels,
            shared,
            opening: Some((pid, app_name)),
            rect_offset: config.rect_offset,
            target: Some(target),
        });
        if result.is_ok() && host.opens_async() {
            return Summon::Opening { id };
        }
        self.finish_open(id, result, host, sink)
            .expect("new session is opening")
    }

    /// Completes a summon exactly once. Replies for a dismissed, replaced or
    /// already shown session cannot affect a later session's panels or keys.
    pub fn finish_open<X: PanelHost<Panel = P>>(
        &mut self,
        id: SessionId,
        result: Result<(), (DisplayId, String)>,
        host: &mut X,
        sink: &mut dyn Sink,
    ) -> Option<Summon> {
        let live = self.live.as_mut().filter(|live| live.id == id)?;
        let (pid, app_name) = live.opening.take()?;
        if let Err((display, error)) = result {
            let live = self.live.take().expect("opening session");
            live.shared.borrow_mut().end();
            for panel in live.panels {
                host.close(panel);
            }
            host.end();
            self.hotkeys.release_overlay_keys();
            sink.line(
                "summon: outcome=failed",
                &[
                    ("id", id.to_string()),
                    ("display", display.to_string()),
                    ("error", error),
                ],
            );
            if let Some(target) = live.target {
                clear(id, "panel-failed", target, sink);
            }
            host.beep();
            return Some(Summon::Failed);
        }
        host.watch_clicks(Some(pid));
        let count = live.panels.len();
        sink.line(
            "summon: outcome=shown",
            &[("id", id.to_string()), ("panels", count.to_string())],
        );
        let (grid, strings) = {
            let s = live.shared.borrow();
            (s.grid(), s.strings())
        };
        let opened = a11y::opened_text(&app_name, grid, Words::current(), strings);
        self.speak(AnnounceKind::Open, opened, host, sink);
        Some(Summon::Shown { id, panels: count })
    }

    /// Ends the live session, if there is one: Orthant's `dismiss()`. Keys are
    /// released and the watch stopped before the panels close; a captured
    /// window no commit took is let go last.
    pub fn dismiss<X>(&mut self, host: &mut X, reason: DismissReason, sink: &mut dyn Sink) -> bool
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        // Every way out but a placement says so (`hidden`, overlay_main.dart
        // :184), from the active panel before it closes.
        if let Some(live) = self.live.as_ref().filter(|live| live.opening.is_none())
            && !matches!(reason, DismissReason::Committed)
        {
            let strings = live.shared.borrow().strings();
            self.speak(AnnounceKind::Closed, a11y::closed_text(strings), host, sink);
        }
        let Some(live) = self.live.take() else {
            return false;
        };
        // Invalidated first (`session = nil`): a panel still fading out takes
        // nothing from here on.
        live.shared.borrow_mut().end();
        self.hotkeys.release_overlay_keys();
        host.watch_clicks(None);
        for panel in live.panels {
            host.close(panel);
        }
        host.end();
        sink.line(
            &format!("overlay dismissed ({})", reason.label()),
            &[("id", live.id.to_string())],
        );
        self.outbox.push(OverlayEvent::Dismissed(reason));
        if let Some(target) = live.target {
            clear(live.id, reason.label(), target, sink);
        }
        true
    }

    /// A selection to place, by a release, the place key or the accessible
    /// Place. The session ends before the host places the captured window
    /// at the selection's rect on the chosen display, plus the configured
    /// offset.
    fn commit<X>(&mut self, host: &mut X, commit: Commit, sink: &mut dyn Sink)
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let (id, rect_offset) = (live.id, live.rect_offset);
        let want = offset_rect(commit.rect, rect_offset);
        // "Placing", as `_notePlacing` says it before the commit is sent, on
        // every commit whatever made it.
        let strings = live.shared.borrow().strings();
        self.speak(
            AnnounceKind::Placing,
            a11y::placing_text(strings),
            host,
            sink,
        );
        let target = self.live.as_mut().and_then(|live| live.target.take());
        sink.line(
            "overlay commit:",
            &placement_fields(id, &commit, rect_offset),
        );
        self.outbox.push(OverlayEvent::Commit(commit));
        // The keys are released and every panel handed to `close` before the
        // target hears anything, so a target that hangs its placement holds
        // nothing of the session's.
        self.dismiss(host, DismissReason::Committed, sink);
        if let Some(target) = target {
            self.pending = Some(Pending { id, want });
            host.place(id, target, want);
        }
    }

    /// The host's answer to a placement: logged, and the next summon is free.
    /// An answer for any other session is stray.
    fn placed<X: PanelHost<Panel = P>>(
        &mut self,
        session: SessionId,
        outcome: PlaceOutcome,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        let Some(pending) = self.pending.filter(|p| p.id == session) else {
            sink.line("place: stray", &[("id", session.to_string())]);
            return;
        };
        self.pending = None;
        pending.finish("place:", outcome, host, sink);
    }

    fn summon_hotkey<X>(
        &mut self,
        host: &mut X,
        pressed: Instant,
        windows_now: Option<Instant>,
        sink: &mut dyn Sink,
    ) where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        // A queued Windows hotkey may predate the current foreground app.
        // Check the original Instant before Press clamps pre-start stamps.
        // Leave busy and pending summons to their usual silent handling.
        if self.live.is_none()
            && self.pending.is_none()
            && let Some(now) = windows_now
            && stale_windows_press(pressed, now)
        {
            sink.line("summon: outcome=stale", &[]);
            host.beep();
            return;
        }
        self.summon_now(host, Press::at(pressed), sink);
    }

    /// Acts on one event from the foreground task.
    pub fn on_event<X>(&mut self, event: NativeEvent, host: &mut X, sink: &mut dyn Sink)
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        match event {
            // Shell events are handled by AppEngine.
            NativeEvent::TrayClicked
            | NativeEvent::TrayAction(_)
            | NativeEvent::Ui(_)
            | NativeEvent::LoginStatus(_)
            | NativeEvent::SaveDue
            | NativeEvent::KeyboardLayoutChanged
            | NativeEvent::AppearanceChanged
            | NativeEvent::AccessibilityPollTick
            | NativeEvent::Reopen
            | NativeEvent::QuitRequested => {}
            NativeEvent::Hotkey { id, pressed } if id == HotkeyId::SUMMON => {
                self.summon_hotkey(
                    host,
                    pressed,
                    cfg!(target_os = "windows").then(Instant::now),
                    sink,
                );
            }
            NativeEvent::Hotkey { id, .. } => {
                sink.line("hotkey: unknown", &[("id", id.0.to_string())]);
            }
            NativeEvent::OverlayKey {
                key: OverlayKey::Dismiss,
                ..
            } => {
                if !self.dismiss(host, DismissReason::Esc, sink) {
                    stray(OverlayKey::Dismiss, sink);
                }
            }
            NativeEvent::OverlayKey { key, .. } => self.on_key(key, host, sink),
            NativeEvent::ClickAway => {
                self.dismiss(host, DismissReason::ClickAway, sink);
            }
            NativeEvent::DisplaysChanged { reason } => {
                // Logged whatever is up, so a change with no session is still
                // seen; a live session was laid out for the old geometry and
                // ends now (`screensChanged`, `OnDisplayChange`).
                sink.line("displays: changed", &[("reason", reason.to_string())]);
                self.dismiss(host, DismissReason::DisplaysChanged, sink);
                host.displays_changed(reason);
            }
            NativeEvent::A11y {
                session,
                display,
                action,
                enabled,
            } => {
                // Validated against the live session, as a panel's own events are.
                if self.live_session() == Some(session) {
                    self.on_a11y(action, display, enabled, host, sink);
                }
            }
            NativeEvent::Overlay { session, event } => {
                // Validated against the live session, as Orthant's
                // `dismiss(sessionId:)` and `commit(sessionId:)` are: a panel
                // event queued by a session that has already ended must not
                // act on the next one.
                if self.live_session() != Some(session) {
                    return;
                }
                match event {
                    OverlayEvent::Commit(c) => self.commit(host, c, sink),
                    OverlayEvent::Dismissed(reason) => {
                        self.dismiss(host, reason, sink);
                    }
                }
            }
            NativeEvent::Placed { session, outcome } => self.placed(session, outcome, host, sink),
        }
    }

    /// A session key other than Esc: taken from the app behind (and logged
    /// as such), then relayed to the session (`commitCurrent`,
    /// `moveSelection`). With nothing selected the place key does nothing.
    /// The save chord is grabbed so it never reaches the app behind, and
    /// does nothing beyond its line.
    fn on_key<X>(&mut self, key: OverlayKey, host: &mut X, sink: &mut dyn Sink)
    where
        X: PanelHost<Panel = P> + WindowControl<Target = T>,
    {
        let Some(live) = self.live.as_ref() else {
            stray(key, sink);
            return;
        };
        let extend = matches!(key, OverlayKey::Arrow { extend: true, .. });
        sink.line(
            "overlay key:",
            &[
                ("name", key.name().into()),
                ("extend", extend.to_string()),
                ("id", live.id.to_string()),
            ],
        );
        let shared = live.shared.clone();
        match key {
            OverlayKey::Dismiss => {}
            OverlayKey::Commit | OverlayKey::CommitKeypad => {
                let current = shared.borrow().commit_current();
                if let Some(commit) = current {
                    self.commit(host, commit, sink);
                }
            }
            OverlayKey::Save => {}
            OverlayKey::Arrow { dir, extend } => {
                let changed = shared
                    .borrow_mut()
                    .move_selection(grid_direction(dir), extend);
                if changed {
                    // Spoken once per actual change, as `moveSelection` does.
                    self.speak_selection(host, sink);
                    host.changed();
                }
            }
        }
    }

    /// One of the grid's buttons, pressed by an assistive client:
    /// what Orthant's `_accessibleGrid` buttons call. Only the active panel
    /// exposes them, so a press from another panel raced a change of panel
    /// and does nothing (`if (!widget.active) return`).
    fn on_a11y<X: PanelHost<Panel = P> + WindowControl<Target = T>>(
        &mut self,
        action: A11yAction,
        display: DisplayId,
        enabled: bool,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let (id, shared) = (live.id, live.shared.clone());
        // A press that reached a button drawn disabled (Place with nothing
        // selected, raced against a frame) does nothing, as Flutter's
        // `onTap: null` does, whatever is selected by now.
        let active = enabled && shared.borrow().active() == display;
        // Place is disabled with nothing selected; a press that reaches it
        // anyway places nothing.
        let current = match action {
            A11yAction::Place => shared.borrow().commit_current(),
            _ => None,
        };
        let acts = active && (current.is_some() || action != A11yAction::Place);
        sink.line(
            "overlay a11y action:",
            &[
                ("name", action.name().into()),
                ("id", id.to_string()),
                ("display", display.0.to_string()),
                ("outcome", if acts { "acted" } else { "ignored" }.into()),
            ],
        );
        if !acts {
            return;
        }
        match action {
            A11yAction::Move(dir) | A11yAction::Extend(dir) => {
                let extend = matches!(action, A11yAction::Extend(_));
                if shared.borrow_mut().move_selection(dir, extend) {
                    self.speak_selection(host, sink);
                    host.changed();
                }
            }
            A11yAction::Place => {
                if let Some(commit) = current {
                    self.commit(host, commit, sink);
                }
            }
            A11yAction::Cancel => {
                // `onCancel`, which Orthant's overlay sends as `hide`.
                self.dismiss(host, DismissReason::Hide, sink);
            }
        }
    }

    /// Speaks the active panel's selection (`GridOverlayState.announce`).
    fn speak_selection<X: PanelHost<Panel = P>>(&mut self, host: &mut X, sink: &mut dyn Sink) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let text = {
            let s = live.shared.borrow();
            let d = s.active();
            let block = s.panel(d).and_then(|p| p.block);
            let target = s.target_of(d).map(|c| c.rect);
            a11y::selection_description(block, target, Words::current(), s.strings())
        };
        self.speak(AnnounceKind::Selection, text, host, sink);
    }

    /// Says `text` from the active panel, and logs the path it took, what kind
    /// of announcement it was and what it said. Under `live` only
    /// a selection change goes through the live region (Step 4's experiment);
    /// the open, placing and closed sentences always take the native path,
    /// Orthant's own `SemanticsService.sendAnnouncement` and the only one that
    /// can speak as the panels close (it posts from the panel before it goes).
    /// `none` silences all four.
    fn speak<X: PanelHost<Panel = P>>(
        &mut self,
        kind: AnnounceKind,
        text: String,
        host: &mut X,
        sink: &mut dyn Sink,
    ) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let display = live.shared.borrow().active();
        let path = match (self.announce, kind) {
            (AnnouncePath::Off, _) => AnnouncePath::Off,
            (AnnouncePath::Live, AnnounceKind::Selection) => AnnouncePath::Live,
            _ => AnnouncePath::Native,
        };
        let result = match path {
            AnnouncePath::Live => {
                live.shared.borrow_mut().speak(text.clone());
                "queued".to_string()
            }
            AnnouncePath::Native => host.announce(&live.panels, display, &text),
            AnnouncePath::Off => "off".to_string(),
        };
        sink.line(
            "overlay announce:",
            &[
                ("id", live.id.to_string()),
                ("display", display.0.to_string()),
                ("what", kind.name().into()),
                ("path", path.name().into()),
                ("result", result),
                ("text", text),
            ],
        );
    }
}

/// A session key reached the app with no session up: a grab that outlived
/// its session. Logged, and acted on not at all.
fn stray(key: OverlayKey, sink: &mut dyn Sink) {
    sink.line("overlay key: stray", &[("name", key.name().into())]);
}

/// Lets a captured window go, and says so, so the log shows how each
/// target's session ended.
fn clear<T>(id: SessionId, by: &str, target: T, sink: &mut dyn Sink) {
    drop(target);
    sink.line(
        "target: cleared",
        &[("id", id.to_string()), ("by", by.into())],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGLISH: Strings = Strings {
        lang: Lang::En,
        app: "Orthant",
    };
    use crate::chord::KeyChord;
    use crate::log;
    use crate::platform::{DisplayInfo, Rect, RegisterError};
    use crate::selection::CellBlock;
    use crate::target::PlaceFailure;
    use std::cell::Cell;
    use std::collections::{BTreeSet, VecDeque};
    use std::time::Instant;

    /// Every session grab, by name, as `grab_overlay_keys` takes them.
    const GRABS: [&str; 12] = [
        "esc",
        "return",
        "keypad-enter",
        "save",
        "left",
        "right",
        "up",
        "down",
        "shift-left",
        "shift-right",
        "shift-up",
        "shift-down",
    ];

    /// What the fake captures unless a test says otherwise.
    const FAKE_APP: &str = "fixture-app";
    const FAKE_PID: u32 = 4242;
    const FAKE_TARGET: u32 = 99;
    const FAKE_FRAME: WinRect = WinRect::new(100.0, 120.0, 800.0, 600.0);

    /// One step of a summon or its end, in the one order the hotkeys and the
    /// host share.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Op {
        Capture,
        Grab,
        /// A panel opened, by display.
        Open(u32),
        Release,
        Close,
        Watch(Option<u32>),
        /// `place(session, target, rect)`.
        Place(SessionId, u32, WinRect),
    }

    /// Takes every grab it is not told to refuse, the way the OS answers a
    /// chord another app already holds.
    struct FakeHotkeys {
        refuse: Vec<&'static str>,
        grabbed: BTreeSet<&'static str>,
        /// Shared with a `FakeHost`, so the order of a dismissal is visible.
        seq: Rc<RefCell<Vec<&'static str>>>,
        /// Shared with a `FakeHost`: the grab and the release among its steps.
        order: Rc<RefCell<Vec<Op>>>,
    }

    impl Hotkeys for FakeHotkeys {
        fn register(&mut self, _: HotkeyId, _: &KeyChord) -> Result<(), RegisterError> {
            Ok(())
        }
        fn unregister(&mut self, _: HotkeyId) {}
        fn unregister_all_shortcuts(&mut self) {}
        fn grab_overlay_keys(&mut self) -> bool {
            self.order.borrow_mut().push(Op::Grab);
            for grab in GRABS {
                if !self.refuse.contains(&grab) {
                    self.grabbed.insert(grab);
                }
            }
            !self.refuse.contains(&"esc") && !self.refuse.contains(&"return")
        }
        fn release_overlay_keys(&mut self) {
            self.grabbed.clear();
            self.seq.borrow_mut().push("release-keys");
            self.order.borrow_mut().push(Op::Release);
        }
    }

    struct TrackedTarget {
        id: u32,
        dropped: Rc<Cell<usize>>,
    }

    impl Drop for TrackedTarget {
        fn drop(&mut self) {
            self.dropped.set(self.dropped.get() + 1);
        }
    }

    /// Counts what would have opened, with no window at all.
    #[derive(Default)]
    struct FakeHost {
        beeps: usize,
        captures: usize,
        target_drops: Rc<Cell<usize>>,
        opens_async: bool,
        displays: Vec<DisplayInfo>,
        pointer: Option<u32>,
        opened: usize,
        open_now: usize,
        watching: bool,
        began: usize,
        ended: usize,
        changed: usize,
        display_notices: Vec<(&'static str, usize)>,
        actives: Vec<(u32, bool)>,
        /// At each open: how many panels were still on screen (open or
        /// fading), and what the new panel's session would have it draw first
        /// (its block and preview).
        first_draws: Vec<(usize, Option<CellBlock>, bool)>,
        /// A close fades out, as macOS's does: the panel stays on screen until
        /// `end_fades` or the test lets it go.
        defer_close: bool,
        fading: usize,
        seq: Rc<RefCell<Vec<&'static str>>>,
        /// Each native announcement: the panel it was asked of, and the words.
        announced: Vec<(u32, u32, String)>,
        /// What `capture` answers: this refusal, or else the next of
        /// `targets` (then `FAKE_TARGET`), named `app`, of process `pid`, on
        /// `window_display` (else the first display).
        refuse_capture: Option<CaptureRefusal>,
        targets: VecDeque<u32>,
        app: &'static str,
        pid: u32,
        window_display: Option<u32>,
        /// The panel for this display will not open.
        fail_open: Option<u32>,
        /// The app name each panel was opened with.
        open_apps: Vec<String>,
        /// Capture, open, close, watch and place, in order, with the
        /// hotkeys' grab and release when shared with them.
        order: Rc<RefCell<Vec<Op>>>,
    }

    impl FakeHost {
        fn with_displays(n: u32) -> Self {
            let displays = (1..=n)
                .map(|id| {
                    let r = Rect {
                        x: 1440.0 * f64::from(id - 1),
                        y: 0.0,
                        w: 1440.0,
                        h: 900.0,
                    };
                    DisplayInfo {
                        id: DisplayId(id),
                        frame: r,
                        visible: r,
                        scale: 2.0,
                    }
                })
                .collect();
            FakeHost {
                displays,
                app: FAKE_APP,
                pid: FAKE_PID,
                ..FakeHost::default()
            }
        }
    }

    /// Every placement the host was asked for, in order.
    fn places(host: &FakeHost) -> Vec<Op> {
        host.order
            .borrow()
            .iter()
            .copied()
            .filter(|op| matches!(op, Op::Place(..)))
            .collect()
    }

    impl WindowControl for FakeHost {
        type Target = TrackedTarget;
        fn capture(
            &mut self,
            displays: &[DisplayInfo],
        ) -> Result<Captured<TrackedTarget>, CaptureRefusal> {
            self.order.borrow_mut().push(Op::Capture);
            if let Some(refusal) = self.refuse_capture {
                return Err(refusal);
            }
            self.captures += 1;
            Ok(Captured {
                target: TrackedTarget {
                    id: self.targets.pop_front().unwrap_or(FAKE_TARGET),
                    dropped: self.target_drops.clone(),
                },
                app_name: self.app.to_string(),
                pid: self.pid,
                frame: FAKE_FRAME,
                display: self.window_display.map(DisplayId).unwrap_or(displays[0].id),
            })
        }
        fn place(&mut self, session: SessionId, target: TrackedTarget, rect: WinRect) {
            self.order
                .borrow_mut()
                .push(Op::Place(session, target.id, rect));
        }
    }

    impl PanelHost for FakeHost {
        type Panel = u32;
        fn opens_async(&self) -> bool {
            self.opens_async
        }
        fn beep(&mut self) {
            self.beeps += 1;
        }
        fn displays(&mut self) -> Vec<DisplayInfo> {
            self.displays.clone()
        }
        fn pointer_display(&mut self) -> Option<DisplayId> {
            self.pointer.map(DisplayId)
        }
        fn end_fades(&mut self) {
            self.fading = 0;
            self.seq.borrow_mut().push("end-fades");
        }
        fn begin(&mut self, _: &SharedSession) {
            self.began += 1;
            self.seq.borrow_mut().push("begin");
        }
        fn open(&mut self, open: &PanelOpen, _: &mut dyn Sink) -> Result<u32, String> {
            if self.fail_open == Some(open.display.id.0) {
                return Err("scripted".into());
            }
            self.order.borrow_mut().push(Op::Open(open.display.id.0));
            self.open_apps.push(open.app_name.clone());
            let first = open.shared.borrow().panel(open.display.id).unwrap();
            self.first_draws.push((
                self.open_now + self.fading,
                first.block,
                first.preview.is_some(),
            ));
            self.seq.borrow_mut().push("open");
            self.opened += 1;
            self.open_now += 1;
            self.actives.push((open.display.id.0, open.active));
            Ok(open.display.id.0)
        }
        fn close(&mut self, _: u32) {
            self.open_now -= 1;
            if self.defer_close {
                self.fading += 1;
            }
            self.seq.borrow_mut().push("close");
            self.order.borrow_mut().push(Op::Close);
        }
        fn end(&mut self) {
            self.ended += 1;
            self.seq.borrow_mut().push("end");
        }
        fn changed(&mut self) {
            self.changed += 1;
        }
        fn displays_changed(&mut self, reason: &'static str) {
            self.display_notices.push((reason, self.open_now));
        }
        fn watch_clicks(&mut self, watch: Option<u32>) {
            self.watching = watch.is_some();
            self.seq.borrow_mut().push(if watch.is_some() {
                "watch-on"
            } else {
                "watch-off"
            });
            self.order.borrow_mut().push(Op::Watch(watch));
        }
        fn announce(&mut self, panels: &[u32], display: DisplayId, text: &str) -> String {
            match panels.iter().find(|&&p| p == display.0) {
                Some(&p) => {
                    self.seq.borrow_mut().push("announce");
                    self.announced.push((p, display.0, text.to_string()));
                    "posted".into()
                }
                None => "error:no-panel".into(),
            }
        }
    }

    fn controller(refuse: &[&'static str]) -> Controller<FakeHotkeys, u32, TrackedTarget> {
        Controller::new(FakeHotkeys {
            refuse: refuse.to_vec(),
            grabbed: BTreeSet::new(),
            seq: Rc::default(),
            order: Rc::default(),
        })
    }

    /// A controller with `config` and a host over `n` displays that share one
    /// sequence of what was done.
    fn recorded(
        n: u32,
        config: ControllerConfig,
    ) -> (Controller<FakeHotkeys, u32, TrackedTarget>, FakeHost) {
        refusing(n, &[], config)
    }

    /// As `recorded`, with hotkeys that refuse the grabs in `refuse`.
    fn refusing(
        n: u32,
        refuse: &[&'static str],
        config: ControllerConfig,
    ) -> (Controller<FakeHotkeys, u32, TrackedTarget>, FakeHost) {
        let seq: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let order: Rc<RefCell<Vec<Op>>> = Rc::default();
        let keys = FakeHotkeys {
            refuse: refuse.to_vec(),
            grabbed: BTreeSet::new(),
            seq: seq.clone(),
            order: order.clone(),
        };
        let host = FakeHost {
            seq,
            order,
            ..FakeHost::with_displays(n)
        };
        (Controller::with_config(keys, config), host)
    }

    fn has(lines: &[String], line: &str) -> bool {
        lines.iter().any(|l| l == line)
    }

    const P0: Press = Press { ns: 0 };

    fn key(key: OverlayKey) -> NativeEvent {
        NativeEvent::OverlayKey {
            key,
            pressed: Instant::now(),
        }
    }

    fn arrow(dir: Direction, extend: bool) -> NativeEvent {
        key(OverlayKey::Arrow { dir, extend })
    }

    #[test]
    fn taken_chord_refuses() {
        // Another app already holds Esc: the summon must abort cleanly.
        let mut ctl = controller(&["esc"]);
        let mut host = FakeHost::with_displays(3);
        let mut lines: Vec<String> = Vec::new();
        let outcome = ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        assert_eq!(outcome, Summon::Refused, "lines: {lines:?}");
        assert!(
            has(&lines, "[orthant] overlay keys refused"),
            "lines: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("summon: outcome=shown")),
            "lines: {lines:?}"
        );
        assert_eq!(host.opened, 0, "no panel may open");
        assert!(
            ctl.hotkeys().grabbed.is_empty(),
            "left grabbed: {:?}",
            ctl.hotkeys().grabbed
        );
        assert!(!host.watching, "nothing to dismiss, so nothing watched");
        assert_eq!(ctl.live_session(), None);
        assert_eq!((host.captures, host.target_drops.get()), (1, 1));
        assert_eq!(host.beeps, 1);
    }

    /// Refuse our own window before grabbing keys or opening any panels.
    #[test]
    fn a_summon_with_the_apps_own_window_in_front_shows_nothing() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost {
            refuse_capture: Some(CaptureRefusal::OwnProcess),
            ..FakeHost::with_displays(2)
        };
        let mut lines: Vec<String> = Vec::new();
        let press = Instant::now();
        ctl.on_event(
            NativeEvent::Hotkey {
                id: HotkeyId::SUMMON,
                pressed: press,
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(host.opened, 0, "no panel may open: {lines:?}");
        assert_eq!(host.began, 0, "nothing begun: {lines:?}");
        assert!(
            ctl.hotkeys().grabbed.is_empty(),
            "nothing grabbed: {:?}",
            ctl.hotkeys().grabbed
        );
        assert!(!host.watching, "nothing watched");
        assert_eq!(ctl.live_session(), None);
        assert!(
            has(
                &lines,
                "[orthant] capture: outcome=refused reason=own-process"
            ),
            "{lines:?}"
        );
        assert!(
            has(
                &lines,
                "[orthant] summon: outcome=refused-capture reason=own-process"
            ),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("outcome=shown") || l.contains("overlay active:")),
            "{lines:?}"
        );
        assert!(
            host.announced.is_empty(),
            "nothing spoken: {:?}",
            host.announced
        );
        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::NoTarget(CaptureRefusal::OwnProcess)
        );
        // The control: the same summon once the app's own window is no longer in front.
        host.refuse_capture = None;
        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            }
        );
        // Busy outranks it, as Orthant's re-entrancy guard comes first.
        host.refuse_capture = Some(CaptureRefusal::OwnProcess);
        assert_eq!(ctl.summon_now(&mut host, P0, &mut lines), Summon::Busy);
    }

    /// A session key with no session up is a grab that outlived its
    /// session. It is logged, never acted on.
    #[test]
    fn a_session_key_with_no_session_up_is_stray() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Left, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Save), &mut host, &mut lines);
        assert_eq!(
            lines,
            [
                "[orthant] overlay key: stray name=esc",
                "[orthant] overlay key: stray name=left",
                "[orthant] overlay key: stray name=save",
            ]
        );
        assert_eq!(ctl.take_events(), [], "nothing acted on");
        // The control: with a session up the same keys are the session's.
        lines.clear();
        ctl.summon_now(&mut host, P0, &mut lines);
        ctl.on_event(arrow(Direction::Left, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert!(!lines.iter().any(|l| l.contains("stray")), "{lines:?}");
    }

    #[test]
    fn free_chords_show_one_panel_per_display() {
        // The companion of taken_chord_refuses: the same summon with nothing
        // refused does open, grab and watch, so the refusal is what stopped it.
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(3);
        host.pointer = Some(2);
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 3
            }
        );
        assert_eq!(host.open_now, 3);
        assert_eq!(
            host.actives,
            [(1, false), (2, true), (3, false)],
            "the panel under the pointer is active"
        );
        assert_eq!(ctl.session().unwrap().borrow().active(), DisplayId(2));
        assert_eq!(ctl.hotkeys().grabbed.len(), GRABS.len());
        assert!(host.watching);
        assert!(
            has(&lines, "[orthant] summon: outcome=shown id=1 panels=3"),
            "{lines:?}"
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay active: id=1 display=2 via=summon"
            ),
            "{lines:?}"
        );

        assert!(ctl.dismiss(&mut host, DismissReason::Esc, &mut lines));
        assert_eq!(host.open_now, 0);
        assert_eq!((host.began, host.ended), (1, 1));
        assert!(ctl.hotkeys().grabbed.is_empty(), "released with the panels");
        assert!(!host.watching);
        assert!(
            has(&lines, "[orthant] overlay dismissed (esc) id=1"),
            "{lines:?}"
        );
        assert!(
            !ctl.dismiss(&mut host, DismissReason::Esc, &mut lines),
            "nothing left to dismiss"
        );
        assert_eq!(
            ctl.take_events(),
            [OverlayEvent::Dismissed(DismissReason::Esc)]
        );
    }

    #[test]
    fn return_refused_refuses_but_an_arrow_does_not() {
        // HotkeyManager.grabOverlayKeys: Esc and Return are preconditions; the
        // arrows, keypad Enter and Cmd+S are not.
        let mut host = FakeHost::with_displays(2);
        let mut lines: Vec<String> = Vec::new();
        let mut ctl = controller(&["return"]);
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Refused
        );
        assert!(ctl.hotkeys().grabbed.is_empty());

        let mut ctl = controller(&["left", "keypad-enter", "save"]);
        assert!(matches!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown { panels: 2, .. }
        ));
    }

    #[test]
    fn only_windows_discards_a_delayed_native_summon() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        let event = NativeEvent::Hotkey {
            id: HotkeyId::SUMMON,
            pressed: Instant::now() - Duration::from_secs(2),
        };
        ctl.on_event(event, &mut host, &mut Vec::new());
        if cfg!(target_os = "windows") {
            assert!(host.order.borrow().is_empty());
            assert_eq!(host.beeps, 1);
        } else {
            assert_eq!((host.captures, host.opened, host.beeps), (1, 2, 0));
        }
    }

    #[test]
    fn windows_hotkeys_expire_only_after_one_second_and_reject_future_times() {
        let now = Instant::now();
        for (age_ms, accepted) in [(-1, false), (999, true), (1000, true), (1001, false)] {
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            let mut lines = Vec::new();
            let pressed = if age_ms < 0 {
                now + Duration::from_millis(1)
            } else {
                now - Duration::from_millis(age_ms as u64)
            };
            ctl.summon_hotkey(&mut host, pressed, Some(now), &mut lines);
            if accepted {
                assert_eq!(
                    (host.captures, host.opened, host.beeps),
                    (1, 2, 0),
                    "{age_ms}"
                );
                assert!(!ctl.hotkeys().grabbed.is_empty());
            } else {
                assert_eq!(
                    (host.captures, host.opened, host.beeps),
                    (0, 0, 1),
                    "{age_ms}"
                );
                assert!(host.order.borrow().is_empty(), "no capture or grab");
                assert_eq!(ctl.live_session(), None);
                assert_eq!(lines, ["[orthant] summon: outcome=stale"]);
            }
        }
    }

    #[test]
    fn windows_stale_hotkeys_stay_silent_while_busy_or_placing() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut lines = Vec::new();
        let now = Instant::now();
        let old = now - Duration::from_secs(2);
        // Carbon passes the handler entry time and has no Windows age limit.
        ctl.summon_hotkey(&mut host, old, None, &mut lines);
        assert_eq!(ctl.live_session(), Some(SessionId(1)));
        ctl.summon_hotkey(&mut host, old, Some(now), &mut lines);
        assert_eq!(lines.last().unwrap(), "[orthant] summon: outcome=busy id=1");
        ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
        ctl.summon_hotkey(&mut host, old, Some(now), &mut lines);
        assert_eq!(
            lines.last().unwrap(),
            "[orthant] summon: outcome=busy-placing id=1"
        );
        assert_eq!((host.captures, host.opened, host.beeps), (1, 2, 0));
    }

    #[test]
    fn the_summon_chord_while_a_session_is_live_is_busy() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        let press = Instant::now();
        let summon = NativeEvent::Hotkey {
            id: HotkeyId::SUMMON,
            pressed: press,
        };
        ctl.on_event(summon, &mut host, &mut lines);
        ctl.on_event(summon, &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        ctl.on_event(summon, &mut host, &mut lines);
        let outcomes: Vec<&String> = lines
            .iter()
            .filter(|l| l.contains("summon: outcome="))
            .collect();
        assert_eq!(
            outcomes,
            [
                "[orthant] summon: outcome=shown id=1 panels=1",
                "[orthant] summon: outcome=busy id=1",
                "[orthant] summon: outcome=shown id=2 panels=1",
            ]
        );
        assert_eq!(host.beeps, 0);
        assert_eq!((host.captures, host.target_drops.get()), (2, 1));
        assert!(ctl.dismiss(&mut host, DismissReason::Esc, &mut lines));
        assert_eq!((host.captures, host.target_drops.get()), (2, 2));
        assert_eq!(host.beeps, 0);
    }

    #[test]
    fn a_panel_event_ends_only_its_own_session() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(NativeEvent::ClickAway, &mut host, &mut lines);
        assert!(
            has(&lines, "[orthant] overlay dismissed (click-away) id=1"),
            "{lines:?}"
        );
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        // A press queued by session 1 arrives during session 2.
        let hide = |session| NativeEvent::Overlay {
            session,
            event: OverlayEvent::Dismissed(DismissReason::Hide),
        };
        ctl.on_event(hide(SessionId(1)), &mut host, &mut lines);
        assert_eq!(ctl.live_session(), Some(SessionId(2)));
        ctl.on_event(hide(SessionId(2)), &mut host, &mut lines);
        assert!(
            has(&lines, "[orthant] overlay dismissed (hide) id=2"),
            "{lines:?}"
        );
        assert_eq!(ctl.live_session(), None);
        // A summon while one is up is refused, as Orthant's guard does.
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Busy
        );
    }

    #[test]
    fn a_commit_logs_rect_and_block_then_dismisses() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(2);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        let commit = Commit {
            block: CellBlock {
                c0: 1,
                r0: 0,
                c1: 2,
                r1: 1,
            },
            rect: WinRect::new(240.0, 0.0, 480.0, 300.0),
            display: DisplayId(1),
        };
        // A stale session's commit does nothing.
        ctl.on_event(
            NativeEvent::Overlay {
                session: SessionId(9),
                event: OverlayEvent::Commit(commit),
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(ctl.live_session(), Some(SessionId(1)));
        ctl.on_event(
            NativeEvent::Overlay {
                session: SessionId(1),
                event: OverlayEvent::Commit(commit),
            },
            &mut host,
            &mut lines,
        );
        let tail: Vec<&str> = lines
            .iter()
            .rev()
            .take(2)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            [
                "[orthant] overlay commit: id=1 rect=[240,0,480,300] block=[1,0,2,1]",
                "[orthant] overlay dismissed (commit) id=1",
            ]
        );
        assert_eq!(ctl.live_session(), None);
        assert!(ctl.hotkeys().grabbed.is_empty());
        assert_eq!(
            ctl.take_events(),
            [
                OverlayEvent::Commit(commit),
                OverlayEvent::Dismissed(DismissReason::Committed)
            ]
        );
    }

    /// The offset applies to both axes in the requested frame and its log.
    #[test]
    fn seed_rect_offset_moves_the_placed_rect() {
        let commit = Commit {
            block: CellBlock {
                c0: 0,
                r0: 0,
                c1: 0,
                r1: 0,
            },
            rect: WinRect::new(240.0, 150.0, 240.0, 150.0),
            display: DisplayId(1),
        };
        let fields = placement_fields(SessionId(4), &commit, 20.0);
        assert_eq!(
            log::format_line("overlay commit:", &fields),
            "[orthant] overlay commit: id=4 rect=[260,170,240,150] block=[0,0,0,0]"
        );
        assert_eq!(
            log::format_line("x", &placement_fields(SessionId(4), &commit, 0.0)),
            "[orthant] x id=4 rect=[240,150,240,150] block=[0,0,0,0]"
        );

        // Through the controller: the offset is the summon's.
        let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
        let mut lines: Vec<String> = Vec::new();
        let config = ControllerConfig {
            rect_offset: 20.0,
            ..ControllerConfig::default()
        };
        ctl.summon(&mut host, P0, &config, &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        // 1440x900 in sixths, cell (0,0), plus 20 on x and y, and nothing on
        // the width and height.
        let moved = WinRect::new(20.0, 20.0, 240.0, 150.0);
        assert_eq!(places(&host), [Op::Place(SessionId(1), FAKE_TARGET, moved)]);
        assert!(
            has(
                &lines,
                "[orthant] overlay commit: id=1 rect=[20,20,240,150] block=[0,0,0,0]"
            ),
            "{lines:?}"
        );
        let OverlayEvent::Commit(c) = ctl.take_events()[0] else {
            panic!()
        };
        assert_eq!(
            c.rect,
            WinRect::new(0.0, 0.0, 240.0, 150.0),
            "the commit itself is not offset"
        );
        ctl.on_event(
            NativeEvent::Placed {
                session: SessionId(1),
                outcome: PlaceOutcome::Placed { landed: moved },
            },
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] place: outcome=placed id=1 want=[20,20,240,150] landed=[20,20,240,150] why=none"
            ),
            "{lines:?}"
        );

        // The control: with no offset, the selection's own rect.
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 1
            }
        );
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        assert_eq!(
            places(&host)[1],
            Op::Place(
                SessionId(2),
                FAKE_TARGET,
                WinRect::new(0.0, 0.0, 240.0, 150.0)
            )
        );
    }

    #[test]
    fn place_key_with_nothing_selected_does_nothing() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::CommitKeypad), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Save), &mut host, &mut lines);
        assert_eq!(
            ctl.live_session(),
            Some(SessionId(1)),
            "still up: {lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("overlay commit:") || l.contains("overlay save:")),
            "{lines:?}"
        );
        // Each key is still recorded as taken.
        assert!(
            has(
                &lines,
                "[orthant] overlay key: name=return extend=false id=1"
            ),
            "{lines:?}"
        );
        assert!(
            has(&lines, "[orthant] overlay key: name=save extend=false id=1"),
            "{lines:?}"
        );
    }

    #[test]
    fn arrows_then_the_place_key_commit_the_block() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Right, true), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Down, true), &mut host, &mut lines);
        assert_eq!(
            host.changed, 3,
            "each arrow that changed the block redraws the panels"
        );
        ctl.on_event(arrow(Direction::Up, true), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Up, true), &mut host, &mut lines);
        assert_eq!(
            host.changed, 4,
            "an arrow clamped at the edge changes nothing"
        );
        ctl.on_event(key(OverlayKey::CommitKeypad), &mut host, &mut lines);
        assert!(
            has(
                &lines,
                "[orthant] overlay commit: id=1 rect=[0,0,480,150] block=[0,0,1,0]"
            ),
            "{lines:?}"
        );
        assert!(
            has(&lines, "[orthant] overlay dismissed (commit) id=1"),
            "{lines:?}"
        );
        // An arrow after the session is over is not relayed anywhere.
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        assert_eq!(host.changed, 4);
    }

    #[test]
    fn the_save_chord_leaves_the_selection_for_the_place_key() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Down, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Save), &mut host, &mut lines);
        assert_eq!(
            lines.last().map(String::as_str),
            Some("[orthant] overlay key: name=save extend=false id=1"),
            "the key's own line, and nothing after it"
        );
        let events = ctl.take_events();
        assert!(events.is_empty(), "{events:?}");
        // The selection the save chord left is still the one the place key places.
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        let tail: Vec<&str> = lines
            .iter()
            .rev()
            .take(2)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            [
                "[orthant] overlay commit: id=1 rect=[0,0,240,150] block=[0,0,0,0]",
                "[orthant] overlay dismissed (commit) id=1",
            ]
        );
    }

    #[test]
    fn a_new_summon_starts_with_no_selection() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(2);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        let s = ctl.session().unwrap();
        let s = s.borrow();
        assert_eq!(s.id(), SessionId(2));
        assert_eq!(
            s.commit_current(),
            None,
            "the previous session's block did not survive"
        );
    }

    /// Every way a live session ends: the event that ends it and the
    /// reason its line names.
    fn every_ending() -> Vec<(&'static str, Vec<NativeEvent>)> {
        let commit = Commit {
            block: CellBlock {
                c0: 0,
                r0: 0,
                c1: 0,
                r1: 0,
            },
            rect: WinRect::new(0.0, 0.0, 240.0, 150.0),
            display: DisplayId(1),
        };
        vec![
            ("esc", vec![key(OverlayKey::Dismiss)]),
            ("click-away", vec![NativeEvent::ClickAway]),
            // The place key, and a release on a panel.
            ("commit", vec![key(OverlayKey::Commit)]),
            ("commit", vec![key(OverlayKey::CommitKeypad)]),
            (
                "commit",
                vec![NativeEvent::Overlay {
                    session: SessionId(1),
                    event: OverlayEvent::Commit(commit),
                }],
            ),
            (
                "displays",
                vec![NativeEvent::DisplaysChanged {
                    reason: "screen-parameters",
                }],
            ),
            (
                "hide",
                vec![NativeEvent::Overlay {
                    session: SessionId(1),
                    event: OverlayEvent::Dismissed(DismissReason::Hide),
                }],
            ),
        ]
    }

    #[test]
    fn every_dismissal_releases_the_grabs_and_the_watch() {
        // HotkeyManager.releaseOverlayKeys: "Released with the panel, without
        // exception". Each path from a live session with a block selected,
        // so the commit paths place rather than do nothing.
        for (reason, ending) in every_ending() {
            let mut ctl = controller(&[]);
            let mut host = FakeHost::with_displays(2);
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            assert_eq!(
                ctl.hotkeys().grabbed.len(),
                GRABS.len(),
                "{reason}: grabbed while up"
            );
            assert!(host.watching, "{reason}: watching while up");
            for event in ending {
                ctl.on_event(event, &mut host, &mut lines);
            }
            assert_eq!(ctl.live_session(), None, "{reason}: {lines:?}");
            assert!(
                ctl.hotkeys().grabbed.is_empty(),
                "{reason}: left grabbed {:?}",
                ctl.hotkeys().grabbed
            );
            assert!(!host.watching, "{reason}: still watching for clicks");
            assert_eq!(
                (host.open_now, host.ended),
                (0, 1),
                "{reason}: every panel closed"
            );
            let line = format!("[orthant] overlay dismissed ({reason}) id=1");
            assert_eq!(
                lines.iter().filter(|l| **l == line).count(),
                1,
                "{reason}: {lines:?}"
            );
            // And the target: a commit hands it to the host, any other ending
            // clears it.
            let cleared = format!("[orthant] target: cleared id=1 by={reason}");
            let cleared = lines.iter().filter(|l| **l == cleared).count();
            let placed = places(&host).len();
            let want = if reason == "commit" { (0, 1) } else { (1, 0) };
            assert_eq!((cleared, placed), want, "{reason}: {lines:?}");
            assert!(!lines.iter().any(|l| l.contains("target: cleared") && !l.ends_with(&format!("by={reason}"))), "{lines:?}");
        }
    }

    #[test]
    fn a_display_change_ends_the_session_and_says_why() {
        // OverlayPanelSet.screensChanged and the Windows runner's
        // OnDisplayChange: a session laid out for the old geometry ends at once.
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(2);
        let mut lines: Vec<String> = Vec::new();
        // With nothing up, the change is only logged.
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "screen-parameters",
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(
            lines,
            ["[orthant] displays: changed reason=screen-parameters"]
        );
        assert!(ctl.take_events().is_empty());
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "WM_DPICHANGED",
            },
            &mut host,
            &mut lines,
        );
        // The closing is said, before the panels go.
        // The captured window is let go last.
        let tail: Vec<&str> = lines
            .iter()
            .rev()
            .take(4)
            .rev()
            .map(String::as_str)
            .collect();
        assert_eq!(
            tail,
            [
                "[orthant] displays: changed reason=WM_DPICHANGED",
                "[orthant] overlay announce: id=1 display=1 what=closed path=native result=posted text=\"Grid closed.\"",
                "[orthant] overlay dismissed (displays) id=1",
                "[orthant] target: cleared id=1 by=displays"
            ]
        );
        assert!(
            !lines.iter().any(|l| l.contains("overlay commit:")),
            "the selection is dropped, not placed: {lines:?}"
        );
        assert_eq!(
            ctl.take_events(),
            [OverlayEvent::Dismissed(DismissReason::DisplaysChanged)]
        );
        // A second notice for the same change (one per panel on Windows) finds
        // nothing left to end.
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "WM_DISPLAYCHANGE",
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.contains("overlay dismissed"))
                .count(),
            1
        );
        assert_eq!(host.ended, 1);
    }

    #[test]
    fn display_notices_reach_the_host_while_hidden_and_after_live_panels_close() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(2);
        let mut lines: Vec<String> = Vec::new();
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "SPI_SETWORKAREA",
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(host.display_notices, [("SPI_SETWORKAREA", 0)]);
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "WM_DPICHANGED",
            },
            &mut host,
            &mut lines,
        );
        ctl.on_event(
            NativeEvent::DisplaysChanged {
                reason: "WM_DISPLAYCHANGE",
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(
            host.display_notices,
            [
                ("SPI_SETWORKAREA", 0),
                ("WM_DPICHANGED", 0),
                ("WM_DISPLAYCHANGE", 0)
            ],
            "each notice reaches the host with all panels already closed"
        );
        assert_eq!(
            host.ended, 1,
            "hidden notices do not create another dismissal"
        );
        assert_eq!(
            lines.iter().filter(|l| l.contains("resident:")).count(),
            0,
            "display handlers do not put lifecycle lines in the previous summon"
        );
    }

    #[test]
    fn esc_with_a_selection_places_nothing() {
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Down, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("overlay commit:") || l.contains("overlay save:")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("overlay key: name=esc")),
            "Esc is the dismissal, not a relayed key"
        );
        assert_eq!(
            ctl.take_events(),
            [OverlayEvent::Dismissed(DismissReason::Esc)]
        );
    }

    #[test]
    fn each_place_key_places_the_block_and_the_save_chord_does_not() {
        // Return and keypad Enter commit (commitCurrent); the save chord
        // places nothing. A plain arrow moves the one cell, a Shift arrow
        // extends from the anchor.
        let cases = [
            (OverlayKey::Commit, "overlay commit:", "commit"),
            (OverlayKey::CommitKeypad, "overlay commit:", "commit"),
        ];
        for (place, line, reason) in cases {
            let mut ctl = controller(&[]);
            let mut host = FakeHost::with_displays(1);
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            // Right selects (0,0); Right moves to (1,0); Shift+Down extends to (1,1).
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            ctl.on_event(arrow(Direction::Down, true), &mut host, &mut lines);
            ctl.on_event(key(place), &mut host, &mut lines);
            let want = format!("[orthant] {line} id=1 rect=[240,0,240,300] block=[1,0,1,1]");
            assert!(has(&lines, &want), "{place:?}: {lines:?}");
            assert!(
                has(
                    &lines,
                    &format!("[orthant] overlay dismissed ({reason}) id=1")
                ),
                "{place:?}: {lines:?}"
            );
            assert!(
                has(
                    &lines,
                    &format!(
                        "[orthant] overlay key: name={} extend=false id=1",
                        place.name()
                    )
                ),
                "{lines:?}"
            );
            assert!(
                has(&lines, "[orthant] overlay key: name=down extend=true id=1"),
                "{lines:?}"
            );
        }
        // The save half: the same block, and the save chord places nothing.
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(arrow(Direction::Down, true), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Save), &mut host, &mut lines);
        assert!(
            has(&lines, "[orthant] overlay key: name=save extend=false id=1"),
            "{lines:?}"
        );
        assert!(
            has(&lines, "[orthant] overlay key: name=down extend=true id=1"),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("overlay commit:") || l.contains("overlay dismissed")),
            "{lines:?}"
        );
        assert_eq!(ctl.live_session(), Some(SessionId(1)));
        let block = ctl
            .session()
            .unwrap()
            .borrow()
            .commit_current()
            .map(|c| c.block);
        assert_eq!(
            block,
            Some(CellBlock {
                c0: 1,
                r0: 0,
                c1: 1,
                r1: 1
            }),
            "the block is still selected"
        );
    }

    #[test]
    fn a_new_session_never_draws_the_last_ones_selection() {
        // Every panel starts with a fresh selection. The host must finish
        // fading out the last session before the first new panel opens.
        for defer_close in [false, true] {
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            host.defer_close = defer_close;
            host.pointer = Some(1);
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            ctl.on_event(arrow(Direction::Down, true), &mut host, &mut lines);
            let old = ctl.session().unwrap();
            assert!(
                old.borrow().commit_current().is_some(),
                "a block was selected"
            );
            ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
            assert!(
                old.borrow().is_ended(),
                "the old session is over, though its panels may still fade"
            );
            assert_eq!(
                host.fading,
                if defer_close { 2 } else { 0 },
                "the control: old panels still on screen"
            );
            host.first_draws.clear();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            assert_eq!(
                host.first_draws,
                [(0, None, false), (1, None, false)],
                "defer {defer_close}: {lines:?}"
            );
        }
    }

    #[test]
    fn a_dismissal_ends_the_session_then_releases_then_closes() {
        // OverlayPanelSet.dismiss(): the session invalidated at once, the keys
        // released and the monitors removed, and only then the panels go.
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        // The open sentence is posted natively once the panels are up, and
        // "Grid closed." before anything is released or closed.
        assert_eq!(
            *host.seq.borrow(),
            ["end-fades", "begin", "open", "open", "watch-on", "announce"]
        );
        host.seq.borrow_mut().clear();
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert_eq!(
            *host.seq.borrow(),
            [
                "announce",
                "release-keys",
                "watch-off",
                "close",
                "close",
                "end"
            ]
        );
    }

    #[test]
    fn the_fade_line_says_whether_the_build_fades_and_whether_reduce_motion_is_on() {
        let line = |fields: Vec<(&str, String)>| log::format_line("overlay fade:", &fields);
        assert_eq!(
            line(fade_fields(
                SessionId(3),
                DisplayId(2),
                100,
                100,
                Some(false),
                true
            )),
            "[orthant] overlay fade: id=3 display=2 in-ms=100 out-ms=100 reduce-motion=false fades=true"
        );
        assert_eq!(
            line(fade_fields(
                SessionId(3),
                DisplayId(2),
                0,
                0,
                Some(true),
                true
            )),
            "[orthant] overlay fade: id=3 display=2 in-ms=0 out-ms=0 reduce-motion=true fades=true"
        );
        assert_eq!(
            line(fade_fields(SessionId(1), DisplayId(5), 0, 0, None, false)),
            "[orthant] overlay fade: id=1 display=5 in-ms=0 out-ms=0 reduce-motion=n/a fades=false"
        );
        // Each slot its own: the in and the out are never swapped.
        assert_eq!(
            line(fade_fields(
                SessionId(4),
                DisplayId(1),
                100,
                0,
                Some(false),
                true
            )),
            "[orthant] overlay fade: id=4 display=1 in-ms=100 out-ms=0 reduce-motion=false fades=true"
        );
    }

    #[test]
    fn summon_line_names_the_session_and_display_scales() {
        assert_eq!(
            log::format_line(
                "overlay summon:",
                &summon_fields(SessionId(3), true, 1.5, 1.5, DisplayId(2))
            ),
            "[orthant] overlay summon: session=3 active=true dpr=1.5 scale=1.5 display=2"
        );
    }

    fn a11y(session: SessionId, display: DisplayId, action: A11yAction) -> NativeEvent {
        NativeEvent::A11y {
            session,
            display,
            action,
            enabled: true,
        }
    }

    /// The selection announcements alone (the open one comes first).
    fn selections(lines: &[String]) -> Vec<&String> {
        lines
            .iter()
            .filter(|l| {
                l.starts_with("[orthant] overlay announce:") && l.contains(" what=selection ")
            })
            .collect()
    }

    fn lines_with<'a>(lines: &'a [String], prefix: &str) -> Vec<&'a String> {
        lines.iter().filter(|l| l.starts_with(prefix)).collect()
    }

    /// A summoned controller over two displays, the pointer on display 1.
    fn summoned(
        path: AnnouncePath,
    ) -> (
        Controller<FakeHotkeys, u32, TrackedTarget>,
        FakeHost,
        Vec<String>,
    ) {
        let (ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut ctl = ctl.with_announce(path);
        host.pointer = Some(1);
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            }
        );
        (ctl, host, lines)
    }

    #[test]
    fn an_a11y_move_moves_logs_and_speaks_through_the_live_region() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(1),
                A11yAction::Move(GridDirection::Right),
            ),
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=move-right id=1 display=1 outcome=acted"
            ),
            "{lines:?}"
        );
        assert!(
            lines_with(&lines, "[orthant] overlay key:").is_empty(),
            "an accessibility press is not a key"
        );
        let session = ctl.session().unwrap();
        let block = session.borrow().panel(DisplayId(1)).unwrap().block;
        assert_eq!(
            block,
            Some(CellBlock {
                c0: 0,
                r0: 0,
                c1: 0,
                r1: 0
            }),
            "the first move selects the top-left cell"
        );
        let (seq, text) = session
            .borrow()
            .spoken()
            .expect("queued for the live region");
        assert_eq!(
            seq, 1,
            "the open sentence is native: the selection is the first queued"
        );
        assert!(text.starts_with("Row 1, column 1. Target: x "), "{text}");
        let announce = selections(&lines);
        assert_eq!(announce.len(), 1, "{lines:?}");
        assert!(announce[0].starts_with("[orthant] overlay announce: id=1 display=1 what=selection path=live result=queued text=\"Row 1, column 1."), "{}", announce[0]);
        let natively: Vec<&str> = host.announced.iter().map(|a| a.2.as_str()).collect();
        assert_eq!(
            natively.len(),
            1,
            "only the open sentence is native under live: {natively:?}"
        );
        assert!(natively[0].starts_with("Grid open for "), "{natively:?}");
        assert_eq!(
            host.changed, 1,
            "every panel redraws, so the live region reaches the tree"
        );
    }

    #[test]
    fn the_native_path_asks_the_active_panel_and_queues_nothing() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Native);
        ctl.on_event(arrow(Direction::Down, false), &mut host, &mut lines);
        assert_eq!(
            host.announced.len(),
            2,
            "the open announcement, then the selection: {lines:?}"
        );
        assert!(
            host.announced[0]
                .2
                .starts_with("Grid open for fixture-app."),
            "{:?}",
            host.announced
        );
        assert_eq!((host.announced[1].0, host.announced[1].1), (1, 1));
        assert!(
            host.announced[1].2.starts_with("Row 1, column 1."),
            "{:?}",
            host.announced
        );
        assert!(
            ctl.session().unwrap().borrow().spoken().is_none(),
            "nothing for the live region"
        );
        let announce = selections(&lines);
        assert!(announce[0].starts_with("[orthant] overlay announce: id=1 display=1 what=selection path=native result=posted text="), "{}", announce[0]);
    }

    #[test]
    fn the_none_path_speaks_nothing_but_says_so() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Off);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        assert!(host.announced.is_empty());
        assert!(ctl.session().unwrap().borrow().spoken().is_none());
        let announce = selections(&lines);
        assert!(announce[0].starts_with("[orthant] overlay announce: id=1 display=1 what=selection path=none result=off text="), "{}", announce[0]);
    }

    #[test]
    fn only_an_actual_change_is_spoken() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        // The first arrow selects the top-left cell; Left and Up there clamp.
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(1),
                A11yAction::Move(GridDirection::Left),
            ),
            &mut host,
            &mut lines,
        );
        ctl.on_event(arrow(Direction::Left, false), &mut host, &mut lines);
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(1),
                A11yAction::Move(GridDirection::Up),
            ),
            &mut host,
            &mut lines,
        );
        assert_eq!(selections(&lines).len(), 1, "{lines:?}");
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(1),
                A11yAction::Extend(GridDirection::Right),
            ),
            &mut host,
            &mut lines,
        );
        let announce = selections(&lines);
        assert_eq!(announce.len(), 2, "{lines:?}");
        assert!(
            announce[1].contains("text=\"Row 1, columns 1 to 2."),
            "{}",
            announce[1]
        );
        assert_eq!(
            ctl.session().unwrap().borrow().spoken().unwrap().0,
            2,
            "two selections queued; the open sentence is native"
        );
    }

    #[test]
    fn a11y_place_commits_with_a_selection_and_no_save_is_offered() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(1),
                A11yAction::Move(GridDirection::Down),
            ),
            &mut host,
            &mut lines,
        );
        ctl.on_event(
            a11y(SessionId(1), DisplayId(1), A11yAction::Place),
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=place id=1 display=1 outcome=acted"
            ),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("[orthant] overlay commit: id=1 ")),
            "{lines:?}"
        );
        assert!(
            has(&lines, "[orthant] overlay dismissed (commit) id=1"),
            "{lines:?}"
        );

        // The placement answers before the next summon.
        let landed = WinRect::new(0.0, 0.0, 240.0, 150.0);
        ctl.on_event(
            NativeEvent::Placed {
                session: SessionId(1),
                outcome: PlaceOutcome::Placed { landed },
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 2
            }
        );
        ctl.on_event(
            a11y(
                SessionId(2),
                DisplayId(1),
                A11yAction::Move(GridDirection::Down),
            ),
            &mut host,
            &mut lines,
        );
        // With a selection, the active panel's buttons: none saves, and every
        // one offered is enabled.
        let s = ctl.session().unwrap();
        let s = s.borrow();
        let state = s.panel(DisplayId(1)).unwrap();
        let facts = a11y::GridFacts {
            app: FAKE_APP,
            grid: s.grid(),
            words: Words::current(),
            strings: ENGLISH,
            a11y_active: true,
        };
        let node = a11y::grid_node(
            &state,
            s.target_of(DisplayId(1)).map(|c| c.rect),
            &facts,
            None,
        )
        .unwrap();
        assert!(
            node.buttons
                .iter()
                .all(|b| b.action.name() != "save" && !b.label.contains("save")),
            "{:?}",
            node.buttons
        );
        assert!(node.buttons.iter().all(|b| b.enabled), "{:?}", node.buttons);
    }

    #[test]
    fn a11y_place_with_nothing_selected_places_nothing() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(
            a11y(SessionId(1), DisplayId(1), A11yAction::Place),
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=place id=1 display=1 outcome=ignored"
            ),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("overlay commit:") || l.contains("overlay save:")),
            "{lines:?}"
        );
        assert_eq!(ctl.live_session(), Some(SessionId(1)), "still up");
    }

    #[test]
    fn a11y_cancel_hides_the_grid() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(
            a11y(SessionId(1), DisplayId(1), A11yAction::Cancel),
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=cancel id=1 display=1 outcome=acted"
            ),
            "{lines:?}"
        );
        assert!(
            has(&lines, "[orthant] overlay dismissed (hide) id=1"),
            "{lines:?}"
        );
        assert_eq!(ctl.live_session(), None);
        assert!(
            ctl.hotkeys().grabbed.is_empty(),
            "the keys go with the panels"
        );
    }

    #[test]
    fn a11y_presses_from_another_session_or_an_inactive_panel_do_nothing() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        let before = lines.len();
        ctl.on_event(
            a11y(SessionId(7), DisplayId(1), A11yAction::Cancel),
            &mut host,
            &mut lines,
        );
        assert_eq!(
            lines.len(),
            before,
            "a stale session's press is dropped unlogged: {lines:?}"
        );
        assert_eq!(ctl.live_session(), Some(SessionId(1)));
        ctl.on_event(
            a11y(
                SessionId(1),
                DisplayId(2),
                A11yAction::Move(GridDirection::Right),
            ),
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=move-right id=1 display=2 outcome=ignored"
            ),
            "{lines:?}"
        );
        ctl.on_event(
            a11y(SessionId(1), DisplayId(2), A11yAction::Cancel),
            &mut host,
            &mut lines,
        );
        assert_eq!(
            ctl.live_session(),
            Some(SessionId(1)),
            "an inactive panel's Cancel does nothing"
        );
        let s = ctl.session().unwrap();
        assert_eq!(s.borrow().panel(DisplayId(2)).unwrap().block, None);
        assert!(
            selections(&lines).is_empty(),
            "nothing selected, nothing said: {lines:?}"
        );
    }

    #[test]
    fn next_summon_uses_live_grid_settings_for_accessibility_and_placement() {
        let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
        let mut lines = Vec::new();
        ctl.set_grid(4, 4, 12.0);
        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 1
            }
        );
        assert!(host.announced[0].2.contains("4 columns, 4 rows"));
        let shared = ctl.session().unwrap();
        // Changing settings while open applies to the next summon only.
        ctl.set_grid(5, 3, 0.0);
        {
            let session = shared.borrow();
            let panel = session.panel(DisplayId(1)).unwrap();
            let facts = a11y::GridFacts {
                app: FAKE_APP,
                grid: session.grid(),
                words: Words::current(),
                strings: ENGLISH,
                a11y_active: true,
            };
            let node = a11y::grid_node(&panel, None, &facts, None).unwrap();
            assert_eq!(
                node.label,
                format!("Window grid for {FAKE_APP}, 4 columns, 4 rows")
            );
        }

        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        let want = if cfg!(target_os = "windows") {
            WinRect::new(24.0, 24.0, 330.0, 195.0)
        } else {
            WinRect::new(12.0, 12.0, 345.0, 210.0)
        };
        assert_eq!(places(&host), [Op::Place(SessionId(1), FAKE_TARGET, want)]);
        assert!(ctl.is_placing());
        ctl.on_event(
            NativeEvent::Placed {
                session: SessionId(1),
                outcome: PlaceOutcome::Placed { landed: want },
            },
            &mut host,
            &mut lines,
        );
        assert!(!ctl.is_placing());

        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 1
            }
        );
        assert_eq!(ctl.session().unwrap().borrow().grid(), (5, 3));
    }

    #[test]
    fn reserved_session_ids_are_shared_and_opening_ends_on_completion() {
        let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
        let mut lines = Vec::new();
        host.opens_async = true;
        assert!(!ctl.is_opening());
        assert_eq!(ctl.next_session_id(), SessionId(1));
        let id = SessionId(2);
        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::Opening { id }
        );
        assert!(ctl.is_opening());
        assert_eq!(
            ctl.finish_open(id, Ok(()), &mut host, &mut lines),
            Some(Summon::Shown { id, panels: 1 })
        );
        assert!(!ctl.is_opening());
    }

    #[test]
    fn async_panels_are_announced_only_after_the_entire_batch_opens() {
        let (ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut ctl = ctl.with_announce(AnnouncePath::Native);
        host.opens_async = true;
        let mut lines = Vec::new();
        let id = SessionId(1);
        let result = ctl.summon_now(&mut host, P0, &mut lines);
        assert_eq!(host.beeps, 0);
        assert_eq!((host.captures, host.target_drops.get()), (1, 0));
        assert!(host.announced.is_empty());
        assert!(!lines.iter().any(|l| l.contains("outcome=shown")));
        assert_eq!(result, Summon::Opening { id });
        assert_eq!(
            ctl.finish_open(id, Ok(()), &mut host, &mut lines),
            Some(Summon::Shown { id, panels: 2 })
        );
        assert!(host.watching);
        assert_eq!(host.announced.len(), 1);
        assert_eq!(ctl.finish_open(id, Ok(()), &mut host, &mut lines), None);
        assert_eq!(
            ctl.finish_open(
                id,
                Err((DisplayId(1), "late".into())),
                &mut host,
                &mut lines
            ),
            None
        );
        assert_eq!(host.beeps, 0);
        assert_eq!(host.announced.len(), 1);
        assert_eq!(
            lines.iter().filter(|l| l.contains("outcome=shown")).count(),
            1
        );
    }

    #[test]
    fn async_open_failure_releases_every_panel_target_and_grab_and_rejects_stale_replies() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        host.opens_async = true;
        let mut lines = Vec::new();
        let id = SessionId(1);
        ctl.summon_now(&mut host, P0, &mut lines);
        assert_eq!((host.captures, host.target_drops.get()), (1, 0));
        assert_eq!(host.beeps, 0);
        let failed = || Err((DisplayId(2), "scripted".to_string()));
        assert_eq!(
            ctl.finish_open(id, failed(), &mut host, &mut lines),
            Some(Summon::Failed)
        );
        assert_eq!((host.open_now, host.ended, host.watching), (0, 1, false));
        assert!(ctl.hotkeys().grabbed.is_empty());
        assert_eq!(ctl.live_session(), None);
        assert!(lines.iter().any(|l| l.contains("by=panel-failed")));
        assert!(!lines.iter().any(|l| l.contains("outcome=shown")));
        assert_eq!((host.captures, host.target_drops.get()), (1, 1));
        assert_eq!(host.beeps, 1);
        assert_eq!(ctl.finish_open(id, failed(), &mut host, &mut lines), None);
        assert_eq!(host.beeps, 1);
        assert_eq!(
            ctl.summon_now(&mut host, P0, &mut lines),
            Summon::Opening { id: SessionId(2) }
        );
        assert_eq!(ctl.finish_open(id, failed(), &mut host, &mut lines), None);
        assert_eq!(ctl.finish_open(id, Ok(()), &mut host, &mut lines), None);
        assert_eq!(host.beeps, 1);
        assert_eq!(host.open_now, 2);
        assert_eq!((host.captures, host.target_drops.get()), (2, 1));
        assert!(ctl.dismiss(&mut host, DismissReason::Esc, &mut lines));
        assert_eq!(
            ctl.finish_open(SessionId(2), Ok(()), &mut host, &mut lines),
            None
        );
        assert_eq!(
            ctl.finish_open(SessionId(2), failed(), &mut host, &mut lines),
            None
        );
        assert_eq!(host.beeps, 1);
        assert_eq!((host.captures, host.target_drops.get()), (2, 2));
        assert_eq!(host.open_now, 0);
        assert!(ctl.hotkeys().grabbed.is_empty());
        assert!(host.announced.is_empty());
    }

    #[test]
    fn summon_says_the_grid_opened() {
        let (_, _, lines) = summoned(AnnouncePath::Live);
        let want = format!(
            "[orthant] overlay announce: id=1 display=1 what=open path=native result=posted text=\"{}\"",
            a11y::opened_text(FAKE_APP, (6, 6), Words::current(), ENGLISH)
        );
        assert!(has(&lines, &want), "{lines:?}");
        let shown = lines
            .iter()
            .position(|l| l.starts_with("[orthant] summon: outcome=shown"))
            .unwrap();
        let open = lines.iter().position(|l| l == &want).unwrap();
        assert!(shown < open, "said once the panels are up");
    }

    #[test]
    fn a_placement_says_placing_and_any_other_way_out_says_closed() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        let placing = "[orthant] overlay announce: id=1 display=1 what=placing path=native result=posted text=\"Placing window.\"";
        fn at(lines: &[String], l: &str) -> Option<usize> {
            lines.iter().position(|x| x == l || x.starts_with(l))
        }
        let (p, c) = (
            at(&lines, placing).expect("placing said"),
            at(&lines, "[orthant] overlay commit: id=1 ").unwrap(),
        );
        assert!(
            p < c,
            "said before the commit, as _notePlacing is: {lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains(" what=closed ")),
            "a placement is not a closing: {lines:?}"
        );

        // The placement answers before the next summon.
        let landed = WinRect::new(0.0, 0.0, 240.0, 150.0);
        ctl.on_event(
            NativeEvent::Placed {
                session: SessionId(1),
                outcome: PlaceOutcome::Placed { landed },
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 2
            }
        );
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        let closed = "[orthant] overlay announce: id=2 display=1 what=closed path=native result=posted text=\"Grid closed.\"";
        let (k, d) = (
            at(&lines, closed).expect("closed said"),
            at(&lines, "[orthant] overlay dismissed (esc) id=2").unwrap(),
        );
        assert!(k < d, "{lines:?}");
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("id=2 display=1 what=placing")),
            "{lines:?}"
        );
    }

    #[test]
    fn the_native_path_speaks_before_the_panels_close() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Native);
        host.seq.borrow_mut().clear();
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert_eq!(
            host.announced.last().map(|a| a.2.as_str()),
            Some("Grid closed.")
        );
        let seq = host.seq.borrow().clone();
        let (a, c) = (
            seq.iter().position(|s| *s == "announce").unwrap(),
            seq.iter().position(|s| *s == "close").unwrap(),
        );
        assert!(a < c, "posted while the panel is still there: {seq:?}");
    }

    #[test]
    fn live_carries_selections_only() {
        // Under live, only selection changes use the live region;
        // the open, placing and closed sentences are always native.
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        let path = |what: &str| -> Vec<String> {
            lines
                .iter()
                .filter(|l| l.contains(&format!(" what={what} ")))
                .map(|l| {
                    l.split(" path=")
                        .nth(1)
                        .unwrap()
                        .split(' ')
                        .next()
                        .unwrap()
                        .to_string()
                })
                .collect()
        };
        assert_eq!(path("open"), ["native"], "{lines:?}");
        assert_eq!(path("selection"), ["live"], "{lines:?}");
        assert_eq!(path("placing"), ["native"], "{lines:?}");
        let said: Vec<&str> = host.announced.iter().map(|a| a.2.as_str()).collect();
        assert_eq!(said.len(), 2, "open and placing posted natively: {said:?}");
        assert!(
            said[0].starts_with("Grid open for ") && said[1] == "Placing window.",
            "{said:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("result=dropped")),
            "nothing is dropped any more: {lines:?}"
        );
    }

    #[test]
    fn none_silences_all_four() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Off);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert!(host.announced.is_empty(), "{:?}", host.announced);
        let n = lines
            .iter()
            .filter(|l| l.starts_with("[orthant] overlay announce:"))
            .count();
        let off = lines
            .iter()
            .filter(|l| {
                l.starts_with("[orthant] overlay announce:") && l.contains(" path=none result=off ")
            })
            .count();
        assert_eq!(
            (n, off),
            (3, 3),
            "open, selection, closed, each off: {lines:?}"
        );
    }

    #[test]
    fn a_press_on_a_disabled_button_does_nothing() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        // Drawn disabled when the press began, selected by now: still nothing.
        ctl.on_event(
            NativeEvent::A11y {
                session: SessionId(1),
                display: DisplayId(1),
                action: A11yAction::Place,
                enabled: false,
            },
            &mut host,
            &mut lines,
        );
        assert!(
            has(
                &lines,
                "[orthant] overlay a11y action: name=place id=1 display=1 outcome=ignored"
            ),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("overlay commit:")),
            "{lines:?}"
        );
        assert_eq!(ctl.live_session(), Some(SessionId(1)));
    }

    #[test]
    fn the_save_chord_places_nothing_and_keeps_the_session() {
        // Summon, hover a cell, then the save chord: the key is logged as
        // taken, nothing is saved or placed, and the session and its grabs stay.
        let mut ctl = controller(&[]);
        let mut host = FakeHost::with_displays(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        let session = ctl.session().unwrap();
        let cells = session.borrow().panel(DisplayId(1)).unwrap().layout.cells;
        assert!(
            session
                .borrow_mut()
                .hover(DisplayId(1), (cells.x + 1.0, cells.y + 1.0)),
            "a cell is hovered"
        );
        assert!(
            session.borrow().commit_current().is_some(),
            "something is selected"
        );
        ctl.on_event(key(OverlayKey::Save), &mut host, &mut lines);
        assert!(
            has(&lines, "[orthant] overlay key: name=save extend=false id=1"),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.contains("overlay save:") || l.contains("overlay commit:")),
            "{lines:?}"
        );
        assert_eq!(
            ctl.live_session(),
            Some(SessionId(1)),
            "the session is still live: {lines:?}"
        );
        assert_eq!(
            ctl.hotkeys().grabbed.len(),
            GRABS.len(),
            "the grabs are still held"
        );
        assert!(host.watching, "still watching for clicks");
        assert_eq!(ctl.take_events(), [], "nothing said to the rest of the app");
    }

    // The captured target, which the session owns for its life.

    /// Cell (0,0)'s commit on `display` of a `FakeHost::with_displays` host.
    fn commit_on(display: u32) -> Commit {
        Commit {
            block: CellBlock {
                c0: 0,
                r0: 0,
                c1: 0,
                r1: 0,
            },
            rect: WinRect::new(1440.0 * f64::from(display - 1), 0.0, 240.0, 150.0),
            display: DisplayId(display),
        }
    }

    /// A release on a panel of `session`.
    fn released(session: SessionId, commit: Commit) -> NativeEvent {
        NativeEvent::Overlay {
            session,
            event: OverlayEvent::Commit(commit),
        }
    }

    fn placed(session: SessionId, outcome: PlaceOutcome) -> NativeEvent {
        NativeEvent::Placed { session, outcome }
    }

    fn cleared(lines: &[String]) -> Vec<&String> {
        lines
            .iter()
            .filter(|l| l.starts_with("[orthant] target: cleared"))
            .collect()
    }

    #[test]
    fn capture_comes_before_the_grab_and_the_panels() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            }
        );
        assert_eq!(
            *host.order.borrow(),
            [
                Op::Capture,
                Op::Grab,
                Op::Open(1),
                Op::Open(2),
                Op::Watch(Some(FAKE_PID))
            ]
        );
        let capture = "[orthant] capture: outcome=captured id=1 app=fixture-app pid=4242 frame=[100,120,800,600] display=1";
        let at = |line: &str| lines.iter().position(|l| l.starts_with(line));
        let (c, a) = (
            at(capture).expect("captured"),
            at("[orthant] overlay active:").unwrap(),
        );
        assert!(c < a, "logged before the session's first line: {lines:?}");
    }

    #[test]
    fn a_refused_capture_shows_nothing_and_grabs_nothing() {
        let refusals = [
            (CaptureRefusal::NotTrusted, "not-trusted"),
            (CaptureRefusal::OwnProcess, "own-process"),
            (CaptureRefusal::NoWindow, "no-window"),
            (CaptureRefusal::NotAnswering, "not-answering"),
            (CaptureRefusal::FrameUnreadable, "frame-unreadable"),
            (CaptureRefusal::Unsupported("fullscreen"), "fullscreen"),
            (CaptureRefusal::Unsupported("not-built"), "not-built"),
        ];
        for (refusal, label) in refusals {
            assert_eq!(refusal.label(), label);
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            host.refuse_capture = Some(refusal);
            let mut lines: Vec<String> = Vec::new();
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                Summon::NoTarget(refusal),
                "{label}"
            );
            assert_eq!(
                lines,
                [
                    format!("[orthant] capture: outcome=refused reason={label}"),
                    format!("[orthant] summon: outcome=refused-capture reason={label}"),
                ],
                "{label}"
            );
            assert_eq!(
                *host.order.borrow(),
                [Op::Capture],
                "{label}: nothing grabbed, opened or watched"
            );
            assert!(ctl.hotkeys().grabbed.is_empty(), "{label}");
            assert_eq!(
                (host.began, host.opened, host.watching),
                (0, 0, false),
                "{label}"
            );
            assert!(
                host.announced.is_empty() && host.seq.borrow().is_empty(),
                "{label}: {:?}",
                host.seq.borrow()
            );
            assert_eq!(ctl.live_session(), None, "{label}");
            assert!(ctl.take_events().is_empty(), "{label}");
            assert_eq!((host.captures, host.target_drops.get()), (0, 0), "{label}");
            assert_eq!(host.beeps, 1, "{label}");
            // No session was begun: the next summon that captures is the first.
            host.refuse_capture = None;
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                Summon::Shown {
                    id: SessionId(1),
                    panels: 2
                }
            );
        }
    }

    #[test]
    fn summon_refusals_beep_once_and_drop_the_target() {
        // Review Focus 1: every failed summon ends with nothing captured, so a
        // commit for it places nothing, and the next session places what it
        // captured itself, never what a failed summon had.
        #[derive(Debug)]
        enum Fail {
            NoDisplays,
            Capture,
            Keys,
            Panel,
        }
        let mut beeps = Vec::new();
        for fail in [Fail::NoDisplays, Fail::Capture, Fail::Keys, Fail::Panel] {
            let refuse: &[&'static str] = if matches!(fail, Fail::Keys) {
                &["esc"]
            } else {
                &[]
            };
            let (mut ctl, mut host) = refusing(2, refuse, ControllerConfig::default());
            host.targets = VecDeque::from([10, 20]);
            let want = match fail {
                Fail::NoDisplays => Summon::NoDisplays,
                Fail::Capture => {
                    host.refuse_capture = Some(CaptureRefusal::NoWindow);
                    Summon::NoTarget(CaptureRefusal::NoWindow)
                }
                Fail::Keys => Summon::Refused,
                Fail::Panel => {
                    host.fail_open = Some(2);
                    Summon::Failed
                }
            };
            let mut lines: Vec<String> = Vec::new();
            let displays =
                matches!(fail, Fail::NoDisplays).then(|| std::mem::take(&mut host.displays));
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                want,
                "{fail:?}: {lines:?}"
            );
            if let Some(displays) = displays {
                assert!(
                    host.order.borrow().is_empty(),
                    "no capture without displays"
                );
                host.displays = displays;
            }
            beeps.push(host.beeps);
            let said: &[&str] = match fail {
                Fail::NoDisplays | Fail::Capture => &[],
                Fail::Keys => &["[orthant] target: cleared id=1 by=keys-refused"],
                Fail::Panel => &["[orthant] target: cleared id=1 by=panel-failed"],
            };
            let captured = usize::from(matches!(fail, Fail::Keys | Fail::Panel));
            assert_eq!(
                (host.captures, host.target_drops.get()),
                (captured, captured),
                "{fail:?}"
            );
            assert_eq!(cleared(&lines), said, "{fail:?}");
            assert_eq!(ctl.live_session(), None, "{fail:?}");
            assert!(ctl.hotkeys().grabbed.is_empty(), "{fail:?}");
            // A commit for the failed summon's session, as a release and as
            // the place key: nothing to place.
            ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
            ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
            assert!(
                places(&host).is_empty(),
                "{fail:?}: {:?}",
                host.order.borrow()
            );
            // The next summon captures anew and places only what it captured.
            host.refuse_capture = None;
            host.fail_open = None;
            ctl.hotkeys_mut().refuse.clear();
            let Summon::Shown { id, .. } =
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines)
            else {
                panic!("{fail:?}: {lines:?}")
            };
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
            let next = if matches!(fail, Fail::NoDisplays | Fail::Capture) {
                10
            } else {
                20
            };
            assert_eq!(
                places(&host),
                [Op::Place(id, next, commit_on(1).rect)],
                "{fail:?}"
            );
            assert_eq!(
                (host.captures, host.target_drops.get()),
                (captured + 1, captured + 1)
            );
        }
        assert_eq!(beeps, [1, 1, 1, 1], "no displays, capture, keys, panel");
    }

    #[test]
    fn a_commit_places_the_captured_target_once() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        host.targets = VecDeque::from([10]);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        let commit = commit_on(1);
        ctl.on_event(released(SessionId(1), commit), &mut host, &mut lines);
        assert_eq!(places(&host), [Op::Place(SessionId(1), 10, commit.rect)]);
        // A second release, the place key and the accessible Place, all for
        // the same session: nothing more.
        ctl.on_event(released(SessionId(1), commit), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
        ctl.on_event(
            a11y(SessionId(1), DisplayId(1), A11yAction::Place),
            &mut host,
            &mut lines,
        );
        assert_eq!(places(&host).len(), 1, "{:?}", host.order.borrow());
        assert_eq!(
            lines
                .iter()
                .filter(|l| l.starts_with("[orthant] overlay commit:"))
                .count(),
            1,
            "{lines:?}"
        );
        assert_eq!(
            ctl.take_events(),
            [
                OverlayEvent::Commit(commit),
                OverlayEvent::Dismissed(DismissReason::Committed)
            ]
        );
        assert!(
            cleared(&lines).is_empty(),
            "the commit took the target, so none was cleared: {lines:?}"
        );
    }

    #[test]
    fn a_commit_releases_the_keys_and_closes_the_panels_before_it_places() {
        // Review Focus 3: the keys are released and every panel handed to
        // `close` before the host is asked to place, so a target that hangs
        // the placement hangs nothing of the session's. By a release and by
        // the place key alike.
        for by_key in [false, true] {
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            host.order.borrow_mut().clear();
            if by_key {
                ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
                ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
            } else {
                ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
            }
            assert_eq!(
                *host.order.borrow(),
                [
                    Op::Release,
                    Op::Watch(None),
                    Op::Close,
                    Op::Close,
                    Op::Place(SessionId(1), FAKE_TARGET, commit_on(1).rect)
                ],
                "by key {by_key}"
            );
            assert!(
                ctl.hotkeys().grabbed.is_empty() && host.ended == 1,
                "by key {by_key}"
            );
        }
    }

    #[test]
    fn esc_click_away_hide_and_a_display_change_place_nothing_and_clear_the_target() {
        let endings = [
            ("esc", key(OverlayKey::Dismiss)),
            ("click-away", NativeEvent::ClickAway),
            (
                "hide",
                NativeEvent::Overlay {
                    session: SessionId(1),
                    event: OverlayEvent::Dismissed(DismissReason::Hide),
                },
            ),
            ("hide", a11y(SessionId(1), DisplayId(1), A11yAction::Cancel)),
            (
                "displays",
                NativeEvent::DisplaysChanged {
                    reason: "screen-parameters",
                },
            ),
        ];
        for (by, ending) in endings {
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            // A selection is up, so a placement had something to place.
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            ctl.on_event(ending, &mut host, &mut lines);
            assert_eq!(ctl.live_session(), None, "{by}: {lines:?}");
            assert_eq!((host.captures, host.target_drops.get()), (1, 1), "{by}");
            assert_eq!(host.beeps, 0, "{by}");
            assert_eq!(
                cleared(&lines),
                [&format!("[orthant] target: cleared id=1 by={by}")],
                "{by}"
            );
            // The ended session's commit, arriving late: nothing.
            ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
            assert!(places(&host).is_empty(), "{by}: {:?}", host.order.borrow());
            assert!(
                !lines.iter().any(|l| l.starts_with("[orthant] place:")),
                "{by}: {lines:?}"
            );
            // Nothing is pending: the next summon shows.
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                Summon::Shown {
                    id: SessionId(2),
                    panels: 2
                },
                "{by}"
            );
        }
    }

    #[test]
    fn a_stale_commit_from_an_ended_session_never_places_the_next_sessions_target() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        host.targets = VecDeque::from([10, 20]);
        let mut lines: Vec<String> = Vec::new();
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(1),
                panels: 2
            }
        );
        ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
        ctl.on_event(key(OverlayKey::Dismiss), &mut host, &mut lines);
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Shown {
                id: SessionId(2),
                panels: 2
            }
        );
        // A release session 1's panel queued before it closed.
        ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
        assert!(places(&host).is_empty(), "{:?}", host.order.borrow());
        assert_eq!(
            ctl.live_session(),
            Some(SessionId(2)),
            "session 2 is untouched"
        );
        assert!(
            !lines.iter().any(|l| l.contains("overlay commit:")),
            "{lines:?}"
        );
        // The control: session 2's own commit places session 2's target.
        ctl.on_event(released(SessionId(2), commit_on(1)), &mut host, &mut lines);
        assert_eq!(
            places(&host),
            [Op::Place(SessionId(2), 20, commit_on(1).rect)]
        );
    }

    #[test]
    fn a_commit_on_another_display_places_onto_that_displays_work_area() {
        // Capture on display 1, then use display 2's grid over a smaller,
        // inset work area with a negative origin and a different scale.
        for by_key in [false, true] {
            let (mut ctl, mut host) = recorded(
                2,
                ControllerConfig {
                    rect_offset: 11.0,
                    ..ControllerConfig::default()
                },
            );
            host.displays[1].frame = Rect {
                x: -1950.0,
                y: -300.0,
                w: 1950.0,
                h: 1200.0,
            };
            host.displays[1].visible = Rect {
                x: -1920.0,
                y: -240.0,
                w: 1800.0,
                h: 1080.0,
            };
            host.displays[1].scale = 1.5;
            let mut lines = Vec::new();
            let id = SessionId(1);
            let display = DisplayId(2);
            assert_eq!(
                ctl.summon_now(&mut host, P0, &mut lines),
                Summon::Shown { id, panels: 2 }
            );
            assert!(has(
                &lines,
                "[orthant] capture: outcome=captured id=1 app=fixture-app pid=4242 frame=[100,120,800,600] display=1"
            ));
            let shared = ctl.session().unwrap();
            assert!(shared.borrow_mut().pointer_entered(display));
            host.order.borrow_mut().clear();
            let block = CellBlock {
                c0: 0,
                r0: 0,
                c1: 1,
                r1: 0,
            };
            let commit = Commit {
                block,
                rect: WinRect::new(-1920.0, -240.0, 600.0, 180.0),
                display,
            };
            if by_key {
                ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
                ctl.on_event(arrow(Direction::Right, true), &mut host, &mut lines);
                ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
            } else {
                let mut session = shared.borrow_mut();
                let cells = session.panel(display).unwrap().layout.cells;
                let cell_width = cells.width / 6.0;
                let y = cells.y + cells.height / 12.0;
                assert_eq!(
                    session.press(display, (cells.x + 0.5 * cell_width, y), true),
                    PressOutcome::Begin
                );
                assert!(session.drag(display, (cells.x + 1.5 * cell_width, y)));
                let dragged = session.release(display).unwrap();
                drop(session);
                assert_eq!(dragged, commit);
                ctl.on_event(released(id, dragged), &mut host, &mut lines);
            }
            let want = WinRect::new(-1909.0, -229.0, 600.0, 180.0);
            assert_eq!(
                *host.order.borrow(),
                [
                    Op::Release,
                    Op::Watch(None),
                    Op::Close,
                    Op::Close,
                    Op::Place(id, FAKE_TARGET, want)
                ],
                "by key {by_key}"
            );
            assert!(has(
                &lines,
                "[orthant] overlay commit: id=1 rect=[-1909,-229,600,180] block=[0,0,1,0]"
            ));
            assert!(has(&lines, "[orthant] overlay dismissed (commit) id=1"));
            assert!(
                cleared(&lines).is_empty(),
                "placement took the captured target"
            );
            assert!(lines.iter().any(|l| l.contains(" what=placing ")));
            assert_eq!(
                ctl.take_events(),
                [
                    OverlayEvent::Commit(commit),
                    OverlayEvent::Dismissed(DismissReason::Committed)
                ]
            );
            assert_eq!(ctl.live_session(), None);
            assert!(
                ctl.hotkeys().grabbed.is_empty() && !host.watching && host.open_now == 0,
                "by key {by_key}"
            );
            assert_eq!((host.captures, host.target_drops.get()), (1, 1));
            assert_eq!(ctl.summon_now(&mut host, P0, &mut lines), Summon::Placing);
            ctl.on_event(
                placed(id, PlaceOutcome::Placed { landed: want }),
                &mut host,
                &mut lines,
            );
            assert_eq!(host.beeps, 0);
            assert_eq!(
                ctl.summon_now(&mut host, P0, &mut lines),
                Summon::Shown {
                    id: SessionId(2),
                    panels: 2
                }
            );
        }
        // The control: the same commit on the window's own display places.
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        host.window_display = Some(2);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(released(SessionId(1), commit_on(2)), &mut host, &mut lines);
        assert_eq!(
            places(&host),
            [Op::Place(SessionId(1), FAKE_TARGET, commit_on(2).rect)]
        );
    }

    #[test]
    fn a_summon_while_a_placement_is_pending_is_refused() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
        host.order.borrow_mut().clear();
        let opened = host.opened;
        lines.clear();
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Placing
        );
        ctl.on_event(
            NativeEvent::Hotkey {
                id: HotkeyId::SUMMON,
                pressed: Instant::now(),
            },
            &mut host,
            &mut lines,
        );
        assert_eq!(lines, ["[orthant] summon: outcome=busy-placing id=1"; 2]);
        assert!(
            host.order.borrow().is_empty(),
            "no capture made: {:?}",
            host.order.borrow()
        );
        assert_eq!(host.opened, opened);
        assert_eq!((host.captures, host.target_drops.get()), (1, 1));
        assert_eq!(host.beeps, 0);
        assert!(ctl.hotkeys().grabbed.is_empty());
        assert_eq!(ctl.live_session(), None);
    }

    #[test]
    fn placed_failed_beeps_once_and_refused_fullscreen_or_elevated_does_not_double_beep() {
        let landed = WinRect::new(1.0, 0.0, 240.0, 151.0);
        let cases = [
            (
                PlaceOutcome::Placed { landed },
                "placed id=1 want=[0,0,240,150] landed=[1,0,240,151] why=none",
                0,
            ),
            (
                PlaceOutcome::Refused(PlaceRefusal::Fullscreen),
                "refused id=1 want=[0,0,240,150] landed=none why=fullscreen",
                0,
            ),
            (
                PlaceOutcome::Refused(PlaceRefusal::Elevated),
                "refused id=1 want=[0,0,240,150] landed=none why=elevated",
                0,
            ),
            (
                PlaceOutcome::Failed {
                    reason: PlaceFailure::Elevated,
                    landed: Some(landed),
                },
                "failed id=1 want=[0,0,240,150] landed=[1,0,240,151] why=elevated",
                1,
            ),
            (
                PlaceOutcome::Failed {
                    reason: PlaceFailure::DidNotLand,
                    landed: Some(landed),
                },
                "failed id=1 want=[0,0,240,150] landed=[1,0,240,151] why=did-not-land",
                1,
            ),
            (
                PlaceOutcome::Failed {
                    reason: PlaceFailure::TargetGone,
                    landed: None,
                },
                "failed id=1 want=[0,0,240,150] landed=none why=target-gone",
                1,
            ),
        ];
        for (outcome, line, beeps) in cases {
            let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                Summon::Placing,
                "{line}"
            );
            assert_eq!(host.beeps, 0);
            ctl.on_event(placed(SessionId(1), outcome), &mut host, &mut lines);
            assert_eq!(host.beeps, beeps, "{outcome:?}");
            assert_eq!((host.captures, host.target_drops.get()), (1, 1));
            assert_eq!(
                lines.last(),
                Some(&format!("[orthant] place: outcome={line}"))
            );
            ctl.on_event(placed(SessionId(1), outcome), &mut host, &mut lines);
            assert_eq!(host.beeps, beeps, "duplicate {outcome:?}");
            assert_eq!(
                ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
                Summon::Shown {
                    id: SessionId(2),
                    panels: 1
                },
                "{line}"
            );
        }
    }

    #[test]
    fn a_placed_event_for_another_session_is_stray() {
        let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
        let landed = WinRect::new(0.0, 0.0, 240.0, 150.0);
        let mut lines: Vec<String> = Vec::new();
        // Nothing pending at all.
        ctl.on_event(
            placed(SessionId(1), PlaceOutcome::Placed { landed }),
            &mut host,
            &mut lines,
        );
        assert_eq!(lines, ["[orthant] place: stray id=1"]);
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        ctl.on_event(released(SessionId(1), commit_on(1)), &mut host, &mut lines);
        lines.clear();
        // Another session's answer: stray, and session 1 is still pending.
        ctl.on_event(
            placed(SessionId(7), PlaceOutcome::Placed { landed }),
            &mut host,
            &mut lines,
        );
        assert_eq!(lines, ["[orthant] place: stray id=7"]);
        ctl.on_event(
            placed(
                SessionId(7),
                PlaceOutcome::Failed {
                    reason: PlaceFailure::TargetGone,
                    landed: None,
                },
            ),
            &mut host,
            &mut lines,
        );
        assert_eq!(host.beeps, 0);
        assert_eq!(
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines),
            Summon::Placing
        );
        lines.clear();
        // Its own answer, then the same answer again, which is stray.
        ctl.on_event(
            placed(SessionId(1), PlaceOutcome::Placed { landed }),
            &mut host,
            &mut lines,
        );
        ctl.on_event(
            placed(SessionId(1), PlaceOutcome::Placed { landed }),
            &mut host,
            &mut lines,
        );
        assert_eq!(
            lines,
            [
                "[orthant] place: outcome=placed id=1 want=[0,0,240,150] landed=[0,0,240,150] why=none",
                "[orthant] place: stray id=1",
            ]
        );
    }

    #[test]
    fn the_chip_the_grid_label_and_the_announcement_name_the_captured_app() {
        let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
        host.app = "Text Editor";
        host.pointer = Some(1);
        let mut lines: Vec<String> = Vec::new();
        ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
        let capture = "[orthant] capture: outcome=captured id=1 app=\"Text Editor\" pid=4242 frame=[100,120,800,600] display=1";
        assert!(has(&lines, capture), "{lines:?}");
        // Every panel is opened with the captured name.
        assert_eq!(host.open_apps, ["Text Editor", "Text Editor"]);
        // The announcement says it.
        let opened = a11y::opened_text("Text Editor", (6, 6), Words::current(), ENGLISH);
        assert!(
            opened.starts_with("Grid open for Text Editor. "),
            "{opened}"
        );
        assert_eq!(
            host.announced.first().map(|a| a.2.as_str()),
            Some(opened.as_str())
        );
        // The chip and the grid's label, as a panel builds them from what it
        // was opened with.
        let s = ctl.session().unwrap();
        let s = s.borrow();
        let state = s.panel(DisplayId(1)).unwrap();
        let facts = a11y::GridFacts {
            app: &host.open_apps[0],
            grid: s.grid(),
            words: Words::current(),
            strings: ENGLISH,
            a11y_active: true,
        };
        let node = a11y::grid_node(&state, None, &facts, None).unwrap();
        assert_eq!(node.chip, "Text Editor");
        assert!(
            node.label.starts_with("Window grid for Text Editor, "),
            "{}",
            node.label
        );
    }

    #[test]
    fn the_click_away_watch_is_keyed_on_the_captured_process() {
        let endings = every_ending().into_iter().map(|ending| (1, ending));
        // Also check a cross-display commit with display 1 active.
        let cross_display = (2, ("commit", vec![key(OverlayKey::Commit)]));
        for (window_display, (reason, ending)) in endings.chain([cross_display]) {
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            host.pid = 777;
            host.window_display = Some(window_display);
            let mut lines: Vec<String> = Vec::new();
            ctl.summon(&mut host, P0, &ControllerConfig::default(), &mut lines);
            assert_eq!(
                *host.order.borrow(),
                [
                    Op::Capture,
                    Op::Grab,
                    Op::Open(1),
                    Op::Open(2),
                    Op::Watch(Some(777))
                ],
                "{reason}: watched for the captured process once the panels are open"
            );
            ctl.on_event(arrow(Direction::Right, false), &mut host, &mut lines);
            for event in ending {
                ctl.on_event(event, &mut host, &mut lines);
            }
            assert!(
                has(
                    &lines,
                    &format!("[orthant] overlay dismissed ({reason}) id=1")
                ),
                "{lines:?}"
            );
            let watches: Vec<Op> = host
                .order
                .borrow()
                .iter()
                .copied()
                .filter(|op| matches!(op, Op::Watch(_)))
                .collect();
            assert_eq!(watches, [Op::Watch(Some(777)), Op::Watch(None)], "{reason}");
        }
    }

    #[test]
    fn an_open_grid_keeps_its_text_size() {
        let (mut ctl, mut host, mut lines) = summoned(AnnouncePath::Live);
        let session = ctl.session().unwrap();
        ctl.set_text_scale(2.25);
        assert_eq!(session.borrow().text_scale(), 1.0);
        assert_eq!(
            session
                .borrow()
                .panel(DisplayId(1))
                .unwrap()
                .layout
                .chip
                .height,
            16.0
        );
        ctl.dismiss(&mut host, DismissReason::Esc, &mut lines);
        ctl.summon_now(&mut host, P0, &mut lines);
        let next = ctl.session().unwrap();
        assert_eq!(next.borrow().text_scale(), 2.25);
        assert_eq!(
            next.borrow()
                .panel(DisplayId(1))
                .unwrap()
                .layout
                .chip
                .height,
            36.0
        );
    }

    #[test]
    fn the_announcements_opening_first_are_spoken_in_the_summons_language() {
        for lang in [Lang::ZhHans, Lang::ZhHant, Lang::ZhHantHk] {
            let strings = Strings {
                lang,
                app: "Orthant",
            };
            let (mut ctl, mut host) = recorded(2, ControllerConfig::default());
            ctl = ctl.with_announce(AnnouncePath::Native);
            ctl.set_strings(strings);
            host.app = "記事本";
            host.pointer = Some(1);
            let mut lines = Vec::new();
            ctl.summon_now(&mut host, P0, &mut lines);
            assert_eq!(
                host.announced
                    .iter()
                    .map(|a| a.2.as_str())
                    .collect::<Vec<_>>(),
                [strings.overlay_opened(
                    "記事本",
                    &strings.overlay_columns(6),
                    &strings.overlay_rows(6),
                    if cfg!(target_os = "windows") {
                        "Enter"
                    } else {
                        "Return"
                    }
                )]
            );
            // A language change is for the next summon; this one's tree and speech agree.
            ctl.set_strings(ENGLISH);
            let session = ctl.session().unwrap();
            assert_eq!(session.borrow().strings(), strings);
            for (direction, extend, row_range, col_range) in [
                (Direction::Right, false, false, false),
                (Direction::Down, true, true, false),
                (Direction::Right, true, true, true),
            ] {
                ctl.on_event(arrow(direction, extend), &mut host, &mut lines);
                let s = session.borrow();
                let state = s.panel(DisplayId(1)).unwrap();
                let b = state.block.unwrap();
                let t = s.target_of(DisplayId(1)).unwrap().rect;
                assert_eq!(b.r0 != b.r1, row_range);
                assert_eq!(b.c0 != b.c1, col_range);
                let row = if row_range {
                    strings.overlay_row_range(b.r0 + 1, b.r1 + 1)
                } else {
                    strings.overlay_row_one(b.r0 + 1)
                };
                let col = if col_range {
                    strings.overlay_column_range(b.c0 + 1, b.c1 + 1)
                } else {
                    strings.overlay_column_one(b.c0 + 1)
                };
                let unit = if cfg!(target_os = "windows") {
                    strings.overlay_unit_pixels()
                } else {
                    strings.overlay_unit_points()
                };
                let expected = strings.overlay_selection(
                    &row,
                    &col,
                    &a11y::number(t.x),
                    &a11y::number(t.y),
                    &a11y::number(t.width),
                    &a11y::number(t.height),
                    &unit,
                );
                assert_eq!(host.announced.last().unwrap().2, expected);
            }
            ctl.on_event(key(OverlayKey::Commit), &mut host, &mut lines);
            assert_eq!(
                host.announced.last().unwrap().2,
                strings.overlay_placing_window()
            );
            assert!(
                !host
                    .announced
                    .iter()
                    .any(|a| a.2 == strings.overlay_grid_closed())
            );
            // A separate summon can be dismissed instead.
            let (mut ctl, mut host) = recorded(1, ControllerConfig::default());
            ctl.set_strings(strings);
            ctl.summon_now(&mut host, P0, &mut lines);
            ctl.dismiss(&mut host, DismissReason::Esc, &mut lines);
            assert_eq!(
                host.announced.last().unwrap().2,
                strings.overlay_grid_closed()
            );
        }
    }
}

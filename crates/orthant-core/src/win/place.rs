//! Placement on Windows, decided over the [`Placer`] trait: 1.2.0's
//! `placeWindow` (`lib/core/windows_placement.dart`), its steps 1, 3, 4 and 5.
//! A maximized window is refused, not restored (step 2), and a placement that
//! would cross onto a monitor of another DPI is refused before anything moves,
//! not followed through the window's own resize (4a to 4c).
//!
//! Every read here is window-manager or DWM state and the writes are posted
//! (`SWP_ASYNCWINDOWPOS`), so a hung target cannot hang the app: it costs at
//! most two pass deadlines. `win32.rs` is the real placer.
//!
use super::capture::{PxRect, WinTarget, WindowFacts, WindowId};
use crate::geometry::WinRect;
use crate::target::{PlaceFailure, PlaceOutcome, PlaceRefusal};
use std::future::Future;
use std::time::Duration;

/// How far a landed frame may sit from the one asked for and still count:
/// macOS's two points, as physical pixels (`kPlacementTolerancePx`).
pub const PLACEMENT_TOLERANCE_PX: i32 = 2;
/// `ERROR_ACCESS_DENIED`: what UIPI answers a write from a lower integrity
/// level, i.e. what an elevated target answers this app.
pub const ERROR_ACCESS_DENIED: u32 = 5;

/// How often placement looks, and how long one pass waits at most.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementTiming {
    pub poll: Duration,
    pub pass_deadline: Duration,
}

impl Default for PlacementTiming {
    fn default() -> PlacementTiming {
        PlacementTiming {
            poll: Duration::from_millis(15),
            pass_deadline: Duration::from_millis(300),
        }
    }
}

/// What one asynchronous `SetWindowPos` reported: `error` is the Win32 code
/// (`ERROR_ACCESS_DENIED` is 5), 0 when it succeeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetPos {
    pub ok: bool,
    pub error: u32,
}

/// The part of Win32 placement uses, on one captured window.
pub trait Placer {
    /// The window's facts now; None when `IsWindow` is false.
    fn facts(&self, hwnd: WindowId) -> Option<WindowFacts>;
    /// `GetWindowRect`, which includes the invisible resize border. Read only
    /// to measure that border, never as the window's frame.
    fn window_rect(&self, hwnd: WindowId) -> Option<PxRect>;
    /// `DWMWA_EXTENDED_FRAME_BOUNDS`, the frame the user sees.
    fn extended_frame(&self, hwnd: WindowId) -> Option<PxRect>;
    /// `GetDpiForWindow`: its DPI now, 0 when unknown.
    fn window_dpi(&self, hwnd: WindowId) -> u32;
    /// The effective DPI of the monitor holding most of `rect`, or the
    /// nearest; 0 when unknown.
    fn monitor_dpi(&self, rect: PxRect) -> u32;
    /// Per-monitor DPI aware, v1 or v2: the only kind the system sends
    /// `WM_DPICHANGED`, and which resizes itself when it crosses.
    fn per_monitor_aware(&self, hwnd: WindowId) -> bool;
    /// `SetWindowPos` with `SWP_NOACTIVATE | SWP_NOZORDER |
    /// SWP_ASYNCWINDOWPOS`; with `touch_only` also `SWP_NOMOVE | SWP_NOSIZE`,
    /// a write that changes nothing, for the access check UIPI applies to
    /// every write.
    fn set_window_pos_async(
        &self,
        hwnd: WindowId,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        touch_only: bool,
    ) -> SetPos;
}

/// Placement's time: how long it has run, and a wait that never blocks the
/// thread.
pub trait PlacementClock {
    fn elapsed(&self) -> Duration;
    fn sleep(&self, duration: Duration) -> impl Future<Output = ()>;
}

/// The rect to ask Windows for (`pxRectFor`): `target`'s edges rounded to
/// whole pixels, half away from zero, so two windows placed side by side share
/// an edge rather than overlapping or leaving a gap.
pub fn px_rect_for(target: WinRect) -> PxRect {
    // f64::round is half away from zero, as Dart's round is.
    PxRect::new(
        target.x.round() as i32,
        target.y.round() as i32,
        (target.x + target.width).round() as i32,
        (target.y + target.height).round() as i32,
    )
}

/// Whether the window arrived where it was asked, by origin only: a target at
/// its own minimum size never matches on size (`originMatches`).
pub fn origin_matches(landed: PxRect, want: PxRect) -> bool {
    (landed.left - want.left).abs() <= PLACEMENT_TOLERANCE_PX
        && (landed.top - want.top).abs() <= PLACEMENT_TOLERANCE_PX
}

/// Origin and size: only what decides a correction pass (`frameMatches`).
pub fn frame_matches(landed: PxRect, want: PxRect) -> bool {
    origin_matches(landed, want)
        && (landed.width() - want.width()).abs() <= PLACEMENT_TOLERANCE_PX
        && (landed.height() - want.height()).abs() <= PLACEMENT_TOLERANCE_PX
}

/// Moves the captured window so the frame the user sees is `want`, and says
/// truthfully whether it got there, with a trace of space-separated
/// `key=value` tokens for the `place trace:` line.
///
/// 1. The handle must still be a window of the captured process and class:
///    a closed window's handle can be reused. Nothing is written otherwise.
/// 2. A write that changes nothing (the touch): UIPI refuses every write from
///    a lower integrity level, and says so, so an elevated target is
///    recognised before anything is posted to it.
/// 3. A maximized window is refused, and a per-monitor-aware window bound for
///    a monitor of another DPI, which would resize itself after the write.
/// 4. A pass: measure the border now, write the target grown by it, and poll
///    DWM's frame until it is stable. If the frame does not match, one
///    correction pass with a re-measured border.
/// 5. Placed if the final frame matches, or the window demonstrably moved and
///    the final origin is where it was asked to be.
///
/// Never reports a frame it did not read. A window whose frame never changed
/// and does not match is not placed even at the target's origin: from outside,
/// a hung window there and one already pressed against its own minimum size
/// there look identical, and a false "placed" is the worse error.
pub async fn place_window(
    placer: &impl Placer,
    target: &WinTarget,
    want: PxRect,
    clock: &impl PlacementClock,
    timing: PlacementTiming,
) -> (PlaceOutcome, String) {
    let hwnd = target.hwnd;
    let mut trace = format!("target={want}");
    let failed = |reason: PlaceFailure, landed: Option<PxRect>| PlaceOutcome::Failed {
        reason,
        landed: landed.map(PxRect::to_win_rect),
    };
    let elevated = PlaceOutcome::Refused(PlaceRefusal::Elevated);

    let Some(now) = placer.facts(hwnd) else {
        return finish(
            trace,
            failed(PlaceFailure::TargetGone, None),
            "why=target-gone",
        );
    };
    if now.pid != target.pid || now.class_name != target.class_name {
        return finish(
            trace,
            failed(PlaceFailure::TargetChanged, None),
            "why=target-changed",
        );
    }
    let touch = placer.set_window_pos_async(hwnd, 0, 0, 0, 0, true);
    if !touch.ok {
        if touch.error == ERROR_ACCESS_DENIED {
            return finish(trace, elevated, "why=elevated");
        }
        return finish(
            trace,
            failed(PlaceFailure::WriteRefused(touch.error), None),
            &format!("why=write-refused-{}", touch.error),
        );
    }
    // After the touch, so an elevated window that is also maximized says
    // elevated, as 1.2.0 recognised it before it restored anything.
    if now.zoomed {
        return finish(
            trace,
            PlaceOutcome::Refused(PlaceRefusal::Unsupported("maximized")),
            "why=maximized",
        );
    }
    let Some(before) = placer.extended_frame(hwnd) else {
        return finish(
            trace,
            failed(PlaceFailure::FrameUnreadable, None),
            "why=frame-unreadable",
        );
    };
    // A per-monitor-aware window bound for a monitor of another DPI is sent
    // WM_DPICHANGED and resizes itself after the write lands.
    let dpi = placer.window_dpi(hwnd);
    let target_dpi = placer.monitor_dpi(want);
    if dpi != 0 && target_dpi != 0 && target_dpi != dpi && placer.per_monitor_aware(hwnd) {
        let token = format!("dpi={dpi}->{target_dpi} why=dpi-crossing");
        return finish(
            trace,
            PlaceOutcome::Refused(PlaceRefusal::Unsupported("dpi-crossing")),
            &token,
        );
    }

    let first = pass(placer, hwnd, want, before, clock, timing, false).await;
    match first {
        Pass::Denied => return finish(trace, elevated, "pass1=denied why=elevated"),
        Pass::Error(code) => {
            return finish(
                trace,
                failed(PlaceFailure::WriteRefused(code), None),
                &format!("pass1=error{code} why=write-refused"),
            );
        }
        _ => {}
    }
    let first_landed = first.landed();
    // Whether the window has shown it is processing the writes at all. Only
    // then can an unchanged frame at the target's origin mean "pressed
    // against its own minimum size" rather than "never moved".
    let responded = first_landed.is_some_and(|f| f != before);
    // Pass 1 is a hit only on the whole frame: a size miss is what the
    // correction is for.
    let first_hit = first_landed.is_some_and(|f| frame_matches(f, want));
    trace.push_str(match (first_landed, first_hit) {
        (None, _) => " pass1=unreadable",
        (Some(_), true) => " pass1=hit",
        (Some(_), false) => " pass1=miss",
    });
    if let (Some(landed), true) = (first_landed, first_hit) {
        return finish(
            trace,
            PlaceOutcome::Placed {
                landed: landed.to_win_rect(),
            },
            &format!("final={landed}"),
        );
    }

    // Origin settles the correction only from a window that responded.
    let correction = pass(
        placer,
        hwnd,
        want,
        first_landed.unwrap_or(before),
        clock,
        timing,
        responded,
    )
    .await;
    let error = match correction {
        // Refused only if pass 1 wrote nothing either: a write of its was
        // accepted, and the window may have moved.
        Pass::Denied if first == Pass::Unmeasured => {
            return finish(trace, elevated, "correction=denied why=elevated");
        }
        Pass::Denied => {
            return finish(
                trace,
                failed(PlaceFailure::Elevated, None),
                "correction=denied why=elevated",
            );
        }
        // The correction wrote nothing, so whatever the frame is now is the
        // window's own doing.
        Pass::Unmeasured => {
            return finish(
                trace,
                failed(PlaceFailure::FrameUnreadable, None),
                "correction=unreadable final=none why=frame-unreadable",
            );
        }
        Pass::Error(code) => Some(code),
        Pass::Landed(_) => None,
    };
    let landed = correction.landed().or_else(|| placer.extended_frame(hwnd));
    // Origin is enough only from a window that moved; a whole-frame match is
    // enough from any window.
    let moved = responded || landed.is_some_and(|f| f != before);
    let arrived =
        landed.is_some_and(|f| frame_matches(f, want) || (moved && origin_matches(f, want)));
    match (error, landed, arrived) {
        (Some(code), _, _) => trace.push_str(&format!(" correction=error{code}")),
        (None, None, _) => trace.push_str(" correction=unreadable"),
        (None, Some(_), true) => trace.push_str(" correction=hit"),
        (None, Some(_), false) => trace.push_str(" correction=miss"),
    }
    match landed {
        None => finish(
            trace,
            failed(PlaceFailure::FrameUnreadable, None),
            "final=none why=frame-unreadable",
        ),
        Some(f) if arrived => finish(
            trace,
            PlaceOutcome::Placed {
                landed: f.to_win_rect(),
            },
            &format!("final={f}"),
        ),
        Some(f) => finish(
            trace,
            failed(PlaceFailure::DidNotLand, Some(f)),
            &format!("final={f} why=did-not-land"),
        ),
    }
}

/// The trace with its last token, and the outcome it ends on.
fn finish(mut trace: String, outcome: PlaceOutcome, token: &str) -> (PlaceOutcome, String) {
    trace.push(' ');
    trace.push_str(token);
    (outcome, trace)
}

/// What one pass did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pass {
    /// It wrote, and this is the frame it settled on, or the last one it
    /// read; None if DWM answered none of its reads, or not the last one.
    Landed(Option<PxRect>),
    /// Its write was refused with access denied.
    Denied,
    /// Its write was refused with this code.
    Error(u32),
    /// The border could not be measured, so nothing was written.
    Unmeasured,
}

impl Pass {
    fn landed(self) -> Option<PxRect> {
        match self {
            Pass::Landed(frame) => frame,
            _ => None,
        }
    }
}

/// The window's outer rect and DWM frame as one consistent pair, or None if a
/// read fails or no pair is consistent in three tries (`_measure`).
///
/// The border is the difference of two reads, and a window that resizes
/// itself between them tears it: an outer rect from before and a frame from
/// after give borders hundreds of pixels off. So the outer rect is read on
/// both sides of the frame, and the pair counts only when the two agree.
fn measure(placer: &impl Placer, hwnd: WindowId) -> Option<(PxRect, PxRect)> {
    for _ in 0..3 {
        let outer = placer.window_rect(hwnd)?;
        let inner = placer.extended_frame(hwnd)?;
        if placer.window_rect(hwnd) == Some(outer) {
            return Some((outer, inner));
        }
    }
    None
}

/// One pass (`_pass`): measure the invisible border as it is now, write the
/// target grown by it, and poll until the frame settles or the deadline.
///
/// Settled means two equal reads in a row that moved off `before`, or that
/// match the target, or (only once the window has shown it responds,
/// `origin_settles`) sit at the target's origin. An unchanged frame is
/// otherwise not settled: the target may not have processed the asynchronous
/// write yet, and a hung one never will, which the deadline decides.
async fn pass(
    placer: &impl Placer,
    hwnd: WindowId,
    want: PxRect,
    before: PxRect,
    clock: &impl PlacementClock,
    timing: PlacementTiming,
    origin_settles: bool,
) -> Pass {
    let Some((outer, inner)) = measure(placer, hwnd) else {
        return Pass::Unmeasured;
    };
    let (dl, dt) = (inner.left - outer.left, inner.top - outer.top);
    let (dr, db) = (outer.right - inner.right, outer.bottom - inner.bottom);
    let set = placer.set_window_pos_async(
        hwnd,
        want.left - dl,
        want.top - dt,
        want.width() + dl + dr,
        want.height() + dt + db,
        false,
    );
    if !set.ok {
        return if set.error == ERROR_ACCESS_DENIED {
            Pass::Denied
        } else {
            Pass::Error(set.error)
        };
    }
    let started = clock.elapsed();
    let mut previous: Option<PxRect> = None;
    let mut last: Option<PxRect> = None;
    while clock.elapsed() - started < timing.pass_deadline {
        clock.sleep(timing.poll).await;
        let Some(now) = placer.extended_frame(hwnd) else {
            // A failed read clears what the pass last saw too: a window that
            // vanished after one good poll has landed nowhere.
            previous = None;
            last = None;
            continue;
        };
        last = Some(now);
        if previous == Some(now)
            && (now != before
                || frame_matches(now, want)
                || (origin_settles && origin_matches(now, want)))
        {
            return Pass::Landed(Some(now));
        }
        previous = Some(now);
    }
    Pass::Landed(last)
}

/// Scripted placement for the core and app channel tests.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    const HWND: WindowId = WindowId(0x10);
    pub const LEFT_HALF: PxRect = PxRect::new(0, 0, 960, 1040);
    /// `ERROR_INVALID_WINDOW_HANDLE`.
    const INVALID_HANDLE: u32 = 1400;

    pub fn timing() -> PlacementTiming {
        PlacementTiming::default()
    }

    pub fn target() -> WinTarget {
        WinTarget {
            hwnd: HWND,
            pid: 200,
            class_name: "Notepad".into(),
        }
    }

    /// A future the fake clock never parks: driven to its end in one poll.
    pub fn run<F: Future>(f: F) -> F::Output {
        let mut f = pin!(f);
        match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("pending on a fake clock"),
        }
    }

    /// A clock whose sleeps take no time (`FakeClock`).
    #[derive(Default)]
    pub struct FakeClock {
        now: Cell<Duration>,
    }

    impl PlacementClock for FakeClock {
        fn elapsed(&self) -> Duration {
            self.now.get()
        }
        fn sleep(&self, duration: Duration) -> impl Future<Output = ()> {
            self.now.set(self.now.get() + duration);
            std::future::ready(())
        }
    }

    /// The invisible resize border, per edge, between a window's outer rect
    /// (`GetWindowRect`) and the frame DWM draws.
    #[derive(Clone, Copy)]
    struct Border(i32, i32, i32, i32);

    impl Border {
        fn around(self, f: PxRect) -> PxRect {
            PxRect::new(
                f.left - self.0,
                f.top - self.1,
                f.right + self.2,
                f.bottom + self.3,
            )
        }
        fn inside(self, o: PxRect) -> PxRect {
            PxRect::new(
                o.left + self.0,
                o.top + self.1,
                o.right - self.2,
                o.bottom - self.3,
            )
        }
    }

    /// One window (`FakeWindow`), less its restore and its DPI crossing: an
    /// outer rect around a visible frame, writes that queue and land after a
    /// delay or never (hung), a size floor, UIPI, and the process and class
    /// that own the handle now.
    ///
    /// Writes queue, as Windows queues them: an asynchronous `SetWindowPos`
    /// is a message posted to the window's thread, so a second write does not
    /// replace the first, and a busy thread works through both, in order, on
    /// one read.
    struct Win {
        outer: PxRect,
        border: Border,
        exists: bool,
        frame_readable: bool,
        hung: bool,
        denied_touch: bool,
        /// Real writes from this index on are refused with access denied.
        deny_writes_from: Option<usize>,
        /// Every real write refused with this code.
        write_error: Option<u32>,
        zoomed: bool,
        pid: u32,
        class_name: String,
        dpi: u32,
        monitor_dpi: u32,
        per_monitor_aware: bool,
        /// Reads before the window's thread gets to its queue of writes,
        /// counted from the write that found the queue empty.
        lag_reads: u32,
        min_outer_width: Option<i32>,
        /// The window refuses to go above this outer top, as an app's own
        /// `WM_WINDOWPOSCHANGING` handler can.
        min_outer_top: Option<i32>,
        /// After this many `extended_frame` reads the window no longer exists.
        gone_after_reads: Option<u32>,
        /// The window's own resizes, to these outer rects in order: once a
        /// write has been made, each `window_rect` read is followed at once by
        /// the next, so a border measured across it is torn.
        tears: VecDeque<PxRect>,
        /// The tears start before any write, so pass 1's measurement is the
        /// first one torn.
        tear_before_writes: bool,
        writes: Vec<PxRect>,
        touches: u32,
        queue: VecDeque<PxRect>,
        queue_reads: u32,
        queue_lag: u32,
        reads: u32,
    }

    pub struct FakeWindow(RefCell<Win>);

    impl FakeWindow {
        pub fn new(frame: PxRect) -> FakeWindow {
            let border = Border(7, 0, 7, 7);
            FakeWindow(RefCell::new(Win {
                outer: border.around(frame),
                border,
                exists: true,
                frame_readable: true,
                hung: false,
                denied_touch: false,
                deny_writes_from: None,
                write_error: None,
                zoomed: false,
                pid: 200,
                class_name: "Notepad".into(),
                dpi: 96,
                monitor_dpi: 96,
                per_monitor_aware: true,
                lag_reads: 0,
                min_outer_width: None,
                min_outer_top: None,
                gone_after_reads: None,
                tears: VecDeque::new(),
                tear_before_writes: false,
                writes: vec![],
                touches: 0,
                queue: VecDeque::new(),
                queue_reads: 0,
                queue_lag: 0,
                reads: 0,
            }))
        }

        fn with(self, f: impl FnOnce(&mut Win)) -> FakeWindow {
            f(&mut self.0.borrow_mut());
            self
        }

        #[cfg(test)]
        fn frame(&self) -> PxRect {
            let w = self.0.borrow();
            w.border.inside(w.outer)
        }

        pub fn writes(&self) -> Vec<PxRect> {
            self.0.borrow().writes.clone()
        }

        #[cfg(test)]
        fn touches(&self) -> u32 {
            self.0.borrow().touches
        }
    }

    impl Win {
        fn apply(&mut self, r: PxRect) {
            let width = self
                .min_outer_width
                .map_or(r.width(), |floor| r.width().max(floor));
            let top = self.min_outer_top.map_or(r.top, |floor| r.top.max(floor));
            self.outer = PxRect::new(r.left, top, r.left + width, top + r.height());
        }
    }

    impl Placer for FakeWindow {
        fn facts(&self, hwnd: WindowId) -> Option<WindowFacts> {
            let w = self.0.borrow();
            w.exists.then(|| WindowFacts {
                hwnd,
                pid: w.pid,
                class_name: w.class_name.clone(),
                visible: true,
                cloaked: false,
                iconic: false,
                zoomed: w.zoomed,
                frame: w.frame_readable.then(|| w.border.inside(w.outer)),
            })
        }

        fn window_rect(&self, _: WindowId) -> Option<PxRect> {
            let mut w = self.0.borrow_mut();
            if !w.exists {
                return None;
            }
            let read = w.outer;
            if (!w.writes.is_empty() || w.tear_before_writes)
                && let Some(next) = w.tears.pop_front()
            {
                w.outer = next;
            }
            Some(read)
        }

        fn extended_frame(&self, _: WindowId) -> Option<PxRect> {
            let mut w = self.0.borrow_mut();
            w.reads += 1;
            if w.gone_after_reads.is_some_and(|after| w.reads > after) {
                w.exists = false;
            }
            if !w.exists || !w.frame_readable {
                return None;
            }
            if !w.queue.is_empty() && !w.hung {
                w.queue_reads += 1;
                if w.queue_reads > w.queue_lag {
                    while let Some(r) = w.queue.pop_front() {
                        w.apply(r);
                    }
                }
            }
            Some(w.border.inside(w.outer))
        }

        fn window_dpi(&self, _: WindowId) -> u32 {
            let w = self.0.borrow();
            if w.exists { w.dpi } else { 0 }
        }

        fn monitor_dpi(&self, _: PxRect) -> u32 {
            self.0.borrow().monitor_dpi
        }

        fn per_monitor_aware(&self, _: WindowId) -> bool {
            self.0.borrow().per_monitor_aware
        }

        fn set_window_pos_async(
            &self,
            _: WindowId,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            touch_only: bool,
        ) -> SetPos {
            let mut w = self.0.borrow_mut();
            if !w.exists {
                return SetPos {
                    ok: false,
                    error: INVALID_HANDLE,
                };
            }
            if touch_only {
                w.touches += 1;
                return if w.denied_touch {
                    SetPos {
                        ok: false,
                        error: ERROR_ACCESS_DENIED,
                    }
                } else {
                    SetPos { ok: true, error: 0 }
                };
            }
            if w.deny_writes_from
                .is_some_and(|from| w.writes.len() >= from)
            {
                return SetPos {
                    ok: false,
                    error: ERROR_ACCESS_DENIED,
                };
            }
            if let Some(error) = w.write_error {
                return SetPos { ok: false, error };
            }
            let r = PxRect::new(x, y, x + width, y + height);
            w.writes.push(r);
            if w.queue.is_empty() {
                w.queue_reads = 0;
                w.queue_lag = w.lag_reads;
            }
            w.queue.push_back(r);
            SetPos { ok: true, error: 0 }
        }
    }

    pub fn place(w: &FakeWindow, want: PxRect, clock: &FakeClock) -> (PlaceOutcome, String) {
        run(place_window(w, &target(), want, clock, timing()))
    }

    #[cfg(test)]
    fn placed(landed: PxRect) -> PlaceOutcome {
        PlaceOutcome::Placed {
            landed: landed.to_win_rect(),
        }
    }

    #[cfg(test)]
    fn failed(reason: PlaceFailure, landed: Option<PxRect>) -> PlaceOutcome {
        PlaceOutcome::Failed {
            reason,
            landed: landed.map(PxRect::to_win_rect),
        }
    }

    #[cfg(test)]
    fn is_placed(outcome: &PlaceOutcome) -> bool {
        matches!(outcome, PlaceOutcome::Placed { .. })
    }

    #[cfg(test)]
    fn is_failed(outcome: &PlaceOutcome) -> bool {
        matches!(outcome, PlaceOutcome::Failed { .. })
    }

    /// What placement said, checked against what the window does once
    /// placement has stopped looking (`expectFrameStays`): the frame the trace
    /// reports as `final=` is the one that stays; placed means that frame is
    /// at the target's origin; and a placed window is a fixed point, which
    /// placing again does not move.
    #[cfg(test)]
    fn expect_frame_stays(
        result: &(PlaceOutcome, String),
        w: &FakeWindow,
        want: PxRect,
        clock: &FakeClock,
    ) {
        for _ in 0..64 {
            run(clock.sleep(timing().poll));
            w.extended_frame(HWND);
        }
        let real = w.frame();
        let reported = result.1.split(' ').find_map(|t| t.strip_prefix("final="));
        if reported != Some("none") {
            assert_eq!(
                reported,
                Some(real.to_string().as_str()),
                "the frame reported is the one that stays"
            );
        }
        if !is_placed(&result.0) {
            return;
        }
        assert!(
            origin_matches(real, want),
            "placed, so the frame that stays is at the target's origin"
        );
        place(w, want, clock);
        assert_eq!(
            w.frame(),
            real,
            "placing a placed window again moves nothing"
        );
    }

    #[test]
    fn a_normal_window_lands_in_one_pass_written_through_its_border() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700));
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, placed(LEFT_HALF));
        assert_eq!(w.frame(), LEFT_HALF);
        assert_eq!(
            w.writes(),
            [PxRect::new(-7, 0, 967, 1047)],
            "the target grown by the invisible border"
        );
        assert!(trace.contains("pass1=hit"), "{trace}");
    }

    #[test]
    fn a_window_that_goes_away_after_one_good_poll_is_not_reported_placed() {
        // Three reads: placement's first look at the frame, pass 1's border
        // measurement, and the one poll its write lands on. Every read after
        // that fails, so the frame the pass saw last belongs to a window that
        // no longer exists, and one read is not a settled frame.
        let w =
            FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.gone_after_reads = Some(3));
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert!(is_failed(&outcome), "{outcome:?}");
        assert!(trace.contains("pass1=unreadable"), "{trace}");
    }

    #[test]
    fn a_hung_window_fails_within_both_pass_deadlines() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.hung = true);
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        // Failed, not taken for an elevated window (1.2.0 beeped at those).
        assert_eq!(
            outcome,
            failed(
                PlaceFailure::DidNotLand,
                Some(PxRect::new(100, 100, 900, 700))
            )
        );
        assert!(
            clock.elapsed() <= 2 * timing().pass_deadline + 2 * timing().poll,
            "{:?}",
            clock.elapsed()
        );
        assert!(trace.contains("correction=miss"), "{trace}");
    }

    #[test]
    fn an_elevated_window_is_recognised_by_the_touch_and_left_alone() {
        let w = FakeWindow::new(PxRect::new(0, 0, 1920, 1040)).with(|w| {
            w.zoomed = true;
            w.denied_touch = true;
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, PlaceOutcome::Refused(PlaceRefusal::Elevated));
        assert_eq!(w.touches(), 1);
        assert!(
            w.writes().is_empty(),
            "nothing is posted to a window that refuses writes"
        );
        assert!(trace.contains("why=elevated"), "{trace}");
    }

    #[test]
    fn access_denied_on_the_real_write_is_the_elevated_case_too() {
        let w =
            FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.deny_writes_from = Some(0));
        let (outcome, _) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, PlaceOutcome::Refused(PlaceRefusal::Elevated));
        assert!(w.writes().is_empty());
    }

    #[test]
    fn a_target_at_its_minimum_size_is_placed_by_origin_without_waiting_out_the_second_pass() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700))
            .with(|w| w.min_outer_width = Some(1214));
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert!(is_placed(&outcome), "{outcome:?}");
        assert_eq!(w.frame().left, 0);
        assert_eq!(w.frame().width(), 1200);
        assert!(trace.contains("pass1=miss"), "{trace}");
        assert!(trace.contains("correction=hit"), "{trace}");
        assert!(
            clock.elapsed() < timing().pass_deadline,
            "a frame settled at the right origin needs no more waiting"
        );
    }

    #[test]
    fn a_border_measurement_torn_by_the_windows_own_resize_is_re_read_not_written() {
        // The minimum width forces a correction pass, and the window resizes
        // itself between that pass's two border reads: the outer rect is from
        // before, the frame from after. Measured from that pair, the right and
        // bottom borders are hundreds of pixels negative, the write is
        // garbage, and origin alone would then call it placed.
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| {
            w.min_outer_width = Some(1214);
            w.tears.push_back(PxRect::new(-7, 0, 1607, 1347));
        });
        let clock = FakeClock::default();
        let result = place(&w, LEFT_HALF, &clock);
        assert!(is_placed(&result.0), "{result:?}");
        assert_eq!(
            w.frame(),
            PxRect::new(0, 0, 1200, 1040),
            "its minimum width at the target height"
        );
        assert!(
            result.1.contains(&format!("final={}", w.frame())),
            "{}",
            result.1
        );
        expect_frame_stays(&result, &w, LEFT_HALF, &clock);
    }

    #[test]
    fn a_border_measurement_that_never_reads_the_same_twice_writes_nothing() {
        // Three tries, each torn (two outer reads apiece, so six tears): the
        // correction fails as unreadable rather than write from a border it
        // could not measure. The tears keep the target's origin, so the frame
        // they leave would pass the origin rule: the correction wrote nothing,
        // so it is not placed.
        let (a, b) = (
            PxRect::new(-7, 0, 1307, 1147),
            PxRect::new(-7, 0, 1407, 1247),
        );
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| {
            w.min_outer_width = Some(1214);
            w.tears.extend([a, b, a, b, a, b]);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, failed(PlaceFailure::FrameUnreadable, None));
        assert!(
            trace.contains("correction=unreadable final=none why=frame-unreadable"),
            "{trace}"
        );
        assert_eq!(w.writes().len(), 1, "pass 1 wrote; the correction did not");
    }

    #[test]
    fn a_write_that_lands_late_is_waited_for_not_mistaken_for_settled() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.lag_reads = 3);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, placed(LEFT_HALF));
        assert!(trace.contains("pass1=hit"), "{trace}");
    }

    #[test]
    fn a_hung_window_already_at_the_targets_origin_is_not_reported_placed() {
        // From outside, a window that never moved looks exactly like one
        // pressed against its own minimum at that spot. A false "placed" is
        // the worse error.
        let w = FakeWindow::new(PxRect::new(0, 0, 800, 600)).with(|w| w.hung = true);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(
            outcome,
            failed(PlaceFailure::DidNotLand, Some(PxRect::new(0, 0, 800, 600)))
        );
        assert!(trace.contains("correction=miss"), "{trace}");
    }

    #[test]
    fn a_window_that_moves_but_lands_at_the_wrong_origin_is_not_placed() {
        let w =
            FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.min_outer_top = Some(50));
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(w.frame().top, 50, "it moved, just not where it was asked");
        assert!(is_failed(&outcome), "{outcome:?}");
        assert!(trace.contains("correction=miss"), "{trace}");
    }

    #[test]
    fn a_slow_window_already_at_the_targets_origin_is_waited_for_in_pass_1() {
        let w = FakeWindow::new(PxRect::new(0, 0, 800, 600)).with(|w| w.lag_reads = 3);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, placed(LEFT_HALF));
        assert!(trace.contains("pass1=hit"), "{trace}");
        assert_eq!(
            w.writes().len(),
            1,
            "an unchanged frame at the origin is not settled before the window responds"
        );
    }

    #[test]
    fn a_window_already_where_it_is_asked_to_go_is_placed_at_once() {
        let w = FakeWindow::new(LEFT_HALF);
        let clock = FakeClock::default();
        let (outcome, _) = place(&w, LEFT_HALF, &clock);
        assert_eq!(outcome, placed(LEFT_HALF));
        assert!(
            clock.elapsed() <= 2 * timing().poll,
            "{:?}",
            clock.elapsed()
        );
    }

    #[test]
    fn an_unreadable_frame_is_never_reported_as_placed() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.frame_readable = false);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, failed(PlaceFailure::FrameUnreadable, None));
        assert!(trace.contains("why=frame-unreadable"), "{trace}");
    }

    #[test]
    fn a_window_that_has_gone_is_not_placed() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.exists = false);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, failed(PlaceFailure::TargetGone, None));
        assert!(trace.contains("why=target-gone"), "{trace}");
    }

    #[test]
    fn px_rect_for_rounds_edges_so_neighbours_share_an_edge() {
        let left = px_rect_for(WinRect::new(0.0, 0.0, 960.5, 1040.0));
        let right = px_rect_for(WinRect::new(960.5, 0.0, 960.5, 1040.0));
        assert_eq!(left.right, right.left);
        assert_eq!(left, PxRect::new(0, 0, 961, 1040));
        assert_eq!(right, PxRect::new(961, 0, 1921, 1040));
    }

    #[test]
    fn px_rect_for_rounds_half_away_from_zero_left_of_the_primary() {
        assert_eq!(
            px_rect_for(WinRect::new(-1920.5, 0.0, 960.0, 1040.0)),
            PxRect::new(-1921, 0, -961, 1040)
        );
    }

    #[test]
    fn the_tolerance_is_two_pixels_and_no_more() {
        assert_eq!(PLACEMENT_TOLERANCE_PX, 2);
        assert!(frame_matches(PxRect::new(2, 2, 962, 1042), LEFT_HALF));
        assert!(!frame_matches(PxRect::new(3, 0, 963, 1040), LEFT_HALF));
        assert!(origin_matches(PxRect::new(2, 0, 1500, 1500), LEFT_HALF));
    }

    #[test]
    fn a_handle_now_owned_by_another_process_or_class_is_not_placed() {
        // The captured window closed and Windows gave its handle to another
        // window: nothing is written to it, the touch included.
        let changes: [fn(&mut Win); 2] = [
            |w| w.pid = 300,
            |w| w.class_name = "Chrome_WidgetWin_1".into(),
        ];
        for change in changes {
            let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(change);
            let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
            assert_eq!(outcome, failed(PlaceFailure::TargetChanged, None));
            assert!(trace.contains("why=target-changed"), "{trace}");
            assert_eq!((w.touches(), w.writes().len()), (0, 0));
        }
    }

    #[test]
    fn a_maximized_window_is_refused_and_not_restored() {
        let w = FakeWindow::new(PxRect::new(0, 0, 1920, 1040)).with(|w| w.zoomed = true);
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert_eq!(
            outcome,
            PlaceOutcome::Refused(PlaceRefusal::Unsupported("maximized"))
        );
        assert!(trace.contains("why=maximized"), "{trace}");
        // Only the touch, which changes nothing, came before: its access check
        // is what tells an elevated window from a maximized one.
        assert!(w.writes().is_empty(), "zero writes");
        assert_eq!(w.touches(), 1);
        assert_eq!(w.frame(), PxRect::new(0, 0, 1920, 1040));
        assert_eq!(clock.elapsed(), Duration::ZERO, "no wait for a restore");
    }

    #[test]
    fn a_placement_that_would_cross_a_dpi_boundary_is_refused() {
        let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.monitor_dpi = 192);
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(
            outcome,
            PlaceOutcome::Refused(PlaceRefusal::Unsupported("dpi-crossing"))
        );
        assert!(trace.contains("why=dpi-crossing"), "{trace}");
        assert_eq!(
            (w.touches(), w.writes().len()),
            (1, 0),
            "only the touch was written"
        );
        // Not per-monitor aware: Windows scales its bitmap and never tells it,
        // so it is placed. A DPI that cannot be read predicts no crossing.
        let unaware = |w: &mut Win| (w.monitor_dpi, w.per_monitor_aware) = (192, false);
        let unknown = |w: &mut Win| (w.monitor_dpi, w.dpi) = (0, 96);
        let unread = |w: &mut Win| w.monitor_dpi = 0;
        for change in [unaware as fn(&mut Win), unknown, unread] {
            let w = FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(change);
            assert_eq!(
                place(&w, LEFT_HALF, &FakeClock::default()).0,
                placed(LEFT_HALF)
            );
        }
    }

    /// The fakes for every outcome path, each with the outcome it ends on:
    /// placed; refused as elevated (touch and write), maximized, DPI
    /// crossing, and on the correction after a pass 1 that wrote nothing;
    /// failed as gone, changed, unreadable, not landed, write refused,
    /// unmeasured, elevated after pass 1 wrote, and gone mid-pass.
    pub fn every_path() -> Vec<(&'static str, FakeWindow)> {
        let w = || FakeWindow::new(PxRect::new(100, 100, 900, 700));
        let (a, b) = (
            PxRect::new(-7, 0, 1307, 1147),
            PxRect::new(-7, 0, 1407, 1247),
        );
        vec![
            ("placed", w()),
            ("refused elevated", w().with(|w| w.denied_touch = true)),
            (
                "refused elevated",
                w().with(|w| w.deny_writes_from = Some(0)),
            ),
            ("refused maximized", w().with(|w| w.zoomed = true)),
            ("refused dpi-crossing", w().with(|w| w.monitor_dpi = 192)),
            ("failed target-gone", w().with(|w| w.exists = false)),
            ("failed target-changed", w().with(|w| w.pid = 300)),
            (
                "failed frame-unreadable",
                w().with(|w| w.frame_readable = false),
            ),
            ("failed did-not-land", w().with(|w| w.hung = true)),
            (
                "failed write-refused-87",
                w().with(|w| w.write_error = Some(87)),
            ),
            (
                "failed frame-unreadable",
                w().with(|w| {
                    (w.min_outer_width, w.tears) = (Some(1214), [a, b, a, b, a, b].into())
                }),
            ),
            (
                "failed elevated",
                w().with(|w| (w.min_outer_top, w.deny_writes_from) = (Some(50), Some(1))),
            ),
            (
                "refused elevated",
                w().with(|w| {
                    (w.tear_before_writes, w.tears) = (true, [a, b, a, b, a, b].into());
                    w.deny_writes_from = Some(0);
                }),
            ),
            (
                "failed frame-unreadable",
                w().with(|w| w.gone_after_reads = Some(3)),
            ),
        ]
    }

    #[test]
    fn every_outcome_matches_the_write_contract() {
        for (case, w) in every_path() {
            let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
            let label = match outcome {
                PlaceOutcome::Placed { .. } => "placed".to_owned(),
                PlaceOutcome::Refused(reason) => {
                    assert!(w.writes().is_empty(), "{case}: refused after a write");
                    format!("refused {}", reason.label())
                }
                PlaceOutcome::Failed { reason, .. } => format!("failed {}", reason.label()),
            };
            assert_eq!(label, case);
            assert!(trace.starts_with("target=[0,0,960,1040] "), "{trace}");
        }
    }
}

//! Windows placement over asynchronous writes and bounded polls of
//! window-manager and DWM state. A window crossing a DPI boundary can land
//! before it changes DPI, then resize itself after both. See `place_window`.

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
    pub restore_deadline: Duration,
    pub pass_deadline: Duration,
    pub dpi_settle: Duration,
    /// A target still handling its DPI change can take a full normal
    /// pass just to begin processing the correction.
    pub crossing_pass_deadline: Duration,
}

impl Default for PlacementTiming {
    fn default() -> PlacementTiming {
        PlacementTiming {
            poll: Duration::from_millis(15),
            restore_deadline: Duration::from_millis(500),
            pass_deadline: Duration::from_millis(300),
            dpi_settle: Duration::from_millis(300),
            crossing_pass_deadline: Duration::from_millis(800),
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
    /// Poll `IsZoomed` without re-reading the frame or process.
    fn is_zoomed(&self, hwnd: WindowId) -> bool;
    /// Post `ShowWindowAsync(SW_RESTORE)`.
    fn restore_async(&self, hwnd: WindowId) -> bool;
    /// Whether the system accepted the alert sound.
    fn beep(&self) -> bool;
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
/// 3. Restore a maximized window before measuring its invisible border.
/// 4. Measure, post a write grown by the border, poll until stable. Watch
///    for the window's own DPI resize before correcting a miss. If only
///    the correction reveals the crossing, allow one last correction.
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
    let denied = |trace: String, frame_written: bool| {
        if frame_written {
            // The controller reports failures audibly. Only a refusal
            // before any frame write owns the beep here.
            finish(
                trace,
                failed(PlaceFailure::Elevated, placer.extended_frame(hwnd)),
                "why=elevated",
            )
        } else {
            finish(
                trace,
                PlaceOutcome::Refused(PlaceRefusal::Elevated),
                &format!("beep={} why=elevated", placer.beep()),
            )
        }
    };
    let mut frame_written = false;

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
            return denied(trace, frame_written);
        }
        return finish(
            trace,
            failed(PlaceFailure::WriteRefused(touch.error), None),
            &format!("why=write-refused-{}", touch.error),
        );
    }
    if placer.is_zoomed(hwnd) {
        if !placer.restore_async(hwnd) {
            return finish(
                trace,
                failed(PlaceFailure::RestoreNotPosted, None),
                "why=restore-not-posted",
            );
        }
        let started = clock.elapsed();
        while placer.is_zoomed(hwnd) {
            if clock.elapsed() - started >= timing.restore_deadline {
                return finish(
                    trace,
                    failed(PlaceFailure::RestoreTimeout, None),
                    "restored=timeout",
                );
            }
            clock.sleep(timing.poll).await;
        }
        trace.push_str(&format!(
            " restored={}ms",
            (clock.elapsed() - started).as_millis()
        ));
    } else {
        trace.push_str(" restored=no");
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
    let expect_crossing =
        dpi != 0 && target_dpi != 0 && target_dpi != dpi && placer.per_monitor_aware(hwnd);

    let first = pass(placer, hwnd, want, before, clock, timing, false).await;
    match first {
        Pass::Denied => {
            trace.push_str(" pass1=denied");
            return denied(trace, frame_written);
        }
        Pass::Error(code) => {
            return finish(
                trace,
                failed(PlaceFailure::WriteRefused(code), None),
                &format!("pass1=error{code} why=write-refused-{code}"),
            );
        }
        Pass::Landed(_) => frame_written = true,
        Pass::Unmeasured => {}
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
    let mut correct_from = first_landed.unwrap_or(before);
    let watch = DpiWatch {
        placer,
        hwnd,
        dpi,
        clock,
        timing,
    };
    let crossing = watch
        .observe_crossing(correct_from, expect_crossing && responded, &mut trace)
        .await;
    let mut crossed = crossing != Crossing::None;
    match crossing {
        Crossing::Gone => return gone(trace),
        Crossing::Unreadable => return unreadable(trace),
        Crossing::Resized(frame) => correct_from = frame,
        Crossing::None | Crossing::Kept if first_hit => return verdict(trace, correct_from, true),
        Crossing::None | Crossing::Kept => {}
    }

    // Only a crossing first observed after a correction gets a second
    // correction. A crossing makes the target's own resize our new baseline.
    for name in ["correction", "correction2"] {
        let mut budget = timing;
        if crossed {
            budget.pass_deadline = timing.crossing_pass_deadline;
        }
        let correction = pass(
            placer,
            hwnd,
            want,
            correct_from,
            clock,
            budget,
            responded && !crossed,
        )
        .await;
        match correction {
            Pass::Denied => {
                trace.push_str(&format!(" {name}=denied"));
                return denied(trace, frame_written);
            }
            Pass::Unmeasured => {
                // Nothing was written. Any movement is the window's own.
                trace.push_str(&format!(" {name}=unreadable"));
                return unreadable(trace);
            }
            Pass::Error(code) => trace.push_str(&format!(" {name}=error{code}")),
            Pass::Landed(_) => frame_written = true,
        }
        let Some(landed) = correction.landed().or_else(|| placer.extended_frame(hwnd)) else {
            if matches!(correction, Pass::Landed(_)) {
                trace.push_str(&format!(" {name}=unreadable"));
            }
            return unreadable(trace);
        };
        // A minimum size can prevent an exact hit. After crossing, the
        // app's own resize also keeps its origin, so only movement since
        // that resize can be credited to this correction.
        let moved = if crossed {
            landed != correct_from
        } else {
            responded || landed != before
        };
        let arrived = frame_matches(landed, want) || (moved && origin_matches(landed, want));
        if matches!(correction, Pass::Landed(_)) {
            trace.push_str(&format!(" {name}={}", if arrived { "hit" } else { "miss" }));
        }
        if crossed || !expect_crossing || landed == correct_from {
            return verdict(trace, landed, arrived);
        }

        // A busy thread can process both queued writes before the DPI
        // flips. A kept frame can still be short by the border difference.
        match watch.observe_crossing(landed, true, &mut trace).await {
            Crossing::Gone => return gone(trace),
            Crossing::Unreadable => return unreadable(trace),
            Crossing::None => return verdict(trace, landed, arrived),
            Crossing::Kept if frame_matches(landed, want) => return verdict(trace, landed, true),
            Crossing::Kept => correct_from = landed,
            Crossing::Resized(frame) => correct_from = frame,
        }
        crossed = true;
    }
    unreachable!("a correction after an observed crossing always returns")
}

fn gone(trace: String) -> (PlaceOutcome, String) {
    finish(
        trace,
        PlaceOutcome::Failed {
            reason: PlaceFailure::TargetGone,
            landed: None,
        },
        "final=none why=window-gone",
    )
}

fn unreadable(trace: String) -> (PlaceOutcome, String) {
    finish(
        trace,
        PlaceOutcome::Failed {
            reason: PlaceFailure::FrameUnreadable,
            landed: None,
        },
        "final=none why=frame-unreadable",
    )
}

fn verdict(trace: String, frame: PxRect, arrived: bool) -> (PlaceOutcome, String) {
    let landed = frame.to_win_rect();
    if arrived {
        finish(
            trace,
            PlaceOutcome::Placed { landed },
            &format!("final={frame}"),
        )
    } else {
        finish(
            trace,
            PlaceOutcome::Failed {
                reason: PlaceFailure::DidNotLand,
                landed: Some(landed),
            },
            &format!("final={frame} why=did-not-land"),
        )
    }
}

#[derive(PartialEq, Eq)]
enum Crossing {
    None,
    Gone,
    Kept,
    Resized(PxRect),
    Unreadable,
}

/// Both passes observe changes relative to the DPI before the first write.
struct DpiWatch<'a, P, C> {
    placer: &'a P,
    hwnd: WindowId,
    dpi: u32,
    clock: &'a C,
    timing: PlacementTiming,
}

impl<P: Placer, C: PlacementClock> DpiWatch<'_, P, C> {
    /// Always check the current DPI. Wait for it to change only when a
    /// per-monitor-aware window moved toward a differently scaled monitor.
    async fn observe_crossing(&self, from: PxRect, wait: bool, trace: &mut String) -> Crossing {
        let Self {
            placer,
            hwnd,
            dpi,
            clock,
            timing,
        } = *self;
        let mut after = placer.window_dpi(hwnd);
        if wait && after == dpi {
            let started = clock.elapsed();
            while after == dpi && clock.elapsed() - started < timing.dpi_settle {
                clock.sleep(timing.poll).await;
                after = placer.window_dpi(hwnd);
            }
            if after == dpi {
                trace.push_str(" dpiflip=timeout");
            } else if after == 0 {
                trace.push_str(" dpiflip=unreadable");
            } else {
                trace.push_str(&format!(
                    " dpiflip={}ms",
                    (clock.elapsed() - started).as_millis()
                ));
            }
        }
        if after == 0 {
            return Crossing::Gone;
        }
        if dpi == 0 || after == dpi {
            return Crossing::None;
        }
        trace.push_str(&format!(" dpi={dpi}->{after}"));
        match self.await_change(from).await {
            Some(f) if f == from => {
                trace.push_str(" dpiwait=none");
                Crossing::Kept
            }
            Some(f) => {
                trace.push_str(" dpiwait=resized");
                Crossing::Resized(f)
            }
            None => {
                trace.push_str(" dpiwait=unreadable");
                Crossing::Unreadable
            }
        }
    }

    /// Unlike an ordinary pass, the window's own DPI layout can resize twice.
    /// Require three consecutive equal reads of the new frame. On timeout
    /// only the final read counts, even when it failed.
    async fn await_change(&self, from: PxRect) -> Option<PxRect> {
        let Self {
            placer,
            hwnd,
            clock,
            timing,
            ..
        } = *self;
        let started = clock.elapsed();
        let mut last = Some(from);
        let mut consecutive = 0;
        while clock.elapsed() - started < timing.dpi_settle {
            clock.sleep(timing.poll).await;
            let now = placer.extended_frame(hwnd);
            if now.is_none() || now == Some(from) {
                consecutive = 0;
            } else if now == last {
                consecutive += 1;
            } else {
                consecutive = 1;
            }
            last = now;
            if consecutive == 3 {
                break;
            }
        }
        last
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

    /// One window (`FakeWindow`), including restore and DPI changes: an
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
        /// Real writes from this index on fail with the given code.
        write_error: Option<(usize, u32)>,
        zoomed: bool,
        restore_postable: bool,
        restore_requested: bool,
        zoom_reads: u32,
        restored_frame: Option<PxRect>,
        beeps: u32,
        beep_ok: bool,
        touch_error: Option<u32>,
        pid: u32,
        class_name: String,
        dpi: u32,
        monitor_dpi: Option<u32>,
        dpi_reads: u32,
        gone_at_dpi_read: Option<u32>,
        // The first queued write can trigger a DPI change. The DPI
        // may lag the move, and the window's own resize may lag both.
        dpi_resize: Option<f64>,
        dpi_border: Option<Border>,
        dpi_flip_reads: u32,
        dpi_resize_delay_reads: u32,
        dpi_second_step_reads: Option<u32>,
        flip_countdown: u32,
        resize_countdown: u32,
        dpi_resized: bool,
        lag_reads_after_resize: Option<u32>,
        hang_after_writes: Option<usize>,
        applied: usize,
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
                restore_postable: true,
                restore_requested: false,
                zoom_reads: 0,
                restored_frame: None,
                beeps: 0,
                beep_ok: true,
                touch_error: None,
                pid: 200,
                class_name: "Notepad".into(),
                dpi: 96,
                monitor_dpi: None,
                dpi_reads: 0,
                gone_at_dpi_read: None,
                dpi_resize: None,
                dpi_border: None,
                dpi_flip_reads: 0,
                dpi_resize_delay_reads: 0,
                dpi_second_step_reads: None,
                flip_countdown: 0,
                resize_countdown: 0,
                dpi_resized: false,
                lag_reads_after_resize: None,
                hang_after_writes: None,
                applied: 0,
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

        pub fn maximized() -> FakeWindow {
            let frame = PxRect::new(0, 0, 1920, 1040);
            FakeWindow::new(frame).with(|w| {
                w.zoomed = true;
                w.border = Border(8, 8, 8, 8);
                w.outer = w.border.around(frame);
                w.restored_frame = Some(PxRect::new(100, 100, 900, 700));
            })
        }

        pub fn beeps(&self) -> u32 {
            self.0.borrow().beeps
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
            self.applied += 1;
            if self.hang_after_writes == Some(self.applied) {
                self.hung = true;
            }
            if self.applied == 1 && self.dpi_resize.is_some() {
                if self.dpi_flip_reads == 0 {
                    self.cross();
                } else {
                    self.flip_countdown = self.dpi_flip_reads;
                }
            }
        }

        fn advance_flip(&mut self) {
            self.flip_countdown -= 1;
            if self.flip_countdown == 0 {
                self.cross();
            }
        }

        fn cross(&mut self) {
            self.dpi = 144;
            self.resize_countdown = self.dpi_resize_delay_reads;
            if self.resize_countdown == 0 {
                self.resize();
            }
        }

        fn resize(&mut self) {
            self.dpi_resized = true;
            self.border = self.dpi_border.unwrap_or(self.border);
            let factor = self.dpi_resize.unwrap();
            let r = self.outer;
            self.outer.right = r.left + (f64::from(r.width()) * factor).round() as i32;
            self.outer.bottom = r.top + (f64::from(r.height()) * factor).round() as i32;
            self.resize_countdown = self.dpi_second_step_reads.take().unwrap_or(0);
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
                tool_window: false,
                topmost: false,
                framed: true,
                frame: w.frame_readable.then(|| w.border.inside(w.outer)),
            })
        }

        fn is_zoomed(&self, hwnd: WindowId) -> bool {
            assert_eq!(hwnd, HWND);
            let mut w = self.0.borrow_mut();
            if w.zoomed && w.restore_requested && !w.hung {
                w.zoom_reads += 1;
                if w.zoom_reads >= 2 {
                    let frame = w.restored_frame.unwrap_or_else(|| w.border.inside(w.outer));
                    w.zoomed = false;
                    w.border = Border(7, 0, 7, 7);
                    w.outer = w.border.around(frame);
                }
            }
            w.zoomed
        }

        fn restore_async(&self, hwnd: WindowId) -> bool {
            assert_eq!(hwnd, HWND);
            let mut w = self.0.borrow_mut();
            assert_eq!(w.touches, 1);
            w.restore_requested = w.restore_postable;
            w.restore_postable
        }

        fn beep(&self) -> bool {
            let mut w = self.0.borrow_mut();
            w.beeps += 1;
            w.beep_ok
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
            }
            if !w.queue.is_empty() && !w.hung && w.queue_reads > w.queue_lag {
                while !w.hung
                    && let Some(r) = w.queue.pop_front()
                {
                    w.apply(r);
                }
            } else if w.flip_countdown > 0 {
                w.advance_flip();
            } else if w.resize_countdown > 0 {
                w.resize_countdown -= 1;
                if w.resize_countdown == 0 {
                    w.resize();
                }
            }
            Some(w.border.inside(w.outer))
        }

        fn window_dpi(&self, _: WindowId) -> u32 {
            let mut w = self.0.borrow_mut();
            w.dpi_reads += 1;
            if w.gone_at_dpi_read == Some(w.dpi_reads) {
                w.exists = false;
            }
            if !w.exists {
                return 0;
            }
            if w.flip_countdown > 0 {
                w.advance_flip();
            }
            w.dpi
        }

        fn monitor_dpi(&self, _: PxRect) -> u32 {
            let w = self.0.borrow();
            w.monitor_dpi
                .unwrap_or(if w.dpi_resize.is_some() { 144 } else { w.dpi })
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
                if let Some(error) = w.touch_error {
                    return SetPos { ok: false, error };
                }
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
            if let Some((from, error)) = w.write_error
                && w.writes.len() >= from
            {
                return SetPos { ok: false, error };
            }
            let r = PxRect::new(x, y, x + width, y + height);
            w.writes.push(r);
            if w.queue.is_empty() {
                w.queue_reads = 0;
                w.queue_lag = if w.dpi_resized {
                    w.lag_reads_after_resize.unwrap_or(w.lag_reads)
                } else {
                    w.lag_reads
                };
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
        assert!(trace.contains("restored=no"), "{trace}");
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
        assert_eq!(w.beeps(), 0);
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
        assert!(!w.0.borrow().restore_requested);
        assert_eq!(w.beeps(), 1);
        assert!(trace.contains("beep=true"), "{trace}");
    }

    #[test]
    fn access_denied_on_the_real_write_is_the_elevated_case_too() {
        let w =
            FakeWindow::new(PxRect::new(100, 100, 900, 700)).with(|w| w.deny_writes_from = Some(0));
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, PlaceOutcome::Refused(PlaceRefusal::Elevated));
        assert!(w.writes().is_empty());
        assert_eq!(w.beeps(), 1);
        assert!(trace.contains("pass1=denied beep=true"), "{trace}");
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
    fn a_maximized_window_is_restored_then_measured_then_placed() {
        let w = FakeWindow::maximized();
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert_eq!(outcome, placed(LEFT_HALF));
        assert!(w.0.borrow().restore_requested);
        assert_eq!(w.touches(), 1);
        assert_eq!(w.writes(), [PxRect::new(-7, 0, 967, 1047)]);
        assert!(trace.contains("restored=15ms pass1=hit"), "{trace}");
        assert_eq!(clock.elapsed(), Duration::from_millis(45));
    }

    #[test]
    fn a_hung_restore_times_out_without_writing() {
        let w = FakeWindow::new(PxRect::new(0, 0, 1920, 1040)).with(|w| {
            w.zoomed = true;
            w.hung = true;
        });
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert_eq!(outcome, failed(PlaceFailure::RestoreTimeout, None));
        assert!(trace.contains("restored=timeout"), "{trace}");
        assert!(w.writes().is_empty());
        assert_eq!(clock.elapsed(), Duration::from_millis(510));
    }

    #[test]
    fn an_unpostable_restore_fails_at_once() {
        let w = FakeWindow::new(PxRect::new(0, 0, 1920, 1040)).with(|w| {
            w.zoomed = true;
            w.restore_postable = false;
        });
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert_eq!(outcome, failed(PlaceFailure::RestoreNotPosted, None));
        assert!(trace.contains("why=restore-not-posted"), "{trace}");
        assert_eq!(clock.elapsed(), Duration::ZERO);
        assert!(w.writes().is_empty());
    }

    #[test]
    fn denied_correction_after_unmeasured_pass_one_refuses_and_beeps_once() {
        let w = torn_first_pass().with(|w| w.deny_writes_from = Some(0));
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, PlaceOutcome::Refused(PlaceRefusal::Elevated));
        assert!(w.writes().is_empty());
        assert_eq!(w.beeps(), 1);
        assert!(
            trace.contains("pass1=unreadable correction=denied beep=true"),
            "{trace}"
        );
    }

    #[test]
    fn denied_correction_after_accepted_pass_one_leaves_the_beep_to_the_controller() {
        let w = normal().with(|w| {
            w.min_outer_top = Some(50);
            w.deny_writes_from = Some(1);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(
            outcome,
            failed(PlaceFailure::Elevated, Some(PxRect::new(0, 50, 960, 1090)))
        );
        assert_eq!(w.writes().len(), 1);
        assert_eq!(w.beeps(), 0);
        assert!(trace.contains("correction=denied why=elevated"), "{trace}");
    }

    #[test]
    fn an_unsounded_beep_is_traced_without_a_second_attempt() {
        let w = normal().with(|w| {
            w.denied_touch = true;
            w.beep_ok = false;
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, PlaceOutcome::Refused(PlaceRefusal::Elevated));
        assert_eq!(w.beeps(), 1);
        assert!(trace.contains("beep=false"), "{trace}");
    }

    #[test]
    fn both_touch_and_pass_one_trace_the_write_refusal_code() {
        for touch in [false, true] {
            let w = normal().with(|w| {
                if touch {
                    w.touch_error = Some(87)
                } else {
                    w.write_error = Some((0, 87))
                }
            });
            let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
            assert_eq!(outcome, failed(PlaceFailure::WriteRefused(87), None));
            assert!(trace.ends_with("why=write-refused-87"), "{trace}");
            assert_eq!(trace.contains("pass1=error87"), !touch);
        }
    }

    #[test]
    fn correction2_denied_after_two_writes_reports_the_short_frame_without_beeping() {
        let w = crossing(9, 0).with(|w| {
            w.lag_reads = 21;
            w.deny_writes_from = Some(2);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(
            outcome,
            failed(PlaceFailure::Elevated, Some(PxRect::new(2, 0, 958, 1038)))
        );
        assert_eq!(w.writes().len(), 2);
        assert_eq!(w.beeps(), 0);
        assert!(trace.contains("correction2=denied why=elevated"), "{trace}");
    }

    #[test]
    fn correction2_denial_counts_an_accepted_correction_even_when_pass_one_wrote_nothing() {
        let w = torn_first_pass().with(|w| {
            w.dpi_resize = Some(1.5);
            w.dpi_border = Some(Border(9, 0, 9, 9));
            w.deny_writes_from = Some(1);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(
            outcome,
            failed(PlaceFailure::Elevated, Some(PxRect::new(2, 0, 1445, 1562)))
        );
        assert_eq!(w.writes().len(), 1);
        assert_eq!(w.beeps(), 0);
        assert!(
            trace.contains(
                "pass1=unreadable correction=hit dpi=96->144 dpiwait=none correction2=denied"
            ),
            "{trace}"
        );
    }

    fn normal() -> FakeWindow {
        FakeWindow::new(PxRect::new(100, 100, 900, 700))
    }

    fn torn_first_pass() -> FakeWindow {
        normal().with(|w| {
            let a = PxRect::new(-7, 0, 1307, 1147);
            let b = PxRect::new(-7, 0, 1407, 1247);
            w.tear_before_writes = true;
            w.tears.extend([a, b, a, b, a, b]);
        })
    }

    fn crossing(border: i32, delay: u32) -> FakeWindow {
        normal().with(|w| {
            w.dpi_resize = Some(1.5);
            w.dpi_border = Some(Border(border, 0, border, border));
            w.dpi_resize_delay_reads = delay;
        })
    }

    #[cfg(test)]
    const RIGHT: PxRect = PxRect::new(1920, 0, 3360, 1560);

    #[cfg(test)]
    fn check_stable(
        w: &FakeWindow,
        want: PxRect,
        expected: PlaceOutcome,
        tokens: &[&str],
    ) -> Duration {
        let clock = FakeClock::default();
        let result = place(w, want, &clock);
        let elapsed = clock.elapsed();
        assert_eq!(result.0, expected, "{}", result.1);
        for token in tokens {
            assert!(
                result.1.contains(token),
                "{token} missing from {}",
                result.1
            );
        }
        expect_frame_stays(&result, w, want, &clock);
        elapsed
    }

    #[test]
    fn a_crossing_remeasures_the_new_border() {
        let w = crossing(10, 0);
        let clock = FakeClock::default();
        let result = place(&w, RIGHT, &clock);
        assert_eq!(result.0, placed(RIGHT));
        assert_eq!(w.frame(), RIGHT);
        assert_eq!(w.writes().len(), 2);
        assert_eq!(w.writes()[1], PxRect::new(1910, 0, 3370, 1570));
        assert!(
            result
                .1
                .contains("pass1=miss dpi=96->144 dpiwait=none correction=hit"),
            "{result:?}"
        );
        expect_frame_stays(&result, &w, RIGHT, &clock);
    }

    #[test]
    fn a_late_resize_after_a_miss_settles_before_the_correction() {
        let w = crossing(9, 4).with(|w| w.min_outer_width = Some(1214));
        let minimum = PxRect::new(0, 0, 1196, 1040);
        check_stable(
            &w,
            LEFT_HALF,
            placed(minimum),
            &["pass1=miss dpi=96->144 dpiwait=resized correction=hit"],
        );
        assert_eq!(w.frame(), minimum);
    }

    #[test]
    fn a_late_resize_after_a_hit_needs_correction_too() {
        let w = crossing(10, 4);
        let clock = FakeClock::default();
        let result = place(&w, RIGHT, &clock);
        assert_eq!(result.0, placed(RIGHT));
        assert!(
            result
                .1
                .contains("pass1=hit dpi=96->144 dpiwait=resized correction=hit"),
            "{result:?}"
        );
        assert_eq!(w.writes().len(), 2);
        for _ in 0..10 {
            w.extended_frame(HWND);
        }
        assert_eq!(w.frame(), RIGHT);
        expect_frame_stays(&result, &w, RIGHT, &clock);
    }

    #[test]
    fn a_two_step_resize_still_lands_on_target() {
        // With 3 reads the second step tears the correction's measurement.
        // Settling after only 2 lets that step land *after* our write.
        for reads in [2, 3] {
            let w = crossing(9, 4).with(|w| w.dpi_second_step_reads = Some(reads));
            check_stable(
                &w,
                LEFT_HALF,
                placed(LEFT_HALF),
                &["pass1=hit", "dpiwait=resized", "final=[0,0,960,1040]"],
            );
            assert_eq!(w.frame(), LEFT_HALF);
        }
    }

    #[test]
    fn a_crossing_that_keeps_its_frame_gets_one_bounded_wait() {
        let w = normal().with(|w| w.dpi_resize = Some(1.0));
        let clock = FakeClock::default();
        let result = place(&w, LEFT_HALF, &clock);
        assert_eq!(result.0, placed(LEFT_HALF));
        assert!(result.1.contains("dpiwait=none"), "{result:?}");
        assert_eq!(w.writes().len(), 1);
        assert_eq!(clock.elapsed(), Duration::from_millis(330));
        expect_frame_stays(&result, &w, LEFT_HALF, &clock);
    }

    #[test]
    fn a_dpi_flip_after_pass_one_settled_is_observed() {
        let w = crossing(9, 3).with(|w| w.dpi_flip_reads = 3);
        check_stable(
            &w,
            LEFT_HALF,
            placed(LEFT_HALF),
            &[
                "dpiflip=15ms dpi=96->144 dpiwait=resized",
                "final=[0,0,960,1040]",
            ],
        );
    }

    #[test]
    fn a_slow_correction_after_crossing_has_longer_than_a_normal_pass() {
        let w = crossing(9, 4).with(|w| w.lag_reads_after_resize = Some(20));
        let elapsed = check_stable(
            &w,
            LEFT_HALF,
            placed(LEFT_HALF),
            &["correction=hit final=[0,0,960,1040]"],
        );
        assert!(elapsed > timing().pass_deadline);
    }

    #[test]
    fn a_busy_window_can_cross_only_after_the_correction_moves_it() {
        for busy in [21, 30] {
            let w = crossing(10, 3).with(|w| {
                w.lag_reads = busy;
                w.dpi_flip_reads = 3;
                w.lag_reads_after_resize = Some(17);
            });
            check_stable(
                &w,
                RIGHT,
                placed(RIGHT),
                &[
                    "pass1=miss",
                    "dpi=96->144",
                    "correction2=hit final=[1920,0,3360,1560]",
                ],
            );
        }
    }

    #[test]
    fn a_late_chrome_crossing_keeps_a_frame_four_pixels_short_and_needs_correction2() {
        // Both queued writes land before the DPI read. The second write
        // still assumed a 7px border, but the new border is 9px.
        let w = crossing(9, 0).with(|w| w.lag_reads = 21);
        let clock = FakeClock::default();
        let result = place(&w, LEFT_HALF, &clock);
        assert_eq!(result.0, placed(LEFT_HALF));
        assert!(!result.1.contains("dpiflip="), "{result:?}");
        assert!(
            result
                .1
                .contains("dpi=96->144 dpiwait=none correction2=hit"),
            "{result:?}"
        );
        assert_eq!(w.writes().len(), 3);
        assert_eq!(w.frame(), LEFT_HALF);
        expect_frame_stays(&result, &w, LEFT_HALF, &clock);
    }

    #[test]
    fn a_late_crossing_that_keeps_the_exact_frame_needs_no_correction2() {
        let w = normal().with(|w| {
            w.dpi_resize = Some(1.0);
            w.lag_reads = 21;
        });
        let clock = FakeClock::default();
        let result = place(&w, LEFT_HALF, &clock);
        assert_eq!(result.0, placed(LEFT_HALF));
        assert!(result.1.contains("dpi=96->144 dpiwait=none"), "{result:?}");
        assert!(!result.1.contains("correction2="), "{result:?}");
        assert_eq!(w.writes().len(), 2);
        expect_frame_stays(&result, &w, LEFT_HALF, &clock);
    }

    #[test]
    fn a_second_correction_that_never_lands_fails() {
        let w = crossing(9, 3).with(|w| {
            w.lag_reads = 21;
            w.dpi_flip_reads = 3;
            w.hang_after_writes = Some(2);
        });
        check_stable(
            &w,
            LEFT_HALF,
            failed(
                PlaceFailure::DidNotLand,
                Some(PxRect::new(2, 0, 1445, 1562)),
            ),
            &["dpiwait=resized correction2=miss"],
        );
    }

    #[test]
    fn a_prediction_that_never_comes_costs_one_wait_after_the_moving_pass() {
        for lag in [0, 21] {
            let w = normal().with(|w| {
                w.monitor_dpi = Some(144);
                w.lag_reads = lag;
            });
            let clock = FakeClock::default();
            let result = place(&w, LEFT_HALF, &clock);
            assert_eq!(result.0, placed(LEFT_HALF));
            let pass = if lag == 0 { "pass1" } else { "correction" };
            assert!(
                result.1.contains(&format!("{pass}=hit dpiflip=timeout")),
                "{result:?}"
            );
            assert!(!result.1.contains(" dpi="), "{result:?}");
            assert!(!result.1.contains("correction2="), "{result:?}");
            assert_eq!(
                clock.elapsed(),
                Duration::from_millis(if lag == 0 { 330 } else { 630 })
            );
            expect_frame_stays(&result, &w, LEFT_HALF, &clock);
        }
    }

    #[test]
    fn an_unchanged_correction_never_repeats_the_wait_for_pass_one_movement() {
        let w = normal().with(|w| {
            w.monitor_dpi = Some(144);
            w.min_outer_width = Some(1214);
        });
        let elapsed = check_stable(
            &w,
            LEFT_HALF,
            placed(PxRect::new(0, 0, 1200, 1040)),
            &["pass1=miss dpiflip=timeout correction=hit final="],
        );
        assert_eq!(elapsed, Duration::from_millis(360));
    }

    #[test]
    fn gone_on_the_first_dpi_read_after_pass_one_or_during_either_flip_wait() {
        for (read, lag) in [(2, 0), (3, 0), (4, 21)] {
            let w = normal().with(|w| {
                if read > 2 {
                    w.monitor_dpi = Some(144);
                }
                w.lag_reads = lag;
                w.gone_at_dpi_read = Some(read);
            });
            let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
            assert_eq!(outcome, failed(PlaceFailure::TargetGone, None), "{trace}");
            assert!(trace.contains("final=none why=window-gone"), "{trace}");
            assert_eq!(trace.contains("dpiflip=unreadable"), read > 2, "{trace}");
            assert_eq!(trace.contains("correction=hit"), lag == 21, "{trace}");
        }
    }

    #[test]
    fn busy_on_the_same_display_gets_no_late_wait() {
        let w = normal().with(|w| w.lag_reads = 21);
        let clock = FakeClock::default();
        let result = place(&w, LEFT_HALF, &clock);
        assert_eq!(result.0, placed(LEFT_HALF));
        assert!(result.1.contains("pass1=miss"), "{result:?}");
        assert!(!result.1.contains("dpiflip="), "{result:?}");
        assert!(clock.elapsed() <= timing().pass_deadline + 2 * timing().poll);
        expect_frame_stays(&result, &w, LEFT_HALF, &clock);
    }

    #[test]
    fn unaware_or_unknown_dpi_predicts_no_crossing() {
        for (dpi, monitor, aware) in [
            (96, 144, false),
            (96, 192, false),
            (96, 0, true),
            (0, 192, true),
        ] {
            let w = normal().with(|w| {
                w.dpi = dpi;
                w.monitor_dpi = Some(monitor);
                w.per_monitor_aware = aware;
            });
            let clock = FakeClock::default();
            let (outcome, trace) = place(&w, LEFT_HALF, &clock);
            // Unknown at prediction time, then zero again after the write:
            // GetDpiForWindow now says the window has gone.
            let expected = if dpi == 0 {
                failed(PlaceFailure::TargetGone, None)
            } else {
                placed(LEFT_HALF)
            };
            assert_eq!(outcome, expected, "{trace}");
            assert!(!trace.contains("dpiflip="), "{trace}");
            assert!(!trace.contains(" dpi="), "{trace}");
            assert!(clock.elapsed() <= 2 * timing().poll);
        }
    }

    #[test]
    fn a_hung_window_gets_no_predicted_crossing_wait() {
        let w = normal().with(|w| {
            w.hung = true;
            w.monitor_dpi = Some(144);
        });
        let clock = FakeClock::default();
        let (outcome, trace) = place(&w, LEFT_HALF, &clock);
        assert_eq!(
            outcome,
            failed(
                PlaceFailure::DidNotLand,
                Some(PxRect::new(100, 100, 900, 700))
            )
        );
        assert!(!trace.contains("dpiflip="), "{trace}");
        assert_eq!(clock.elapsed(), Duration::from_millis(600));
    }

    #[test]
    fn after_a_crossing_only_the_corrections_own_write_can_settle_it() {
        let w = crossing(9, 0).with(|w| {
            w.dpi_resize = Some(1.25);
            w.lag_reads = 3;
        });
        check_stable(&w, LEFT_HALF, placed(LEFT_HALF), &["final=[0,0,960,1040]"]);
    }

    #[test]
    fn a_correction_that_never_lands_after_an_immediate_or_late_resize_fails() {
        for delay in [0, 4] {
            let w = crossing(9, delay).with(|w| w.hang_after_writes = Some(1));
            let elapsed = check_stable(
                &w,
                LEFT_HALF,
                failed(
                    PlaceFailure::DidNotLand,
                    Some(PxRect::new(2, 0, 1445, 1562)),
                ),
                &[
                    "correction=miss",
                    if delay == 0 {
                        "pass1=miss"
                    } else {
                        "pass1=hit dpi=96->144 dpiwait=resized"
                    },
                ],
            );
            // The correction polls to the 800ms deadline, crossing it at 810ms.
            assert_eq!(
                elapsed,
                Duration::from_millis(if delay == 0 { 1140 } else { 915 })
            );
        }
    }

    #[test]
    fn gone_during_resize_cannot_leave_a_stale_hit() {
        let w = normal().with(|w| {
            w.dpi_resize = Some(1.5);
            w.dpi_resize_delay_reads = 50;
            w.gone_after_reads = Some(6);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, failed(PlaceFailure::FrameUnreadable, None));
        assert!(
            trace.contains("pass1=hit dpi=96->144 dpiwait=unreadable"),
            "{trace}"
        );
    }

    #[test]
    fn an_unmeasured_correction_after_crossing_cannot_claim_the_windows_resize() {
        let w = crossing(9, 4).with(|w| {
            let a = PxRect::new(-7, 0, 1500, 1600);
            let b = PxRect::new(-7, 0, 1600, 1700);
            w.tears.extend([a, b, a, b, a, b]);
        });
        let (outcome, trace) = place(&w, LEFT_HALF, &FakeClock::default());
        assert_eq!(outcome, failed(PlaceFailure::FrameUnreadable, None));
        assert!(
            trace.contains("dpiwait=resized correction=unreadable final=none why=frame-unreadable"),
            "{trace}"
        );
        assert_eq!(w.writes().len(), 1);
    }

    /// Scripted paths shared with the application delivery tests.
    pub fn every_path() -> Vec<(&'static str, FakeWindow)> {
        let w = normal;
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
            ("placed", w().with(|w| w.zoomed = true)),
            ("placed", w().with(|w| w.monitor_dpi = Some(192))),
            ("failed target-gone", w().with(|w| w.exists = false)),
            ("failed target-changed", w().with(|w| w.pid = 300)),
            (
                "failed frame-unreadable",
                w().with(|w| w.frame_readable = false),
            ),
            ("failed did-not-land", w().with(|w| w.hung = true)),
            (
                "failed write-refused-87",
                w().with(|w| w.write_error = Some((0, 87))),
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
                torn_first_pass().with(|w| w.deny_writes_from = Some(0)),
            ),
            (
                "failed target-gone",
                w().with(|w| w.gone_after_reads = Some(3)),
            ),
            (
                "failed write-refused-87",
                w().with(|w| w.touch_error = Some(87)),
            ),
            (
                "failed restore-not-posted",
                FakeWindow::maximized().with(|w| w.restore_postable = false),
            ),
            (
                "failed restore-timeout",
                FakeWindow::maximized().with(|w| w.hung = true),
            ),
            ("placed", torn_first_pass()),
            (
                "failed did-not-land",
                w().with(|w| {
                    w.min_outer_top = Some(50);
                    w.write_error = Some((1, 87));
                }),
            ),
            ("placed", w().with(|w| w.dpi_resize = Some(1.0))),
            ("placed", crossing(9, 4)),
            ("placed", crossing(9, 0).with(|w| w.lag_reads = 21)),
            (
                "placed",
                w().with(|w| {
                    w.dpi_resize = Some(1.0);
                    w.lag_reads = 21;
                }),
            ),
            (
                "placed",
                w().with(|w| {
                    w.monitor_dpi = Some(144);
                    w.lag_reads = 21;
                }),
            ),
            (
                "failed target-gone",
                w().with(|w| {
                    w.monitor_dpi = Some(144);
                    w.lag_reads = 21;
                    w.gone_at_dpi_read = Some(4);
                }),
            ),
            (
                "failed frame-unreadable",
                crossing(9, 50).with(|w| w.gone_after_reads = Some(6)),
            ),
            (
                "failed frame-unreadable",
                crossing(9, 50).with(|w| {
                    w.lag_reads = 21;
                    w.dpi_flip_reads = 3;
                    w.gone_after_reads = Some(27);
                }),
            ),
            (
                "failed frame-unreadable",
                w().with(|w| {
                    w.min_outer_top = Some(50);
                    w.gone_after_reads = Some(5);
                }),
            ),
            (
                "failed elevated",
                crossing(9, 0).with(|w| {
                    w.lag_reads = 21;
                    w.deny_writes_from = Some(2);
                }),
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
            assert_eq!(label, case, "{trace}");
            assert_eq!(
                w.beeps(),
                u32::from(matches!(outcome, PlaceOutcome::Refused(_))),
                "{trace}"
            );
            assert!(trace.starts_with("target=[0,0,960,1040] "), "{trace}");
        }
    }
}

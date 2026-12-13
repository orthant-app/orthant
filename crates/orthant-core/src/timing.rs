//! Timing from the summon press to the first paint and presentation.
//! A draw inside open_window paints without presenting, so the first
//! submission stamp waits for a later draw that presents in the same update.

use crate::session::{DisplayId, SessionId};
use std::sync::OnceLock;
use std::time::Instant;

static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Starts the clock every stamp is read on. Called once at start-up, before
/// any press can arrive.
pub fn init() {
    let _ = EPOCH.get_or_init(Instant::now);
}

fn epoch() -> Instant {
    *EPOCH.get_or_init(Instant::now)
}

/// Nanoseconds since [`init`], on the monotonic clock presses are stamped on.
pub fn now_ns() -> u64 {
    ns_of(Instant::now())
}

fn ns_of(at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(epoch()).as_nanos()).unwrap_or(u64::MAX)
}

/// When the summon's press happened: the Carbon handler's entry on macOS,
/// `GetMessageTime` on Windows (the `Instant` a `NativeEvent` carries).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub ns: u64,
}

impl Press {
    pub fn at(at: Instant) -> Press {
        Press { ns: ns_of(at) }
    }

    pub fn now() -> Press {
        Press { ns: now_ns() }
    }

    /// Milliseconds from the press to `ns`; 0 for a stamp read before it.
    pub fn ms_to(&self, ns: u64) -> f64 {
        ns.saturating_sub(self.ns) as f64 / 1_000_000.0
    }
}

/// Orthant's millisecond format (`Ms` in `windows_overlay_set.cpp`): one decimal.
pub fn format_ms(ms: f64) -> String {
    format!("{ms:.1}")
}

/// The `cpu-frame` line's event text.
pub fn first_frame_line(ms: f64, active: bool, display: DisplayId) -> String {
    format!(
        "summon -> first frame: {} ms (active {}, display {display})",
        format_ms(ms),
        u8::from(active)
    )
}

/// The `submitted` line's event text.
pub fn presented_line(ms: f64, active: bool, display: DisplayId) -> String {
    format!(
        "summon -> presented: {} ms (active {}, display {display})",
        format_ms(ms),
        u8::from(active)
    )
}

/// The fact behind a `submitted` stamp: which paint armed it.
pub fn submitted_fields(
    session: SessionId,
    display: DisplayId,
    provenance: (u32, bool),
) -> Vec<(&'static str, String)> {
    vec![
        ("id", session.to_string()),
        ("display", display.to_string()),
        ("paint", provenance.0.to_string()),
        ("first-paint-in-open-window", provenance.1.to_string()),
    ]
}

/// What a panel's paint closure must do after a paint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PaintStep {
    /// Log `cpu-frame`, this many ms after the press: the panel's first paint.
    pub cpu_frame_ms: Option<f64>,
    /// Register the `window.defer` that stamps `submitted`.
    pub arm_submitted: bool,
    /// Ask for another draw (deferred, once the current one has finished):
    /// this paint was `open_window`'s, which GPUI presents without painting.
    pub request_draw: bool,
}

/// One panel's stamps, for one session.
#[derive(Clone, Debug)]
pub struct PanelStamps {
    press: Press,
    /// The panel's display, and whether it was the active panel at the
    /// summon: what its lines say, whatever the pointer has done since.
    display: DisplayId,
    active: bool,
    paints: u32,
    cpu_frame: Option<u64>,
    submitted: Option<u64>,
    armed: bool,
    draw_requested: bool,
    first_in_open_window: bool,
    armed_by: u32,
}

impl PanelStamps {
    pub fn new(press: Press) -> PanelStamps {
        PanelStamps::for_panel(press, DisplayId(0), false)
    }

    /// The stamps of the panel on `display`, active at the summon or not.
    pub fn for_panel(press: Press, display: DisplayId, active: bool) -> PanelStamps {
        PanelStamps {
            press,
            display,
            active,
            paints: 0,
            cpu_frame: None,
            submitted: None,
            armed: false,
            draw_requested: false,
            first_in_open_window: false,
            armed_by: 0,
        }
    }

    /// The `cpu-frame` line for `ms`, naming the panel as it was at the summon
    /// (`active 1` for the panel under the pointer then), as Orthant's
    /// payload fixes `active` per summon.
    pub fn first_frame_line(&self, ms: f64) -> String {
        first_frame_line(ms, self.active, self.display)
    }

    /// The `submitted` line for `ms`, as [`first_frame_line`](Self::first_frame_line).
    pub fn presented_line(&self, ms: f64) -> String {
        presented_line(ms, self.active, self.display)
    }

    /// How many times this panel has painted.
    pub fn paints(&self) -> u32 {
        self.paints
    }

    /// Which paint, counted from 1, armed the `submitted` stamp (0 for none
    /// yet), and whether the first paint was `open_window`'s: the facts
    /// behind the order the stamps rely on.
    pub fn provenance(&self) -> (u32, bool) {
        (self.armed_by, self.first_in_open_window)
    }

    /// A paint finished at `now`. `in_open_window` is true for the draw
    /// `open_window` makes itself, which is not presented in its own update.
    pub fn on_paint(&mut self, now: u64, in_open_window: bool) -> PaintStep {
        self.paints += 1;
        let mut step = PaintStep::default();
        if self.cpu_frame.is_none() {
            self.cpu_frame = Some(now);
            self.first_in_open_window = in_open_window;
            step.cpu_frame_ms = Some(self.press.ms_to(now));
        }
        if self.submitted.is_some() || self.armed {
            return step;
        }
        if in_open_window {
            step.request_draw = !self.draw_requested;
            self.draw_requested = true;
        } else {
            self.armed = true;
            self.armed_by = self.paints;
            step.arm_submitted = true;
        }
        step
    }

    /// The deferred callback armed by a paint ran at `now`, after `present`:
    /// the `submitted` stamp, once.
    pub fn on_flushed(&mut self, now: u64) -> Option<f64> {
        if !self.armed || self.submitted.is_some() {
            return None;
        }
        self.armed = false;
        self.submitted = Some(now);
        Some(self.press.ms_to(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn stamps_are_milliseconds_from_the_press() {
        let p = Press { ns: 5 * MS };
        assert_eq!(p.ms_to(17 * MS + 250_000), 12.25);
        assert_eq!(p.ms_to(MS), 0.0, "a stamp before the press is not negative");
        init();
        let a = Press::now();
        let b = Press::at(Instant::now());
        assert!(b.ns >= a.ns);
    }

    #[test]
    fn frame_times_show_display_and_active_state() {
        assert_eq!(
            first_frame_line(12.25, true, DisplayId(3)),
            "summon -> first frame: 12.2 ms (active 1, display 3)"
        );
        assert_eq!(
            presented_line(40.0, false, DisplayId(1)),
            "summon -> presented: 40.0 ms (active 0, display 1)"
        );
        assert_eq!(format_ms(0.04), "0.0");
        assert_eq!(format_ms(99.96), "100.0");
    }

    #[test]
    fn open_window_paint_stamps_cpu_frame_and_asks_for_a_presented_draw() {
        let mut s = PanelStamps::new(Press { ns: 0 });
        // The draw inside open_window: cpu-frame, no submitted, one more draw.
        let first = s.on_paint(20 * MS, true);
        assert_eq!(
            first,
            PaintStep {
                cpu_frame_ms: Some(20.0),
                arm_submitted: false,
                request_draw: true
            }
        );
        // Its defer would flush before any present: there is none armed.
        assert_eq!(s.on_flushed(21 * MS), None);
        // The frame request's draw, presented in the same update: armed.
        let second = s.on_paint(30 * MS, false);
        assert_eq!(
            second,
            PaintStep {
                cpu_frame_ms: None,
                arm_submitted: true,
                request_draw: false
            }
        );
        assert_eq!(s.on_flushed(33 * MS), Some(33.0));
        assert_eq!(s.provenance(), (2, true));
        // Later paints stamp nothing.
        assert_eq!(s.on_paint(40 * MS, false), PaintStep::default());
        assert_eq!(s.on_flushed(41 * MS), None);
        assert_eq!(s.paints(), 3);
    }

    #[test]
    fn a_first_paint_from_a_frame_request_arms_at_once() {
        let mut s = PanelStamps::new(Press { ns: 10 * MS });
        let step = s.on_paint(25 * MS, false);
        assert_eq!(
            step,
            PaintStep {
                cpu_frame_ms: Some(15.0),
                arm_submitted: true,
                request_draw: false
            }
        );
        assert_eq!(s.on_flushed(26 * MS), Some(16.0));
        assert_eq!(s.provenance(), (1, false));
    }

    #[test]
    fn the_lines_name_the_panel_as_it_was_at_the_summon() {
        // The pointer may have moved to another display before the stamp: the
        // active panel's lines still say active 1, and the others' active 0.
        let was_active = PanelStamps::for_panel(Press { ns: 0 }, DisplayId(3), true);
        assert_eq!(
            was_active.first_frame_line(12.0),
            "summon -> first frame: 12.0 ms (active 1, display 3)"
        );
        assert_eq!(
            was_active.presented_line(20.0),
            "summon -> presented: 20.0 ms (active 1, display 3)"
        );
        let other = PanelStamps::for_panel(Press { ns: 0 }, DisplayId(1), false);
        assert_eq!(
            other.first_frame_line(12.0),
            "summon -> first frame: 12.0 ms (active 0, display 1)"
        );
    }

    #[test]
    fn a_second_open_window_paint_asks_for_one_draw_only() {
        // Two paints before any frame request (a re-layout inside the summon):
        // one extra draw is enough.
        let mut s = PanelStamps::new(Press { ns: 0 });
        assert!(s.on_paint(MS, true).request_draw);
        assert_eq!(s.on_paint(2 * MS, true), PaintStep::default());
        assert!(s.on_paint(3 * MS, false).arm_submitted);
    }
}

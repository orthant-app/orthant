//! The host parks one hidden panel per monitor between summons. A change
//! in display topology, work area or DPI invalidates the parked set.

use crate::log::Sink;
use crate::platform::Rect;
use crate::session::DisplayId;

/// What a parked panel was placed for: its monitor (`HMONITOR`), that
/// monitor's work area in physical pixels (x, y, width, height) and its DPI.
/// Equal keys identify a possible reuse, not the HWND's current placement:
/// the host also reads back its actual window rect and DPI before showing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub monitor: isize,
    pub work_area: (i32, i32, i32, i32),
    pub dpi: u32,
}

impl Key {
    /// The key of a monitor as `dpi::monitors` reads it: its handle, its work
    /// area (whole physical pixels, as `dpi::place` gives them to Windows) and
    /// its effective DPI.
    pub fn of(monitor: isize, work: Rect, dpi: u32) -> Key {
        Key {
            monitor,
            work_area: (work.x as i32, work.y as i32, work.w as i32, work.h as i32),
            dpi,
        }
    }

    /// Whether the saved placement disagrees with the HWND read back now.
    pub fn mismatch(&self, frame: Option<Rect>, dpi: u32) -> Option<Rebuild> {
        if dpi == 0 || dpi != self.dpi {
            return Some(Rebuild::Dpi);
        }
        let (x, y, w, h) = self.work_area;
        let expected = Rect {
            x: x.into(),
            y: y.into(),
            w: w.into(),
            h: h.into(),
        };
        (frame != Some(expected)).then_some(Rebuild::Monitors)
    }
}

/// Why a summon drained the pool before opening its panels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rebuild {
    /// A monitor came or went, a work area moved, or a monitor has a new handle.
    Monitors,
    /// A monitor still attached has another scale (its work area may have
    /// moved with it: the taskbar scales).
    Dpi,
}

impl Rebuild {
    /// The `reason=` of `resident: rebuilt`.
    pub fn reason(self) -> &'static str {
        match self {
            Rebuild::Monitors => "monitors",
            Rebuild::Dpi => "dpi",
        }
    }
}

/// The parked panels, each under the key it was placed for.
pub struct Pool<P> {
    parked: Vec<(Key, P)>,
    /// The full set at the previous open, including panels currently taken.
    monitors: Option<Vec<Key>>,
    /// Kept through a change and restoration, consumed only by `prepare`.
    pending: Option<Rebuild>,
}

impl<P> Default for Pool<P> {
    fn default() -> Self {
        Pool {
            parked: Vec::new(),
            monitors: None,
            pending: None,
        }
    }
}

impl<P> Pool<P> {
    /// A parked panel placed for exactly `key`, which leaves the pool.
    pub fn take(&mut self, key: &Key) -> Option<P> {
        let at = self.parked.iter().position(|(k, _)| k == key)?;
        Some(self.parked.remove(at).1)
    }

    /// Keeps `panel`, hidden, for a later summon on `key`'s monitor.
    pub fn park(&mut self, key: Key, panel: P) {
        self.parked.push((key, panel));
    }

    /// Every parked panel, in the order they were parked; the pool is empty after.
    pub fn drain(&mut self) -> Vec<P> {
        self.parked.drain(..).map(|(_, p)| p).collect()
    }

    /// Starts a summon against the full monitor set and returns any panels
    /// that must be rebuilt. The host logs and closes them inside that summon.
    pub fn prepare(&mut self, now: &[Key]) -> Option<(Rebuild, Vec<P>)> {
        let changed = self.monitors.as_ref().and_then(|previous| {
            if now
                .iter()
                .any(|n| !previous.iter().any(|p| p.monitor == n.monitor))
            {
                Some(Rebuild::Monitors)
            } else {
                stale_keys(previous.iter(), now)
            }
        });
        let why = match (self.pending.take(), changed) {
            (Some(Rebuild::Monitors), _) | (_, Some(Rebuild::Monitors)) => Some(Rebuild::Monitors),
            (Some(Rebuild::Dpi), _) | (_, Some(Rebuild::Dpi)) => Some(Rebuild::Dpi),
            _ => None,
        };
        self.monitors = Some(now.to_vec());
        why.map(|why| (why, self.drain()))
    }

    /// A display notice is remembered until the next summon.
    pub fn invalidate(&mut self, why: Rebuild) {
        if self.monitors.is_some() && self.pending != Some(Rebuild::Monitors) {
            self.pending = Some(why);
        }
    }

    /// How many panels are parked.
    pub fn len(&self) -> usize {
        self.parked.len()
    }

    /// Whether no panel is parked.
    pub fn is_empty(&self) -> bool {
        self.parked.is_empty()
    }

    /// Whether the monitors `now` still hold every parked panel's key: None
    /// when they do (a monitor added since needs a new panel, and leaves the
    /// parked ones as they were), else why not. A parked key whose monitor is
    /// still attached at another DPI is a scale change; any other parked key
    /// missing from `now` (its monitor gone, renamed, or its work area moved
    /// at the same scale) is a change of monitors, which outranks it. This is
    /// the parked-key subset check; a host uses `prepare` for full-set and
    /// pending-notice invalidation before taking any panel.
    pub fn stale(&self, now: &[Key]) -> Option<Rebuild> {
        stale_keys(self.parked.iter().map(|(key, _)| key), now)
    }
}

fn stale_keys<'a>(before: impl Iterator<Item = &'a Key>, now: &[Key]) -> Option<Rebuild> {
    let mut why = None;
    for key in before {
        if now.contains(key) {
            continue;
        }
        if now
            .iter()
            .any(|n| n.monitor == key.monitor && n.dpi != key.dpi)
        {
            why.get_or_insert(Rebuild::Dpi);
        } else {
            return Some(Rebuild::Monitors);
        }
    }
    why
}

/// `resident: reused monitor=<n>`: a parked panel was shown again on display `n`.
pub fn log_reused(sink: &mut dyn Sink, display: DisplayId) {
    sink.line("resident: reused", &[("monitor", display.to_string())]);
}

/// `resident: created monitor=<n>`: no parked panel fitted display `n`, so one was opened.
pub fn log_created(sink: &mut dyn Sink, display: DisplayId) {
    sink.line("resident: created", &[("monitor", display.to_string())]);
}

/// `resident: rebuilt reason=<monitors|dpi>`: the pool was drained.
pub fn log_rebuilt(sink: &mut dyn Sink, why: Rebuild) {
    sink.line("resident: rebuilt", &[("reason", why.reason().into())]);
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Key = Key {
        monitor: 0x1001,
        work_area: (0, 0, 2560, 1392),
        dpi: 96,
    };
    const B: Key = Key {
        monitor: 0x2002,
        work_area: (2560, 0, 2294, 1392),
        dpi: 192,
    };

    #[test]
    fn take_returns_a_parked_panel_for_an_equal_key() {
        let mut pool = Pool::default();
        pool.park(A, "a");
        pool.park(B, "b");
        assert_eq!(pool.take(&B), Some("b"));
        assert_eq!(pool.take(&B), None, "taken once");
        // An equal key built afresh, not the same value: equality, not identity.
        let again = Key::of(
            0x1001,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 2560.0,
                h: 1392.0,
            },
            96,
        );
        assert_eq!(pool.take(&again), Some("a"));
        assert!(pool.is_empty());
    }

    #[test]
    fn take_refuses_another_dpi_work_area_or_monitor() {
        let mut pool = Pool::default();
        pool.park(A, "a");
        assert_eq!(pool.take(&Key { dpi: 144, ..A }), None, "another DPI");
        assert_eq!(
            pool.take(&Key {
                work_area: (0, 0, 2560, 1380),
                ..A
            }),
            None,
            "the work area moved"
        );
        assert_eq!(
            pool.take(&Key {
                work_area: (1, 0, 2560, 1392),
                ..A
            }),
            None,
            "the work area's origin moved"
        );
        assert_eq!(
            pool.take(&Key {
                monitor: 0x3003,
                ..A
            }),
            None,
            "another monitor"
        );
        assert_eq!(pool.len(), 1, "a refused take leaves the panel parked");
        assert_eq!(pool.take(&A), Some("a"));
    }

    #[test]
    fn drain_returns_everything_parked() {
        let mut pool = Pool::default();
        assert_eq!(pool.drain(), Vec::<&str>::new());
        pool.park(A, "a");
        pool.park(B, "b");
        pool.park(A, "a2");
        assert_eq!(pool.drain(), ["a", "b", "a2"]);
        assert!(pool.is_empty());
        assert_eq!(pool.take(&A), None);
    }

    #[test]
    fn a_key_is_the_monitors_work_area_in_whole_pixels() {
        let k = Key::of(
            0x2002,
            Rect {
                x: 2560.0,
                y: 0.0,
                w: 2294.0,
                h: 1392.0,
            },
            192,
        );
        assert_eq!(k, B);
        let negative = Key::of(
            7,
            Rect {
                x: -2704.0,
                y: 60.0,
                w: 2704.0,
                h: 1504.0,
            },
            120,
        );
        assert_eq!(negative.work_area, (-2704, 60, 2704, 1504));
    }

    #[test]
    fn stale_says_why_the_parked_panels_no_longer_fit() {
        let mut pool = Pool::default();
        assert_eq!(pool.stale(&[]), None, "nothing parked: nothing stale");
        pool.park(A, "a");
        pool.park(B, "b");
        assert_eq!(pool.stale(&[A, B]), None, "the same monitors");
        assert_eq!(pool.stale(&[B, A]), None, "in any order");
        let added = Key {
            monitor: 0x3003,
            work_area: (0, 1392, 1920, 1040),
            dpi: 96,
        };
        assert_eq!(
            pool.stale(&[A, B, added]),
            None,
            "a monitor added: every parked panel still fits"
        );
        // A scale change moves the work area too (the taskbar scales).
        let rescaled = Key {
            dpi: 144,
            work_area: (2560, 0, 2294, 1380),
            ..B
        };
        assert_eq!(
            pool.stale(&[A, rescaled]),
            Some(Rebuild::Dpi),
            "a monitor at another scale"
        );
        assert_eq!(pool.stale(&[A]), Some(Rebuild::Monitors), "a monitor gone");
        let moved = Key {
            work_area: (2560, 0, 2294, 1380),
            ..B
        };
        assert_eq!(
            pool.stale(&[A, moved]),
            Some(Rebuild::Monitors),
            "a work area moved at the same scale"
        );
        let renamed = Key {
            monitor: 0x4004,
            ..B
        };
        assert_eq!(
            pool.stale(&[A, renamed]),
            Some(Rebuild::Monitors),
            "a new HMONITOR for the same rect"
        );
        assert_eq!(
            pool.stale(&[rescaled]),
            Some(Rebuild::Monitors),
            "one gone and one rescaled: monitors"
        );
        assert_eq!(pool.len(), 2, "stale only reads");
    }

    #[test]
    fn preparing_a_summon_invalidates_the_whole_set_when_a_monitor_is_added() {
        let mut pool = Pool::default();
        assert_eq!(
            pool.prepare(&[A, B]),
            None,
            "first summon has nothing to rebuild"
        );
        pool.park(A, "a");
        pool.park(B, "b");
        let added = Key {
            monitor: 0x3003,
            work_area: (0, 1392, 1920, 1040),
            dpi: 96,
        };
        assert_eq!(
            pool.prepare(&[B, A, added]),
            Some((Rebuild::Monitors, vec!["a", "b"]))
        );
        assert_eq!(
            pool.take(&A),
            None,
            "no old monitor's panel survives an addition"
        );
        assert_eq!(
            pool.prepare(&[added, A, B]),
            None,
            "the new set is remembered, independent of order"
        );
    }

    #[test]
    fn a_hidden_change_then_restore_is_consumed_only_by_the_next_summon() {
        let mut pool = Pool::default();
        assert_eq!(pool.prepare(&[A, B]), None);
        pool.park(A, "a");
        pool.park(B, "b");
        pool.invalidate(Rebuild::Dpi);
        pool.invalidate(Rebuild::Dpi);
        assert_eq!(
            pool.len(),
            2,
            "not drained or logged by the display handler"
        );
        assert_eq!(
            pool.prepare(&[A, B]),
            Some((Rebuild::Dpi, vec!["a", "b"])),
            "restored keys do not erase history"
        );
        assert_eq!(
            pool.prepare(&[A, B]),
            None,
            "one rebuild, in the next summon only"
        );
        pool.park(A, "fresh");
        assert_eq!(pool.take(&A), Some("fresh"), "normal reuse resumes");
    }

    #[test]
    fn monitor_notices_outrank_dpi_and_do_not_rebuild_before_any_panel_existed() {
        let mut pool: Pool<&str> = Pool::default();
        pool.invalidate(Rebuild::Monitors);
        assert_eq!(pool.prepare(&[A]), None, "no earlier panel to rebuild");
        pool.park(A, "a");
        pool.invalidate(Rebuild::Dpi);
        pool.invalidate(Rebuild::Monitors);
        pool.invalidate(Rebuild::Dpi);
        assert_eq!(pool.prepare(&[A]), Some((Rebuild::Monitors, vec!["a"])));
    }

    #[test]
    fn an_unchanged_key_requires_the_actual_window_rect_and_dpi_to_match() {
        let frame = Rect {
            x: 2560.0,
            y: 0.0,
            w: 2294.0,
            h: 1392.0,
        };
        assert_eq!(B.mismatch(Some(frame), 192), None);
        for wrong in [
            Rect { x: 2561.0, ..frame },
            Rect { y: 1.0, ..frame },
            Rect { w: 2293.0, ..frame },
            Rect { h: 1380.0, ..frame },
        ] {
            assert_eq!(
                B.mismatch(Some(wrong), 192),
                Some(Rebuild::Monitors),
                "actual frame {wrong:?}"
            );
        }
        assert_eq!(
            B.mismatch(None, 192),
            Some(Rebuild::Monitors),
            "an unreadable HWND is never reused"
        );
        assert_eq!(B.mismatch(Some(frame), 144), Some(Rebuild::Dpi));
        assert_eq!(
            B.mismatch(Some(frame), 0),
            Some(Rebuild::Dpi),
            "zero means the DPI query failed"
        );
    }

    #[test]
    fn resident_logs_identify_displays_and_rebuild_reasons() {
        let mut lines: Vec<String> = Vec::new();
        log_reused(&mut lines, DisplayId(2));
        log_created(&mut lines, DisplayId(1));
        log_rebuilt(&mut lines, Rebuild::Dpi);
        log_rebuilt(&mut lines, Rebuild::Monitors);
        assert_eq!(
            lines,
            [
                "[orthant] resident: reused monitor=2",
                "[orthant] resident: created monitor=1",
                "[orthant] resident: rebuilt reason=dpi",
                "[orthant] resident: rebuilt reason=monitors",
            ]
        );
        assert_eq!(
            (Rebuild::Monitors.reason(), Rebuild::Dpi.reason()),
            ("monitors", "dpi")
        );
    }
}

//! The target seam: the window a summon captures, and the one placement a
//! commit asks of it. Both platforms share it: the overlay's controller
//! (`crate::controller::Controller`) owns a captured target for its session's life, and
//! each platform's host captures and places through [`WindowControl`].
//!
//! The target is captured once, before any panel or key grab, and never looked
//! up again: a commit places the window its own session captured, or nothing.

use crate::geometry::WinRect;
use crate::platform::DisplayInfo;
use crate::session::{DisplayId, SessionId};
use std::borrow::Cow;

/// Why a summon captured nothing: the `reason=` of `capture: outcome=refused`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureRefusal {
    /// macOS: this process lacks Accessibility permission.
    NotTrusted,
    /// The window in front is this app's own.
    OwnProcess,
    /// No window to capture: no app in front, or one with no window.
    NoWindow,
    /// The app in front did not answer.
    NotAnswering,
    /// The window's frame could not be read.
    FrameUnreadable,
    /// A window this app does not place (fullscreen, maximized, ...), or a
    /// host that captures nothing yet; the token says which.
    Unsupported(&'static str),
}

impl CaptureRefusal {
    pub fn label(&self) -> &'static str {
        match self {
            CaptureRefusal::NotTrusted => "not-trusted",
            CaptureRefusal::OwnProcess => "own-process",
            CaptureRefusal::NoWindow => "no-window",
            CaptureRefusal::NotAnswering => "not-answering",
            CaptureRefusal::FrameUnreadable => "frame-unreadable",
            CaptureRefusal::Unsupported(token) => token,
        }
    }
}

/// A captured window: the platform's handle to it, and what the log and the
/// panels say about it.
pub struct Captured<T> {
    pub target: T,
    /// Its app's name: the chip, the grid's label and the announcement say it.
    pub app_name: String,
    /// Its process: on Windows, the one whose windows keep a session up.
    pub pid: u32,
    /// Its frame at capture, in global placement units.
    pub frame: WinRect,
    /// The display it was on at capture: a commit on another is refused.
    pub display: DisplayId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceRefusal {
    Fullscreen,
    Elevated,
    /// Temporary until all placement paths are supported.
    Unsupported(&'static str),
}

impl PlaceRefusal {
    pub fn label(&self) -> Cow<'static, str> {
        match self {
            Self::Fullscreen => "fullscreen",
            Self::Elevated => "elevated",
            Self::Unsupported(token) => token,
        }
        .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceFailure {
    TargetGone,
    TargetChanged,
    NotAnswering,
    DidNotLand,
    FrameUnreadable,
    Elevated,
    RestoreNotPosted,
    RestoreTimeout,
    EuiUnavailable,
    EuiDisableFailed,
    EuiRestoreDeferred,
    WriteRefused(u32),
    NoAnswer,
}

impl PlaceFailure {
    pub fn label(&self) -> Cow<'static, str> {
        match self {
            Self::TargetGone => "target-gone",
            Self::TargetChanged => "target-changed",
            Self::NotAnswering => "not-answering",
            Self::DidNotLand => "did-not-land",
            Self::FrameUnreadable => "frame-unreadable",
            Self::Elevated => "elevated",
            Self::RestoreNotPosted => "restore-not-posted",
            Self::RestoreTimeout => "restore-timeout",
            Self::EuiUnavailable => "eui-unavailable",
            Self::EuiDisableFailed => "eui-disable-failed",
            Self::EuiRestoreDeferred => "eui-restore-deferred",
            Self::WriteRefused(code) => return format!("write-refused-{code}").into(),
            Self::NoAnswer => "no-answer",
        }
        .into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlaceOutcome {
    Placed {
        landed: WinRect,
    },
    /// No frame was written to the target.
    Refused(PlaceRefusal),
    Failed {
        reason: PlaceFailure,
        landed: Option<WinRect>,
    },
}

/// A platform's capture and placement, for the overlay's controller.
pub trait WindowControl {
    type Target;
    /// Before any panel or grab. `displays` is the summon's own list.
    fn capture(
        &mut self,
        displays: &[DisplayInfo],
    ) -> Result<Captured<Self::Target>, CaptureRefusal>;
    /// One placement. The answer arrives as `NativeEvent::Placed { session, outcome }`, at once or later.
    fn place(&mut self, session: SessionId, target: Self::Target, rect: WinRect);
}

/// The display whose whole frame holds the window's centre; else the one sharing the most area; else the first.
pub fn display_of(frame: WinRect, displays: &[DisplayInfo]) -> Option<DisplayId> {
    let first = displays.first()?;
    let centre = (frame.x + frame.width / 2.0, frame.y + frame.height / 2.0);
    if let Some(d) = displays
        .iter()
        .find(|d| d.frame.contains(centre.0, centre.1))
    {
        return Some(d.id);
    }
    // The first of the largest, and the first when none overlaps.
    let mut best = (first, 0.0);
    for d in displays {
        let area = overlap(frame, d.frame);
        if area > best.1 {
            best = (d, area);
        }
    }
    Some(best.0.id)
}

/// The area `a` and `b` share, 0 when they share none.
fn overlap(a: WinRect, b: crate::platform::Rect) -> f64 {
    let w = (a.x + a.width).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.h) - a.y.max(b.y);
    if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Rect;

    fn display(id: u32, x: f64, y: f64, w: f64, h: f64) -> DisplayInfo {
        let r = Rect { x, y, w, h };
        DisplayInfo {
            id: DisplayId(id),
            frame: r,
            visible: r,
            scale: 1.0,
        }
    }

    #[test]
    fn display_of_picks_the_display_holding_the_windows_centre_at_negative_origins() {
        // A display left of and above the primary, as macOS and Windows both
        // place one: its origin is negative on both axes.
        let displays = [
            display(1, 0.0, 0.0, 1440.0, 900.0),
            display(2, -1920.0, -180.0, 1920.0, 1080.0),
        ];
        assert_eq!(
            display_of(WinRect::new(-1900.0, -100.0, 800.0, 600.0), &displays),
            Some(DisplayId(2))
        );
        // The centre outranks a larger overlap: this window's centre (50, 360)
        // is on the primary, though more of it is on the second.
        assert_eq!(
            display_of(WinRect::new(-1200.0, -180.0, 2500.0, 1080.0), &displays),
            Some(DisplayId(1))
        );
        // The whole frame, not the visible one: a centre over the second
        // display's Dock is on that display, though more of the window is on
        // the first display's visible frame than on the second's.
        let a = display(1, 0.0, 0.0, 1000.0, 1000.0);
        let mut b = display(2, 1000.0, 0.0, 1000.0, 1000.0);
        b.visible = Rect {
            x: 1000.0,
            y: 0.0,
            w: 1000.0,
            h: 900.0,
        };
        assert_eq!(
            display_of(WinRect::new(400.0, 800.0, 1300.0, 380.0), &[a, b]),
            Some(DisplayId(2))
        );
    }

    #[test]
    fn display_of_falls_back_to_the_largest_overlap_then_the_first() {
        let a = display(1, 0.0, 0.0, 1440.0, 900.0);
        let b = display(2, 1440.0, 0.0, 1920.0, 1080.0);
        // The centre (1400, 1050) is below the primary and left of the
        // second: on neither. 240 by 50 of it is on the primary, 160 by 230 on
        // the second.
        assert_eq!(
            display_of(WinRect::new(1200.0, 850.0, 400.0, 400.0), &[a, b]),
            Some(DisplayId(2))
        );
        // On no display at all: the first listed, whatever its id.
        let off = WinRect::new(5000.0, 5000.0, 100.0, 100.0);
        assert_eq!(display_of(off, &[a, b]), Some(DisplayId(1)));
        assert_eq!(display_of(off, &[b, a]), Some(DisplayId(2)));
        // No display: none.
        assert_eq!(display_of(off, &[]), None);
    }

    #[test]
    fn place_refusal_and_failure_labels_are_stable_kebab_case() {
        assert_eq!(PlaceRefusal::Fullscreen.label(), "fullscreen");
        assert_eq!(PlaceRefusal::Elevated.label(), "elevated");
        assert_eq!(
            PlaceRefusal::Unsupported("other-display").label(),
            "other-display"
        );
        for (reason, token) in [
            (PlaceFailure::TargetGone, "target-gone"),
            (PlaceFailure::TargetChanged, "target-changed"),
            (PlaceFailure::NotAnswering, "not-answering"),
            (PlaceFailure::DidNotLand, "did-not-land"),
            (PlaceFailure::FrameUnreadable, "frame-unreadable"),
            (PlaceFailure::Elevated, "elevated"),
            (PlaceFailure::RestoreNotPosted, "restore-not-posted"),
            (PlaceFailure::RestoreTimeout, "restore-timeout"),
            (PlaceFailure::EuiUnavailable, "eui-unavailable"),
            (PlaceFailure::EuiDisableFailed, "eui-disable-failed"),
            (PlaceFailure::EuiRestoreDeferred, "eui-restore-deferred"),
            (PlaceFailure::WriteRefused(7), "write-refused-7"),
            (PlaceFailure::WriteRefused(1409), "write-refused-1409"),
            (PlaceFailure::NoAnswer, "no-answer"),
        ] {
            assert_eq!(reason.label(), token, "{reason:?}");
        }
    }
}

//! macOS capture and placement decisions over the [`Ax`] trait.
//! Refuse fullscreen at commit. Restore enhanced UI even after a failed placement.
//!
//! Every message here is synchronous IPC to the target app on the main
//! thread, each bounded by [`MESSAGING_TIMEOUT_S`]; the first
//! `CannotComplete` ends the capture or the placement, so a hung app costs one
//! timeout, not one per message.

use super::Generation;
use super::ax::{Ax, AxError};
use super::eui::{
    AppIncarnation, AxOutcome, EuiDebtStore, EuiPlan, RestoreVerdict, eui_plan, restore_verdict,
};
use crate::geometry::WinRect;
use crate::platform::DisplayInfo;
use crate::target::{
    CaptureRefusal, Captured, PlaceFailure, PlaceOutcome, PlaceRefusal, display_of,
};

/// How long one Accessibility message may block this process, in seconds
/// (1.2.0's `WindowControl.messagingTimeout`).
pub const MESSAGING_TIMEOUT_S: f32 = 1.0;
/// How far a landed frame may sit from the one asked for and still count, in
/// points, on each of x, y, width and height (`placementTolerance`).
pub const PLACEMENT_TOLERANCE: f64 = 2.0;

/// `kAXWindowRole`.
pub const WINDOW_ROLE: &str = "AXWindow";
/// Native fullscreen, read on the window.
pub const FULL_SCREEN: &str = "AXFullScreen";
/// Read and restored on the application element.
pub const ENHANCED_UI: &str = "AXEnhancedUserInterface";

/// A captured window: its app's element, its own, and its process.
pub struct MacTarget<E> {
    pub app: E,
    pub window: E,
    pub pid: i32,
}

/// Captures the window in front (`captureFrontmostWindow`): the frontmost
/// app's focused window, or else the first of its `AXWindows` whose role is
/// `AXWindow`, with its frame and the display it is on. A `CannotComplete` at
/// any read ends the capture as `NotAnswering`, with no read after it.
pub fn capture<A: Ax>(
    ax: &A,
    own_pid: i32,
    displays: &[DisplayInfo],
) -> Result<Captured<MacTarget<A::El>>, CaptureRefusal> {
    // Read at every summon, so a grant given or revoked since counts at once.
    if !ax.trusted() {
        return Err(CaptureRefusal::NotTrusted);
    }
    let Some((pid, app_name)) = ax.frontmost() else {
        return Err(CaptureRefusal::NoWindow);
    };
    // Never this process's own window ("Never capture ourselves").
    if pid == own_pid {
        return Err(CaptureRefusal::OwnProcess);
    }
    let app = ax.app(pid);
    // Any error but CannotComplete (an app with no window answers NoValue,
    // AttributeUnsupported or Failure), no focused window, or a focused
    // element that is not a window (Finder's Desktop, an AXScrollArea), falls
    // through to the window list, as 1.2.0 does.
    let focused = match ax.focused_window(&app) {
        Ok(focused) => focused,
        Err(AxError::CannotComplete) => return Err(CaptureRefusal::NotAnswering),
        Err(_) => None,
    };
    let focused = match focused {
        Some(window) if is_window(ax, &window)? => Some(window),
        _ => None,
    };
    let window = match focused {
        Some(window) => window,
        None => first_window(ax, &app)?,
    };
    // Fullscreen is checked only at commit. A readable window opens the grid.
    let frame = match ax.frame(&window) {
        Ok(frame) => frame,
        Err(AxError::CannotComplete) => return Err(CaptureRefusal::NotAnswering),
        Err(AxError::InvalidElement) => return Err(CaptureRefusal::NoWindow),
        Err(AxError::Other(_)) => return Err(CaptureRefusal::FrameUnreadable),
    };
    // None only for an empty list, which the controller never captures with.
    let display = display_of(frame, displays).ok_or(CaptureRefusal::Unsupported("no-display"))?;
    Ok(Captured {
        target: MacTarget { app, window, pid },
        app_name,
        pid: u32::try_from(pid).unwrap_or(0),
        frame,
        display,
    })
}

/// Whether `el` is a window (`isWindow`): a role check only. A role that
/// cannot be read is not a window's, unless the app has stopped answering.
fn is_window<A: Ax>(ax: &A, el: &A::El) -> Result<bool, CaptureRefusal> {
    match ax.role(el) {
        Ok(role) => Ok(role == WINDOW_ROLE),
        Err(AxError::CannotComplete) => Err(CaptureRefusal::NotAnswering),
        Err(_) => Ok(false),
    }
}

/// The first element of the app's `AXWindows` that is a window. A failed read
/// of the list, or a list with no window, is no window.
fn first_window<A: Ax>(ax: &A, app: &A::El) -> Result<A::El, CaptureRefusal> {
    let windows = match ax.windows(app) {
        Ok(windows) => windows,
        Err(AxError::CannotComplete) => return Err(CaptureRefusal::NotAnswering),
        Err(_) => return Err(CaptureRefusal::NoWindow),
    };
    for window in windows {
        if is_window(ax, &window)? {
            return Ok(window);
        }
    }
    Err(CaptureRefusal::NoWindow)
}

/// An error that ends window operations at once: an app that stopped
/// answering, or a target that is gone. `None` for any other error, which
/// each step reads in its own way.
fn ended(error: AxError) -> Option<PlaceFailure> {
    match error {
        AxError::CannotComplete => Some(PlaceFailure::NotAnswering),
        AxError::InvalidElement => Some(PlaceFailure::TargetGone),
        AxError::Other(_) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeferredEuiRestore {
    pub incarnation: AppIncarnation,
    pub generation: Generation,
}

pub type ApplyResult = (PlaceOutcome, Option<DeferredEuiRestore>);

/// Place synchronously. On failure, leave any still-owed restore with the
/// store and return its token to the host for off-main probing.
pub fn apply_frame<A: Ax, S: EuiDebtStore<A::El>>(
    ax: &mut A,
    store: &mut S,
    target: &MacTarget<A::El>,
    rect: WinRect,
) -> ApplyResult {
    let fail = |reason| PlaceOutcome::Failed {
        reason,
        landed: None,
    };
    let window = &target.window;
    match ax.flag(window, FULL_SCREEN) {
        Ok(Some(true)) => {
            ax.beep();
            return (PlaceOutcome::Refused(PlaceRefusal::Fullscreen), None);
        }
        Err(error) if let Some(reason) = ended(error) => return (fail(reason), None),
        _ => {}
    }

    let app = ax.incarnation(target.pid);
    let owed = app.is_some_and(|id| store.claim(id));
    let mut defer = || {
        app.map(|incarnation| DeferredEuiRestore {
            incarnation,
            generation: store.defer(incarnation, target.app.clone()),
        })
    };

    let read = ax.flag(&target.app, ENHANCED_UI);
    let (is_on, outcome) = match read {
        Ok(Some(value)) => (value, AxOutcome::Ok),
        Ok(None) => (false, AxOutcome::Gone),
        Err(AxError::InvalidElement) => return (fail(PlaceFailure::TargetGone), None),
        Err(error) => (false, error.into()),
    };
    let must_restore = match eui_plan(owed, outcome, is_on, app.is_some()) {
        EuiPlan::Abandon { re_defer } => {
            let reason = if read == Err(AxError::CannotComplete) {
                PlaceFailure::NotAnswering
            } else {
                PlaceFailure::EuiUnavailable
            };
            return (fail(reason), if re_defer { defer() } else { None });
        }
        EuiPlan::PlaceOnly => false,
        EuiPlan::RestoreAfter => true,
        EuiPlan::DisableThenRestore => match ax.set_flag_checked(&target.app, ENHANCED_UI, false) {
            Some(AxOutcome::Ok) => true,
            Some(AxOutcome::Gone) => false,
            Some(AxOutcome::Unavailable) => return (fail(PlaceFailure::EuiDisableFailed), None),
            // It was on before the write. If verification failed, it may
            // now be off. Defer without messaging a possibly hung app again.
            None => return (fail(PlaceFailure::EuiDisableFailed), defer()),
        },
    };

    // The app can still answer after its window closes. Only a timeout
    // rules out an inline restore. Keep the original failure on a retry.
    let failure = write_frame(ax, window, rect).err();
    if must_restore
        && (failure == Some(PlaceFailure::NotAnswering)
            || restore_verdict(ax.set_flag(&target.app, ENHANCED_UI, true))
                == RestoreVerdict::Retry)
    {
        return (
            fail(failure.unwrap_or(PlaceFailure::EuiRestoreDeferred)),
            defer(),
        );
    }
    if let Some(reason) = failure {
        return (fail(reason), None);
    }

    // What landed decides, by origin: an app at its minimum size is placed.
    let outcome = match ax.frame(window) {
        Ok(landed) if origin_matches(landed, rect) => PlaceOutcome::Placed { landed },
        Ok(landed) => PlaceOutcome::Failed {
            reason: PlaceFailure::DidNotLand,
            landed: Some(landed),
        },
        Err(error) => fail(ended(error).unwrap_or(PlaceFailure::DidNotLand)),
    };
    (outcome, None)
}

fn write_frame<A: Ax>(ax: &mut A, window: &A::El, rect: WinRect) -> Result<(), PlaceFailure> {
    set_frame_once(ax, window, rect)?;
    // Verify, and re-assert once if the frame did not take: a move onto a
    // display of another backing scale lets macOS resize the window after the
    // position lands. One retry only, as an app at its minimum size never
    // matches. A frame that could not be read did not match.
    let took = match ax.frame(window) {
        Ok(frame) => frame_matches(frame, rect),
        Err(error) => match ended(error) {
            Some(reason) => return Err(reason),
            None => false,
        },
    };
    if !took {
        set_frame_once(ax, window, rect)?;
    }
    Ok(())
}

/// One size, position, size, position pass (`setFrameOnce`). The leading size
/// lets a shrink land before a move could push the window past the display's
/// edge, where macOS clamps it; the trailing position is what Chrome and
/// Electron need. A `CannotComplete` or an `InvalidElement` ends it; any
/// other error is absorbed, as an app refusing a size below its minimum is an
/// outcome the pass expects.
fn set_frame_once<A: Ax>(ax: &mut A, window: &A::El, rect: WinRect) -> Result<(), PlaceFailure> {
    for size in [true, false, true, false] {
        let written = if size {
            ax.set_size(window, rect.width, rect.height)
        } else {
            ax.set_position(window, rect.x, rect.y)
        };
        if let Err(error) = written
            && let Some(reason) = ended(error)
        {
            return Err(reason);
        }
    }
    Ok(())
}

/// Whether the window arrived where it was asked, by origin only: an app at
/// its minimum size never matches on size (`originMatches`).
pub fn origin_matches(landed: WinRect, want: WinRect) -> bool {
    (landed.x - want.x).abs() <= PLACEMENT_TOLERANCE
        && (landed.y - want.y).abs() <= PLACEMENT_TOLERANCE
}

/// Origin and size: only what decides a re-assert (`frameMatches`).
pub fn frame_matches(landed: WinRect, want: WinRect) -> bool {
    origin_matches(landed, want)
        && (landed.width - want.width).abs() <= PLACEMENT_TOLERANCE
        && (landed.height - want.height).abs() <= PLACEMENT_TOLERANCE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::ax::fake::{Call, FakeAx};
    use crate::mac::ax::{FAILURE, attribute_absent, flag_error};
    use crate::mac::eui::{AppIncarnation, EuiRestoreLedger};
    use crate::platform::Rect;
    use crate::session::DisplayId;
    use AxError::{CannotComplete, InvalidElement, Other};

    const PID: i32 = 4242;
    const PROCESS: AppIncarnation = AppIncarnation {
        pid: PID,
        started_at_us: 123,
    };
    /// This process.
    const OWN: i32 = 77;
    const APP: u32 = FakeAx::APP;
    const WIN: u32 = 10;
    /// `kAXErrorAttributeUnsupported`, `kAXErrorNoValue`.
    const UNSUPPORTED: i32 = -25205;
    const NO_VALUE: i32 = -25212;
    /// On the second display.
    const FRAME: WinRect = WinRect::new(1600.0, 100.0, 800.0, 600.0);
    /// The left half of the first display's visible frame.
    const WANT: WinRect = WinRect::new(0.0, 25.0, 720.0, 875.0);

    fn displays() -> Vec<DisplayInfo> {
        let d = |id, x, w, h| {
            let r = Rect { x, y: 0.0, w, h };
            DisplayInfo {
                id: DisplayId(id),
                frame: r,
                visible: r,
                scale: 2.0,
            }
        };
        vec![d(1, 0.0, 1440.0, 900.0), d(2, 1440.0, 1920.0, 1080.0)]
    }

    fn fake() -> FakeAx {
        let mut ax = FakeAx::with_window(PID, "Text Editor", WIN, FRAME);
        ax.incarnation = Some(PROCESS);
        ax
    }

    fn enhanced() -> FakeAx {
        let mut ax = fake();
        ax.flags.insert((APP, ENHANCED_UI), Ok(Some(true)));
        ax
    }

    fn eui(value: bool) -> Call {
        Call::SetFlag(APP, ENHANCED_UI.into(), value)
    }

    fn place(ax: &mut FakeAx) -> PlaceOutcome {
        let (outcome, deferred) =
            apply_frame(ax, &mut EuiRestoreLedger::default(), &target(), WANT);
        assert_eq!(deferred, None, "unexpected pending restore");
        outcome
    }

    fn target() -> MacTarget<u32> {
        MacTarget {
            app: APP,
            window: WIN,
            pid: PID,
        }
    }

    fn flag(el: u32, name: &str) -> Call {
        Call::Flag(el, name.into())
    }

    /// Pass 1 or 2's four writes, to `WANT`.
    fn pass() -> [Call; 4] {
        [
            Call::SetSize(WIN, WANT.width, WANT.height),
            Call::SetPosition(WIN, WANT.x, WANT.y),
            Call::SetSize(WIN, WANT.width, WANT.height),
            Call::SetPosition(WIN, WANT.x, WANT.y),
        ]
    }

    /// The reads before any write.
    fn preflight() -> [Call; 2] {
        [flag(WIN, FULL_SCREEN), flag(APP, ENHANCED_UI)]
    }

    fn calls_of(parts: &[&[Call]]) -> Vec<Call> {
        parts.iter().flat_map(|p| p.iter().cloned()).collect()
    }

    fn failed(reason: PlaceFailure, landed: Option<WinRect>) -> PlaceOutcome {
        PlaceOutcome::Failed { reason, landed }
    }

    /// The capture path through the focused window, call by call.
    fn focused_path(window: u32) -> Vec<Call> {
        vec![
            Call::Trusted,
            Call::Frontmost,
            Call::App(PID),
            Call::FocusedWindow(APP),
            Call::Role(window),
            Call::Frame(window),
        ]
    }

    #[test]
    fn capture_reads_trust_at_every_summon() {
        let ax = fake();
        ax.trusted.set(false);
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NotTrusted)
        );
        assert_eq!(
            ax.calls(),
            [Call::Trusted],
            "nothing else is read without the grant"
        );
        // Granted between summons: the next summon captures.
        ax.trusted.set(true);
        let captured = capture(&ax, OWN, &displays()).expect("captured once trusted");
        assert_eq!(captured.target.window, WIN);
        // Revoked again: refused again, read again.
        ax.trusted.set(false);
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NotTrusted)
        );
        assert_eq!(
            ax.calls().iter().filter(|c| **c == Call::Trusted).count(),
            3,
            "read at every summon"
        );
    }

    #[test]
    fn capture_refuses_its_own_process() {
        let ax = FakeAx::with_window(OWN, "Orthant", WIN, FRAME);
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::OwnProcess)
        );
        assert_eq!(
            ax.calls(),
            [Call::Trusted, Call::Frontmost],
            "no element is made for its own process"
        );
    }

    #[test]
    fn capture_takes_the_focused_window_and_its_frame_and_display() {
        let ax = fake();
        let c = capture(&ax, OWN, &displays()).expect("captured");
        assert_eq!(
            (c.target.app, c.target.window, c.target.pid),
            (APP, WIN, PID)
        );
        assert_eq!(c.app_name, "Text Editor");
        assert_eq!(c.pid, 4242);
        assert_eq!(c.frame, FRAME);
        assert_eq!(
            c.display,
            DisplayId(2),
            "the display holding the window's centre"
        );
        // The focused window is taken as it is: the window list is never read.
        assert_eq!(ax.calls(), focused_path(WIN));
    }

    #[test]
    fn capture_passes_over_the_desktop_for_the_first_real_window() {
        // Finder with its Desktop focused: an AXScrollArea, in the window list too.
        const DESKTOP: u32 = 5;
        const REAL: u32 = 11;
        let mut ax = FakeAx::with_window(PID, "Finder", REAL, FRAME);
        ax.focused = Ok(Some(DESKTOP));
        ax.windows = Ok(vec![DESKTOP, REAL]);
        ax.roles.insert(DESKTOP, Ok("AXScrollArea".into()));
        let c = capture(&ax, OWN, &displays()).expect("captured");
        assert_eq!(c.target.window, REAL);
        assert_eq!(c.frame, FRAME);
        assert_eq!(
            ax.calls(),
            [
                Call::Trusted,
                Call::Frontmost,
                Call::App(PID),
                Call::FocusedWindow(APP),
                Call::Role(DESKTOP),
                Call::Windows(APP),
                Call::Role(DESKTOP),
                Call::Role(REAL),
                Call::Frame(REAL),
            ]
        );
    }

    #[test]
    fn capture_refuses_an_app_with_no_window() {
        // No focused window and an empty list.
        let mut ax = fake();
        ax.focused = Ok(None);
        ax.windows = Ok(vec![]);
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NoWindow)
        );
        // Only the Desktop, focused and listed.
        let mut ax = fake();
        ax.focused = Ok(Some(5));
        ax.windows = Ok(vec![5]);
        ax.roles.insert(5, Ok("AXScrollArea".into()));
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NoWindow)
        );
        // A failed window-list read.
        let mut ax = fake();
        ax.focused = Ok(None);
        ax.windows = Err(Other(FAILURE));
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NoWindow)
        );
        // No app in front at all: nothing else is read.
        let mut ax = fake();
        ax.frontmost = None;
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NoWindow)
        );
        assert_eq!(ax.calls(), [Call::Trusted, Call::Frontmost]);
        // The chosen window closes at its frame read, either on the focused
        // path or after falling back to the window list.
        for fallback in [false, true] {
            let mut ax = fake();
            let mut path = focused_path(WIN);
            if fallback {
                ax.focused = Ok(None);
                path.insert(4, Call::Windows(APP));
            }
            let at = path.len() - 1;
            ax.fail_at = Some((at, InvalidElement));
            assert_eq!(
                capture(&ax, OWN, &displays()).err(),
                Some(CaptureRefusal::NoWindow),
                "closed at call {at}"
            );
            assert_eq!(ax.calls(), path, "nothing read after it");
        }
    }

    #[test]
    fn capture_stops_at_the_first_cannot_complete() {
        // Not answering at the first read after `app()`: exactly that one read.
        let mut ax = fake();
        ax.fail_at = Some((3, CannotComplete));
        assert_eq!(
            capture(&ax, OWN, &displays()).err(),
            Some(CaptureRefusal::NotAnswering)
        );
        assert_eq!(
            ax.calls(),
            [
                Call::Trusted,
                Call::Frontmost,
                Call::App(PID),
                Call::FocusedWindow(APP)
            ]
        );
        // Anywhere on the longest path (the Desktop focused, the window list
        // read): the capture ends at that read.
        for at in 3..10 {
            let mut ax = FakeAx::with_window(PID, "Finder", 11, FRAME);
            ax.focused = Ok(Some(5));
            ax.windows = Ok(vec![5, 6, 11]);
            ax.roles.insert(5, Ok("AXScrollArea".into()));
            ax.roles.insert(6, Ok("AXGroup".into()));
            ax.fail_at = Some((at, CannotComplete));
            assert_eq!(
                capture(&ax, OWN, &displays()).err(),
                Some(CaptureRefusal::NotAnswering),
                "at call {at}"
            );
            assert_eq!(
                ax.calls().len(),
                at + 1,
                "no read after call {at}: {:?}",
                ax.calls()
            );
        }
    }

    #[test]
    fn capture_allows_fullscreen_window_and_apply_refuses_with_beep() {
        let mut ax = fake();
        ax.flags.insert((WIN, FULL_SCREEN), Ok(Some(true)));
        let captured = capture(&ax, OWN, &displays()).expect("fullscreen opens the grid");
        assert_eq!(captured.frame, FRAME);
        assert_eq!(ax.calls(), focused_path(WIN));
        ax.calls.borrow_mut().clear();
        assert_eq!(
            apply_frame(
                &mut ax,
                &mut EuiRestoreLedger::default(),
                &captured.target,
                WANT
            ),
            (PlaceOutcome::Refused(PlaceRefusal::Fullscreen), None)
        );
        assert_eq!(ax.calls(), [flag(WIN, FULL_SCREEN), Call::Beep]);
    }

    #[test]
    fn capture_refuses_an_unreadable_frame_even_when_fullscreen() {
        for fullscreen in [false, true] {
            let mut ax = fake();
            ax.flags.insert((WIN, FULL_SCREEN), Ok(Some(fullscreen)));
            ax.unreadable.insert(WIN, Other(FAILURE));
            assert_eq!(
                capture(&ax, OWN, &displays()).err(),
                Some(CaptureRefusal::FrameUnreadable)
            );
            assert_eq!(ax.calls(), focused_path(WIN));
        }
    }

    #[test]
    fn apply_sets_size_position_size_position() {
        let mut ax = fake();
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        // Matched after the first pass: no second pass; the final read decides.
        assert_eq!(
            ax.calls(),
            calls_of(&[&preflight(), &pass(), &[Call::Frame(WIN), Call::Frame(WIN)]])
        );
    }

    #[test]
    fn apply_stops_immediately_on_cannot_complete_and_returns_not_answering() {
        let mut ax = fake();
        ax.fail_at = Some((2, CannotComplete));
        assert_eq!(place(&mut ax), failed(PlaceFailure::NotAnswering, None));
        assert_eq!(ax.writes().len(), 1, "one write counted");
        assert_eq!(ax.calls().len(), 3, "nothing after it");
        // Anywhere on the longest path (a window that never moves: two
        // passes, twelve calls): it ends at that call.
        for at in 0..12 {
            let mut ax = fake();
            ax.frozen = true;
            ax.fail_at = Some((at, CannotComplete));
            assert_eq!(
                place(&mut ax),
                failed(PlaceFailure::NotAnswering, None),
                "at call {at}"
            );
            assert_eq!(
                ax.calls().len(),
                at + 1,
                "nothing after call {at}: {:?}",
                ax.calls()
            );
        }
        // An app that stopped answering after the capture: no write at all.
        let mut ax = fake();
        ax.dead.insert(APP, CannotComplete);
        assert_eq!(place(&mut ax), failed(PlaceFailure::NotAnswering, None));
        assert_eq!(ax.calls(), preflight());
    }

    #[test]
    fn apply_reasserts_once_and_no_more() {
        let mut ax = fake();
        ax.frozen = true;
        assert_eq!(
            place(&mut ax),
            failed(PlaceFailure::DidNotLand, Some(FRAME))
        );
        assert_eq!(ax.writes().len(), 8, "two passes, not three");
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &pass(),
                &[Call::Frame(WIN)],
                &pass(),
                &[Call::Frame(WIN)]
            ])
        );
    }

    #[test]
    fn apply_places_a_window_at_its_minimum_size_by_origin() {
        // Every size write refused (kAXErrorFailure), the origin exact: the
        // failures are absorbed, the size never matches, and the origin decides.
        let mut ax = fake();
        ax.size_refused = Some(Other(FAILURE));
        let landed = WinRect::new(WANT.x, WANT.y, FRAME.width, FRAME.height);
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed });
        assert_eq!(
            ax.writes().len(),
            8,
            "re-asserted once, as the size did not match"
        );
    }

    #[test]
    fn apply_reports_failed_when_the_origin_missed() {
        let mut ax = fake();
        ax.nudge = (0.0, 3.0);
        let landed = WinRect::new(WANT.x, WANT.y + 3.0, WANT.width, WANT.height);
        assert_eq!(
            place(&mut ax),
            failed(PlaceFailure::DidNotLand, Some(landed))
        );
        assert_eq!(ax.writes().len(), 8);
    }

    #[test]
    fn apply_refuses_a_fullscreen_window_and_writes_nothing() {
        let mut ax = fake();
        ax.flags.insert((WIN, FULL_SCREEN), Ok(Some(true)));
        assert_eq!(
            place(&mut ax),
            PlaceOutcome::Refused(PlaceRefusal::Fullscreen)
        );
        assert_eq!(ax.calls(), [flag(WIN, FULL_SCREEN), Call::Beep]);
    }

    #[test]
    fn apply_disables_eui_before_writes_and_restores_after() {
        let mut ax = enhanced();
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &[eui(false)],
                &pass(),
                &[Call::Frame(WIN), eui(true), Call::Frame(WIN)],
            ])
        );
    }

    #[test]
    fn apply_reports_eui_unavailable_without_any_writes_on_unexplained_read_failure() {
        let mut ax = fake();
        ax.flags.insert((APP, ENHANCED_UI), Err(Other(FAILURE)));
        assert_eq!(place(&mut ax), failed(PlaceFailure::EuiUnavailable, None));
        assert_eq!(ax.calls(), preflight());
    }

    #[test]
    fn apply_fails_on_an_invalid_element_and_writes_nothing() {
        // The window closed after the capture: its first read says so.
        let mut ax = fake();
        ax.dead.insert(WIN, InvalidElement);
        assert_eq!(place(&mut ax), failed(PlaceFailure::TargetGone, None));
        assert_eq!(ax.calls(), [flag(WIN, FULL_SCREEN)], "zero writes");
        // The app quit: its flag read says so.
        let mut ax = fake();
        ax.dead.insert(APP, InvalidElement);
        assert_eq!(place(&mut ax), failed(PlaceFailure::TargetGone, None));
        assert_eq!(ax.calls(), preflight(), "zero writes");
        // The window closes mid-pass: its first write is refused, and nothing
        // more is written, to it or to any other element.
        let mut ax = fake();
        ax.fail_at = Some((2, InvalidElement));
        assert_eq!(place(&mut ax), failed(PlaceFailure::TargetGone, None));
        assert_eq!(ax.calls(), calls_of(&[&preflight(), &pass()[..1]]));
    }

    #[test]
    fn apply_never_reports_placed_from_an_unreadable_frame() {
        // No frame read ever answers: an unread frame did not match, so the
        // pass is re-asserted, and the final read decides nothing landed.
        let mut ax = fake();
        ax.unreadable.insert(WIN, Other(FAILURE));
        assert_eq!(place(&mut ax), failed(PlaceFailure::DidNotLand, None));
        assert_eq!(ax.writes().len(), 8);
        // The verify read matched and the final read fails: still not placed.
        let mut ax = fake();
        ax.fail_at = Some((7, Other(FAILURE)));
        assert_eq!(place(&mut ax), failed(PlaceFailure::DidNotLand, None));
        assert_eq!(
            ax.calls(),
            calls_of(&[&preflight(), &pass(), &[Call::Frame(WIN), Call::Frame(WIN)]])
        );
    }

    #[test]
    fn the_tolerance_is_two_points_and_no_more() {
        assert_eq!(PLACEMENT_TOLERANCE, 2.0);
        let want = WinRect::new(100.0, 200.0, 640.0, 480.0);
        let moved = |dx: f64, dy: f64, dw: f64, dh: f64| {
            WinRect::new(want.x + dx, want.y + dy, want.width + dw, want.height + dh)
        };
        for d in [2.0, -2.0] {
            assert!(origin_matches(moved(d, 0.0, 0.0, 0.0), want), "x {d}");
            assert!(origin_matches(moved(0.0, d, 0.0, 0.0), want), "y {d}");
            assert!(frame_matches(moved(d, 0.0, 0.0, 0.0), want), "x {d}");
            assert!(frame_matches(moved(0.0, d, 0.0, 0.0), want), "y {d}");
            assert!(frame_matches(moved(0.0, 0.0, d, 0.0), want), "w {d}");
            assert!(frame_matches(moved(0.0, 0.0, 0.0, d), want), "h {d}");
        }
        for d in [2.1, -2.1] {
            assert!(!origin_matches(moved(d, 0.0, 0.0, 0.0), want), "x {d}");
            assert!(!origin_matches(moved(0.0, d, 0.0, 0.0), want), "y {d}");
            assert!(!frame_matches(moved(d, 0.0, 0.0, 0.0), want), "x {d}");
            assert!(!frame_matches(moved(0.0, d, 0.0, 0.0), want), "y {d}");
            assert!(!frame_matches(moved(0.0, 0.0, d, 0.0), want), "w {d}");
            assert!(!frame_matches(moved(0.0, 0.0, 0.0, d), want), "h {d}");
        }
        // The origin alone decides "placed": a size far off still matches it.
        assert!(origin_matches(moved(0.0, 0.0, -300.0, 200.0), want));
    }

    #[test]
    fn the_absent_attribute_codes_read_as_none() {
        for code in [-25205, -25208, -25212, -25213] {
            assert!(attribute_absent(code), "{code}");
            assert_eq!(flag_error(code), Ok(None), "{code}");
        }
        for code in [-25204, -25202, -25200] {
            assert!(!attribute_absent(code), "{code}");
            assert_eq!(flag_error(code), Err(AxError::from_code(code)), "{code}");
        }
        assert_eq!(AxError::from_code(-25204), CannotComplete);
        assert_eq!(AxError::from_code(-25202), InvalidElement);
        assert_eq!(AxError::from_code(-25200), Other(-25200));
    }

    #[test]
    fn capture_falls_through_to_the_window_list_on_any_error_but_cannot_complete() {
        for error in [
            Other(FAILURE),
            Other(NO_VALUE),
            Other(UNSUPPORTED),
            InvalidElement,
        ] {
            let mut ax = fake();
            ax.focused = Err(error);
            let c = capture(&ax, OWN, &displays())
                .unwrap_or_else(|r| panic!("{error:?}: refused {r:?}"));
            assert_eq!(c.target.window, WIN, "{error:?}");
            assert_eq!(
                ax.calls()[3..5],
                [Call::FocusedWindow(APP), Call::Windows(APP)],
                "{error:?}"
            );
        }
    }

    #[test]
    fn capture_falls_through_to_the_window_list_when_no_window_is_focused() {
        // The focused read answers, with nothing: the list's first window is
        // taken, as 1.2.0 falls through on an absent focused window.
        let mut ax = fake();
        ax.focused = Ok(None);
        ax.windows = Ok(vec![WIN]);
        let c = capture(&ax, OWN, &displays()).expect("captured from the window list");
        assert_eq!(c.target.window, WIN);
        assert_eq!(c.frame, FRAME);
        assert_eq!(
            ax.calls(),
            [
                Call::Trusted,
                Call::Frontmost,
                Call::App(PID),
                Call::FocusedWindow(APP),
                Call::Windows(APP),
                Call::Role(WIN),
                Call::Frame(WIN),
            ]
        );
    }

    #[test]
    fn capture_of_an_app_with_no_window_and_a_failing_focused_read_is_no_window() {
        // The refuse trial's fixture: an app with no window answers the focused
        // read with an error, and that is no window, not an app not answering.
        for (focused, windows) in [
            (Other(FAILURE), Ok(vec![])),
            (Other(NO_VALUE), Ok(vec![])),
            (Other(UNSUPPORTED), Err(Other(NO_VALUE))),
        ] {
            let mut ax = fake();
            ax.focused = Err(focused);
            ax.windows = windows;
            assert_eq!(
                capture(&ax, OWN, &displays()).err(),
                Some(CaptureRefusal::NoWindow),
                "{focused:?}"
            );
        }
    }

    #[test]
    fn apply_goes_on_when_enhanced_ui_is_absent() {
        for answer in [
            Ok(None),
            Ok(Some(false)),
            Err(Other(NO_VALUE)),
            Err(Other(UNSUPPORTED)),
        ] {
            let mut ax = fake();
            ax.flags.insert((APP, ENHANCED_UI), answer);
            assert_eq!(
                place(&mut ax),
                PlaceOutcome::Placed { landed: WANT },
                "{answer:?}"
            );
            assert_eq!(ax.writes(), pass(), "{answer:?}");
        }
    }

    #[test]
    fn an_unreadable_fullscreen_flag_reads_as_not_fullscreen() {
        let mut ax = fake();
        ax.flags.insert((WIN, FULL_SCREEN), Err(Other(FAILURE)));
        let c = capture(&ax, OWN, &displays()).expect("captured");
        assert_eq!(c.target.window, WIN);
        assert_eq!(ax.calls(), focused_path(WIN));
        let mut ax = fake();
        ax.flags.insert((WIN, FULL_SCREEN), Err(Other(FAILURE)));
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        assert_eq!(ax.writes(), pass());
    }

    #[test]
    fn every_placement_stays_bounded_whatever_fails_where() {
        // Each error at each call of the healthy path (eight calls) and of the
        // longest (twelve): bounded calls, with an immediate stop on timeout or invalidation.
        for frozen in [false, true] {
            for at in 0..13 {
                for error in [
                    CannotComplete,
                    InvalidElement,
                    Other(FAILURE),
                    Other(NO_VALUE),
                ] {
                    let mut ax = fake();
                    ax.frozen = frozen;
                    ax.fail_at = Some((at, error));
                    let outcome = place(&mut ax);
                    let case = format!("frozen={frozen} at={at} {error:?}");
                    let calls = ax.calls();
                    assert!(
                        calls.len() <= 12 && ax.writes().len() <= 8,
                        "{case}: {calls:?}"
                    );
                    let reached = at < calls.len();
                    match error {
                        CannotComplete if reached => {
                            assert_eq!(outcome, failed(PlaceFailure::NotAnswering, None), "{case}");
                            assert_eq!(calls.len(), at + 1, "{case}");
                        }
                        InvalidElement if reached => {
                            assert_eq!(outcome, failed(PlaceFailure::TargetGone, None), "{case}");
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
                            assert!(origin_matches(landed, WANT), "{case}");
                        }
                        PlaceOutcome::Refused(_) => assert!(ax.writes().is_empty(), "{case}"),
                        PlaceOutcome::Failed { .. } => {}
                    }
                }
            }
        }
    }

    #[test]
    fn apply_aborts_without_frame_writes_when_eui_disable_is_unavailable() {
        for error in [CannotComplete, Other(FAILURE)] {
            let mut ax = enhanced();
            ax.fail_at = Some((2, error));
            assert_eq!(place(&mut ax), failed(PlaceFailure::EuiDisableFailed, None));
            assert_eq!(ax.calls(), calls_of(&[&preflight(), &[eui(false)]]));
        }
    }

    #[test]
    fn not_implemented_eui_writes_are_verified_around_the_frame_change() {
        let mut ax = enhanced();
        ax.flag_write_error = Some(Other(-25208));
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        assert_eq!(ax.flags[&(APP, ENHANCED_UI)], Ok(Some(true)));
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &[eui(false), flag(APP, ENHANCED_UI)],
                &pass(),
                &[
                    Call::Frame(WIN),
                    eui(true),
                    flag(APP, ENHANCED_UI),
                    Call::Frame(WIN)
                ]
            ])
        );
        assert_eq!(
            ax.lines,
            [
                "[orthant] eui: disabled pid=4242",
                "[orthant] eui: restored pid=4242"
            ]
        );
    }

    #[test]
    fn unreadable_eui_verification_stops_and_defers_the_possible_restore() {
        for error in [
            CannotComplete,
            InvalidElement,
            Other(FAILURE),
            Other(NO_VALUE),
        ] {
            for (at, reason) in [
                (3, PlaceFailure::EuiDisableFailed),
                (10, PlaceFailure::EuiRestoreDeferred),
            ] {
                let mut ax = enhanced();
                ax.flag_write_error = Some(Other(-25208));
                ax.fail_at = Some((at, error));
                let mut ledger = EuiRestoreLedger::default();
                let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
                assert_eq!(outcome, failed(reason, None), "{at} {error:?}");
                let debt = deferred.expect("write may have taken effect");
                assert!(ledger.owns(PROCESS, debt.generation));
                assert_eq!(ax.calls().len(), at + 1);
                assert_eq!(ax.calls()[at], flag(APP, ENHANCED_UI));
                if at == 3 {
                    assert!(ax.lines.is_empty());
                    assert_eq!(ax.writes(), [eui(false)]);
                } else {
                    assert_eq!(ax.lines, ["[orthant] eui: disabled pid=4242"]);
                }
            }
        }
    }

    #[test]
    fn unverified_eui_disable_stops_placement_when_the_flag_is_still_on() {
        let mut ax = enhanced();
        ax.fail_at = Some((2, Other(-25208)));
        assert_eq!(place(&mut ax), failed(PlaceFailure::EuiDisableFailed, None));
        assert!(ax.lines.is_empty());
        assert_eq!(
            ax.calls(),
            calls_of(&[&preflight(), &[eui(false), flag(APP, ENHANCED_UI)]])
        );
    }

    #[test]
    fn unverified_eui_restore_renews_the_debt_when_the_flag_is_still_off() {
        let mut ax = fake();
        ax.flags.insert((APP, ENHANCED_UI), Ok(Some(false)));
        ax.fail_at = Some((7, Other(-25208)));
        let mut ledger = EuiRestoreLedger::default();
        let old = ledger.owe(PROCESS);
        let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
        assert_eq!(outcome, failed(PlaceFailure::EuiRestoreDeferred, None));
        assert!(ax.lines.is_empty());
        let debt = deferred.expect("restore did not land");
        assert!(!ledger.owns(PROCESS, old));
        assert!(ledger.owns(PROCESS, debt.generation));
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &pass(),
                &[Call::Frame(WIN), eui(true), flag(APP, ENHANCED_UI)]
            ])
        );
    }

    #[test]
    fn apply_defers_eui_restore_when_target_hangs_mid_placement() {
        // Either pass, or the verify read. A timeout must be the final message.
        let calls = calls_of(&[
            &preflight(),
            &[eui(false)],
            &pass(),
            &[Call::Frame(WIN)],
            &pass(),
        ]);
        for at in 3..calls.len() {
            let mut ax = enhanced();
            ax.frozen = true;
            ax.fail_at = Some((at, CannotComplete));
            let mut ledger = EuiRestoreLedger::default();
            let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
            assert_eq!(outcome, failed(PlaceFailure::NotAnswering, None));
            assert_eq!(ax.calls(), calls[..=at]);
            let restore = deferred.expect("hung with EUI off");
            assert_eq!(restore.incarnation, PROCESS);
            assert!(ledger.owns(PROCESS, restore.generation));
        }
    }

    #[test]
    fn apply_restores_eui_inline_when_window_closes() {
        // A window can close during either pass or the verify read while
        // the application still answers. Only its restore may follow.
        let calls = calls_of(&[
            &preflight(),
            &[eui(false)],
            &pass(),
            &[Call::Frame(WIN)],
            &pass(),
        ]);
        for at in 3..calls.len() {
            let mut ax = enhanced();
            ax.frozen = true;
            ax.fail_at = Some((at, InvalidElement));
            let mut ledger = EuiRestoreLedger::default();
            let result = apply_frame(&mut ax, &mut ledger, &target(), WANT);
            assert_eq!(ax.calls(), calls_of(&[&calls[..=at], &[eui(true)]]));
            assert_eq!(result, (failed(PlaceFailure::TargetGone, None), None));
            assert!(!ledger.claim(PROCESS));
        }
    }

    #[test]
    fn apply_defers_only_unavailable_restores_when_window_closes() {
        for (error, retry) in [
            (CannotComplete, true),
            (Other(FAILURE), true),
            (InvalidElement, false),
        ] {
            let mut ax = enhanced();
            ax.unreadable.insert(WIN, InvalidElement);
            ax.fail_at = Some((8, error));
            let mut ledger = EuiRestoreLedger::default();
            let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
            assert_eq!(outcome, failed(PlaceFailure::TargetGone, None));
            assert_eq!(
                ax.calls(),
                calls_of(&[
                    &preflight(),
                    &[eui(false)],
                    &pass(),
                    &[Call::Frame(WIN), eui(true)]
                ])
            );
            if retry {
                let restore = deferred.expect("restore did not land");
                assert_eq!(restore.incarnation, PROCESS);
                assert!(ledger.owns(PROCESS, restore.generation));
            } else {
                assert_eq!(deferred, None);
                assert!(!ledger.claim(PROCESS));
            }
        }
    }

    #[test]
    fn apply_claims_owed_debt_and_restores_without_extra_disable_when_still_off() {
        let mut ax = fake();
        ax.flags.insert((APP, ENHANCED_UI), Ok(Some(false)));
        let mut ledger = EuiRestoreLedger::default();
        let old = ledger.owe(PROCESS);
        assert_eq!(
            apply_frame(&mut ax, &mut ledger, &target(), WANT),
            (PlaceOutcome::Placed { landed: WANT }, None)
        );
        assert!(!ledger.owns(PROCESS, old));
        assert!(!ledger.claim(PROCESS));
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &pass(),
                &[Call::Frame(WIN), eui(true), Call::Frame(WIN)]
            ])
        );
    }

    #[test]
    fn apply_disables_again_when_owed_debt_was_turned_back_on_externally() {
        let mut ax = enhanced();
        let mut ledger = EuiRestoreLedger::default();
        let old = ledger.owe(PROCESS);
        assert_eq!(
            apply_frame(&mut ax, &mut ledger, &target(), WANT),
            (PlaceOutcome::Placed { landed: WANT }, None)
        );
        assert!(!ledger.owns(PROCESS, old));
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &[eui(false)],
                &pass(),
                &[Call::Frame(WIN), eui(true), Call::Frame(WIN)]
            ])
        );
    }

    #[test]
    fn apply_defers_eui_restore_when_final_restore_write_returns_unavailable() {
        for error in [CannotComplete, Other(FAILURE)] {
            let mut ax = enhanced();
            ax.fail_at = Some((8, error));
            let mut ledger = EuiRestoreLedger::default();
            let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
            assert_eq!(outcome, failed(PlaceFailure::EuiRestoreDeferred, None));
            assert_eq!(
                ax.calls(),
                calls_of(&[
                    &preflight(),
                    &[eui(false)],
                    &pass(),
                    &[Call::Frame(WIN), eui(true)]
                ])
            );
            let restore = deferred.expect("restore did not land");
            assert_eq!(restore.incarnation, PROCESS);
            assert!(ledger.owns(PROCESS, restore.generation));
        }
    }

    #[test]
    fn apply_leaves_eui_untouched_when_incarnation_is_unidentifiable() {
        let mut ax = enhanced();
        ax.incarnation = None;
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        assert_eq!(
            ax.calls(),
            calls_of(&[&preflight(), &pass(), &[Call::Frame(WIN), Call::Frame(WIN)]])
        );
    }

    #[test]
    fn apply_reasserts_once_on_cross_display_size_mismatch_then_restores_eui() {
        let mut ax = enhanced();
        // macOS retained the old height on a cross-scale move.
        ax.first_frame = Some(WinRect::new(WANT.x, WANT.y, WANT.width, FRAME.height));
        assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
        assert_eq!(
            ax.calls(),
            calls_of(&[
                &preflight(),
                &[eui(false)],
                &pass(),
                &[Call::Frame(WIN)],
                &pass(),
                &[eui(true), Call::Frame(WIN)]
            ])
        );
    }

    #[test]
    fn unreadable_eui_re_defers_claimed_debt_but_a_missing_attribute_clears_it() {
        for (error, reason) in [
            (CannotComplete, PlaceFailure::NotAnswering),
            (Other(FAILURE), PlaceFailure::EuiUnavailable),
        ] {
            let mut ax = fake();
            ax.flags.insert((APP, ENHANCED_UI), Err(error));
            let mut ledger = EuiRestoreLedger::default();
            let old = ledger.owe(PROCESS);
            let (outcome, deferred) = apply_frame(&mut ax, &mut ledger, &target(), WANT);
            assert_eq!(outcome, failed(reason, None));
            assert_eq!(ax.calls(), preflight());
            let restore = deferred.expect("inherited debt");
            assert!(!ledger.owns(PROCESS, old));
            assert!(ledger.owns(PROCESS, restore.generation));
            let mut ax = fake();
            assert_eq!(
                apply_frame(&mut ax, &mut ledger, &target(), WANT),
                (PlaceOutcome::Placed { landed: WANT }, None)
            );
            assert_eq!(ax.writes(), pass());
            assert!(!ledger.claim(PROCESS));
        }
    }

    #[test]
    fn a_disappearing_attribute_leaves_nothing_to_restore() {
        for at in [2, 8] {
            let mut ax = enhanced();
            ax.fail_at = Some((at, Other(UNSUPPORTED)));
            assert_eq!(place(&mut ax), PlaceOutcome::Placed { landed: WANT });
            let mut calls = calls_of(&[&preflight(), &[eui(false)], &pass(), &[Call::Frame(WIN)]]);
            if at == 8 {
                calls.push(eui(true));
            }
            calls.push(Call::Frame(WIN));
            assert_eq!(ax.calls(), calls);
        }
    }
}

//! The Accessibility API as capture and placement use it: one trait, so the
//! decisions (`super::windows`) run against a scripted fake in tests and
//! against the real calls (`super::ax_sys`) in the app.
//!
//! Every read keeps its error. A hung app answers each message with
//! `kAXErrorCannotComplete`, one full messaging timeout at a time, and that
//! error is the only sign it has stopped answering (1.2.0's `boolAttribute`).

use super::eui::{AppIncarnation, AxOutcome};
use super::windows::ENHANCED_UI;
use crate::geometry::WinRect;
use crate::log::Sink;

/// `kAXErrorCannotComplete`: messaging failed, usually an app not answering.
pub const CANNOT_COMPLETE: i32 = -25204;
/// `kAXErrorInvalidUIElement`: the element is gone (its window closed, its app quit).
pub const INVALID_ELEMENT: i32 = -25202;
/// `kAXErrorFailure`: it did not work, without saying why.
pub const FAILURE: i32 = -25200;

/// What an Accessibility call failed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxError {
    /// `kAXErrorCannotComplete` (-25204).
    CannotComplete,
    /// `kAXErrorInvalidUIElement` (-25202).
    InvalidElement,
    /// Any other code, as AX returned it.
    Other(i32),
}

impl AxError {
    /// The error for a failed call's `AXError` code (never 0, `kAXErrorSuccess`).
    pub fn from_code(code: i32) -> AxError {
        match code {
            CANNOT_COMPLETE => AxError::CannotComplete,
            INVALID_ELEMENT => AxError::InvalidElement,
            other => AxError::Other(other),
        }
    }
}

/// The codes an ordinary app answers for an attribute it does not have, which
/// `flag` returns as `Ok(None)`: AttributeUnsupported -25205, NotImplemented
/// -25208, NoValue -25212, ParameterizedAttributeUnsupported -25213 (the
/// attribute cases of `AXOutcome.gone` in 1.2.0's `EUIPolicy.swift`).
pub fn attribute_absent(code: i32) -> bool {
    matches!(code, -25205 | -25208 | -25212 | -25213)
}

/// What a `flag` read that failed with `code` answers: `Ok(None)` for an
/// absent attribute, else the error.
pub fn flag_error(code: i32) -> Result<Option<bool>, AxError> {
    if attribute_absent(code) {
        Ok(None)
    } else {
        Err(AxError::from_code(code))
    }
}

/// Chrome can change Enhanced UI yet report kAXErrorNotImplemented.
/// Only a fresh read of the same flag can confirm that write. None means
/// we could not tell whether it changed, so a disable may need undoing.
pub fn flag_write_outcome(
    pid: i32,
    name: &str,
    value: bool,
    result: Result<(), AxError>,
    read: impl FnOnce() -> Result<Option<bool>, AxError>,
    sink: &mut dyn Sink,
) -> Option<AxOutcome> {
    if name != ENHANCED_UI {
        return Some(result.map_or_else(Into::into, |()| AxOutcome::Ok));
    }
    match result {
        Ok(()) => {}
        Err(AxError::Other(-25208)) => match read() {
            Ok(Some(actual)) if actual == value => {}
            Ok(Some(_)) => return Some(AxOutcome::Unavailable),
            Ok(None) | Err(_) => return None,
        },
        Err(error) => return Some(error.into()),
    }
    let event = if value {
        "eui: restored"
    } else {
        "eui: disabled"
    };
    sink.line(event, &[("pid", pid.to_string())]);
    Some(AxOutcome::Ok)
}

/// A frame's two reads, `AXPosition` then `AXSize`, as one answer. An error
/// that ends a capture or a placement at once wins wherever it came from,
/// `CannotComplete` before `InvalidElement`, so a size read that timed out is
/// never hidden behind a position that failed otherwise; else the position's
/// error, then the size's (1.2.0's `frameAndError`).
pub fn frame_reads<P, S>(
    position: Result<P, AxError>,
    size: Result<S, AxError>,
) -> Result<(P, S), AxError> {
    match (position, size) {
        (Ok(p), Ok(s)) => Ok((p, s)),
        (Err(e), Ok(_)) | (Ok(_), Err(e)) => Err(e),
        (Err(p), Err(s)) => Err([AxError::CannotComplete, AxError::InvalidElement]
            .into_iter()
            .find(|e| *e == p || *e == s)
            .unwrap_or(p)),
    }
}

pub trait Ax {
    type El: Clone;
    /// `AXIsProcessTrusted`, read each call.
    fn trusted(&self) -> bool;
    /// `NSWorkspace`'s `frontmostApplication`: its process ID and localized name.
    fn frontmost(&self) -> Option<(i32, String)>;
    /// The app's top-level element (`AXUIElementCreateApplication`).
    fn app(&self, pid: i32) -> Self::El;
    /// `AXFocusedWindow`; `None` when it holds no element.
    fn focused_window(&self, app: &Self::El) -> Result<Option<Self::El>, AxError>;
    /// `AXWindows`, the elements it holds.
    fn windows(&self, app: &Self::El) -> Result<Vec<Self::El>, AxError>;
    /// `AXRole`.
    fn role(&self, el: &Self::El) -> Result<String, AxError>;
    /// A boolean attribute; `None`: the element has no such attribute.
    fn flag(&self, el: &Self::El, name: &str) -> Result<Option<bool>, AxError>;
    /// The pid and kernel start time, if the process can be identified.
    fn incarnation(&self, pid: i32) -> Option<AppIncarnation>;
    /// Keep an inconclusive readback distinct when deciding whether to
    /// restore after a failed disable.
    fn set_flag_checked(&mut self, el: &Self::El, name: &str, value: bool) -> Option<AxOutcome>;
    /// An unverified restore must stay retryable.
    fn set_flag(&mut self, el: &Self::El, name: &str, value: bool) -> AxOutcome {
        self.set_flag_checked(el, name, value)
            .unwrap_or(AxOutcome::Unavailable)
    }
    fn beep(&mut self);
    /// `AXPosition` then `AXSize`; stops after a `CannotComplete` position.
    fn frame(&self, el: &Self::El) -> Result<WinRect, AxError>;
    /// Writes `AXSize`.
    fn set_size(&mut self, el: &Self::El, w: f64, h: f64) -> Result<(), AxError>;
    /// Writes `AXPosition`.
    fn set_position(&mut self, el: &Self::El, x: f64, y: f64) -> Result<(), AxError>;
}

/// A scripted Accessibility API that counts every call, for the decisions'
/// tests. Elements are numbers: the app is [`FakeAx::APP`] whatever its
/// process, and windows are the numbers a test names.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    /// One call, as made.
    #[derive(Clone, Debug, PartialEq)]
    pub enum Call {
        Trusted,
        Frontmost,
        App(i32),
        FocusedWindow(u32),
        Windows(u32),
        Role(u32),
        Flag(u32, String),
        Frame(u32),
        Beep,
        SetFlag(u32, String, bool),
        SetSize(u32, f64, f64),
        SetPosition(u32, f64, f64),
    }

    impl Call {
        pub fn is_write(&self) -> bool {
            matches!(
                self,
                Call::SetSize(..) | Call::SetPosition(..) | Call::SetFlag(..)
            )
        }

        /// The element a call was made on, if any.
        fn element(&self) -> Option<u32> {
            match self {
                Call::Trusted | Call::Frontmost | Call::App(_) | Call::Beep => None,
                Call::FocusedWindow(e) | Call::Windows(e) | Call::Role(e) | Call::Frame(e) => {
                    Some(*e)
                }
                Call::Flag(e, _)
                | Call::SetFlag(e, ..)
                | Call::SetSize(e, ..)
                | Call::SetPosition(e, ..) => Some(*e),
            }
        }
    }

    /// The app and the windows it reports. Reads answer from the script;
    /// writes move a window's modelled frame unless scripted not to.
    pub struct FakeAx {
        pub trusted: Cell<bool>,
        /// Owner of the captured app element, independent of later focus.
        app_pid: i32,
        pub incarnation: Option<AppIncarnation>,
        /// A one-off frame returned by the first read (e.g. a scale change).
        pub first_frame: Option<WinRect>,
        pub frontmost: Option<(i32, String)>,
        pub focused: Result<Option<u32>, AxError>,
        pub windows: Result<Vec<u32>, AxError>,
        /// By element; an element not listed is an `AXWindow`.
        pub roles: HashMap<u32, Result<String, AxError>>,
        /// By element and attribute; one not listed is absent (`Ok(None)`).
        pub flags: HashMap<(u32, &'static str), Result<Option<bool>, AxError>>,
        /// The setter may report an error even after the value changed.
        pub flag_write_error: Option<AxError>,
        pub lines: Vec<String>,
        /// Each window's frame, as writes leave it.
        pub frames: RefCell<HashMap<u32, WinRect>>,
        /// Every frame read of this element answers this error.
        pub unreadable: HashMap<u32, AxError>,
        /// Every call on this element answers this error: a closed window
        /// (`InvalidElement`), a hung app (`CannotComplete`).
        pub dead: HashMap<u32, AxError>,
        /// The call at this index, counting every call from 0, answers this
        /// error instead of the script.
        pub fail_at: Option<(usize, AxError)>,
        /// Every size write answers this error and leaves the size.
        pub size_refused: Option<AxError>,
        /// Writes answer `Ok` and move nothing.
        pub frozen: bool,
        /// Where a position write lands, relative to where it was asked.
        pub nudge: (f64, f64),
        /// Every call, in order.
        pub calls: RefCell<Vec<Call>>,
        /// Whether the last frame read answered a frame.
        pub last_frame_ok: Cell<Option<bool>>,
    }

    impl FakeAx {
        /// The app's element.
        pub const APP: u32 = 1;

        /// A trusted session with `pid`'s app in front, its focused window
        /// `window` at `frame`, and that window its only one.
        pub fn with_window(pid: i32, name: &str, window: u32, frame: WinRect) -> FakeAx {
            FakeAx {
                trusted: Cell::new(true),
                app_pid: pid,
                incarnation: None,
                first_frame: None,
                frontmost: Some((pid, name.to_string())),
                focused: Ok(Some(window)),
                windows: Ok(vec![window]),
                roles: HashMap::new(),
                flags: HashMap::new(),
                flag_write_error: None,
                lines: Vec::new(),
                frames: RefCell::new(HashMap::from([(window, frame)])),
                unreadable: HashMap::new(),
                dead: HashMap::new(),
                fail_at: None,
                size_refused: None,
                frozen: false,
                nudge: (0.0, 0.0),
                calls: RefCell::new(Vec::new()),
                last_frame_ok: Cell::new(None),
            }
        }

        pub fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }

        pub fn writes(&self) -> Vec<Call> {
            self.calls().into_iter().filter(Call::is_write).collect()
        }

        /// Records the call, and answers the error the script holds for it,
        /// if any: `fail_at` for this index, then a dead element.
        fn call(&self, call: Call) -> Option<AxError> {
            let element = call.element();
            let index = {
                let mut calls = self.calls.borrow_mut();
                calls.push(call);
                calls.len() - 1
            };
            if let Some((at, error)) = self.fail_at
                && at == index
            {
                return Some(error);
            }
            element.and_then(|e| self.dead.get(&e).copied())
        }

        fn frame_of(&self, el: u32) -> WinRect {
            self.frames
                .borrow()
                .get(&el)
                .copied()
                .unwrap_or(WinRect::new(0.0, 0.0, 0.0, 0.0))
        }
    }

    /// A flag read's error as `ax_sys` maps it (`super::flag_error`): an
    /// absent attribute is `None`.
    fn flag_answer(error: AxError) -> Result<Option<bool>, AxError> {
        match error {
            AxError::Other(code) => flag_error(code),
            other => Err(other),
        }
    }

    impl Ax for FakeAx {
        type El = u32;

        fn trusted(&self) -> bool {
            self.call(Call::Trusted);
            self.trusted.get()
        }

        fn frontmost(&self) -> Option<(i32, String)> {
            self.call(Call::Frontmost);
            self.frontmost.clone()
        }

        fn app(&self, pid: i32) -> u32 {
            self.call(Call::App(pid));
            FakeAx::APP
        }

        fn focused_window(&self, app: &u32) -> Result<Option<u32>, AxError> {
            if let Some(error) = self.call(Call::FocusedWindow(*app)) {
                return Err(error);
            }
            self.focused
        }

        fn windows(&self, app: &u32) -> Result<Vec<u32>, AxError> {
            if let Some(error) = self.call(Call::Windows(*app)) {
                return Err(error);
            }
            self.windows.clone()
        }

        fn role(&self, el: &u32) -> Result<String, AxError> {
            if let Some(error) = self.call(Call::Role(*el)) {
                return Err(error);
            }
            self.roles.get(el).cloned().unwrap_or(Ok("AXWindow".into()))
        }

        fn flag(&self, el: &u32, name: &str) -> Result<Option<bool>, AxError> {
            if let Some(error) = self.call(Call::Flag(*el, name.into())) {
                return flag_answer(error);
            }
            match self.flags.iter().find(|((e, n), _)| e == el && *n == name) {
                Some((_, Err(error))) => flag_answer(*error),
                Some((_, answer)) => *answer,
                None => Ok(None),
            }
        }

        fn incarnation(&self, pid: i32) -> Option<AppIncarnation> {
            self.incarnation.filter(|app| app.pid == pid)
        }

        fn set_flag_checked(&mut self, el: &u32, name: &str, value: bool) -> Option<AxOutcome> {
            let result = if let Some(error) = self.call(Call::SetFlag(*el, name.into(), value)) {
                Err(error)
            } else {
                if let Some((_, flag)) = self
                    .flags
                    .iter_mut()
                    .find(|((e, n), _)| e == el && *n == name)
                {
                    *flag = Ok(Some(value));
                }
                self.flag_write_error.map_or(Ok(()), Err)
            };
            let mut lines = Vec::new();
            let outcome = flag_write_outcome(
                self.app_pid,
                name,
                value,
                result,
                || self.flag(el, name),
                &mut lines,
            );
            self.lines.extend(lines);
            outcome
        }

        fn beep(&mut self) {
            self.call(Call::Beep);
        }

        fn frame(&self, el: &u32) -> Result<WinRect, AxError> {
            let error = self
                .call(Call::Frame(*el))
                .or_else(|| self.unreadable.get(el).copied());
            let first = self.last_frame_ok.replace(Some(error.is_none())).is_none();
            if first
                && error.is_none()
                && let Some(frame) = self.first_frame
            {
                return Ok(frame);
            }
            match error {
                Some(error) => Err(error),
                None => Ok(self.frame_of(*el)),
            }
        }

        fn set_size(&mut self, el: &u32, w: f64, h: f64) -> Result<(), AxError> {
            if let Some(error) = self.call(Call::SetSize(*el, w, h)).or(self.size_refused) {
                return Err(error);
            }
            if !self.frozen {
                let mut frame = self.frame_of(*el);
                (frame.width, frame.height) = (w, h);
                self.frames.borrow_mut().insert(*el, frame);
            }
            Ok(())
        }

        fn set_position(&mut self, el: &u32, x: f64, y: f64) -> Result<(), AxError> {
            if let Some(error) = self.call(Call::SetPosition(*el, x, y)) {
                return Err(error);
            }
            if !self.frozen {
                let mut frame = self.frame_of(*el);
                (frame.x, frame.y) = (x + self.nudge.0, y + self.nudge.1);
                self.frames.borrow_mut().insert(*el, frame);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AxError::{CannotComplete, InvalidElement, Other};

    #[test]
    fn ordinary_flag_writes_keep_their_outcome_without_a_readback() {
        use AxOutcome::{Gone, Unavailable};
        let never = || panic!("unexpected read");
        for (name, value, result, expected, event) in [
            (ENHANCED_UI, false, Ok(()), AxOutcome::Ok, Some("disabled")),
            (ENHANCED_UI, true, Ok(()), AxOutcome::Ok, Some("restored")),
            (ENHANCED_UI, true, Err(InvalidElement), Gone, None),
            (ENHANCED_UI, true, Err(Other(FAILURE)), Unavailable, None),
            (ENHANCED_UI, false, Err(CannotComplete), Unavailable, None),
            ("AXFullScreen", false, Err(Other(-25208)), Gone, None),
        ] {
            let mut lines = Vec::<String>::new();
            let outcome = flag_write_outcome(42, name, value, result, never, &mut lines);
            assert_eq!(outcome, Some(expected));
            let expected = event.map(|event| format!("[orthant] eui: {event} pid=42"));
            assert_eq!(lines, expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_frame_read_never_hides_an_error_that_ends_a_placement() {
        let cases = [
            // The position timed out: `frame` reads no size, and this is the answer.
            (
                Err(CannotComplete),
                Err(Other(FAILURE)),
                Err(CannotComplete),
            ),
            // The size timed out behind a position that failed otherwise.
            (
                Err(Other(FAILURE)),
                Err(CannotComplete),
                Err(CannotComplete),
            ),
            // The window went away between the two reads.
            (
                Err(Other(FAILURE)),
                Err(InvalidElement),
                Err(InvalidElement),
            ),
            (
                Err(InvalidElement),
                Err(Other(FAILURE)),
                Err(InvalidElement),
            ),
            // Neither ends a placement: the position's, as 1.2.0 reported it.
            (Err(Other(FAILURE)), Err(Other(-25212)), Err(Other(FAILURE))),
            (Ok("p"), Err(Other(-25212)), Err(Other(-25212))),
            (Ok("p"), Ok("s"), Ok(("p", "s"))),
        ];
        for (position, size, want) in cases {
            assert_eq!(
                frame_reads(position, size),
                want,
                "{position:?} then {size:?}"
            );
        }
    }
}

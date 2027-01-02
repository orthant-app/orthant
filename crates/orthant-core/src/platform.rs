//! Global hotkeys, displays and native events.
//!
//! macOS registers `chord::carbon_key_code(chord.physical)` with
//! `chord.mods.carbon_mask()`: a key's position. Windows registers
//! `chord::windows_virtual_key(chord.windows_key())` with
//! `chord.mods.windows_flags()`: a key's meaning under the layout it was
//! recorded on. A recorded chord reaches registration unchanged.

use crate::chord::KeyChord;
use crate::session::{DisplayId, SessionId};
use std::time::Instant;

/// The caller's name for one registration, unique among live ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HotkeyId(pub u32);

impl HotkeyId {
    /// The original single-chord controller's registration.
    pub const SUMMON: HotkeyId = HotkeyId(1);

    pub const SHORTCUT_MAX: u32 = 899;

    pub fn is_shortcut(self) -> bool {
        self.0 <= Self::SHORTCUT_MAX
    }
}

/// Why a chord did not register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegisterError {
    /// The chord's key has no code this platform registers by: no Carbon key
    /// code on macOS, no virtual key on Windows (a keypad digit, for one).
    Unregistrable,
    /// The system refused because the chord is already registered, by
    /// another app or by this one.
    Taken,
    /// Any other refusal, with the system's raw status.
    Os(i64),
}

impl RegisterError {
    /// The `error=` value of a `hotkey: refused` line.
    pub fn describe(&self) -> String {
        match self {
            RegisterError::Unregistrable => "unregistrable".into(),
            RegisterError::Taken => "taken".into(),
            RegisterError::Os(status) => format!("os:{status}"),
        }
    }
}

pub trait Hotkeys {
    /// Registers `chord` under `id`. Registering an `id` that is live replaces
    /// its chord.
    fn register(&mut self, id: HotkeyId, chord: &KeyChord) -> Result<(), RegisterError>;

    /// Removes the registration under `id`; a no-op when there is none.
    fn unregister(&mut self, id: HotkeyId);

    /// Removes only global shortcuts. A live overlay keeps its session grabs.
    fn unregister_all_shortcuts(&mut self);

    /// Takes the overlay's session keys: Esc, Return, keypad Enter (macOS),
    /// the arrows, Shift with the arrows, and Cmd+S or Ctrl+S. True when Esc
    /// and Return were both taken, without which the overlay must not open.
    fn grab_overlay_keys(&mut self) -> bool;

    /// Releases every session key `grab_overlay_keys` took.
    fn release_overlay_keys(&mut self);
}

/// A display rectangle in top-left global points on macOS or physical pixels on Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// Whether the point is inside, edges included on the top and left only.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// `[x,y,w,h]`, the form the log and the graders use.
    pub fn describe(&self) -> String {
        crate::log::format_rect(crate::geometry::WinRect::new(
            self.x, self.y, self.w, self.h,
        ))
    }
}

/// One display, as the platform's own display list reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayInfo {
    /// The platform's display id (`NSScreenNumber` on macOS).
    pub id: DisplayId,
    /// The whole display.
    pub frame: Rect,
    /// The part a window may cover: on macOS the visible frame, without the
    /// menu bar and the Dock.
    pub visible: Rect,
    pub scale: f64,
}

/// An arrow key's direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// A session grab, by what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayKey {
    /// Esc.
    Dismiss,
    /// Return.
    Commit,
    /// Keypad Enter (macOS).
    CommitKeypad,
    /// Cmd+S or Ctrl+S.
    Save,
    /// An arrow, with Shift when `extend`.
    Arrow { dir: Direction, extend: bool },
}

impl OverlayKey {
    /// The `name=` value of an `overlay key:` line.
    pub fn name(&self) -> &'static str {
        match self {
            OverlayKey::Dismiss => "esc",
            OverlayKey::Commit => "return",
            OverlayKey::CommitKeypad => "keypad-enter",
            OverlayKey::Save => "save",
            OverlayKey::Arrow {
                dir: Direction::Left,
                ..
            } => "left",
            OverlayKey::Arrow {
                dir: Direction::Right,
                ..
            } => "right",
            OverlayKey::Arrow {
                dir: Direction::Up, ..
            } => "up",
            OverlayKey::Arrow {
                dir: Direction::Down,
                ..
            } => "down",
        }
    }
}

/// What reaches the app's one foreground task, which `main.rs` drains. Platform
/// code sends most of them; a panel sends `Overlay`. Presses are
/// stamped where they arrive (the Carbon handler on macOS), never where they
/// are handled.
#[derive(Clone, Copy, Debug)]
pub enum NativeEvent {
    TrayClicked,
    TrayAction(crate::tray::TrayAction),
    Ui(crate::screens::UiEvent),
    LoginStatus(crate::login_item::LoginItemStatus),
    SaveDue,
    KeyboardLayoutChanged,
    AppearanceChanged,
    AccessibilityPollTick,
    Reopen,
    QuitRequested,
    /// A registered chord, by its id.
    Hotkey {
        id: HotkeyId,
        pressed: Instant,
    },
    /// A session grab.
    OverlayKey {
        key: OverlayKey,
        pressed: Instant,
    },
    /// A press outside every overlay panel while a session is live.
    ClickAway,
    /// The displays changed (Orthant's `screensChanged` on macOS; on Windows
    /// `WM_DISPLAYCHANGE`, `SPI_SETWORKAREA` or a panel's `WM_DPICHANGED`).
    /// `reason` names what said so, for the log.
    DisplaysChanged {
        reason: &'static str,
    },
    /// What a panel of session `session` asks of the controller: a commit
    /// from a release, or a dismissal from a press outside its card.
    Overlay {
        session: SessionId,
        event: crate::controller::OverlayEvent,
    },
    /// An assistive client pressed one of the grid's buttons on the panel of
    /// `display` (AccessKit's `Click`). Not a key: it never logs an
    /// `overlay key:` line.
    /// `enabled` is false for a button drawn disabled (Place with nothing
    /// selected), whose press does nothing whatever is selected now.
    A11y {
        session: SessionId,
        display: DisplayId,
        action: crate::a11y::A11yAction,
        enabled: bool,
    },
    /// The answer to session `session`'s placement (`WindowControl::place`).
    Placed {
        session: SessionId,
        outcome: crate::target::PlaceOutcome,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_ids_stop_before_the_reserved_gap_and_overlay_grabs() {
        assert!(HotkeyId(0).is_shortcut());
        assert!(HotkeyId(899).is_shortcut());
        for id in [900, 901, 917, u32::MAX] {
            assert!(!HotkeyId(id).is_shortcut());
        }
    }

    #[test]
    fn rect_contains_its_top_left_but_not_its_far_edges() {
        let r = Rect {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        assert!(r.contains(10.0, 20.0));
        assert!(r.contains(39.9, 59.9));
        assert!(!r.contains(40.0, 30.0));
        assert!(!r.contains(20.0, 60.0));
        assert!(!r.contains(9.9, 30.0));
        assert_eq!(r.describe(), "[10,20,30,40]");
    }
}

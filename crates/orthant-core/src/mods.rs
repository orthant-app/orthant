//! The modifiers a chord holds, in no platform's encoding: Orthant's
//! `Modifiers` (`lib/core/key_chord.dart`). A chord becomes Carbon or Win32
//! modifier bits only at registration, through the two conversions here.

/// Carbon modifier masks (`lib/core/carbon_keys.dart`).
pub const CARBON_CONTROL: u32 = 4096;
pub const CARBON_OPTION: u32 = 2048;
pub const CARBON_CMD: u32 = 256;
pub const CARBON_SHIFT: u32 = 512;

/// `MOD_ALT`, `MOD_CONTROL`, `MOD_SHIFT`, `MOD_WIN` (`lib/core/windows_keys.dart`).
/// The registration adds `MOD_NOREPEAT` itself, as Orthant's runner does.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;

/// Which of the four modifiers are held. `meta` is Command on macOS and the
/// Windows key on Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl Mods {
    pub const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };

    /// No modifier held. A bound chord needs one: a bare global hotkey would
    /// take its key from every app.
    pub fn is_empty(self) -> bool {
        !(self.ctrl || self.alt || self.shift || self.meta)
    }

    /// The Carbon mask `RegisterEventHotKey` takes (`carbonModifiers`).
    pub fn carbon_mask(self) -> u32 {
        (if self.ctrl { CARBON_CONTROL } else { 0 })
            | (if self.alt { CARBON_OPTION } else { 0 })
            | (if self.shift { CARBON_SHIFT } else { 0 })
            | (if self.meta { CARBON_CMD } else { 0 })
    }

    /// Decode a stored Carbon mask without silently dropping unfamiliar flags.
    pub fn from_carbon_mask(mask: u32) -> Option<Self> {
        const KNOWN: u32 = CARBON_CONTROL | CARBON_OPTION | CARBON_SHIFT | CARBON_CMD;
        if mask & !KNOWN != 0 {
            return None;
        }
        Some(Self {
            ctrl: mask & CARBON_CONTROL != 0,
            alt: mask & CARBON_OPTION != 0,
            shift: mask & CARBON_SHIFT != 0,
            meta: mask & CARBON_CMD != 0,
        })
    }

    /// The `RegisterHotKey` flags, 0 when none is held (`windowsModifiers`).
    pub fn windows_flags(self) -> u32 {
        (if self.alt { MOD_ALT } else { 0 })
            | (if self.ctrl { MOD_CONTROL } else { 0 })
            | (if self.shift { MOD_SHIFT } else { 0 })
            | (if self.meta { MOD_WIN } else { 0 })
    }
}

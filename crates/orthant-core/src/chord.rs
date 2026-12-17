//! The one chord type in the app, and the tables that turn it into what
//! each platform registers. A port of Orthant's `KeyChord`
//! (`lib/core/key_chord.dart`), `lib/core/windows_keys.dart` and
//! `lib/core/carbon_keys.dart`. Platform-independent: both tables compile
//! everywhere, and each platform reads its own.
//!
//! macOS registers a chord by its key's *position* (`physical`, a USB HID
//! usage, as a Carbon key code). Windows registers it by the key's *meaning*
//! (`logical`, Flutter's logical key id, as a virtual key), because a Windows
//! hotkey is matched against the layout of whichever app is in front. A key
//! event carries both, so a chord always holds both.

use crate::identity::PlatformKind;
use crate::mods::Mods;
use crate::platform::{Direction, OverlayKey};

/// One key combination, holding both of the ways a platform names its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyChord {
    /// The key's position, as its USB HID usage. What macOS registers.
    pub physical: u32,
    /// What the key meant under the layout it was recorded on, as Flutter's
    /// `LogicalKeyboardKey.keyId`. What Windows registers; macOS never reads it.
    pub logical: u64,
    pub mods: Mods,
}

impl KeyChord {
    /// `physical` with the logical key the US layout gives it, or `None` when
    /// `physical` is not a key a shortcut may use. For a chord no key event
    /// produced: the defaults and the session grabs.
    pub fn us(physical: u32, mods: Mods) -> Option<KeyChord> {
        key(physical).map(|k| KeyChord {
            physical,
            logical: k.us_logical,
            mods,
        })
    }

    /// Whether both chords would register the same hotkey on this platform.
    pub fn same_chord_as(&self, other: &Self, platform: PlatformKind) -> bool {
        self.mods == other.mods && self.label_key(platform) == other.label_key(platform)
    }

    /// Decode a legacy macOS binding. The US logical key is a placeholder.
    pub fn from_carbon(code: u16, mask: u32) -> Option<Self> {
        let mods = Mods::from_carbon_mask(mask)?;
        if mods.is_empty() {
            return None;
        }
        Self::us(hid_from_mac_keycode(code)?, mods)
    }

    /// The keyboard layout labels a chord by physical position on macOS and
    /// by the registered key's logical id on Windows.
    pub(crate) fn label_key(&self, platform: PlatformKind) -> u64 {
        match platform {
            PlatformKind::Mac => self.physical.into(),
            PlatformKind::Windows => self.windows_key(),
        }
    }

    /// The id Windows registers, compares and labels this chord's key by
    /// (`KeyChord.windowsKey`): its logical key, except for the two keys the
    /// engine names with another key's id.
    pub fn windows_key(&self) -> u64 {
        windows_key_id(self.logical, self.physical)
    }
}

/// The USB HID usages (page 7) named in the default bindings, the log chord
/// and the overlay's session grabs.
pub mod hid {
    pub const C: u32 = 0x0007_0006;
    pub const G: u32 = 0x0007_000A;
    pub const I: u32 = 0x0007_000C;
    pub const J: u32 = 0x0007_000D;
    pub const K: u32 = 0x0007_000E;
    pub const O: u32 = 0x0007_0012;
    pub const P: u32 = 0x0007_0013;
    pub const S: u32 = 0x0007_0016;
    pub const U: u32 = 0x0007_0018;
    pub const ENTER: u32 = 0x0007_0028;
    /// Not a key a shortcut may use (`is_bindable` is false), so it has no
    /// `KeyChord::us` and no Carbon code here: each platform grabs it by its
    /// own constant.
    pub const ESCAPE: u32 = 0x0007_0029;
    pub const ARROW_RIGHT: u32 = 0x0007_004F;
    pub const ARROW_LEFT: u32 = 0x0007_0050;
    pub const ARROW_DOWN: u32 = 0x0007_0051;
    pub const ARROW_UP: u32 = 0x0007_0052;
    pub const NUMPAD_ENTER: u32 = 0x0007_0058;
}

/// Whether a shortcut may use the key at `physical`, a USB HID usage.
pub fn is_bindable(physical: u32) -> bool {
    key(physical).is_some()
}

/// The id a chord's key has on Windows (`windowsKeyId`): its `logical` key,
/// except where the engine names two keys with one id. It lowercases 0xC0 to
/// 0xDE, so Brazil's ABNT_C1 (the /? key) comes out as 0xE1 and ABNT_C2 (its
/// keypad separator) as 0xE2, the ids of VK_OEM_AX and VK_OEM_102 (the ISO key
/// beside left Shift). `physical` tells them apart, and the two ABNT keys
/// answer with their own virtual keys.
pub fn windows_key_id(logical: u64, physical: u32) -> u64 {
    if logical == 0xE1 && physical == HID_INTL_RO {
        return 0xC1;
    }
    if logical == 0xE2 && physical == HID_NUMPAD_COMMA {
        return 0xC2;
    }
    logical
}

/// The virtual key a chord whose Windows key id is `id` registers, or `None`
/// when Windows cannot bind it (`windowsVirtualKey`).
///
/// `None` for the keypad digits and decimal on purpose: each is two virtual
/// keys, one per NumLock state, so no single registration fires in both.
/// Keypad Enter too: Windows reports it as `VK_RETURN`, so the engine names it
/// `enter`, and a chord holding `numpadEnter` cannot come from a Windows
/// recording. And keypad `=`, which Windows reports as `VK_CLEAR` on US.
pub fn windows_virtual_key(id: u64) -> Option<u16> {
    if let Some(&(_, vk)) = VIRTUAL_KEYS.iter().find(|&&(logical, _)| logical == id) {
        return Some(vk);
    }
    // Letters: the engine names VK_A..VK_Z by the lowercase character.
    if (0x61..=0x7A).contains(&id) {
        return Some((id - 0x20) as u16);
    }
    // Digits: VK_0..VK_9 are the characters themselves.
    if (0x30..=0x39).contains(&id) {
        return Some(id as u16);
    }
    if OWN_IDS.contains(&id) {
        return Some(id as u16);
    }
    None
}

/// OEM and ABNT keys whose printed symbols vary with the Windows layout.
pub const WINDOWS_LABELLED_VKS: &[u16] = &[
    0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF, 0xC0, // OEM_1, PLUS, COMMA, MINUS, PERIOD, 2, 3
    0xC1, 0xC2, // ABNT_C1, ABNT_C2
    0xDB, 0xDC, 0xDD, 0xDE, // OEM_4, 5, 6, 7
    0xDF, 0xE1, 0xE2, // OEM_8, OEM_AX, OEM_102
];

/// The shortcut key id of a bindable Windows virtual key.
pub fn windows_key_of(vk: u16) -> Option<u64> {
    if let Some(&(logical, _)) = VIRTUAL_KEYS.iter().find(|&&(_, key)| key == vk) {
        return Some(logical);
    }
    let key = u64::from(vk);
    match key {
        0x41..=0x5A => Some(key + 0x20),
        0x30..=0x39 => Some(key),
        _ => OWN_IDS.contains(&key).then_some(key),
    }
}

/// Whether this shortcut would preempt a hotkey the Windows overlay needs.
pub fn collides_with_windows_overlay_grab(chord: &KeyChord) -> bool {
    let Some(vk) = windows_virtual_key(chord.windows_key()) else {
        return false;
    };
    let flags = chord.mods.windows_flags();
    WINDOWS_OVERLAY_GRABS
        .iter()
        .any(|grab| grab.vk == u32::from(vk) && grab.mods == flags)
}

/// The physical position with this logical key on a US layout.
pub(crate) fn us_physical_for(logical: u64) -> Option<u32> {
    KEYS.iter().find(|k| k.us_logical == logical).map(|k| k.hid)
}

/// The Carbon key code for the key at `physical` (`carbonKeyCode`).
pub fn carbon_key_code(physical: u32) -> Option<u16> {
    key(physical).map(|k| k.carbon)
}

/// The bindable key a Carbon key code names (`physicalFromCarbon`). The table
/// is one-to-one, so this is the exact inverse of `carbon_key_code`.
pub fn hid_from_mac_keycode(code: u16) -> Option<u32> {
    KEYS.iter().find(|k| k.carbon == code).map(|k| k.hid)
}

/// The bindable key a Windows scan code names: `scan` is the byte in bits 16
/// to 23 of a key message's `lParam`, `extended` its bit 24. Flutter's
/// `kWindowsToPhysicalKey`, which keys an extended scan code as
/// `0xE000 | scan`, over the keys a shortcut may use.
pub fn hid_from_windows_scan(scan: u32, extended: bool) -> Option<u32> {
    if scan > 0xFF {
        return None;
    }
    let code = scan as u16 | if extended { EXT } else { 0 };
    KEYS.iter().find(|k| k.scan == code).map(|k| k.hid)
}

/// One key a shortcut may use.
struct Key {
    /// USB HID usage (page 7).
    hid: u32,
    /// Flutter's logical key of the same name: what the US layout gives it.
    us_logical: u64,
    /// Carbon virtual key code.
    carbon: u16,
    /// Windows scan code, `0xE000 | scan` when extended.
    scan: u16,
}

fn key(physical: u32) -> Option<&'static Key> {
    KEYS.iter().find(|k| k.hid == physical)
}

const fn k(hid: u32, us_logical: u64, carbon: u16, scan: u16) -> Key {
    Key {
        hid,
        us_logical,
        carbon,
        scan,
    }
}

/// Flutter's logical key planes: printable keys are their Unicode character;
/// named keys live in the unprintable plane, keypad and international keys in
/// Flutter's own.
const UNPRINTABLE: u64 = 0x01_0000_0000;
const FLUTTER: u64 = 0x02_0000_0000;
/// Marks an extended Windows scan code.
const EXT: u16 = 0xE000;

const ENTER: u64 = UNPRINTABLE | 0x0D;
const BACKSPACE: u64 = UNPRINTABLE | 0x08;
const DELETE: u64 = UNPRINTABLE | 0x7F;
const NUM_LOCK: u64 = UNPRINTABLE | 0x10A;
const ARROW_DOWN: u64 = UNPRINTABLE | 0x301;
const ARROW_LEFT: u64 = UNPRINTABLE | 0x302;
const ARROW_RIGHT: u64 = UNPRINTABLE | 0x303;
const ARROW_UP: u64 = UNPRINTABLE | 0x304;
const END: u64 = UNPRINTABLE | 0x305;
const HOME: u64 = UNPRINTABLE | 0x306;
const PAGE_DOWN: u64 = UNPRINTABLE | 0x307;
const PAGE_UP: u64 = UNPRINTABLE | 0x308;
/// F1 is `f(1)`.
const fn f(n: u64) -> u64 {
    UNPRINTABLE | (0x800 + n)
}
const INTL_BACKSLASH: u64 = FLUTTER | 0x20;
const INTL_RO: u64 = FLUTTER | 0x21;
const INTL_YEN: u64 = FLUTTER | 0x22;
const NUMPAD_ENTER: u64 = FLUTTER | 0x20D;
const NUMPAD_MULTIPLY: u64 = FLUTTER | 0x22A;
const NUMPAD_ADD: u64 = FLUTTER | 0x22B;
const NUMPAD_COMMA: u64 = FLUTTER | 0x22C;
const NUMPAD_SUBTRACT: u64 = FLUTTER | 0x22D;
const NUMPAD_DECIMAL: u64 = FLUTTER | 0x22E;
const NUMPAD_DIVIDE: u64 = FLUTTER | 0x22F;
/// Numpad 0 is `numpad(0)`.
const fn numpad(n: u64) -> u64 {
    FLUTTER | (0x230 + n)
}
const NUMPAD_EQUAL: u64 = FLUTTER | 0x23D;
/// A printable key's logical id: its character.
const fn ch(c: u8) -> u64 {
    c as u64
}

const HID_INTL_RO: u32 = 0x0007_0087;
const HID_NUMPAD_COMMA: u32 = 0x0007_0085;

/// Every key a shortcut may use (`_usLogicalKeys`, `_physicalToCarbon`), in
/// Orthant's order, with its Windows scan code. Tab is absent on purpose: a
/// global hotkey would take Ctrl+Tab and Cmd+Tab from everything. Escape is
/// absent because it cancels the recorder.
static KEYS: [Key; 101] = [
    // Arrows, Return, Space.
    k(0x0007_0050, ARROW_LEFT, 123, EXT | 0x4B),
    k(0x0007_004F, ARROW_RIGHT, 124, EXT | 0x4D),
    k(0x0007_0051, ARROW_DOWN, 125, EXT | 0x50),
    k(0x0007_0052, ARROW_UP, 126, EXT | 0x48),
    k(0x0007_0028, ENTER, 36, 0x1C),
    k(0x0007_002C, ch(b' '), 49, 0x39),
    // Letters, kVK_ANSI codes.
    k(0x0007_0004, ch(b'a'), 0, 0x1E),
    k(0x0007_0005, ch(b'b'), 11, 0x30),
    k(0x0007_0006, ch(b'c'), 8, 0x2E),
    k(0x0007_0007, ch(b'd'), 2, 0x20),
    k(0x0007_0008, ch(b'e'), 14, 0x12),
    k(0x0007_0009, ch(b'f'), 3, 0x21),
    k(0x0007_000A, ch(b'g'), 5, 0x22),
    k(0x0007_000B, ch(b'h'), 4, 0x23),
    k(0x0007_000C, ch(b'i'), 34, 0x17),
    k(0x0007_000D, ch(b'j'), 38, 0x24),
    k(0x0007_000E, ch(b'k'), 40, 0x25),
    k(0x0007_000F, ch(b'l'), 37, 0x26),
    k(0x0007_0010, ch(b'm'), 46, 0x32),
    k(0x0007_0011, ch(b'n'), 45, 0x31),
    k(0x0007_0012, ch(b'o'), 31, 0x18),
    k(0x0007_0013, ch(b'p'), 35, 0x19),
    k(0x0007_0014, ch(b'q'), 12, 0x10),
    k(0x0007_0015, ch(b'r'), 15, 0x13),
    k(0x0007_0016, ch(b's'), 1, 0x1F),
    k(0x0007_0017, ch(b't'), 17, 0x14),
    k(0x0007_0018, ch(b'u'), 32, 0x16),
    k(0x0007_0019, ch(b'v'), 9, 0x2F),
    k(0x0007_001A, ch(b'w'), 13, 0x11),
    k(0x0007_001B, ch(b'x'), 7, 0x2D),
    k(0x0007_001C, ch(b'y'), 16, 0x15),
    k(0x0007_001D, ch(b'z'), 6, 0x2C),
    // Digits 1 to 9, then 0.
    k(0x0007_001E, ch(b'1'), 18, 0x02),
    k(0x0007_001F, ch(b'2'), 19, 0x03),
    k(0x0007_0020, ch(b'3'), 20, 0x04),
    k(0x0007_0021, ch(b'4'), 21, 0x05),
    k(0x0007_0022, ch(b'5'), 23, 0x06),
    k(0x0007_0023, ch(b'6'), 22, 0x07),
    k(0x0007_0024, ch(b'7'), 26, 0x08),
    k(0x0007_0025, ch(b'8'), 28, 0x09),
    k(0x0007_0026, ch(b'9'), 25, 0x0A),
    k(0x0007_0027, ch(b'0'), 29, 0x0B),
    // Punctuation, and the extra ISO key beside left Shift. Flutter's
    // `quote` is the double quote, 0x22.
    k(0x0007_002D, ch(b'-'), 27, 0x0C),
    k(0x0007_002E, ch(b'='), 24, 0x0D),
    k(0x0007_002F, ch(b'['), 33, 0x1A),
    k(0x0007_0030, ch(b']'), 30, 0x1B),
    k(0x0007_0031, ch(b'\\'), 42, 0x2B),
    k(0x0007_0033, ch(b';'), 41, 0x27),
    k(0x0007_0034, ch(b'"'), 39, 0x28),
    k(0x0007_0035, ch(b'`'), 50, 0x29),
    k(0x0007_0036, ch(b','), 43, 0x33),
    k(0x0007_0037, ch(b'.'), 47, 0x34),
    k(0x0007_0038, ch(b'/'), 44, 0x35),
    k(0x0007_0064, INTL_BACKSLASH, 10, 0x56),
    // Editing and navigation.
    k(0x0007_002A, BACKSPACE, 51, 0x0E),
    k(0x0007_004A, HOME, 115, EXT | 0x47),
    k(0x0007_004B, PAGE_UP, 116, EXT | 0x49),
    k(0x0007_004C, DELETE, 117, EXT | 0x53),
    k(0x0007_004D, END, 119, EXT | 0x4F),
    k(0x0007_004E, PAGE_DOWN, 121, EXT | 0x51),
    // F1 to F20.
    k(0x0007_003A, f(1), 122, 0x3B),
    k(0x0007_003B, f(2), 120, 0x3C),
    k(0x0007_003C, f(3), 99, 0x3D),
    k(0x0007_003D, f(4), 118, 0x3E),
    k(0x0007_003E, f(5), 96, 0x3F),
    k(0x0007_003F, f(6), 97, 0x40),
    k(0x0007_0040, f(7), 98, 0x41),
    k(0x0007_0041, f(8), 100, 0x42),
    k(0x0007_0042, f(9), 101, 0x43),
    k(0x0007_0043, f(10), 109, 0x44),
    k(0x0007_0044, f(11), 103, 0x57),
    k(0x0007_0045, f(12), 111, 0x58),
    k(0x0007_0068, f(13), 105, 0x64),
    k(0x0007_0069, f(14), 107, 0x65),
    k(0x0007_006A, f(15), 113, 0x66),
    k(0x0007_006B, f(16), 106, 0x67),
    k(0x0007_006C, f(17), 64, 0x68),
    k(0x0007_006D, f(18), 79, 0x69),
    k(0x0007_006E, f(19), 80, 0x6A),
    k(0x0007_006F, f(20), 90, 0x6B),
    // Numeric keypad, including its own Enter and decimal keys.
    k(0x0007_0053, NUM_LOCK, 71, EXT | 0x45),
    k(0x0007_0054, NUMPAD_DIVIDE, 75, EXT | 0x35),
    k(0x0007_0055, NUMPAD_MULTIPLY, 67, 0x37),
    k(0x0007_0056, NUMPAD_SUBTRACT, 78, 0x4A),
    k(0x0007_0057, NUMPAD_ADD, 69, 0x4E),
    k(0x0007_0058, NUMPAD_ENTER, 76, EXT | 0x1C),
    k(0x0007_0059, numpad(1), 83, 0x4F),
    k(0x0007_005A, numpad(2), 84, 0x50),
    k(0x0007_005B, numpad(3), 85, 0x51),
    k(0x0007_005C, numpad(4), 86, 0x4B),
    k(0x0007_005D, numpad(5), 87, 0x4C),
    k(0x0007_005E, numpad(6), 88, 0x4D),
    k(0x0007_005F, numpad(7), 89, 0x47),
    k(0x0007_0060, numpad(8), 91, 0x48),
    k(0x0007_0061, numpad(9), 92, 0x49),
    k(0x0007_0062, numpad(0), 82, 0x52),
    k(0x0007_0063, NUMPAD_DECIMAL, 65, 0x53),
    k(0x0007_0067, NUMPAD_EQUAL, 81, 0x59),
    k(HID_NUMPAD_COMMA, NUMPAD_COMMA, 95, 0x7E),
    // JIS keys with a dedicated position.
    k(HID_INTL_RO, INTL_RO, 94, 0x73),
    k(0x0007_0089, INTL_YEN, 93, 0x7D),
];

/// Every named key a shortcut can use on Windows, as (logical, virtual key):
/// the engine's `windowsToLogicalMap_`, inverted (`_virtualKeys`). Letters
/// and digits are computed in `windows_virtual_key`.
static VIRTUAL_KEYS: [(u64, u16); 49] = [
    (ENTER, 0x0D),
    (ch(b' '), 0x20),
    (BACKSPACE, 0x08),
    (PAGE_UP, 0x21),
    (PAGE_DOWN, 0x22),
    (END, 0x23),
    (HOME, 0x24),
    (ARROW_LEFT, 0x25),
    (ARROW_UP, 0x26),
    (ARROW_RIGHT, 0x27),
    (ARROW_DOWN, 0x28),
    (DELETE, 0x2E),
    (NUMPAD_MULTIPLY, 0x6A),
    (NUMPAD_ADD, 0x6B),
    (NUMPAD_COMMA, 0x6C),
    (NUMPAD_SUBTRACT, 0x6D),
    (NUMPAD_DIVIDE, 0x6F),
    (f(1), 0x70),
    (f(2), 0x71),
    (f(3), 0x72),
    (f(4), 0x73),
    (f(5), 0x74),
    (f(6), 0x75),
    (f(7), 0x76),
    (f(8), 0x77),
    (f(9), 0x78),
    (f(10), 0x79),
    (f(11), 0x7A),
    (f(12), 0x7B),
    (f(13), 0x7C),
    (f(14), 0x7D),
    (f(15), 0x7E),
    (f(16), 0x7F),
    (f(17), 0x80),
    (f(18), 0x81),
    (f(19), 0x82),
    (f(20), 0x83),
    (NUM_LOCK, 0x90),
    (ch(b';'), 0xBA),
    (ch(b'='), 0xBB),
    (ch(b','), 0xBC),
    (ch(b'-'), 0xBD),
    (ch(b'.'), 0xBE),
    (ch(b'/'), 0xBF),
    (ch(b'`'), 0xC0),
    (ch(b'['), 0xDB),
    (ch(b'\\'), 0xDC),
    (ch(b']'), 0xDD),
    (ch(b'"'), 0xDE),
];

/// Keys whose id is their virtual key (`_ownIds`): Brazil's two ABNT keys, as
/// `windows_key_id` gives them; VK_OEM_8, above the lowercased range; and
/// VK_OEM_AX and the ISO key, whose lowercase is their own id.
const OWN_IDS: [u64; 5] = [0xC1, 0xC2, 0xDF, 0xE1, 0xE2];

/// One session grab: Orthant's id for it, what it does, and what it registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinGrabSpec {
    pub id: i32,
    pub key: OverlayKey,
    pub name: &'static str,
    /// The name Orthant's `kGrabs` gives it, which its refusal line uses.
    pub orthant_name: &'static str,
    /// `RegisterHotKey` modifiers, without `MOD_NOREPEAT`.
    pub mods: u32,
    pub vk: u32,
    /// Esc and Enter: without either the overlay must not open.
    pub required: bool,
}

/// Session keys in registration order, with VK_RETURN covering both Enter keys.
pub const WINDOWS_OVERLAY_GRABS: &[WinGrabSpec] = {
    use Direction::*;
    const fn grab(
        id: i32,
        key: OverlayKey,
        name: &'static str,
        orthant_name: &'static str,
        mods: u32,
        vk: u32,
    ) -> WinGrabSpec {
        WinGrabSpec {
            id,
            key,
            name,
            orthant_name,
            mods,
            vk,
            required: matches!(key, OverlayKey::Dismiss | OverlayKey::Commit),
        }
    }
    const fn arrow(dir: Direction, extend: bool) -> OverlayKey {
        OverlayKey::Arrow { dir, extend }
    }
    const CTRL: u32 = 2;
    const SHIFT: u32 = 4;
    &[
        grab(901, OverlayKey::Dismiss, "esc", "Esc", 0, 0x1B),
        grab(902, OverlayKey::Commit, "return", "Enter", 0, 0x0D),
        grab(904, OverlayKey::Save, "save", "Ctrl+S", CTRL, 0x53),
        grab(910, arrow(Left, false), "left", "Left", 0, 0x25),
        grab(911, arrow(Right, false), "right", "Right", 0, 0x27),
        grab(912, arrow(Up, false), "up", "Up", 0, 0x26),
        grab(913, arrow(Down, false), "down", "Down", 0, 0x28),
        grab(
            914,
            arrow(Left, true),
            "shift-left",
            "Shift+Left",
            SHIFT,
            0x25,
        ),
        grab(
            915,
            arrow(Right, true),
            "shift-right",
            "Shift+Right",
            SHIFT,
            0x27,
        ),
        grab(916, arrow(Up, true), "shift-up", "Shift+Up", SHIFT, 0x26),
        grab(
            917,
            arrow(Down, true),
            "shift-down",
            "Shift+Down",
            SHIFT,
            0x28,
        ),
    ]
};

#[cfg(test)]
mod tests {
    //! Parity tests read `tests/fixtures/key_expectations.json`, generated
    //! by `key_expectations_test.dart` using Orthant's own functions.
    //! Focused examples below also pin individual key and modifier values.

    use super::*;
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn carbon_migration_rejects_unknown_keys_bits_and_bare_shortcuts() {
        let mods = Mods {
            ctrl: true,
            alt: true,
            shift: true,
            meta: true,
        };
        assert_eq!(Mods::from_carbon_mask(0), Some(Mods::NONE));
        assert_eq!(Mods::from_carbon_mask(0x1B00), Some(mods));
        for mask in [1, 0x0400, 0x2000, 0x8000_1000] {
            assert_eq!(Mods::from_carbon_mask(mask), None);
            assert_eq!(KeyChord::from_carbon(31, mask), None);
        }
        assert_eq!(KeyChord::from_carbon(31, 0), None);
        for code in [48, 53, 56, 0xFFFF] {
            assert_eq!(KeyChord::from_carbon(code, 0x1800), None);
        }
        assert_eq!(
            KeyChord::from_carbon(31, 0x1B00),
            Some(KeyChord {
                physical: hid::O,
                logical: 0x6F,
                mods
            })
        );
    }

    #[test]
    fn windows_hotkeys_compare_the_abnt_keys_separately_from_their_oem_aliases() {
        let mods = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        for (physical, logical, expected) in [(0x0007_0087, 0xE1, 0xC1), (0x0007_0085, 0xE2, 0xC2)]
        {
            let abnt = KeyChord {
                physical,
                logical,
                mods,
            };
            let other = KeyChord {
                physical: 0x0007_0064,
                ..abnt
            };
            let same_physical = KeyChord {
                logical: 0x22,
                ..abnt
            };
            assert_eq!(abnt.windows_key(), expected);
            assert_eq!(other.windows_key(), logical);
            assert!(!abnt.same_chord_as(&other, PlatformKind::Windows));
            assert!(abnt.same_chord_as(&same_physical, PlatformKind::Mac));
            assert!(!abnt.same_chord_as(
                &KeyChord {
                    mods: Mods::NONE,
                    ..abnt
                },
                PlatformKind::Mac
            ));
        }
    }

    #[test]
    fn windows_label_ids_reverse_virtual_keys_and_keep_oem_punctuation_distinct() {
        for (vk, expected) in [
            (0x0D, 0x01_0000_000D),
            (0x47, 0x67),
            (0x38, 0x38),
            (0xC0, 0x60),
            (0xDE, 0x22),
            (0xC1, 0xC1),
            (0xC2, 0xC2),
            (0xE1, 0xE1),
            (0xE2, 0xE2),
        ] {
            assert_eq!(windows_key_of(vk), Some(expected));
        }
        assert_eq!(windows_key_of(0xFFFF), None);
    }

    #[test]
    fn windows_overlay_collision_checks_virtual_key_and_exact_modifiers() {
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        let shift = Mods {
            shift: true,
            ..Mods::NONE
        };
        assert!(collides_with_windows_overlay_grab(
            &KeyChord::us(hid::S, ctrl).unwrap()
        ));
        for key in [
            hid::ARROW_LEFT,
            hid::ARROW_RIGHT,
            hid::ARROW_UP,
            hid::ARROW_DOWN,
        ] {
            assert!(collides_with_windows_overlay_grab(
                &KeyChord::us(key, Mods::NONE).unwrap()
            ));
            assert!(collides_with_windows_overlay_grab(
                &KeyChord::us(key, shift).unwrap()
            ));
            assert!(!collides_with_windows_overlay_grab(
                &KeyChord::us(key, ctrl).unwrap()
            ));
        }
        assert!(collides_with_windows_overlay_grab(
            &KeyChord::us(hid::ENTER, Mods::NONE).unwrap()
        ));
        assert!(!collides_with_windows_overlay_grab(
            &KeyChord::us(hid::ENTER, shift).unwrap()
        ));
        assert!(!collides_with_windows_overlay_grab(
            &KeyChord::us(
                hid::G,
                Mods {
                    meta: true,
                    alt: true,
                    shift: true,
                    ..Mods::NONE
                }
            )
            .unwrap()
        ));
    }

    const FIXTURE: &str = include_str!("../tests/fixtures/key_expectations.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture is JSON")
    }

    fn int(v: &Value) -> u64 {
        v.as_u64()
            .unwrap_or_else(|| panic!("not an unsigned integer: {v}"))
    }

    fn opt(v: &Value) -> Option<u64> {
        if v.is_null() { None } else { Some(int(v)) }
    }

    fn rows<'a>(fx: &'a Value, table: &str) -> &'a Vec<Value> {
        fx["tables"][table]
            .as_array()
            .unwrap_or_else(|| panic!("no table {table}"))
    }

    fn mods_from(names: &Value) -> Mods {
        let mut m = Mods::NONE;
        for name in names.as_array().expect("modifier names") {
            match name.as_str().expect("a modifier name") {
                "ctrl" => m.ctrl = true,
                "alt" => m.alt = true,
                "shift" => m.shift = true,
                "meta" => m.meta = true,
                other => panic!("unknown modifier {other}"),
            }
        }
        m
    }

    /// The fixture's case `name`.
    fn case<'a>(fx: &'a Value, name: &str) -> &'a Value {
        fx["cases"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no case {name}"))
    }

    /// Every HID usage on the keyboard page, plus every key Flutter knows.
    fn physical_domain(fx: &Value) -> BTreeSet<u32> {
        let mut all: BTreeSet<u32> = (0x0007_0000..=0x0007_00FF).collect();
        for v in fx["tables"]["physical_domain"]["extra"].as_array().unwrap() {
            all.insert(int(v) as u32);
        }
        all
    }

    fn report(failures: Vec<String>) {
        assert!(
            failures.is_empty(),
            "{} mismatches with Orthant:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    #[test]
    fn cases_match_orthant() {
        let fx = fixture();
        let cases = fx["cases"].as_array().unwrap();
        assert!(cases.len() >= 30, "fixture has {} cases", cases.len());
        let mut failures = Vec::new();
        for c in cases {
            let name = c["name"].as_str().unwrap();
            let physical = int(&c["physical"]) as u32;
            let logical = int(&c["logical"]);
            let mods = mods_from(&c["modifiers"]);
            let mut check = |what: &str, got: String, want: String| {
                if got != want {
                    failures.push(format!("{name}: {what} = {got}, Orthant says {want}"));
                }
            };
            check(
                "is_bindable",
                is_bindable(physical).to_string(),
                c["is_bindable"].to_string(),
            );
            let want_us = if c["us"].is_null() {
                None
            } else {
                Some(KeyChord {
                    physical: int(&c["us"]["physical"]) as u32,
                    logical: int(&c["us"]["logical"]),
                    mods: mods_from(&c["us"]["modifiers"]),
                })
            };
            check(
                "KeyChord::us",
                format!("{:?}", KeyChord::us(physical, mods)),
                format!("{want_us:?}"),
            );
            check(
                "carbon_key_code",
                format!("{:?}", carbon_key_code(physical).map(u64::from)),
                format!("{:?}", opt(&c["carbon_key_code"])),
            );
            check(
                "carbon_mask",
                mods.carbon_mask().to_string(),
                c["carbon_modifiers"].to_string(),
            );
            let id = windows_key_id(logical, physical);
            check(
                "windows_key_id",
                id.to_string(),
                c["windows_key_id"].to_string(),
            );
            let chord = KeyChord {
                physical,
                logical,
                mods,
            };
            check(
                "windows_key",
                chord.windows_key().to_string(),
                c["windows_key_id"].to_string(),
            );
            check(
                "windows_virtual_key",
                format!("{:?}", windows_virtual_key(id).map(u64::from)),
                format!("{:?}", opt(&c["windows_virtual_key"])),
            );
            check(
                "windows_flags",
                mods.windows_flags().to_string(),
                c["windows_modifiers"].to_string(),
            );
        }
        report(failures);
    }

    #[test]
    fn bindable_keys_and_us_logicals_match_orthant() {
        let fx = fixture();
        let want: BTreeMap<u32, u64> = rows(&fx, "bindable")
            .iter()
            .map(|r| (int(&r["physical"]) as u32, int(&r["us_logical"])))
            .collect();
        assert_eq!(want.len(), 101);
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        let mut failures = Vec::new();
        for physical in physical_domain(&fx) {
            let expected = want.get(&physical).map(|&logical| KeyChord {
                physical,
                logical,
                mods: ctrl,
            });
            if is_bindable(physical) != expected.is_some() {
                failures.push(format!(
                    "is_bindable({physical:#x}) = {}",
                    is_bindable(physical)
                ));
            }
            let got = KeyChord::us(physical, ctrl);
            if got != expected {
                failures.push(format!(
                    "KeyChord::us({physical:#x}) = {got:?}, want {expected:?}"
                ));
            }
        }
        report(failures);
    }

    #[test]
    fn carbon_key_codes_match_orthant() {
        let fx = fixture();
        let want: BTreeMap<u32, u64> = rows(&fx, "carbon_key_code")
            .iter()
            .map(|r| (int(&r["physical"]) as u32, int(&r["code"])))
            .collect();
        let mut failures = Vec::new();
        for physical in physical_domain(&fx) {
            let got = carbon_key_code(physical).map(u64::from);
            let expected = want.get(&physical).copied();
            if got != expected {
                failures.push(format!(
                    "carbon_key_code({physical:#x}) = {got:?}, want {expected:?}"
                ));
            }
        }
        report(failures);
    }

    #[test]
    fn mac_keycodes_match_orthant() {
        let fx = fixture();
        let want: BTreeMap<u16, u32> = rows(&fx, "hid_from_mac_keycode")
            .iter()
            .map(|r| (int(&r["code"]) as u16, int(&r["physical"]) as u32))
            .collect();
        let mut failures = Vec::new();
        for code in 0..=u16::MAX {
            let got = hid_from_mac_keycode(code);
            let expected = want.get(&code).copied();
            if got != expected {
                failures.push(format!(
                    "hid_from_mac_keycode({code}) = {got:?}, want {expected:?}"
                ));
            }
        }
        report(failures);
    }

    #[test]
    fn windows_scans_match_flutter() {
        let fx = fixture();
        let want: BTreeMap<(u32, bool), u32> = rows(&fx, "hid_from_windows_scan")
            .iter()
            .map(|r| {
                let key = (int(&r["scan"]) as u32, r["extended"].as_bool().unwrap());
                (key, int(&r["physical"]) as u32)
            })
            .collect();
        assert_eq!(want.len(), 101);
        let mut failures = Vec::new();
        for extended in [false, true] {
            for scan in 0..=0xFFu32 {
                let got = hid_from_windows_scan(scan, extended);
                let expected = want.get(&(scan, extended)).copied();
                if got != expected {
                    failures.push(format!(
                        "hid_from_windows_scan({scan:#x}, {extended}) = {got:?}, want {expected:?}"
                    ));
                }
            }
        }
        // A scan code is a byte: a wider value is not silently truncated onto one.
        assert_eq!(hid_from_windows_scan(0x11E, false), None);
        assert_eq!(hid_from_windows_scan(0xE04B, false), None);
        report(failures);
    }

    #[test]
    fn windows_virtual_keys_match_orthant() {
        let fx = fixture();
        let want: BTreeMap<u64, u64> = rows(&fx, "windows_virtual_key")
            .iter()
            .map(|r| (int(&r["id"]), int(&r["vk"])))
            .collect();
        let mut domain: BTreeSet<u64> = (0..=0xFFFF).collect();
        for v in fx["tables"]["logical_domain"]["extra"].as_array().unwrap() {
            domain.insert(int(v));
        }
        let mut failures = Vec::new();
        for id in domain {
            let got = windows_virtual_key(id).map(u64::from);
            let expected = want.get(&id).copied();
            if got != expected {
                failures.push(format!(
                    "windows_virtual_key({id:#x}) = {got:?}, want {expected:?}"
                ));
            }
        }
        report(failures);
    }

    #[test]
    fn windows_key_ids_match_orthant() {
        let fx = fixture();
        let table = &fx["tables"]["windows_key_id"];
        let exceptions: BTreeMap<(u64, u32), u64> = table["exceptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    (int(&r["logical"]), int(&r["physical"]) as u32),
                    int(&r["id"]),
                )
            })
            .collect();
        assert_eq!(exceptions.len(), 2, "the two ABNT keys");
        let mut logicals: BTreeSet<u64> = (0..=0x1FF).collect();
        for v in table["logical_extra"].as_array().unwrap() {
            logicals.insert(int(v));
        }
        let physicals = physical_domain(&fx);
        let mut failures = Vec::new();
        for &logical in &logicals {
            for &physical in &physicals {
                let got = windows_key_id(logical, physical);
                let expected = exceptions
                    .get(&(logical, physical))
                    .copied()
                    .unwrap_or(logical);
                if got != expected {
                    failures.push(format!(
                        "windows_key_id({logical:#x}, {physical:#x}) = {got:#x}, want {expected:#x}"
                    ));
                }
            }
        }
        report(failures);
    }

    #[test]
    fn modifiers_match_orthant() {
        let fx = fixture();
        let combos = rows(&fx, "modifiers");
        assert_eq!(combos.len(), 16);
        let mut failures = Vec::new();
        for r in combos {
            let m = mods_from(&r["modifiers"]);
            if m.is_empty() != r["is_empty"].as_bool().unwrap() {
                failures.push(format!("{m:?}.is_empty() = {}", m.is_empty()));
            }
            if u64::from(m.carbon_mask()) != int(&r["carbon"]) {
                failures.push(format!(
                    "{m:?}.carbon_mask() = {}, want {}",
                    m.carbon_mask(),
                    r["carbon"]
                ));
            }
            if u64::from(m.windows_flags()) != int(&r["windows"]) {
                failures.push(format!(
                    "{m:?}.windows_flags() = {}, want {}",
                    m.windows_flags(),
                    r["windows"]
                ));
            }
        }
        report(failures);
    }

    #[test]
    fn windows_uses_logical_after_layout_change() {
        // German: the physical Y key types z. macOS registers the Y position;
        // Windows registers the meaning, so the chord fires on VK_Z.
        let fx = fixture();
        let y = case(&fx, "rec.german-y.us");
        let z = case(&fx, "rec.german-z.us");
        let chord = KeyChord {
            physical: int(&y["physical"]) as u32,
            logical: int(&z["logical"]),
            mods: mods_from(&y["modifiers"]),
        };
        let vk_y = opt(&y["windows_virtual_key"]).expect("VK_Y");
        let vk_z = opt(&z["windows_virtual_key"]).expect("VK_Z");
        let carbon_y = opt(&y["carbon_key_code"]).expect("the Y position");
        let carbon_z = opt(&z["carbon_key_code"]).expect("the Z position");
        assert_ne!(vk_y, vk_z);
        assert_ne!(carbon_y, carbon_z);

        assert_eq!(
            windows_virtual_key(chord.windows_key()).map(u64::from),
            Some(vk_z)
        );
        assert_eq!(
            carbon_key_code(chord.physical).map(u64::from),
            Some(carbon_y)
        );
        // The recorded case Orthant's own code computed agrees.
        let recorded = case(&fx, "rec.german-y.recorded");
        assert_eq!(opt(&recorded["windows_virtual_key"]), Some(vk_z));
        assert_eq!(opt(&recorded["carbon_key_code"]), Some(carbon_y));
    }

    #[test]
    fn named_keys_match_orthant() {
        // Each named usage against the case Orthant's code wrote for it.
        let fx = fixture();
        let named = [
            ("summon.mac", hid::O),
            ("log.mac", hid::P),
            ("grab.escape", hid::ESCAPE),
            ("grab.return", hid::ENTER),
            ("grab.numpad-enter", hid::NUMPAD_ENTER),
            ("grab.save.mac", hid::S),
            ("grab.arrow-left", hid::ARROW_LEFT),
            ("grab.arrow-right", hid::ARROW_RIGHT),
            ("grab.arrow-up", hid::ARROW_UP),
            ("grab.arrow-down", hid::ARROW_DOWN),
        ];
        let mut failures = Vec::new();
        for (name, usage) in named {
            let want = int(&case(&fx, name)["physical"]) as u32;
            if usage != want {
                failures.push(format!("{name}: {usage:#x}, Orthant says {want:#x}"));
            }
        }
        assert!(
            !is_bindable(hid::ESCAPE),
            "Escape is not bindable, so it has no Carbon code here"
        );
        report(failures);
    }

    #[test]
    fn a_chord_keeps_both_identities() {
        let fx = fixture();
        let y = case(&fx, "rec.german-y.recorded");
        let us_y = case(&fx, "rec.german-y.us");
        let recorded = KeyChord {
            physical: int(&y["physical"]) as u32,
            logical: int(&y["logical"]),
            mods: mods_from(&y["modifiers"]),
        };
        let placeholder = KeyChord::us(recorded.physical, recorded.mods).expect("bindable");
        // Same position, different meaning: equal nowhere, because every field counts.
        assert_eq!(placeholder.physical, recorded.physical);
        assert_eq!(placeholder.logical, int(&us_y["logical"]));
        assert_ne!(placeholder, recorded);
    }

    // No fixture case names G and the fixture is read-only, so G is checked
    // against Orthant's tables.
    #[test]
    fn the_summon_key_matches_orthants_tables() {
        let fx = fixture();
        let of = |table: &str| {
            rows(&fx, table)
                .iter()
                .find(|r| int(&r["physical"]) as u32 == hid::G)
                .cloned()
                .expect("G has a row")
        };
        assert_eq!(int(&of("bindable")["us_logical"]), 0x67); // 'g'
        assert_eq!(int(&of("carbon_key_code")["code"]), 5); // kVK_ANSI_G
    }

    #[test]
    fn windows_overlay_grabs_table_matches_orthant_fixture() {
        // The fixture's list is Orthant's kGrabs, copied verbatim: the table
        // here must be that list, entry for entry, and every entry but Esc
        // must be what the chord contract registers for its key.
        let fx = fixture();
        let listed: Vec<(u64, u64)> = fx["windows_overlay_grabs"]
            .as_array()
            .expect("windows_overlay_grabs")
            .iter()
            .map(|g| (g["modifiers"].as_u64().unwrap(), g["vk"].as_u64().unwrap()))
            .collect();
        let all = WINDOWS_OVERLAY_GRABS;
        let built: Vec<(u64, u64)> = all.iter().map(|g| (g.mods as u64, g.vk as u64)).collect();
        assert_eq!(
            built, listed,
            "the table is the fixture's list, in its order"
        );

        let shift = Mods {
            shift: true,
            ..Mods::NONE
        };
        let ctrl = Mods {
            ctrl: true,
            ..Mods::NONE
        };
        let arrow = |dir| match dir {
            Direction::Left => hid::ARROW_LEFT,
            Direction::Right => hid::ARROW_RIGHT,
            Direction::Up => hid::ARROW_UP,
            Direction::Down => hid::ARROW_DOWN,
        };
        let mut failures = Vec::new();
        for g in all {
            let chord = match g.key {
                OverlayKey::Dismiss => continue,
                OverlayKey::Commit => KeyChord::us(hid::ENTER, Mods::NONE),
                OverlayKey::Save => KeyChord::us(hid::S, ctrl),
                OverlayKey::Arrow { dir, extend } => {
                    KeyChord::us(arrow(dir), if extend { shift } else { Mods::NONE })
                }
                OverlayKey::CommitKeypad => {
                    failures.push(format!("{}: Windows has no keypad grab", g.name));
                    continue;
                }
            }
            .expect("every grab but Esc is a bindable key");
            let want = (
                chord.mods.windows_flags(),
                windows_virtual_key(chord.windows_key()).map(u32::from),
            );
            if (g.mods, Some(g.vk)) != want {
                failures.push(format!(
                    "{}: ({}, {}), the chord contract says {want:?}",
                    g.name, g.mods, g.vk
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");

        // Esc: first, required, no modifier, and a key no chord can name
        // (Escape is not bindable, so the fixture's grab.escape has no VK).
        let esc = &all[0];
        assert_eq!(
            (esc.key, esc.mods, esc.required),
            (OverlayKey::Dismiss, 0, true)
        );
        assert!(case(&fx, "grab.escape")["windows_virtual_key"].is_null());
        assert!(!crate::chord::is_bindable(hid::ESCAPE));
        // Only Esc and Enter are required (kGrabs), ids are Orthant's and
        // clear of the summon's and the log chord's.
        let required: Vec<&str> = all.iter().filter(|g| g.required).map(|g| g.name).collect();
        assert_eq!(required, ["esc", "return"]);
        let ids: Vec<i32> = all.iter().map(|g| g.id).collect();
        assert_eq!(ids, [901, 902, 904, 910, 911, 912, 913, 914, 915, 916, 917]);
    }
}

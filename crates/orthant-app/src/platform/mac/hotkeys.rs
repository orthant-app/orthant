//! Global hotkeys through Carbon, as Orthant's `macos/Runner/HotkeyManager.swift`
//! registers them: `RegisterEventHotKey` on the application event target, one
//! handler for every press. The handler stamps each press on entry and sends
//! it to the foreground task; it decides nothing.

use crate::log;
use crate::platform::{Direction, HotkeyId, Hotkeys, NativeEvent, OverlayKey, RegisterError};
use orthant_core::chord::{KeyChord, carbon_key_code, hid};
use orthant_core::mods::Mods;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Instant;

type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandlerUPP = unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandlerUPP,
        num_types: usize,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RemoveEventHandler(handler: EventHandlerRef) -> OSStatus;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(hot_key: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OSStatus;
}

const fn four_cc(code: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*code)
}

const K_EVENT_CLASS_KEYBOARD: u32 = four_cc(b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_HOT_KEY_EXCLUSIVE: u32 = 1 << 0;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = four_cc(b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = four_cc(b"hkid");
const EVENT_HOT_KEY_EXISTS_ERR: OSStatus = -9878;
const EVENT_NOT_HANDLED_ERR: OSStatus = -9874;
/// `kVK_Escape`. Escape is not a key a shortcut may use, so `chord.rs` has no
/// Carbon code for it; Orthant grabs it with this constant
/// (`macos/Runner/HotkeyManager.swift:234`, `keyCode: UInt32(kVK_Escape)`).
const KVK_ESCAPE: u32 = 53;

#[cfg(test)]
const CTRL_ALT_SHIFT: Mods = Mods {
    ctrl: true,
    alt: true,
    shift: true,
    meta: false,
};

/// The grid summon on macOS: `⌃⌥⇧G`.
#[cfg(test)]
pub fn summon_chord() -> KeyChord {
    KeyChord::us(hid::G, CTRL_ALT_SHIFT).expect("G is a bindable key")
}

/// One session grab: Orthant's reserved id, what it does, and the Carbon key
/// code and mask it registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grab {
    pub id: u32,
    pub key: OverlayKey,
    pub name: &'static str,
    pub code: u32,
    pub mask: u32,
}

/// The session grabs, in `HotkeyManager.grabOverlayKeys` order, with its
/// reserved ids (901 to 904, then 910 to 917 for the arrows, Shift adding 4).
/// Every code but Esc's comes from `carbon_key_code` through `KeyChord::us`,
/// never typed here; `tests::grabs_match_orthant` checks them.
pub fn grabs() -> Vec<Grab> {
    fn from(id: u32, key: OverlayKey, name: &'static str, physical: u32, mods: Mods) -> Grab {
        let chord = KeyChord::us(physical, mods).expect("every grab but Esc is a bindable key");
        let code = carbon_key_code(chord.physical).expect("a bindable key has a Carbon code");
        Grab {
            id,
            key,
            name,
            code: code as u32,
            mask: chord.mods.carbon_mask(),
        }
    }
    let shift = Mods {
        shift: true,
        ..Mods::NONE
    };
    let cmd = Mods {
        meta: true,
        ..Mods::NONE
    };
    let mut out = vec![
        Grab {
            id: 901,
            key: OverlayKey::Dismiss,
            name: "esc",
            code: KVK_ESCAPE,
            mask: 0,
        },
        from(902, OverlayKey::Commit, "return", hid::ENTER, Mods::NONE),
        from(
            903,
            OverlayKey::CommitKeypad,
            "keypad-enter",
            hid::NUMPAD_ENTER,
            Mods::NONE,
        ),
        from(904, OverlayKey::Save, "save", hid::S, cmd),
    ];
    let arrows = [
        (Direction::Left, "left", hid::ARROW_LEFT),
        (Direction::Right, "right", hid::ARROW_RIGHT),
        (Direction::Up, "up", hid::ARROW_UP),
        (Direction::Down, "down", hid::ARROW_DOWN),
    ];
    for (extend, mods, base) in [(false, Mods::NONE, 910), (true, shift, 914)] {
        for (i, (dir, name, physical)) in arrows.into_iter().enumerate() {
            let name = if extend {
                match name {
                    "left" => "shift-left",
                    "right" => "shift-right",
                    "up" => "shift-up",
                    _ => "shift-down",
                }
            } else {
                name
            };
            out.push(from(
                base + i as u32,
                OverlayKey::Arrow { dir, extend },
                name,
                physical,
                mods,
            ));
        }
    }
    out
}

/// The event a press of registration `id` becomes, if it is one of ours.
pub fn native_event_for(id: u32, pressed: Instant) -> Option<NativeEvent> {
    if HotkeyId(id).is_shortcut() {
        return Some(NativeEvent::Hotkey {
            id: HotkeyId(id),
            pressed,
        });
    }
    grabs()
        .into_iter()
        .find(|g| g.id == id)
        .map(|g| NativeEvent::OverlayKey {
            key: g.key,
            pressed,
        })
}

struct HotkeyCallbackData {
    signature: u32,
    events: async_channel::Sender<NativeEvent>,
}

impl HotkeyCallbackData {
    fn new(signature: [u8; 4], events: async_channel::Sender<NativeEvent>) -> Self {
        Self {
            signature: four_cc(&signature),
            events,
        }
    }

    fn dispatch(&self, id: EventHotKeyID, pressed: Instant) -> OSStatus {
        if id.signature != self.signature {
            return EVENT_NOT_HANDLED_ERR;
        }
        if let Some(event) = native_event_for(id.id, pressed) {
            let _ = self.events.try_send(event);
        }
        0
    }
}

/// # Safety
/// Carbon must call on the application thread with a live EventRef and the
/// registration's boxed HotkeyCallbackData, valid until removal of this handler.
unsafe extern "C" fn on_hot_key(
    _: EventHandlerCallRef,
    event: EventRef,
    data: *mut c_void,
) -> OSStatus {
    // Stamped first: `press` is Carbon handler entry (spec, "Speed: exact
    // definitions").
    let pressed = Instant::now();
    let mut id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    // SAFETY: `event` is the hotkey event Carbon is dispatching, and the
    // buffer is an `EventHotKeyID`, the type `typeEventHotKeyID` names.
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            null_mut(),
            (&mut id as *mut EventHotKeyID).cast(),
        )
    };
    if status != 0 || data.is_null() {
        return EVENT_NOT_HANDLED_ERR;
    }
    // SAFETY: new boxed the context and keeps it alive until handler removal.
    unsafe { &*data.cast::<HotkeyCallbackData>() }.dispatch(id, pressed)
}

struct Registration(EventHotKeyRef);

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: the registration owns one successful RegisterEventHotKey result.
        unsafe { UnregisterEventHotKey(self.0) };
    }
}

// Carbon reports a conflict with another process's exclusive hotkey only
// when we also request exclusivity. Temporary overlay grabs stay shared.
fn registration_options(id: u32) -> u32 {
    if HotkeyId(id).is_shortcut() {
        K_EVENT_HOT_KEY_EXCLUSIVE
    } else {
        0
    }
}

fn keep_session_grabs<T>(registrations: &mut HashMap<u32, T>) {
    registrations.retain(|&id, _| !HotkeyId(id).is_shortcut());
}

/// Carbon registrations, by id. Dropping it removes them and the handler.
pub struct CarbonHotkeys {
    refs: HashMap<u32, Registration>,
    handler: EventHandlerRef,
    data: *mut HotkeyCallbackData,
}

impl CarbonHotkeys {
    /// Installs the press handler. Err is Carbon's status.
    pub fn new(
        signature: [u8; 4],
        events: async_channel::Sender<NativeEvent>,
    ) -> Result<Self, i32> {
        let data = Box::into_raw(Box::new(HotkeyCallbackData::new(signature, events)));
        let spec = EventTypeSpec {
            event_class: K_EVENT_CLASS_KEYBOARD,
            event_kind: K_EVENT_HOT_KEY_PRESSED,
        };
        let mut handler = null_mut();
        // SAFETY: one valid spec; `data` stays alive until `drop` removes the
        // handler.
        let status = unsafe {
            InstallEventHandler(
                GetApplicationEventTarget(),
                on_hot_key,
                1,
                &spec,
                data.cast(),
                &mut handler,
            )
        };
        if status != 0 {
            // SAFETY: the handler was not installed, so nothing else holds it.
            drop(unsafe { Box::from_raw(data) });
            return Err(status);
        }
        Ok(CarbonHotkeys {
            refs: HashMap::new(),
            handler,
            data,
        })
    }

    fn register_code(&mut self, id: u32, code: u32, mask: u32) -> Result<(), RegisterError> {
        self.unregister_raw(id);
        let mut out = null_mut();
        // SAFETY: the callback box lives until Drop. Carbon writes the
        // registration through an out-pointer to a local.
        let status = unsafe {
            RegisterEventHotKey(
                code,
                mask,
                EventHotKeyID {
                    signature: (*self.data).signature,
                    id,
                },
                GetApplicationEventTarget(),
                registration_options(id),
                &mut out,
            )
        };
        match status {
            0 if !out.is_null() => {
                self.refs.insert(id, Registration(out));
                Ok(())
            }
            EVENT_HOT_KEY_EXISTS_ERR => Err(RegisterError::Taken),
            other => Err(RegisterError::Os(other as i64)),
        }
    }

    fn unregister_raw(&mut self, id: u32) -> bool {
        self.refs.remove(&id).is_some()
    }
}

impl Hotkeys for CarbonHotkeys {
    fn register(&mut self, id: HotkeyId, chord: &KeyChord) -> Result<(), RegisterError> {
        if !id.is_shortcut() {
            return Err(RegisterError::Unregistrable);
        }
        let code = carbon_key_code(chord.physical).ok_or(RegisterError::Unregistrable)?;
        self.register_code(id.0, code as u32, chord.mods.carbon_mask())
    }

    fn unregister(&mut self, id: HotkeyId) {
        if id.is_shortcut() {
            self.unregister_raw(id.0);
        }
    }

    fn unregister_all_shortcuts(&mut self) {
        keep_session_grabs(&mut self.refs);
    }

    fn grab_overlay_keys(&mut self) -> bool {
        let mut taken = 0;
        let mut refused: Vec<&str> = Vec::new();
        for grab in grabs() {
            match self.register_code(grab.id, grab.code, grab.mask) {
                Ok(()) => taken += 1,
                Err(_) => refused.push(grab.name),
            }
        }
        let refused_list = if refused.is_empty() {
            "none".to_string()
        } else {
            refused.join(",")
        };
        log::line(
            "overlay keys:",
            &[("taken", taken.to_string()), ("refused", refused_list)],
        );
        !refused.contains(&"esc") && !refused.contains(&"return")
    }

    fn release_overlay_keys(&mut self) {
        let released = grabs()
            .into_iter()
            .filter(|g| self.unregister_raw(g.id))
            .count();
        log::line("overlay keys:", &[("released", released.to_string())]);
    }
}

impl Drop for CarbonHotkeys {
    fn drop(&mut self) {
        self.refs.clear();
        // SAFETY: the handler `new` installed, removed once; then nothing
        // can call back into the boxed context.
        unsafe {
            // Keep the callback data alive if Carbon still owns the handler.
            if RemoveEventHandler(self.handler) == 0 {
                drop(Box::from_raw(self.data));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const FIXTURE: &str =
        include_str!("../../../../orthant-core/tests/fixtures/key_expectations.json");

    fn case<'a>(fx: &'a Value, name: &str) -> &'a Value {
        fx["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("no case {name}"))
    }

    #[test]
    fn grabs_match_orthant() {
        // Each grab's Carbon code and mask against the case Orthant's code
        // wrote for it. Esc has no fixture code (not a bindable key): it is
        // HotkeyManager.swift's kVK_Escape.
        let fx: Value = serde_json::from_str(FIXTURE).unwrap();
        let fixture_name = |name: &str| match name {
            "esc" => "grab.escape".to_string(),
            "keypad-enter" => "grab.numpad-enter".to_string(),
            "save" => "grab.save.mac".to_string(),
            "return" => "grab.return".to_string(),
            arrow if arrow.starts_with("shift-") => format!("grab.shift-arrow-{}", &arrow[6..]),
            arrow => format!("grab.arrow-{arrow}"),
        };
        let all = grabs();
        assert_eq!(all.len(), 12);
        let mut failures = Vec::new();
        for g in &all {
            let c = case(&fx, &fixture_name(g.name));
            let want_code = c["carbon_key_code"].as_u64();
            let want_mask = c["carbon_modifiers"].as_u64().unwrap();
            if g.name == "esc" {
                assert_eq!(want_code, None, "the fixture has no Carbon code for Escape");
            } else if want_code != Some(g.code as u64) {
                failures.push(format!(
                    "{}: code {}, Orthant says {want_code:?}",
                    g.name, g.code
                ));
            }
            if want_mask != g.mask as u64 {
                failures.push(format!(
                    "{}: mask {}, Orthant says {want_mask}",
                    g.name, g.mask
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
        let ids: std::collections::BTreeSet<u32> = all.iter().map(|g| g.id).collect();
        assert_eq!(ids.len(), all.len(), "grab ids are unique");
        assert!(!ids.contains(&HotkeyId::SUMMON.0));
    }

    #[test]
    fn presses_map_to_their_events() {
        let now = Instant::now();
        assert!(matches!(
            native_event_for(1, now),
            Some(NativeEvent::Hotkey {
                id: HotkeyId::SUMMON,
                ..
            })
        ));
        for g in grabs() {
            match native_event_for(g.id, now) {
                Some(NativeEvent::OverlayKey { key, .. }) => assert_eq!(key, g.key, "{}", g.name),
                other => panic!("{}: {other:?}", g.name),
            }
        }
        for id in 0..=899 {
            assert!(
                matches!(
                    native_event_for(id, now),
                    Some(NativeEvent::Hotkey { id: HotkeyId(actual), pressed })
                        if actual == id && pressed == now
                ),
                "shortcut {id}"
            );
        }
        for (id, expected) in [
            (901, OverlayKey::Dismiss),
            (902, OverlayKey::Commit),
            (903, OverlayKey::CommitKeypad),
            (904, OverlayKey::Save),
        ] {
            assert!(matches!(
                native_event_for(id, now),
                Some(NativeEvent::OverlayKey { key, pressed }) if key == expected && pressed == now
            ));
        }
        for (id, dir) in [
            (910, Direction::Left),
            (911, Direction::Right),
            (912, Direction::Up),
            (913, Direction::Down),
        ] {
            for (offset, extend) in [(0, false), (4, true)] {
                assert!(matches!(
                    native_event_for(id + offset, now),
                    Some(NativeEvent::OverlayKey { key, pressed })
                        if key == (OverlayKey::Arrow { dir, extend }) && pressed == now
                ));
            }
        }
        for id in [900, 905, 906, 907, 908, 909, 918, u32::MAX] {
            assert!(native_event_for(id, now).is_none(), "reserved {id}");
        }
    }

    #[test]
    fn callbacks_deliver_only_their_own_signature() {
        let pressed = Instant::now();
        for (signature, ours, foreign) in [
            (*b"ODEV", 0x4f44_4556, 0x4f52_5448),
            (*b"ORTH", 0x4f52_5448, 0x4f44_4556),
        ] {
            let (tx, rx) = async_channel::unbounded();
            let callback = HotkeyCallbackData::new(signature, tx);
            let event = |signature| EventHotKeyID { signature, id: 899 };
            assert_eq!(
                callback.dispatch(event(foreign), pressed),
                EVENT_NOT_HANDLED_ERR
            );
            assert!(rx.try_recv().is_err());
            assert_eq!(callback.dispatch(event(ours), pressed), 0);
            assert!(matches!(
                rx.try_recv(),
                Ok(NativeEvent::Hotkey { id: HotkeyId(899), pressed: time }) if time == pressed
            ));
        }
    }

    #[test]
    fn only_user_shortcuts_request_exclusive_carbon_registration() {
        for id in 0..=899 {
            assert_eq!(registration_options(id), 1, "shortcut {id}");
        }
        assert_eq!(registration_options(900), 0, "reserved id");
        for grab in grabs() {
            assert_eq!(registration_options(grab.id), 0, "overlay {}", grab.name);
        }
    }

    #[test]
    fn unregistering_shortcuts_keeps_every_overlay_grab() {
        let grabs = [901, 902, 903, 904, 910, 911, 912, 913, 914, 915, 916, 917];
        let mut registrations: HashMap<_, _> = (0..=899).chain(grabs).map(|id| (id, id)).collect();
        keep_session_grabs(&mut registrations);
        let mut left: Vec<_> = registrations.into_values().collect();
        left.sort_unstable();
        assert_eq!(left, grabs);
    }

    #[test]
    fn the_summon_chord_is_control_option_shift_g() {
        let c = summon_chord();
        assert_eq!(orthant_core::chord::carbon_key_code(c.physical), Some(5)); // kVK_ANSI_G
        assert_eq!(c.mods.carbon_mask(), 6656); // control + option + shift
    }
}

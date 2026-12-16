//! Ask Carbon for the unmodified legends on physical keys. In the app,
//! Text Input Source Services runs on the main thread. Non-UI tools must
//! serialize their queries.

use super::{NSRange, ns_string};
use crate::platform::NativeEvent;
use block2::RcBlock;
use objc2::{
    class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use orthant_core::mac::keyboard_layout::{KEYPAD_CARBON_CODES, map_carbon_labels_with};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;

type CFTypeRef = *const c_void;
const KEY_ACTION_DISPLAY: u16 = 3;
const NO_DEAD_KEYS_MASK: u32 = 1;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISNotifySelectedKeyboardInputSourceChanged: *const AnyObject;
    #[cfg(test)]
    static kTISPropertyInputSourceID: *const AnyObject;
    static kTISPropertyUnicodeKeyLayoutData: CFTypeRef;
    fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
    #[cfg(test)]
    fn TISCreateInputSourceList(
        properties: *const AnyObject,
        include_all_installed: u8,
    ) -> CFTypeRef;
    fn TISGetInputSourceProperty(source: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn LMGetKbdType() -> u8;
    fn UCKeyTranslate(
        layout: *const u8,
        code: u16,
        action: u16,
        modifiers: u32,
        keyboard_type: u32,
        options: u32,
        dead_key_state: *mut u32,
        capacity: usize,
        length: *mut usize,
        output: *mut u16,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: CFTypeRef);
    #[cfg(test)]
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    #[cfg(test)]
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
}

/// A nullable Copy/Create result. Get results stay borrowed from this owner.
struct OwnedCf(CFTypeRef);

impl Drop for OwnedCf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: release the one retain from the Copy/Create call.
            unsafe { CFRelease(self.0) };
        }
    }
}

pub fn current_labels() -> HashMap<u64, String> {
    autoreleasepool(|_| {
        // SAFETY: the Copy result owns the input source for the entire read,
        // including the borrow of its layout data.
        unsafe {
            let current = OwnedCf(TISCopyCurrentKeyboardLayoutInputSource());
            labels(current.0).unwrap_or_default()
        }
    })
}

#[cfg(test)]
pub fn labels_for_input_source_id(id: &str) -> Option<HashMap<u64, String>> {
    autoreleasepool(|_| {
        let name = ns_string(id);
        // SAFETY: NSDictionary and NSString bridge to CFDictionary and
        // CFString. The array owns its borrowed element through translation.
        unsafe {
            let filter: *const AnyObject = msg_send![class!(NSDictionary),
                dictionaryWithObject: &*name, forKey: kTISPropertyInputSourceID];
            let list = OwnedCf(TISCreateInputSourceList(filter, 1));
            if list.0.is_null() || CFArrayGetCount(list.0) == 0 {
                return None;
            }
            labels(CFArrayGetValueAtIndex(list.0, 0))
        }
    })
}

/// # Safety
/// The source is null or a live TISInputSourceRef. Its owner must outlive
/// every use of the borrowed CFData and the complete UCKeyTranslate loop.
unsafe fn labels(source: CFTypeRef) -> Option<HashMap<u64, String>> {
    if source.is_null() {
        return None;
    }
    // SAFETY: this TIS key returns a CFData containing the layout resource.
    let data = unsafe { TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) };
    if data.is_null() {
        return None;
    }
    // SAFETY: the input source owns data until translation ends. Keyboard
    // type is a system getter without arguments.
    let (layout, keyboard) = unsafe { (CFDataGetBytePtr(data), u32::from(LMGetKbdType())) };
    if layout.is_null() {
        return None;
    }
    let translated = (0..=127)
        .filter(|code| !KEYPAD_CARBON_CODES.contains(code))
        .filter_map(|code| {
            let mut units = [0_u16; 4];
            let mut length = 0;
            let mut dead = 0;
            // SAFETY: layout is the live system resource. All three out-pointers
            // address local storage and capacity counts UTF-16 units.
            let status = unsafe {
                UCKeyTranslate(
                    layout,
                    code,
                    KEY_ACTION_DISPLAY,
                    0,
                    keyboard,
                    NO_DEAD_KEYS_MASK,
                    &mut dead,
                    units.len(),
                    &mut length,
                    units.as_mut_ptr(),
                )
            };
            if status != 0 || length == 0 {
                return None;
            }
            Some((code, String::from_utf16(units.get(..length)?).ok()?))
        });
    Some(map_carbon_labels_with(
        translated,
        is_one_character,
        is_printable_scalar,
    ))
}

fn is_one_character(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let string = ns_string(text);
    // SAFETY: index zero exists. Both range and length count UTF-16 units.
    unsafe {
        let range: NSRange = msg_send![&string, rangeOfComposedCharacterSequenceAtIndex: 0_usize];
        let length: usize = msg_send![&string, length];
        range.length == length
    }
}

fn is_printable_scalar(c: char) -> bool {
    // Foundation's three sets cover L/M/N, P and S respectively. This keeps
    // combining marks and excludes every separator and Other category.
    // SAFETY: the class properties yield NSCharacterSets whose long character
    // membership test accepts one UTF-32 scalar.
    unsafe {
        let sets: [*const AnyObject; 3] = [
            msg_send![class!(NSCharacterSet), alphanumericCharacterSet],
            msg_send![class!(NSCharacterSet), punctuationCharacterSet],
            msg_send![class!(NSCharacterSet), symbolCharacterSet],
        ];
        sets.into_iter()
            .any(|set| msg_send![set, longCharacterIsMember: u32::from(c)])
    }
}

pub struct LayoutObserver {
    center: Retained<AnyObject>,
    token: Retained<AnyObject>,
}

impl LayoutObserver {
    pub fn install(events: async_channel::Sender<NativeEvent>) -> Self {
        // SAFETY: defaultCenter is the process's distributed notification center.
        let center: Retained<AnyObject> =
            unsafe { msg_send![class!(NSDistributedNotificationCenter), defaultCenter] };
        Self::observe(&center, events)
    }

    fn observe(center: &Retained<AnyObject>, events: async_channel::Sender<NativeEvent>) -> Self {
        let block = RcBlock::new(move |_: *mut AnyObject| {
            let _ = events.try_send(NativeEvent::KeyboardLayoutChanged);
        });
        let none = null_mut::<AnyObject>();
        // SAFETY: the notification center copies the block and returns an
        // observer token. No sender filter or queue, just post to GPUI.
        let token = unsafe {
            msg_send![center,
                addObserverForName: kTISNotifySelectedKeyboardInputSourceChanged,
                object: none, queue: none, usingBlock: &*block]
        };
        Self {
            center: center.clone(),
            token,
        }
    }
}

impl Drop for LayoutObserver {
    fn drop(&mut self) {
        // SAFETY: remove the retained token once from its original center.
        unsafe {
            let _: () = msg_send![&self.center, removeObserver: &*self.token];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_layouts_label_physical_positions_without_switching_input_sources() {
        // Keep all TIS queries on one thread in this non-UI test process.
        let us = labels_for_input_source_id("com.apple.keylayout.US").expect("US layout");
        for (key, label) in [
            (0x0007_0004, "A"),
            (0x0007_001d, "Z"),
            (0x0007_0012, "O"),
            (0x0007_001e, "1"),
            (0x0007_0033, ";"),
            (0x0007_0035, "\u{60}"),
        ] {
            assert_eq!(us.get(&key).map(String::as_str), Some(label), "HID {key:x}");
        }
        for key in 0x0007_0053..=0x0007_0063 {
            assert!(!us.contains_key(&key), "keypad HID {key:x}");
        }
        for key in [
            0x0007_0028,
            0x0007_002b,
            0x0007_002c,
            0x0007_004f,
            0x0007_0067,
        ] {
            assert!(!us.contains_key(&key), "named HID {key:x}");
        }
        let dvorak =
            labels_for_input_source_id("com.apple.keylayout.Dvorak").expect("Dvorak layout");
        assert_eq!(dvorak[&0x0007_0012], "R");
        assert_eq!(dvorak[&0x0007_0016], "O");
        assert_eq!(dvorak[&0x0007_0004], "A");
        assert_eq!(
            labels_for_input_source_id("com.apple.keylayout.Dvorak"),
            Some(dvorak)
        );
        assert!(labels_for_input_source_id("com.apple.keylayout.DoesNotExist").is_none());
        assert!(!current_labels().is_empty());
    }

    #[test]
    fn native_predicates_preserve_graphemes_and_reject_nonprinting_scalars() {
        autoreleasepool(|_| {
            let label = |text| {
                orthant_core::mac::keyboard_layout::display_label_with(
                    text,
                    is_one_character,
                    is_printable_scalar,
                )
            };
            for (text, expected) in [("e\u{301}", "E\u{301}"), ("ß", "ß"), ("🇨🇦", "🇨🇦")]
            {
                assert_eq!(label(text).as_deref(), Some(expected));
            }
            for text in [
                "",
                "ab",
                "\t",
                "\u{85}",
                "a\u{200d}",
                "\u{feff}",
                "\u{f700}",
                "\u{f0000}",
                "\u{0378}",
                "\u{10ffff}",
                " ",
                "\u{a0}",
                "\u{2028}",
                "\u{2029}",
            ] {
                assert_eq!(label(text), None, "{text:?}");
            }
        });
    }

    #[test]
    fn the_observer_forwards_only_while_installed() {
        autoreleasepool(|_| {
            let (tx, rx) = async_channel::unbounded();
            // SAFETY: a private, local notification center accepts the same
            // observer and notification as the distributed center. Nothing
            // is posted to the system or to other apps.
            unsafe {
                let center: Retained<AnyObject> = msg_send![class!(NSNotificationCenter), new];
                let observer = LayoutObserver::observe(&center, tx);
                let post = || {
                    let _: () = msg_send![&center,
                        postNotificationName: kTISNotifySelectedKeyboardInputSourceChanged,
                        object: std::ptr::null_mut::<AnyObject>()];
                };
                post();
                assert!(matches!(
                    rx.try_recv(),
                    Ok(NativeEvent::KeyboardLayoutChanged)
                ));
                assert!(rx.try_recv().is_err());
                drop(observer);
                post();
                assert!(rx.try_recv().is_err());
            }
        });
    }
}

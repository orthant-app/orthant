//! The real calls behind [`Ax`]: every `unsafe` Accessibility and
//! CoreFoundation call capture and placement make, and no decision (those are
//! `super::windows`'s).
//!
//! Ownership follows CoreFoundation's rules. A Copy or Create result is owned:
//! it goes into a [`Cf`] at once, which releases it once when dropped, on
//! every path. A value read out of an array belongs to the array, so the one
//! kept is retained before the array is released. Nothing borrowed is
//! released. Every reference is checked for null, and for its type, before it
//! is read as anything.

use super::{CGPoint, CGSize};
use crate::log::{Sink, Stdout};
use objc2::rc::autoreleasepool;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use orthant_core::geometry::WinRect;
use orthant_core::mac::ax::{Ax, AxError, FAILURE, flag_error, frame_reads};
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{NonNull, null};

type CFTypeRef = *const c_void;
/// `unsigned long`.
type CFTypeID = usize;
/// `signed long`.
type CFIndex = isize;
/// `unsigned char`.
type Boolean = u8;
/// `AXError`, an `SInt32`.
type AXErrorCode = i32;
/// `AXValueType`, a `UInt32`.
type AXValueType = u32;
/// `CFStringEncoding`, a `UInt32`.
type CFStringEncoding = u32;

const SUCCESS: AXErrorCode = 0;
/// `kAXErrorIllegalArgument`: what AX itself answers for a bad argument; here,
/// an element that was never made.
const ILLEGAL_ARGUMENT: AXErrorCode = -25201;
/// `kAXValueCGPointType`, `kAXValueCGSizeType`.
const VALUE_CG_POINT: AXValueType = 1;
const VALUE_CG_SIZE: AXValueType = 2;
/// `kCFStringEncodingUTF8`.
const UTF8: CFStringEncoding = 0x0800_0100;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    /// A `CFStringRef` constant.
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXIsProcessTrusted() -> Boolean;
    /// `options` is a `CFDictionaryRef`, nullable.
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> Boolean;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, timeout_in_seconds: f32) -> AXErrorCode;
    /// `attribute` is a `CFStringRef`; `value` is filled under the Copy rule.
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: *mut CFTypeRef,
    ) -> AXErrorCode;
    fn AXUIElementSetAttributeValue(
        element: CFTypeRef,
        attribute: CFTypeRef,
        value: CFTypeRef,
    ) -> AXErrorCode;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueCreate(the_type: AXValueType, value_ptr: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(value: CFTypeRef, the_type: AXValueType, value_ptr: *mut c_void) -> Boolean;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    /// A `CFBooleanRef` constant.
    static kCFBooleanTrue: CFTypeRef;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFArrayGetCount(array: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: CFIndex) -> *const c_void;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> Boolean;
    fn CFStringGetTypeID() -> CFTypeID;
    /// `alloc` is a `CFAllocatorRef`, null for the default.
    fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        c_str: *const c_char,
        encoding: CFStringEncoding,
    ) -> CFTypeRef;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    fn NSBeep();
}

/// What a read saw in place of a value: the call's `AXError` code, or a
/// condition met on this side that AX never saw, kept apart for the log.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Unread {
    Code(AXErrorCode),
    /// An app element AX never made.
    NoElement,
    /// An attribute name holding a NUL, so it has no C string.
    NameHoldsNul,
    /// An attribute name CoreFoundation would not make a CFString.
    NoName,
}

impl Unread {
    /// The error capture and placement act on: the code, or, for a condition
    /// AX never saw, the code it has always stood for here.
    fn error(self) -> AxError {
        match self {
            Unread::Code(code) => AxError::from_code(code),
            Unread::NoElement | Unread::NameHoldsNul => AxError::Other(ILLEGAL_ARGUMENT),
            Unread::NoName => AxError::Other(FAILURE),
        }
    }

    /// For a log line: the raw code, or the condition by name.
    fn token(self) -> String {
        match self {
            Unread::Code(code) => code.to_string(),
            Unread::NoElement => "no-element".into(),
            Unread::NameHoldsNul => "name-holds-nul".into(),
            Unread::NoName => "no-name".into(),
        }
    }
}

/// One owned CoreFoundation reference: released once, when dropped. A clone
/// is a retain of its own.
struct Cf(NonNull<c_void>);

impl Cf {
    /// Takes over one retain the caller owns (a Copy or Create result).
    /// `None` for null.
    ///
    /// # Safety
    /// `raw` is null, or a live CoreFoundation object of which the caller owns
    /// one retain and hands it over here.
    unsafe fn take(raw: CFTypeRef) -> Option<Cf> {
        NonNull::new(raw.cast_mut()).map(Cf)
    }

    fn raw(&self) -> CFTypeRef {
        self.0.as_ptr().cast_const()
    }

    /// Whether it is of the CoreFoundation type `id`.
    fn is(&self, id: CFTypeID) -> bool {
        // SAFETY: a live CoreFoundation object (it owns a retain).
        unsafe { CFGetTypeID(self.raw()) == id }
    }
}

impl Clone for Cf {
    fn clone(&self) -> Cf {
        // SAFETY: a live object; CFRetain returns it, with the new retain this clone owns.
        unsafe { CFRetain(self.raw()) };
        Cf(self.0)
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: the one retain this value owns, released once.
        unsafe { CFRelease(self.raw()) }
    }
}

/// One Accessibility element (an `AXUIElementRef`), owning one retain,
/// released on drop; a clone retains. `None` only for an app element AX did
/// not make, which every call answers as an illegal argument.
#[derive(Clone)]
pub struct Element(Option<Cf>);

impl Element {
    fn raw(&self) -> Result<CFTypeRef, Unread> {
        self.0.as_ref().map(Cf::raw).ok_or(Unread::NoElement)
    }
}

fn element_type() -> CFTypeID {
    // SAFETY: no arguments; a constant of the framework.
    unsafe { AXUIElementGetTypeID() }
}

fn value_type() -> CFTypeID {
    // SAFETY: no arguments; a constant of the framework.
    unsafe { AXValueGetTypeID() }
}

fn array_type() -> CFTypeID {
    // SAFETY: no arguments; a constant of the framework.
    unsafe { CFArrayGetTypeID() }
}

fn boolean_type() -> CFTypeID {
    // SAFETY: no arguments; a constant of the framework.
    unsafe { CFBooleanGetTypeID() }
}

fn string_type() -> CFTypeID {
    // SAFETY: no arguments; a constant of the framework.
    unsafe { CFStringGetTypeID() }
}

/// An attribute's name as a CFString, made here and released when dropped.
fn cf_string(name: &CStr) -> Option<Cf> {
    // SAFETY: a NUL-terminated UTF-8 string and the default allocator; the
    // result follows the Create rule, so it is owned.
    unsafe { Cf::take(CFStringCreateWithCString(null(), name.as_ptr(), UTF8)) }
}

/// An NSString's text, or empty for nil. UTF8String's buffer is an inner
/// pointer that can be autoreleased, so callers read it inside a pool, and it
/// is copied out at once.
///
/// # Safety
/// `s` is nil or a live NSString (a CFString, by toll-free bridging), inside
/// an autorelease pool that outlives this call.
unsafe fn text(s: *mut AnyObject) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: per this function's contract; a nil buffer is checked.
    unsafe {
        let utf8: *const c_char = msg_send![s, UTF8String];
        if utf8.is_null() {
            String::new()
        } else {
            CStr::from_ptr(utf8).to_string_lossy().into_owned()
        }
    }
}

/// `AXUIElementCopyAttributeValue`: the value, owned, or what was seen instead.
fn copy(el: &Element, attribute: &CStr) -> Result<Option<Cf>, Unread> {
    let element = el.raw()?;
    let name = cf_string(attribute).ok_or(Unread::NoName)?;
    let mut value: CFTypeRef = null();
    // SAFETY: a live element and name, and an out pointer the call fills
    // under the Copy rule (CF_RETURNS_RETAINED, AXUIElement.h).
    let code = unsafe { AXUIElementCopyAttributeValue(element, name.raw(), &mut value) };
    // SAFETY: null, or the retain the call handed over. Taken on an error too,
    // so anything the call left there is released.
    let value = unsafe { Cf::take(value) };
    if code == SUCCESS {
        Ok(value)
    } else {
        Err(Unread::Code(code))
    }
}

/// `AXUIElementSetAttributeValue`. The call retains what it keeps, so the
/// name and the value are released here either way.
fn set(el: &Element, attribute: &CStr, value: Option<Cf>) -> Result<(), AxError> {
    let element = el.raw().map_err(Unread::error)?;
    let (Some(name), Some(value)) = (cf_string(attribute), value) else {
        return Err(AxError::Other(FAILURE));
    };
    // SAFETY: a live element, name and value.
    let code = unsafe { AXUIElementSetAttributeValue(element, name.raw(), value.raw()) };
    if code == SUCCESS {
        Ok(())
    } else {
        Err(AxError::from_code(code))
    }
}

/// A `kAXValueCGPointType` value's point.
fn point_of(value: &Cf) -> Option<CGPoint> {
    let mut point = CGPoint::default();
    // SAFETY: an AXValue (type checked first) and a CGPoint to fill, which is
    // what kAXValueCGPointType decodes to; AXValueGetValue writes nothing and
    // answers false for a value of another type.
    let read = value.is(value_type())
        && unsafe { AXValueGetValue(value.raw(), VALUE_CG_POINT, (&raw mut point).cast()) } != 0;
    read.then_some(point)
}

/// A `kAXValueCGSizeType` value's size.
fn size_of(value: &Cf) -> Option<CGSize> {
    let mut size = CGSize::default();
    // SAFETY: as `point_of`, with a CGSize for kAXValueCGSizeType.
    let read = value.is(value_type())
        && unsafe { AXValueGetValue(value.raw(), VALUE_CG_SIZE, (&raw mut size).cast()) } != 0;
    read.then_some(size)
}

/// The event a flag read that gave no boolean is logged under.
const UNREADABLE: &str = "ax: unreadable";

/// A flag's answer from what its read saw. A read that gives no boolean and is
/// not an absent attribute is logged with what it saw, the raw code or the
/// condition; what that means for a capture or a placement is `windows`'s.
fn flag_value(
    sink: &mut dyn Sink,
    name: &str,
    read: Result<Option<Cf>, Unread>,
) -> Result<Option<bool>, AxError> {
    let (saw, error) = match read {
        Err(Unread::Code(code)) => match flag_error(code) {
            Ok(absent) => return Ok(absent),
            Err(error) => (code.to_string(), error),
        },
        Err(unread) => (unread.token(), unread.error()),
        Ok(None) => return Ok(None),
        Ok(Some(value)) if value.is(boolean_type()) => {
            // SAFETY: a CFBoolean, checked by its type ID above.
            return Ok(Some(unsafe { CFBooleanGetValue(value.raw()) } != 0));
        }
        // A value that is not a boolean cannot be read as one.
        Ok(Some(_)) => ("not-a-boolean".to_string(), AxError::Other(FAILURE)),
    };
    // Escaped, so a name holding a NUL still logs as one line of text.
    sink.line(
        UNREADABLE,
        &[("attr", name.escape_default().to_string()), ("code", saw)],
    );
    Err(error)
}

/// A frame from its two reads, `AXPosition` then `AXSize`, each made by `read`.
fn frame_with(
    mut read: impl FnMut(&CStr) -> Result<Option<Cf>, Unread>,
) -> Result<WinRect, AxError> {
    let position = read(c"AXPosition").map_err(Unread::error);
    // A second read into an app that just timed out would cost another
    // full timeout to learn the same thing.
    if position.as_ref().err() == Some(&AxError::CannotComplete) {
        return Err(AxError::CannotComplete);
    }
    let size = read(c"AXSize").map_err(Unread::error);
    let (position, size) = frame_reads(position, size)?;
    match (
        position.as_ref().and_then(point_of),
        size.as_ref().and_then(size_of),
    ) {
        (Some(p), Some(s)) => Ok(WinRect::new(p.x, p.y, s.width, s.height)),
        // A value missing, or not a point and a size.
        _ => Err(AxError::Other(FAILURE)),
    }
}

/// Play the system alert sound.
pub(super) fn beep() {
    // SAFETY: NSBeep takes no arguments and needs no caller-owned state.
    unsafe { NSBeep() };
}

/// `AXIsProcessTrusted`: this process's own grant, read now; prompts nothing.
pub fn trusted() -> bool {
    // SAFETY: a read of the process's own trust, with no arguments.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// 1.2.0's `Accessibility.requestTrust`: `AXIsProcessTrustedWithOptions` with
/// `kAXTrustedCheckOptionPrompt` true, which asks macOS to prompt for the
/// grant. True when the process is trusted now.
pub fn request_trust() -> bool {
    autoreleasepool(|_| {
        // SAFETY: the prompt key is a constant CFString and kCFBooleanTrue a
        // constant CFBoolean, toll-free an NSString and an NSNumber; each is
        // checked for null before the dictionary holds it. The dictionary is
        // autoreleased into this pool, which outlives the call that reads it.
        unsafe {
            let key = kAXTrustedCheckOptionPrompt as *mut AnyObject;
            let yes = kCFBooleanTrue as *mut AnyObject;
            let options: *mut AnyObject = if key.is_null() || yes.is_null() {
                std::ptr::null_mut()
            } else {
                msg_send![class!(NSDictionary), dictionaryWithObject: yes, forKey: key]
            };
            AXIsProcessTrustedWithOptions(options as CFTypeRef) != 0
        }
    })
}

/// Sets this process's Accessibility messaging timeout: on the system-wide
/// element, which makes it the process's own, inherited by every element made
/// later (1.2.0's `WindowControl.init`). That element follows the Create rule
/// and is released at once. The `AXError` code, 0 on success.
pub fn set_messaging_timeout(seconds: f32) -> i32 {
    // SAFETY: no arguments; the element it returns follows the Create rule.
    let Some(system) = (unsafe { Cf::take(AXUIElementCreateSystemWide()) }) else {
        return FAILURE;
    };
    // SAFETY: a live element and a positive timeout.
    unsafe { AXUIElementSetMessagingTimeout(system.raw(), seconds) }
}

/// The Accessibility API itself. Main thread only, as capture and placement
/// run there.
pub struct SysAx;

impl Ax for SysAx {
    type El = Element;

    fn trusted(&self) -> bool {
        trusted()
    }

    fn frontmost(&self) -> Option<(i32, String)> {
        autoreleasepool(|_| {
            // SAFETY: NSWorkspace and NSRunningApplication getters, each
            // result checked for nil; the app and its name are autoreleased or
            // borrowed into this pool, and the name is copied before it drains.
            unsafe {
                let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
                if workspace.is_null() {
                    return None;
                }
                let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
                if app.is_null() {
                    return None;
                }
                let pid: i32 = msg_send![app, processIdentifier];
                let name: *mut AnyObject = msg_send![app, localizedName];
                Some((pid, text(name)))
            }
        })
    }

    fn app(&self, pid: i32) -> Element {
        // SAFETY: any pid; the element it returns follows the Create rule.
        Element(unsafe { Cf::take(AXUIElementCreateApplication(pid)) })
    }

    fn focused_window(&self, app: &Element) -> Result<Option<Element>, AxError> {
        let value = copy(app, c"AXFocusedWindow").map_err(Unread::error)?;
        Ok(value
            .filter(|v| v.is(element_type()))
            .map(|v| Element(Some(v))))
    }

    fn windows(&self, app: &Element) -> Result<Vec<Element>, AxError> {
        let Some(list) = copy(app, c"AXWindows").map_err(Unread::error)? else {
            return Ok(Vec::new());
        };
        if !list.is(array_type()) {
            return Ok(Vec::new());
        }
        // SAFETY: a CFArray (type checked).
        let count = unsafe { CFArrayGetCount(list.raw()) };
        let mut windows = Vec::new();
        for index in 0..count {
            // SAFETY: an index below the array's count. The value is the
            // array's own (the Get rule): checked for null and type, then
            // retained, so the element owns a retain of its own once `list`
            // is released.
            unsafe {
                let item = CFArrayGetValueAtIndex(list.raw(), index);
                if !item.is_null() && CFGetTypeID(item) == element_type() {
                    windows.push(Element(Cf::take(CFRetain(item))));
                }
            }
        }
        Ok(windows)
    }

    fn role(&self, el: &Element) -> Result<String, AxError> {
        let value = copy(el, c"AXRole").map_err(Unread::error)?;
        Ok(match value {
            Some(role) if role.is(string_type()) => autoreleasepool(|_| {
                // SAFETY: a live CFString (type checked), inside this pool.
                unsafe { text(role.raw().cast_mut().cast()) }
            }),
            // No role, or one that is not text: no window's.
            _ => String::new(),
        })
    }

    fn flag(&self, el: &Element, name: &str) -> Result<Option<bool>, AxError> {
        let read = CString::new(name)
            .map_err(|_| Unread::NameHoldsNul)
            .and_then(|c| copy(el, &c));
        flag_value(&mut Stdout, name, read)
    }

    fn frame(&self, el: &Element) -> Result<WinRect, AxError> {
        frame_with(|attribute| copy(el, attribute))
    }

    fn set_size(&mut self, el: &Element, w: f64, h: f64) -> Result<(), AxError> {
        let size = CGSize {
            width: w,
            height: h,
        };
        // SAFETY: a CGSize for kAXValueCGSizeType, which AXValueCreate copies;
        // the value follows the Create rule.
        let value = unsafe { Cf::take(AXValueCreate(VALUE_CG_SIZE, (&raw const size).cast())) };
        set(el, c"AXSize", value)
    }

    fn set_position(&mut self, el: &Element, x: f64, y: f64) -> Result<(), AxError> {
        let point = CGPoint { x, y };
        // SAFETY: as `set_size`, with a CGPoint for kAXValueCGPointType.
        let value = unsafe { Cf::take(AXValueCreate(VALUE_CG_POINT, (&raw const point).cast())) };
        set(el, c"AXPosition", value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orthant_core::mac::windows::MESSAGING_TIMEOUT_S;

    /// Linkage only, and only calls that message no other process: nothing
    /// here reads another app's windows or attributes, and nothing writes.
    #[test]
    fn the_calls_link_and_answer_without_messaging_another_process() {
        // The system-wide element: an AXUIElement, retained by a clone and
        // released by each drop.
        // SAFETY: no arguments; the element follows the Create rule.
        let system = Element(unsafe { Cf::take(AXUIElementCreateSystemWide()) });
        assert!(system.0.as_ref().is_some_and(|e| e.is(element_type())));
        let again = system.clone();
        drop(system);
        drop(again);
        // Accepted where this process is trusted (measured so on the Mac this
        // was written on, where the terminal holds the grant); untrusted, only
        // that it returns.
        let timeout = set_messaging_timeout(MESSAGING_TIMEOUT_S);
        if trusted() {
            assert_eq!(timeout, 0);
        }
        // An attribute name: a CFString, read back as text.
        let name = cf_string(c"AXRole").expect("a CFString");
        assert!(name.is(string_type()));
        assert_eq!(
            // SAFETY: a live CFString, inside the pool.
            autoreleasepool(|_| unsafe { text(name.raw().cast_mut().cast()) }),
            "AXRole"
        );
        // AXValues made here: each reads back as its own type and only as it.
        let (want_size, want_point) = (
            CGSize {
                width: 720.0,
                height: 875.0,
            },
            CGPoint {
                x: -1440.0,
                y: 25.0,
            },
        );
        // SAFETY: a CGSize and a CGPoint for their types; Create rule.
        let size = unsafe { Cf::take(AXValueCreate(VALUE_CG_SIZE, (&raw const want_size).cast())) }
            .expect("an AXValue");
        // SAFETY: as above.
        let point = unsafe {
            Cf::take(AXValueCreate(
                VALUE_CG_POINT,
                (&raw const want_point).cast(),
            ))
        }
        .expect("an AXValue");
        assert_eq!(size_of(&size), Some(want_size));
        assert_eq!(point_of(&point), Some(want_point));
        assert_eq!(point_of(&size), None, "a size is not a point");
        assert_eq!(size_of(&name), None, "a string is not an AXValue");
        if let Some((pid, _)) = SysAx.frontmost() {
            assert!(pid > 0, "{pid}");
        }
    }

    type Read = Result<Option<Cf>, Unread>;

    fn point_value(value: CGPoint) -> Read {
        // SAFETY: the tag and data both specify CGPoint, copied on creation.
        Ok(unsafe { Cf::take(AXValueCreate(VALUE_CG_POINT, (&raw const value).cast())) })
    }

    fn size_value(value: CGSize) -> Read {
        // SAFETY: the tag and data both specify CGSize, copied on creation.
        Ok(unsafe { Cf::take(AXValueCreate(VALUE_CG_SIZE, (&raw const value).cast())) })
    }

    /// `frame` over reads made here, never another app's: a position that timed
    /// out ends it before the size is read; a size that timed out, or a gone
    /// element, is never hidden behind a position that failed otherwise; and
    /// only a point then a size make a frame.
    #[test]
    fn a_frame_stops_at_a_timed_out_position_and_never_hides_a_timed_out_size() {
        use AxError::{CannotComplete, InvalidElement, Other};
        let point = || {
            point_value(CGPoint {
                x: -1440.0,
                y: 25.0,
            })
        };
        let size = || {
            size_value(CGSize {
                width: 720.0,
                height: 875.0,
            })
        };
        let code = |c| Err(Unread::Code(c));
        let both: &[&str] = &["AXPosition", "AXSize"];
        type FrameCase<'a> = (&'a str, Read, Read, Result<WinRect, AxError>, &'a [&'a str]);
        let cases: [FrameCase; 7] = [
            (
                "position timed out",
                code(-25204),
                size(),
                Err(CannotComplete),
                &["AXPosition"],
            ),
            (
                "size timed out",
                code(FAILURE),
                code(-25204),
                Err(CannotComplete),
                both,
            ),
            (
                "size gone",
                code(FAILURE),
                code(-25202),
                Err(InvalidElement),
                both,
            ),
            (
                "position gone",
                code(-25202),
                code(FAILURE),
                Err(InvalidElement),
                both,
            ),
            (
                "a point and a size",
                point(),
                size(),
                Ok(WinRect::new(-1440.0, 25.0, 720.0, 875.0)),
                both,
            ),
            (
                "a size for the position",
                size(),
                size(),
                Err(Other(FAILURE)),
                both,
            ),
            ("no position", Ok(None), size(), Err(Other(FAILURE)), both),
        ];
        for (case, position, size, want, want_read) in cases {
            let (mut position, mut size) = (Some(position), Some(size));
            let mut read = Vec::new();
            let frame = frame_with(|attribute| {
                read.push(attribute.to_str().expect("UTF-8").to_string());
                if attribute == c"AXPosition" {
                    position.take()
                } else {
                    size.take()
                }
                .expect("each read once")
            });
            assert_eq!(frame, want, "{case}");
            assert_eq!(read, want_read, "{case}");
        }
    }

    /// A flag read that gives no boolean and is not an absent attribute is
    /// logged with what it saw: the raw AX code, or the condition met here that
    /// AX never saw, each its own token. The answer is unchanged by the log.
    #[test]
    fn an_unreadable_flag_read_is_logged_with_what_it_saw() {
        use AxError::{CannotComplete, Other};
        // SAFETY: a constant CFBoolean, retained for the Cf that releases it.
        let truth = || Ok(unsafe { Cf::take(CFRetain(kCFBooleanTrue)) });
        let code = |c| Err(Unread::Code(c));
        let line = |code: &str| format!("[orthant] ax: unreadable attr=AXFullScreen code={code}");
        type FlagCase<'a> = (
            &'a str,
            Read,
            Result<Option<bool>, AxError>,
            Option<&'a str>,
        );
        let cases: [FlagCase; 9] = [
            ("true", truth(), Ok(Some(true)), None),
            ("no value", Ok(None), Ok(None), None),
            ("absent", code(-25205), Ok(None), None),
            (
                "an AX failure",
                code(FAILURE),
                Err(Other(FAILURE)),
                Some("-25200"),
            ),
            (
                "timed out",
                code(-25204),
                Err(CannotComplete),
                Some("-25204"),
            ),
            (
                "a string",
                Ok(cf_string(c"on")),
                Err(Other(FAILURE)),
                Some("not-a-boolean"),
            ),
            (
                "no name",
                Err(Unread::NoName),
                Err(Other(FAILURE)),
                Some("no-name"),
            ),
            (
                "no element",
                Err(Unread::NoElement),
                Err(Other(ILLEGAL_ARGUMENT)),
                Some("no-element"),
            ),
            (
                "a NUL",
                Err(Unread::NameHoldsNul),
                Err(Other(ILLEGAL_ARGUMENT)),
                Some("name-holds-nul"),
            ),
        ];
        for (case, read, want, logged) in cases {
            let mut lines = Vec::<String>::new();
            assert_eq!(flag_value(&mut lines, "AXFullScreen", read), want, "{case}");
            assert_eq!(
                lines,
                logged.map(line).into_iter().collect::<Vec<_>>(),
                "{case}"
            );
        }
        // An element AX never made is refused before any message is sent.
        assert!(matches!(
            copy(&Element(None), c"AXFullScreen"),
            Err(Unread::NoElement)
        ));
    }
}

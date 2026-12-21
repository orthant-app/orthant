//! Read the named persistent domain only. Registered defaults and values
//! from the global search list do not indicate a previous installation.

use super::{ns_string, rust_string};
use crate::store::legacy::{LegacySnapshot, LegacyValue};
use objc2::{class, msg_send, rc::autoreleasepool, runtime::AnyObject};
use std::ffi::c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFGetTypeID(value: *const c_void) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
}

pub fn read_persistent_domain(domain: &str) -> Option<LegacySnapshot> {
    autoreleasepool(|_| {
        let name = ns_string(domain);
        // SAFETY: standardUserDefaults returns NSUserDefaults. Its named
        // persistent domain is a borrowed property-list dictionary or nil.
        unsafe {
            let defaults: *mut AnyObject = msg_send![class!(NSUserDefaults), standardUserDefaults];
            let values: *mut AnyObject = msg_send![defaults, persistentDomainForName: &*name];
            (!values.is_null()).then(|| snapshot(values))
        }
    })
}

/// # Safety
/// The dictionary must be a property list with NSString keys and must not
/// change or be released during the read.
unsafe fn snapshot(domain: *mut AnyObject) -> LegacySnapshot {
    let mut result = LegacySnapshot::new();
    // SAFETY: the dictionary and its keys and values live throughout this
    // read. CFGetTypeID distinguishes CFBoolean from numeric NSNumber values.
    unsafe {
        let keys: *mut AnyObject = msg_send![domain, allKeys];
        let count: usize = msg_send![keys, count];
        for index in 0..count {
            let key: *mut AnyObject = msg_send![keys, objectAtIndex: index];
            let Some(name) = rust_string(key).filter(|s| s.starts_with("flutter.orthant.")) else {
                continue;
            };
            let value: *mut AnyObject = msg_send![domain, objectForKey: key];
            let kind = CFGetTypeID(value.cast());
            let converted = if kind == CFStringGetTypeID() {
                rust_string(value).map_or(LegacyValue::Other, LegacyValue::String)
            } else if kind == CFBooleanGetTypeID() {
                LegacyValue::Bool(msg_send![value, boolValue])
            } else {
                // Numbers, data and collections still shadow older keys.
                LegacyValue::Other
            };
            result.insert(name, converted);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_persistent_domain_is_absent() {
        assert_eq!(
            read_persistent_domain("app.orthant.test.nonexistent.domain"),
            None
        );
    }

    #[test]
    fn only_orthant_keys_survive_and_only_booleans_are_flags() {
        autoreleasepool(|_| {
            // SAFETY: all objects are local Foundation values, kept alive by
            // this pool and the in-memory dictionary. No defaults are written.
            let values = unsafe {
                let domain: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
                let text: *mut AnyObject =
                    msg_send![class!(NSString), stringWithUTF8String: c"¼ Grid".as_ptr()];
                let yes: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: true];
                let no: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: false];
                let integer: *mut AnyObject = msg_send![class!(NSNumber), numberWithInt: 1_i32];
                let double: *mut AnyObject = msg_send![class!(NSNumber), numberWithDouble: 1.0_f64];
                let data: *mut AnyObject = msg_send![class!(NSData), data];
                let array: *mut AnyObject = msg_send![class!(NSArray), array];
                for (key, value) in [
                    (c"flutter.orthant.bindings.v3", data),
                    (c"flutter.orthant.bindings.v2", text),
                    (c"flutter.orthant.onboarded.v1", yes),
                    (c"flutter.orthant.accessibilityPrompted.v1", no),
                    (c"flutter.orthant.integer", integer),
                    (c"flutter.orthant.double", double),
                    (c"flutter.orthant.unknown", array),
                    (c"flutter.someother.setting", yes),
                ] {
                    let name: *mut AnyObject =
                        msg_send![class!(NSString), stringWithUTF8String: key.as_ptr()];
                    let _: () = msg_send![domain, setObject: value, forKey: name];
                }
                snapshot(domain)
            };
            assert_eq!(
                values,
                LegacySnapshot::from([
                    ("flutter.orthant.bindings.v3".into(), LegacyValue::Other),
                    (
                        "flutter.orthant.bindings.v2".into(),
                        LegacyValue::String("¼ Grid".into())
                    ),
                    (
                        "flutter.orthant.onboarded.v1".into(),
                        LegacyValue::Bool(true)
                    ),
                    (
                        "flutter.orthant.accessibilityPrompted.v1".into(),
                        LegacyValue::Bool(false)
                    ),
                    ("flutter.orthant.integer".into(), LegacyValue::Other),
                    ("flutter.orthant.double".into(), LegacyValue::Other),
                    ("flutter.orthant.unknown".into(), LegacyValue::Other),
                ])
            );
        });
    }
}

use super::{ns_string, rust_string};
use objc2::{
    class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use orthant_core::identity::AppIdentity;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFPreferencesSetAppValue(
        key: *const AnyObject,
        value: *const AnyObject,
        domain: *const AnyObject,
    );
    fn CFPreferencesAppSynchronize(domain: *const AnyObject) -> u8;
}

// Never use the defaults search list: it merges the app and system choices.
fn languages(domain: &str) -> Option<Retained<AnyObject>> {
    // SAFETY: a persistent domain is a dictionary or nil. Retain the value
    // independently of the dictionary until its type has been checked.
    unsafe {
        let defaults: *mut AnyObject = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let values: Option<Retained<AnyObject>> =
            msg_send![defaults, persistentDomainForName: &*ns_string(domain)];
        let values = values?;
        msg_send![&*values, objectForKey: &*ns_string("AppleLanguages")]
    }
}

fn names(list: &AnyObject) -> Vec<String> {
    // SAFETY: check the property-list types before sending NSArray or
    // NSString messages. All elements are owned by the array during the copy.
    unsafe {
        let array: bool = msg_send![list, isKindOfClass: class!(NSArray)];
        if !array {
            return Vec::new();
        }
        let count: usize = msg_send![list, count];
        let mut result = Vec::with_capacity(count);
        for i in 0..count {
            let item: *mut AnyObject = msg_send![list, objectAtIndex: i];
            let text: bool = msg_send![item, isKindOfClass: class!(NSString)];
            if !text {
                return Vec::new();
            }
            let Some(name) = rust_string(item).filter(|s| !s.is_empty()) else {
                return Vec::new();
            };
            result.push(name);
        }
        result
    }
}

pub(crate) fn system() -> Vec<String> {
    autoreleasepool(|_| {
        let list = languages("NSGlobalDomain").unwrap_or_else(|| {
            // SAFETY: NSLocale returns an array of preferred language tags.
            unsafe { msg_send![class!(NSLocale), preferredLanguages] }
        });
        names(&list)
    })
}

pub(crate) struct Choice(String);
impl Choice {
    pub fn of(identity: &AppIdentity) -> Self {
        Self(identity.mac_bundle_id.to_owned())
    }

    pub fn read(&self) -> Option<String> {
        autoreleasepool(|_| names(&*languages(&self.0)?).into_iter().next())
    }

    pub fn write(&self, tag: Option<&str>) -> bool {
        autoreleasepool(|_| {
            let domain = ns_string(&self.0);
            // SAFETY: NSString and NSArray bridge to CF property lists.
            // Only this key changes. A null value removes it.
            unsafe {
                let value = tag.map_or(
                    std::ptr::null::<AnyObject>(),
                    |tag| msg_send![class!(NSArray), arrayWithObject: &*ns_string(tag)],
                );
                CFPreferencesSetAppValue(&*ns_string("AppleLanguages"), value, &*domain);
                CFPreferencesAppSynchronize(&*domain) != 0
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT_DOMAIN: AtomicU32 = AtomicU32::new(0);

    struct Domain {
        choice: Choice,
        folder: std::path::PathBuf,
    }

    impl Domain {
        fn new() -> Self {
            let id = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let count = NEXT_DOMAIN.fetch_add(1, Ordering::Relaxed);
            let name = format!(
                "app.orthant.test.languages.{}.{id}.{count}",
                std::process::id()
            );
            let folder = std::env::temp_dir().join(name);
            let choice = Choice(folder.join("choice").to_str().unwrap().to_owned());
            std::fs::create_dir(&folder).unwrap();
            Self { choice, folder }
        }
        fn seed(&self, value: &AnyObject) {
            // SAFETY: local property list, in this test's unique domain.
            unsafe {
                let defaults: *mut AnyObject =
                    msg_send![class!(NSUserDefaults), standardUserDefaults];
                let values: *mut AnyObject = msg_send![class!(NSMutableDictionary), dictionary];
                let _: () =
                    msg_send![values, setObject: value, forKey: &*ns_string("AppleLanguages")];
                let _: () =
                    msg_send![values, setObject: &*ns_string("keep"), forKey: &*ns_string("other")];
                let _: () = msg_send![defaults, setPersistentDomain: values, forName: &*ns_string(&self.choice.0)];
            }
        }
        fn check(&self, present: bool) {
            // SAFETY: the named domain owns these NSString keys and values.
            unsafe {
                let defaults: *mut AnyObject =
                    msg_send![class!(NSUserDefaults), standardUserDefaults];
                let domain: Retained<AnyObject> =
                    msg_send![defaults, persistentDomainForName: &*ns_string(&self.choice.0)];
                let other: *mut AnyObject = msg_send![&*domain, objectForKey: &*ns_string("other")];
                assert!(!other.is_null());
                assert_eq!(rust_string(other).as_deref(), Some("keep"));
                let languages: *mut AnyObject =
                    msg_send![&*domain, objectForKey: &*ns_string("AppleLanguages")];
                assert_eq!(!languages.is_null(), present);
            }
        }
    }

    impl Drop for Domain {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
            if !std::thread::panicking() {
                assert!(
                    !self.folder.try_exists().unwrap(),
                    "left {}",
                    self.folder.display()
                );
            }
        }
    }

    #[test]
    fn a_choice_is_written_read_and_cleared() {
        autoreleasepool(|_| {
            let domain = Domain::new();
            domain.seed(&ns_string(""));
            let saved = domain.choice.write(Some("zh-Hant"));
            assert_eq!(domain.choice.read().as_deref(), Some("zh-Hant"));
            domain.check(true);
            let cleared = domain.choice.write(None);
            assert_eq!(domain.choice.read(), None);
            domain.check(false);
            assert!(saved, "synchronize after writing zh-Hant");
            assert!(cleared, "synchronize after clearing");
        });
    }

    #[test]
    fn a_strange_choice_or_list_never_panics() {
        autoreleasepool(|_| {
            let domain = Domain::new();
            // SAFETY: these objects are owned locally and only used in the pool.
            unsafe {
                // A Swift-backed NSString may describe NSRange differently.
                let uuid: *mut AnyObject = msg_send![class!(NSUUID), UUID];
                let text: *mut AnyObject = msg_send![uuid, UUIDString];
                let unexpected: Retained<AnyObject> =
                    msg_send![class!(NSArray), arrayWithObject: text];
                assert_eq!(names(&unexpected)[0].len(), 36);
                let number: Retained<AnyObject> =
                    msg_send![class!(NSNumber), numberWithInt: 12_i32];
                let empty = ns_string("");
                let list: Retained<AnyObject> = msg_send![class!(NSMutableArray), array];
                for value in [&number, &empty, &list] {
                    domain.seed(value);
                    assert_eq!(domain.choice.read(), None);
                    assert!(names(value).is_empty());
                }
                for tag in ["zh-Hant-HK", "en-US"] {
                    let _: () = msg_send![&*list, addObject: &*ns_string(tag)];
                }
                domain.seed(&list);
                assert_eq!(domain.choice.read().as_deref(), Some("zh-Hant-HK"));
                assert_eq!(names(&list), ["zh-Hant-HK", "en-US"]);
                let _: () = msg_send![&*list, addObject: &*number];
                assert!(names(&list).is_empty());
            }
        });
    }
}

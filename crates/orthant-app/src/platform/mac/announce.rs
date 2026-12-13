//! Assertive VoiceOver announcements on the panel's live content view.
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use std::ffi::CString;

/// `NSAccessibilityPriorityHigh`: Flutter's for an assertive announcement.
pub const PRIORITY_HIGH: isize = 90;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    static NSAccessibilityAnnouncementRequestedNotification: *const AnyObject;
    static NSAccessibilityAnnouncementKey: *const AnyObject;
    static NSAccessibilityPriorityKey: *const AnyObject;
    fn NSAccessibilityPostNotificationWithUserInfo(
        element: *mut AnyObject,
        notification: *const AnyObject,
        user_info: *const AnyObject,
    );
}

/// Asks VoiceOver to say `text`, from `window`'s content view. `window` is a
/// live NSWindow pointer of this app; main thread only. AppKit returns no
/// result, so Ok means only that the request was posted.
pub(super) fn post(window: Option<&super::panel::NativePanel>, text: &str) -> Result<(), String> {
    let window = window.ok_or("no-window")?.raw();
    let text = CString::new(text).map_err(|_| "text-holds-nul".to_string())?;
    // SAFETY: AppKit messages on the main thread to a live window; every
    // object made here is autoreleased, and the user-info dictionary holds
    // its own references for the call.
    unsafe {
        let view: *mut AnyObject = msg_send![window, contentView];
        if view.is_null() {
            return Err("no-content-view".into());
        }
        let message: *mut AnyObject =
            msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()];
        let priority: *mut AnyObject =
            msg_send![class!(NSNumber), numberWithInteger: PRIORITY_HIGH];
        if message.is_null() || priority.is_null() {
            return Err("no-message".into());
        }
        let objects: [*mut AnyObject; 2] = [message, priority];
        let keys: [*const AnyObject; 2] =
            [NSAccessibilityAnnouncementKey, NSAccessibilityPriorityKey];
        let info: *mut AnyObject = msg_send![
            class!(NSDictionary),
            dictionaryWithObjects: objects.as_ptr(),
            forKeys: keys.as_ptr(),
            count: 2usize
        ];
        if info.is_null() {
            return Err("no-user-info".into());
        }
        NSAccessibilityPostNotificationWithUserInfo(
            view,
            NSAccessibilityAnnouncementRequestedNotification,
            info,
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_window_posts_nothing() {
        assert_eq!(post(None, "x"), Err("no-window".into()));
    }
}

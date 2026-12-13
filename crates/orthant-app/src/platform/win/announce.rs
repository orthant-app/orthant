//! UI Automation notifications use the panel's own host provider.
/// A stable activity groups updates so Narrator can drop stale selections.
pub const ACTIVITY: &str = "orthant-selection";

/// Raises the notification for `text` from `hwnd`. Ok means UI Automation
/// accepted it; an error carries the HRESULT, as `error:0x<hex>`.
#[cfg(target_os = "windows")]
pub fn post(hwnd: windows::Win32::Foundation::HWND, text: &str) -> Result<(), String> {
    use windows::Win32::UI::Accessibility::{
        NotificationKind_Other, NotificationProcessing_ImportantMostRecent,
        UiaHostProviderFromHwnd, UiaRaiseNotificationEvent,
    };
    use windows::core::BSTR;
    let code = |e: windows::core::Error| format!("0x{:08X}", e.code().0 as u32);
    // SAFETY: the panel's own live HWND, on its thread; the provider is a COM
    // reference released when it drops.
    unsafe {
        let provider = UiaHostProviderFromHwnd(hwnd).map_err(code)?;
        UiaRaiseNotificationEvent(
            &provider,
            NotificationKind_Other,
            NotificationProcessing_ImportantMostRecent,
            &BSTR::from(text),
            &BSTR::from(ACTIVITY),
        )
        .map_err(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_id_uses_orthant_namespace() {
        assert_eq!(ACTIVITY, "orthant-selection");
        assert!(!ACTIVITY.contains(' '), "one token in a log line");
    }
}

//! Label OEM keys using the foreground thread's active keyboard layout.

use orthant_core::chord::WINDOWS_LABELLED_VKS;
use orthant_core::win::keyboard_layout::map_windows_labels;
use std::collections::HashMap;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VK_TO_CHAR, MapVirtualKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

pub(super) fn current_labels() -> HashMap<u64, String> {
    // SAFETY: plain queries. No foreground thread gives zero, selecting
    // this thread's layout instead.
    let layout = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        GetKeyboardLayout(thread)
    };
    map_windows_labels(WINDOWS_LABELLED_VKS.iter().map(|&vk| {
        // SAFETY: the layout is borrowed from Windows and no pointers escape.
        let mapped = unsafe { MapVirtualKeyExW(u32::from(vk), MAPVK_VK_TO_CHAR, Some(layout)) };
        (vk, mapped)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_layout_names_standard_oem_keys_by_logical_id() {
        let labels = current_labels();
        // VK_OEM_COMMA and VK_OEM_PERIOD.
        for key in [0x2C, 0x2E] {
            let label = labels.get(&key).expect("missing OEM label");
            assert!(!label.trim().is_empty());
        }
        for label in labels.values() {
            assert_eq!(*label, label.to_uppercase());
        }
    }
}

//! Label OEM keys using the active keyboard layout of the target app.

use super::win32::SysWin32;
use orthant_core::chord::WINDOWS_LABELLED_VKS;
use orthant_core::win::capture::{Desktop, WindowId, decide_capture};
use orthant_core::win::keyboard_layout::map_windows_labels;
use std::collections::HashMap;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, MAPVK_VK_TO_CHAR, MapVirtualKeyExW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

fn layout_window(desktop: &impl Desktop) -> WindowId {
    // The taskbar or overflow can have its own layout. Use the same app
    // beneath it as Open Grid, without capturing or changing focus.
    decide_capture(desktop)
        .map(|choice| choice.window.hwnd)
        .unwrap_or_else(|_| desktop.foreground())
}

pub(super) fn current_labels() -> HashMap<u64, String> {
    let window = layout_window(&SysWin32);
    // SAFETY: plain queries. No foreground thread gives zero, selecting
    // this thread's layout instead.
    let layout = unsafe {
        let thread = GetWindowThreadProcessId(HWND(window.0 as _), None);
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
    use orthant_core::win::capture::{PxRect, WindowFacts};

    struct Windows {
        front: WindowId,
        class: &'static str,
        beneath: bool,
    }

    impl Desktop for Windows {
        fn own_pid(&self) -> u32 {
            1
        }
        fn foreground(&self) -> WindowId {
            self.front
        }
        fn facts(&self, hwnd: WindowId) -> WindowFacts {
            assert_ne!(hwnd, WindowId(0));
            WindowFacts {
                hwnd,
                pid: 2,
                class_name: if hwnd == self.front {
                    self.class
                } else {
                    "Editor"
                }
                .into(),
                visible: true,
                cloaked: false,
                iconic: false,
                zoomed: false,
                tool_window: false,
                topmost: false,
                framed: true,
                frame: Some(PxRect::new(0, 0, 800, 600)),
            }
        }
        fn z_order(&self) -> Vec<WindowId> {
            if self.beneath {
                vec![WindowId(42)]
            } else {
                vec![]
            }
        }
        fn process_name(&self, _: u32) -> Option<String> {
            unreachable!()
        }
        fn set_foreground(&self, _: WindowId) -> bool {
            panic!("reading labels must never activate a window")
        }
    }

    #[test]
    fn labels_follow_the_app_beneath_the_tray_without_activating_it() {
        for (front, class, beneath, expected) in [
            (10, "Editor", true, 10),
            (10, "Shell_TrayWnd", true, 42),
            (10, "Shell_SecondaryTrayWnd", true, 42),
            (10, "NotifyIconOverflowWindow", true, 42),
            (10, "TopLevelWindowForOverflowXamlIsland", true, 42),
            (0, "", true, 42),
            (10, "Shell_TrayWnd", false, 10),
            (0, "", false, 0),
        ] {
            let desktop = Windows {
                front: WindowId(front),
                class,
                beneath,
            };
            assert_eq!(layout_window(&desktop), WindowId(expected), "{class}");
        }
    }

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

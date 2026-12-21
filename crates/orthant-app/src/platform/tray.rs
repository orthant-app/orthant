//! Native tray owned by the main thread. Only the event sender crosses into
//! the process-wide callbacks.

use std::sync::OnceLock;

use async_channel::Sender;
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use orthant_core::identity::AppIdentity;
use orthant_core::platform::NativeEvent;
use orthant_core::tray::{TrayAction, TrayEntry};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub(crate) struct AppTray {
    icon: Option<TrayIcon>,
    menu: Menu,
    last_entries: Vec<TrayEntry>,
}

impl AppTray {
    /// Call once from the main event loop after the application launches.
    pub(crate) fn new(
        identity: &AppIdentity,
        entries: &[TrayEntry],
        tooltip: Option<&str>,
        events: Sender<NativeEvent>,
    ) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        let png = include_bytes!("../../assets/tray_icon.png");
        #[cfg(target_os = "windows")]
        let png = windows_icon_png()?;
        let icon = Icon::from_rgba(decode_png(png)?, 32, 32).map_err(|e| e.to_string())?;
        let menu = build_menu(entries)?;
        let mut builder = TrayIconBuilder::new()
            .with_id(identity.display_name)
            .with_menu(Box::new(menu.clone()))
            // The engine refreshes shortcut labels before opening the menu.
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(false);
        if let Some(tooltip) = tooltip {
            builder = builder.with_tooltip(tooltip);
        }
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);
        #[cfg(target_os = "windows")]
        let builder = builder.with_icon(icon);

        install_handlers(events)?;
        let icon = builder.build().map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        {
            let mtm = objc2::MainThreadMarker::new().expect("tray requires the main thread");
            let button = icon
                .ns_status_item()
                .and_then(|item| item.button(mtm))
                .ok_or("missing tray button")?;
            let image = button.image().ok_or("missing tray image")?;
            // Reattach the retained image so AppKit sees a changed button image.
            button.setImage(None);
            // SAFETY: tray-icon built this NSImage from our own PNG on this thread.
            unsafe { size_status_image(&image) };
            button.setImage(Some(&image));
            // In tray-icon 0.26.1 this refreshes the click target from the
            // button's new frame without rebuilding the 22-point image.
            icon.set_tooltip(tooltip).map_err(|e| e.to_string())?;
            let size = button.image().ok_or("missing tray image")?.size();
            crate::log::line(
                "tray: icon-size",
                &[("points", format!("{}x{}", size.width, size.height))],
            );
            if let Some(window) = button.window() {
                let window: &objc2::runtime::AnyObject = &window;
                let class = window.class().name().to_string_lossy().into_owned();
                crate::log::line("tray: status-window", &[("class", class)]);
            }
        }
        Ok(Self {
            icon: Some(icon),
            menu,
            last_entries: entries.to_vec(),
        })
    }

    pub(crate) fn sync_menu(&mut self, entries: &[TrayEntry]) -> Result<(), String> {
        if self.last_entries != entries {
            let menu = build_menu(entries)?;
            self.icon
                .as_ref()
                .unwrap()
                .set_menu(Some(Box::new(menu.clone())));
            self.menu = menu;
            self.last_entries = entries.to_vec();
        }
        Ok(())
    }

    /// Menu tracking runs a nested loop. Finish the GPUI update and release
    /// any state borrows before calling this from the serial event pump.
    pub(crate) fn show_menu(&self) {
        self.icon.as_ref().unwrap().show_menu();
    }
}

impl Drop for AppTray {
    fn drop(&mut self) {
        // The last icon performs NIM_DELETE and detaches the Windows menu
        // subclass while the menu and all of its children are still alive.
        drop(self.icon.take());
    }
}

fn install_handlers(events: Sender<NativeEvent>) -> Result<(), String> {
    // Both crates latch their handler on first use. Reject a second tray
    // instead of silently sending its events to the original channel.
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED
        .set(())
        .map_err(|_| "tray handlers already installed")?;

    let clicks = events.clone();
    TrayIconEvent::set_event_handler(Some(move |event| forward_click(&clicks, event)));

    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Some(action) = tray_action(event.id()) {
            let _ = events.try_send(NativeEvent::TrayAction(action));
        }
    }));
    Ok(())
}

#[cfg(target_os = "macos")]
/// # Safety
/// The argument must be a live NSImage owned by the calling thread.
unsafe fn size_status_image(image: &objc2::runtime::AnyObject) {
    // Flutter 1.2.0 uses tray_manager 0.5.3's default iconSize in points.
    const ICON_POINTS: f64 = 18.0;
    let size = super::mac::CGSize {
        width: ICON_POINTS,
        height: ICON_POINTS,
    };
    // SAFETY: NSImage takes an NSSize (CGSize), leaving its bitmap unchanged.
    unsafe { objc2::msg_send![image, setSize: size] }
}

#[cfg(target_os = "macos")]
fn forward_click(events: &Sender<NativeEvent>, event: TrayIconEvent) {
    if let TrayIconEvent::Click {
        button: MouseButton::Left,
        button_state: MouseButtonState::Down,
        ..
    } = event
    {
        let _ = events.try_send(NativeEvent::TrayClicked);
    }
}

#[cfg(target_os = "windows")]
fn forward_click(events: &Sender<NativeEvent>, event: TrayIconEvent) {
    if let TrayIconEvent::Click {
        button: MouseButton::Left | MouseButton::Right,
        button_state: MouseButtonState::Up,
        ..
    } = event
    {
        let _ = events.try_send(NativeEvent::TrayClicked);
    }
}

fn build_menu(entries: &[TrayEntry]) -> Result<Menu, String> {
    let menu = Menu::new();
    for entry in entries {
        match entry {
            TrayEntry::Separator => menu.append(&PredefinedMenuItem::separator()),
            TrayEntry::Item {
                action,
                label,
                enabled,
            } => {
                // A layout-specific shortcut may contain a literal mnemonic marker.
                let label = label.replace('&', "&&");
                menu.append(&MenuItem::with_id(menu_id(*action), label, *enabled, None))
            }
        }
        .map_err(|e| e.to_string())?;
    }
    Ok(menu)
}

fn menu_id(action: TrayAction) -> &'static str {
    match action {
        TrayAction::EnableAccessibility => "enable-accessibility",
        TrayAction::OpenGrid => "open-grid",
        TrayAction::Settings => "settings",
        TrayAction::About => "about",
        TrayAction::CheckForUpdates => "check-for-updates",
        TrayAction::Quit => "quit",
    }
}

fn tray_action(id: &MenuId) -> Option<TrayAction> {
    use TrayAction::*;
    [
        EnableAccessibility,
        OpenGrid,
        Settings,
        About,
        CheckForUpdates,
        Quit,
    ]
    .into_iter()
    .find(|action| id == menu_id(*action))
}

fn decode_png(png: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .map_err(|e| e.to_string())?;
    let mut rgba = vec![0; 32 * 32 * 4];
    let info = reader.next_frame(&mut rgba).map_err(|e| e.to_string())?;
    if (info.width, info.height, info.color_type, info.bit_depth)
        != (32, 32, png::ColorType::Rgba, png::BitDepth::Eight)
    {
        return Err("expected a 32x32 RGBA tray icon".into());
    }
    Ok(rgba)
}

/// Our ICO stores each size as a PNG. Select the 32px image from the
/// embedded directory so a standalone executable needs no asset path.
#[cfg(any(target_os = "windows", test))]
fn windows_icon_png() -> Result<&'static [u8], String> {
    let ico = include_bytes!("../../assets/tray_icon.ico");
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let entry = ico[6..]
        .as_chunks::<16>()
        .0
        .iter()
        .take(count)
        .find(|entry| entry[..2] == [32, 32])
        .ok_or("no 32x32 tray icon in ICO")?;
    let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
    let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
    ico.get(offset..offset + size)
        .ok_or_else(|| "invalid tray icon offset".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_mac_tray_png_yields_32x32_rgba() {
        let rgba = decode_png(include_bytes!("../../assets/tray_icon.png")).unwrap();
        assert_eq!(rgba.len(), 4096);
        assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
        assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 0));
    }

    #[test]
    fn windows_tray_uses_the_32x32_png_inside_the_ico() {
        let png = windows_icon_png().unwrap();
        let ico = include_bytes!("../../assets/tray_icon.ico");
        assert!(ico.windows(png.len()).any(|frame| frame == png));
        assert_eq!(&png[16..24], &[0, 0, 0, 32, 0, 0, 0, 32]);
        let rgba = decode_png(png).unwrap();
        assert_eq!(rgba.len(), 4096);
        assert!(rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0));
    }

    #[test]
    fn tray_action_menu_id_round_trips() {
        use TrayAction::*;
        for (action, id) in [
            (EnableAccessibility, "enable-accessibility"),
            (OpenGrid, "open-grid"),
            (Settings, "settings"),
            (About, "about"),
            (CheckForUpdates, "check-for-updates"),
            (Quit, "quit"),
        ] {
            assert_eq!(menu_id(action), id);
            assert_eq!(tray_action(&MenuId::new(id)), Some(action));
        }
        assert_eq!(tray_action(&MenuId::new("unknown")), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_tray_image_uses_18_points_without_losing_its_template_or_pixels() {
        use crate::platform::mac::CGSize;
        use objc2::rc::{Allocated, Retained, autoreleasepool};
        use objc2::{class, msg_send, runtime::AnyObject};

        autoreleasepool(|_| {
            let png = include_bytes!("../../assets/tray_icon.png");
            // SAFETY: NSData copies the embedded PNG. The NSImage and its
            // representations stay local to this thread and pool.
            unsafe {
                let data: Retained<AnyObject> = msg_send![class!(NSData),
                    dataWithBytes: png.as_ptr().cast::<std::ffi::c_void>(), length: png.len()];
                let alloc: Allocated<AnyObject> = msg_send![class!(NSImage), alloc];
                let image: Retained<AnyObject> = msg_send![alloc, initWithData: &*data];
                // tray-icon 0.26.1 caps the 32px template at 22 points.
                let _: () = msg_send![&image, setSize: CGSize { width: 22.0, height: 22.0 }];
                let _: () = msg_send![&image, setTemplate: true];

                size_status_image(&image);

                let size: CGSize = msg_send![&image, size];
                assert_eq!((size.width, size.height), (18.0, 18.0));
                let template: bool = msg_send![&image, isTemplate];
                assert!(template);
                let reps: Retained<AnyObject> = msg_send![&image, representations];
                let rep: Retained<AnyObject> = msg_send![&reps, firstObject];
                let width: isize = msg_send![&rep, pixelsWide];
                let height: isize = msg_send![&rep, pixelsHigh];
                assert_eq!((width, height), (32, 32));
            }
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_left_mouse_down_requests_a_menu_refresh() {
        use MouseButton::*;
        use MouseButtonState::*;
        let (events, received) = async_channel::unbounded();
        for (button, button_state) in [
            (Right, Down),
            (Right, Up),
            (Middle, Down),
            (Left, Up),
            (Left, Down),
        ] {
            forward_click(
                &events,
                TrayIconEvent::Click {
                    id: "test".into(),
                    position: Default::default(),
                    rect: Default::default(),
                    button,
                    button_state,
                },
            );
            if button == Left && button_state == Down {
                assert!(matches!(received.try_recv(), Ok(NativeEvent::TrayClicked)));
            }
            assert!(received.is_empty());
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn only_left_and_right_mouse_up_request_one_menu_each() {
        use tray_icon::{MouseButton::*, MouseButtonState::*};
        let (events, received) = async_channel::unbounded();
        let position = Default::default();
        let rect = Default::default();
        for (button, button_state, opens) in [
            (Left, Down, false),
            (Left, Up, true),
            (Right, Down, false),
            (Right, Up, true),
            (Middle, Down, false),
            (Middle, Up, false),
        ] {
            forward_click(
                &events,
                TrayIconEvent::Click {
                    id: "test".into(),
                    position,
                    rect,
                    button,
                    button_state,
                },
            );
            if opens {
                assert!(matches!(received.try_recv(), Ok(NativeEvent::TrayClicked)));
            }
            assert!(received.is_empty());
        }
        for button in [Left, Right, Middle] {
            forward_click(
                &events,
                TrayIconEvent::DoubleClick {
                    id: "test".into(),
                    position,
                    rect,
                    button,
                },
            );
        }
        use TrayIconEvent::{Enter, Leave, Move};
        for event in [
            Enter {
                id: "test".into(),
                position,
                rect,
            },
            Move {
                id: "test".into(),
                position,
                rect,
            },
            Leave {
                id: "test".into(),
                position,
                rect,
            },
        ] {
            forward_click(&events, event);
        }
        assert!(received.is_empty());
    }
}

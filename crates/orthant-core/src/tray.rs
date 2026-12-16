//! Tray menu and tooltip descriptions shared by the native hosts.

use crate::bindings::KeyWords;
use crate::identity::{AppIdentity, HotkeyProfile, PlatformKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    EnableAccessibility,
    OpenGrid,
    Settings,
    About,
    CheckForUpdates,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrayCapabilities {
    pub has_settings_ui: bool,
    pub has_updater: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayEntry {
    Item {
        action: TrayAction,
        label: String,
        enabled: bool,
    },
    Separator,
}

fn item(action: TrayAction, label: impl Into<String>, enabled: bool) -> TrayEntry {
    TrayEntry::Item {
        action,
        label: label.into(),
        enabled,
    }
}

/// The caller omits unbound and unavailable chords. An available update
/// currently affects only the Windows tooltip, never the check action.
pub fn build_tray_menu(
    identity: AppIdentity,
    platform: PlatformKind,
    caps: TrayCapabilities,
    permission_granted: bool,
    summon_label: Option<&str>,
    _update_version: Option<&str>,
) -> Vec<TrayEntry> {
    use TrayAction::*;

    let mut menu = Vec::new();
    if platform == PlatformKind::Mac && !permission_granted {
        menu.push(item(EnableAccessibility, "Enable Accessibility…", true));
        menu.push(TrayEntry::Separator);
    }
    let grid = match summon_label {
        Some(chord) if permission_granted => KeyWords::of(platform).menu_item("Open Grid", chord),
        _ => "Open Grid".into(),
    };
    menu.push(item(OpenGrid, grid, permission_granted));
    if caps.has_settings_ui {
        menu.push(item(Settings, "Settings…", true));
        menu.push(item(
            About,
            format!("About {}", identity.display_name),
            true,
        ));
    }
    if caps.has_updater {
        menu.push(item(CheckForUpdates, "Check for Updates…", true));
    }
    menu.push(TrayEntry::Separator);
    menu.push(item(Quit, format!("Quit {}", identity.display_name), true));
    menu
}

pub fn tray_tooltip(
    identity: AppIdentity,
    platform: PlatformKind,
    update_version: Option<&str>,
) -> Option<String> {
    let name = identity.display_name;
    match (identity.hotkey_profile, platform, update_version) {
        (HotkeyProfile::Dev, _, _) => Some(name.into()),
        (_, PlatformKind::Mac, _) => None,
        (_, PlatformKind::Windows, Some(version)) => {
            Some(format!("{name}: update {version} available"))
        }
        (_, PlatformKind::Windows, None) => Some(name.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{TrayAction::*, TrayEntry::Separator, *};
    use crate::identity::PlatformKind::{Mac, Windows};

    const HEADLESS: TrayCapabilities = TrayCapabilities {
        has_settings_ui: false,
        has_updater: false,
    };
    fn expected_item(action: TrayAction, label: &str, enabled: bool) -> TrayEntry {
        TrayEntry::Item {
            action,
            label: label.into(),
            enabled,
        }
    }

    #[test]
    fn untrusted_mac_explains_disabled_grid_and_does_not_advertise_a_shortcut() {
        assert_eq!(
            build_tray_menu(AppIdentity::dev(), Mac, HEADLESS, false, Some("⌃⌥⇧G"), None),
            [
                expected_item(EnableAccessibility, "Enable Accessibility…", true),
                Separator,
                expected_item(OpenGrid, "Open Grid", false),
                Separator,
                expected_item(Quit, "Quit OrthantDev", true),
            ]
        );
    }

    #[test]
    fn headless_grid_shows_only_an_available_chord_with_platform_spacing() {
        for (platform, chord, label) in [
            (Mac, Some("⌃⌥⇧G"), "Open Grid   ⌃⌥⇧G"),
            (
                Windows,
                Some("Win+Alt+Shift+G"),
                "Open Grid\tWin+Alt+Shift+G",
            ),
            (Mac, None, "Open Grid"),
            (Windows, None, "Open Grid"),
        ] {
            assert_eq!(
                build_tray_menu(
                    AppIdentity::dev(),
                    platform,
                    HEADLESS,
                    true,
                    chord,
                    Some("2.1")
                ),
                [
                    expected_item(OpenGrid, label, true),
                    Separator,
                    expected_item(Quit, "Quit OrthantDev", true)
                ]
            );
        }
    }

    #[test]
    fn settings_and_about_share_a_capability_independent_of_the_updater() {
        let settings = TrayCapabilities {
            has_settings_ui: true,
            ..HEADLESS
        };
        let updater = TrayCapabilities {
            has_updater: true,
            ..HEADLESS
        };
        let both = TrayCapabilities {
            has_updater: true,
            ..settings
        };
        let menu = |caps, version| {
            build_tray_menu(AppIdentity::prod(), Windows, caps, true, None, version)
        };
        let grid = expected_item(OpenGrid, "Open Grid", true);
        let quit = expected_item(Quit, "Quit Orthant", true);
        assert_eq!(
            menu(settings, Some("2.1")),
            [
                grid.clone(),
                expected_item(Settings, "Settings…", true),
                expected_item(About, "About Orthant", true),
                Separator,
                quit.clone(),
            ]
        );
        assert_eq!(
            menu(updater, None),
            [
                grid.clone(),
                expected_item(CheckForUpdates, "Check for Updates…", true),
                Separator,
                quit.clone(),
            ]
        );
        assert_eq!(
            menu(both, Some("2.1")),
            [
                grid,
                expected_item(Settings, "Settings…", true),
                expected_item(About, "About Orthant", true),
                expected_item(CheckForUpdates, "Check for Updates…", true),
                Separator,
                quit,
            ]
        );
    }

    #[test]
    fn dev_is_identifiable_on_both_platforms_and_only_windows_has_a_production_tooltip() {
        for version in [None, Some("2.1")] {
            for platform in [Mac, Windows] {
                assert_eq!(
                    tray_tooltip(AppIdentity::dev(), platform, version).as_deref(),
                    Some("OrthantDev")
                );
            }
            assert_eq!(tray_tooltip(AppIdentity::prod(), Mac, version), None);
        }
        assert_eq!(
            tray_tooltip(AppIdentity::prod(), Windows, None).as_deref(),
            Some("Orthant")
        );
        assert_eq!(
            tray_tooltip(AppIdentity::prod(), Windows, Some("2.1")).as_deref(),
            Some("Orthant: update 2.1 available")
        );
    }
}

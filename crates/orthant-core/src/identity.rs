//! OS identifiers and shortcut profiles for the two app identities.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlatformKind {
    Mac,
    Windows,
}

impl PlatformKind {
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Mac
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyProfile {
    Dev,
    Prod,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppIdentity {
    pub display_name: &'static str,
    pub mac_bundle_id: &'static str,
    pub win_app_dir: &'static str,
    pub carbon_signature: [u8; 4],
    pub win_mutex_name: &'static str,
    pub win_quit_message: &'static str,
    pub win_startup_value: &'static str,
    pub hotkey_profile: HotkeyProfile,
    pub auto_migrate_legacy: bool,
}

impl AppIdentity {
    pub const fn dev() -> Self {
        Self {
            display_name: "OrthantDev",
            mac_bundle_id: "app.orthant.dev",
            win_app_dir: "OrthantDev",
            carbon_signature: *b"ODEV",
            win_mutex_name: "OrthantDevRunning",
            win_quit_message: "OrthantDevQuitRequest",
            win_startup_value: "OrthantDev",
            hotkey_profile: HotkeyProfile::Dev,
            auto_migrate_legacy: false,
        }
    }

    pub const fn prod() -> Self {
        Self {
            display_name: "Orthant",
            mac_bundle_id: "app.orthant.orthant",
            win_app_dir: "Orthant",
            carbon_signature: *b"ORTH",
            win_mutex_name: "OrthantRunning",
            win_quit_message: "OrthantQuitRequest",
            win_startup_value: "Orthant",
            hotkey_profile: HotkeyProfile::Prod,
            auto_migrate_legacy: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_keep_dev_and_production_separate() {
        assert_eq!(
            AppIdentity::dev(),
            AppIdentity {
                display_name: "OrthantDev",
                mac_bundle_id: "app.orthant.dev",
                win_app_dir: "OrthantDev",
                carbon_signature: *b"ODEV",
                win_mutex_name: "OrthantDevRunning",
                win_quit_message: "OrthantDevQuitRequest",
                win_startup_value: "OrthantDev",
                hotkey_profile: HotkeyProfile::Dev,
                auto_migrate_legacy: false,
            }
        );
        assert_eq!(
            AppIdentity::prod(),
            AppIdentity {
                display_name: "Orthant",
                mac_bundle_id: "app.orthant.orthant",
                win_app_dir: "Orthant",
                carbon_signature: *b"ORTH",
                win_mutex_name: "OrthantRunning",
                win_quit_message: "OrthantQuitRequest",
                win_startup_value: "Orthant",
                hotkey_profile: HotkeyProfile::Prod,
                auto_migrate_legacy: true,
            }
        );
    }

    #[test]
    fn current_platform_matches_the_target() {
        #[cfg(target_os = "macos")]
        assert_eq!(PlatformKind::current(), PlatformKind::Mac);
        #[cfg(target_os = "windows")]
        assert_eq!(PlatformKind::current(), PlatformKind::Windows);
    }
}

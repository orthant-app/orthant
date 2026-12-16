//! Temporary checks against the 1.2.0 sources. Retire at the 2.0 cutover.

use orthant_core::chord::WINDOWS_OVERLAY_GRABS;
use orthant_core::identity::AppIdentity;
use orthant_core::win::foreground::{
    ForegroundMove, NOT_PLACEABLE_CLASSES, SHELL_SURFACES, TRAY_CLASSES, describe, is_shell_surface,
};

#[test]
fn shell_surfaces_are_orthants_list() {
    // The same ten classes, read from Orthant's source, so the list
    // cannot drift from what Orthant ends a grid on.
    let source = include_str!("../../../windows/runner/windows_overlay_set.cpp");
    let start = source.find("kShellSurfaces[] = {").expect("Orthant's list");
    let block = &source[start..start + source[start..].find("};").unwrap()];
    let orthants: Vec<&str> = block.split('"').skip(1).step_by(2).collect();
    assert_eq!(orthants, SHELL_SURFACES);
    assert!(is_shell_surface("Shell_TrayWnd"));
    assert!(!is_shell_surface("Notepad"));
    assert_eq!(describe(ForegroundMove::Shell, 4), "shell");
    assert_eq!(describe(ForegroundMove::OtherApp, 4), "process 4");
}

#[test]
fn unplaceable_classes_are_orthants_is_placeable_sets() {
    let source = include_str!("../../../lib/core/windows_capture.dart");
    let mut orthants: Vec<&str> = vec![];
    for set in [
        "kDesktopClasses = {",
        "kTrayClasses = {",
        "kShellSurfaceClasses = {",
    ] {
        let start = source.find(set).expect("Orthant's set");
        let block = &source[start + set.len()..start + source[start..].find("};").unwrap()];
        let classes: Vec<_> = block.split('\'').skip(1).step_by(2).collect();
        if set == "kTrayClasses = {" {
            assert_eq!(classes, TRAY_CLASSES);
        }
        orthants.extend(classes);
    }
    assert_eq!(orthants, NOT_PLACEABLE_CLASSES);
}

#[test]
fn ids_names_and_required_flags_are_orthants_kgrabs() {
    // `{901, 0, VK_ESCAPE, true, "Esc"},` and so on, from Orthant's source.
    let source = include_str!("../../../windows/runner/windows_overlay_set.cpp");
    let start = source
        .find("constexpr Grab kGrabs[] = {")
        .expect("Orthant's kGrabs");
    let block = &source[start..start + source[start..].find("};").unwrap()];
    let orthants: Vec<(i32, bool, String)> = block
        .lines()
        .filter_map(|l| l.trim().strip_prefix('{'))
        .map(|l| {
            let f: Vec<&str> = l.trim_end_matches("},").split(',').map(str::trim).collect();
            (
                f[0].parse().unwrap(),
                f[3] == "true",
                f[4].trim_matches('"').to_string(),
            )
        })
        .collect();
    let ours: Vec<(i32, bool, String)> = WINDOWS_OVERLAY_GRABS
        .iter()
        .map(|g| (g.id, g.required, g.orthant_name.to_string()))
        .collect();
    assert_eq!(ours, orthants);
}

#[test]
fn the_ramp_and_the_reduce_motion_rule_are_orthants() {
    let source = include_str!("../../../macos/Runner/OverlayPanel.swift");
    assert_eq!(
        source.matches("ctx.duration = 0.10").count(),
        2,
        "a 100 ms ramp in and out"
    );
    assert!(source.contains("alphaValue = reduceMotion ? 1 : 0"));
    assert!(source.contains("guard !reduceMotion else"));
    let reader = include_str!("../../../macos/Runner/Accessibility.swift");
    assert!(reader.contains("NSWorkspace.shared.accessibilityDisplayShouldReduceMotion"));
}

#[test]
fn display_changes_match_the_1_2_0_runner() {
    let source = include_str!("../../../windows/runner/flutter_window.cpp");
    assert!(source.contains("case WM_DISPLAYCHANGE:"));
    assert!(source.contains("overlay_set_->OnDisplayChange(\"WM_DISPLAYCHANGE\")"));
    assert!(source.contains("if (wparam == SPI_SETWORKAREA && overlay_set_)"));
    assert!(source.contains("overlay_set_->OnDisplayChange(\"SPI_SETWORKAREA\")"));
}

#[test]
fn production_identity_keeps_the_1_2_0_os_identifiers() {
    let identity = AppIdentity::prod();
    let main = include_str!("../../../windows/runner/main.cpp");
    assert!(main.contains(&format!(
        "CreateMutexW(nullptr, FALSE, L\"{}\")",
        identity.win_mutex_name
    )));
    let runner = include_str!("../../../windows/runner/flutter_window.cpp");
    assert!(runner.contains(&format!(
        "RegisterWindowMessageW(L\"{}\")",
        identity.win_quit_message
    )));
    let installer = include_str!("../../../windows/installer/orthant.iss");
    assert!(installer.contains(&format!(
        "RegisterWindowMessage('{}')",
        identity.win_quit_message
    )));
    let login_item = include_str!("../../../lib/core/windows_login_item.dart");
    assert!(login_item.contains(&format!(
        "const kStartupValueName = '{}';",
        identity.win_startup_value
    )));
    let hotkeys = include_str!("../../../macos/Runner/HotkeyManager.swift");
    let (_, signature) = hotkeys.split_once("let signature: OSType = 0x").unwrap();
    let signature = signature.split_whitespace().next().unwrap();
    assert_eq!(
        u32::from_str_radix(signature, 16).unwrap().to_be_bytes(),
        identity.carbon_signature
    );
}

#[test]
fn production_chords_follow_the_1_2_0_defaults() {
    use orthant_core::bindings::default_bindings;
    use orthant_core::identity::{HotkeyProfile, PlatformKind};

    let source = include_str!("../../../lib/shortcuts/bindings.dart");
    let defaults = source
        .split_once("List<Binding> defaultBindings(")
        .unwrap()
        .1
        .split_once("/// [defaultBindings]")
        .unwrap()
        .0;
    let (_, modifiers) = defaults.split_once("final m = ").unwrap();
    let (windows, mac) = modifiers
        .split_once("? ")
        .unwrap()
        .1
        .split_once(": ")
        .unwrap();
    let expected_keys: Vec<_> = defaults
        .lines()
        .filter_map(|line| line.trim().strip_prefix("bind(ShortcutCommand."))
        .map(|line| {
            let (command, key) = line.split_once(", PhysicalKeyboardKey.").unwrap();
            // USB HID definitions from Flutter's PhysicalKeyboardKey.
            let usage = match key.trim_end_matches("),") {
                "keyO" => 0x0007_0012,
                "arrowLeft" => 0x0007_0050,
                "arrowRight" => 0x0007_004F,
                "arrowUp" => 0x0007_0052,
                "arrowDown" => 0x0007_0051,
                "keyU" => 0x0007_0018,
                "keyI" => 0x0007_000C,
                "keyJ" => 0x0007_000D,
                "keyK" => 0x0007_000E,
                "enter" => 0x0007_0028,
                "keyC" => 0x0007_0006,
                other => panic!("unexpected default key {other}"),
            };
            (command.to_owned(), usage)
        })
        .collect();
    for (platform, modifiers) in [(PlatformKind::Mac, mac), (PlatformKind::Windows, windows)] {
        let flags: Vec<_> = modifiers
            .split(';')
            .next()
            .unwrap()
            .split('|')
            .map(|flag| flag.trim().strip_prefix("Modifiers.").unwrap())
            .collect();
        let actual: Vec<_> = default_bindings(platform, HotkeyProfile::Prod)
            .into_iter()
            .map(|binding| {
                let chord = binding.chord.unwrap();
                for (name, held) in [
                    ("ctrl", chord.mods.ctrl),
                    ("alt", chord.mods.alt),
                    ("shift", chord.mods.shift),
                    ("meta", chord.mods.meta),
                ] {
                    assert_eq!(held, flags.contains(&name), "{platform:?} {name}");
                }
                (binding.command.json_name(), chord.physical)
            })
            .collect();
        assert_eq!(actual, expected_keys, "{platform:?}");
    }
}

#[test]
fn windows_layout_reads_the_1_2_0_virtual_key_list() {
    use orthant_core::chord::WINDOWS_LABELLED_VKS;

    let source = include_str!("../../../lib/core/windows_keys.dart");
    let labelled = source
        .split_once("windowsLabelledKeys = [")
        .unwrap()
        .1
        .split_once("];")
        .unwrap()
        .0;
    let expected: Vec<_> = labelled
        .lines()
        .flat_map(|line| line.split("//").next().unwrap().split(','))
        .filter_map(|vk| vk.trim().strip_prefix("0x"))
        .map(|hex| u16::from_str_radix(hex, 16).unwrap())
        .collect();
    assert_eq!(WINDOWS_LABELLED_VKS, expected);
}

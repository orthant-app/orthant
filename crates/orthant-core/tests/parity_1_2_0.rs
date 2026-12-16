//! Temporary checks against the 1.2.0 sources. Retire at the 2.0 cutover.

use orthant_core::chord::WINDOWS_OVERLAY_GRABS;
use orthant_core::identity::AppIdentity;
use orthant_core::win::foreground::{
    ForegroundMove, NOT_PLACEABLE_CLASSES, SHELL_SURFACES, describe, is_shell_surface,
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
        orthants.extend(block.split('\'').skip(1).step_by(2));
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

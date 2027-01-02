use orthant_core::{languages::Lang, strings::Strings};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn samples(s: Strings) -> BTreeMap<&'static str, String> {
    [
        ("aboutAutomaticChecks", s.about_automatic_checks()),
        ("aboutCheckForUpdates", s.about_check_for_updates()),
        ("aboutTagline", s.about_tagline()),
        ("aboutUpdate", s.about_update()),
        ("aboutUpdateAvailable", s.about_update_available("sample")),
        ("aboutVersion", s.about_version("sample")),
        ("commandBottomHalf", s.command_bottom_half()),
        ("commandBottomLeft", s.command_bottom_left()),
        ("commandBottomRight", s.command_bottom_right()),
        ("commandCenter", s.command_center()),
        ("commandLeftHalf", s.command_left_half()),
        ("commandMaximize", s.command_maximize()),
        ("commandOpenGrid", s.command_open_grid()),
        ("commandRightHalf", s.command_right_half()),
        ("commandTopHalf", s.command_top_half()),
        ("commandTopLeft", s.command_top_left()),
        ("commandTopRight", s.command_top_right()),
        (
            "generalAccessibilityGranted",
            s.general_accessibility_granted(),
        ),
        (
            "generalAccessibilityNotGranted",
            s.general_accessibility_not_granted(),
        ),
        ("generalChange", s.general_change()),
        ("generalColumns", s.general_columns()),
        ("generalGapSize", s.general_gap_size()),
        ("generalGroupAccessibility", s.general_group_accessibility()),
        ("generalGroupGaps", s.general_group_gaps()),
        ("generalGroupGrid", s.general_group_grid()),
        ("generalGroupLanguage", s.general_group_language()),
        ("generalGroupOpenGrid", s.general_group_open_grid()),
        ("generalGroupStartup", s.general_group_startup()),
        (
            "generalLanguageRelaunchNoteMac",
            s.general_language_relaunch_note_mac(),
        ),
        (
            "generalLanguageUpdaterNote",
            s.general_language_updater_note(),
        ),
        ("generalLaunchAtLogin", s.general_launch_at_login()),
        ("generalLeaveGaps", s.general_leave_gaps()),
        (
            "generalLoginTurnedOffMac13",
            s.general_login_turned_off_mac13(),
        ),
        (
            "generalLoginTurnedOffMac15",
            s.general_login_turned_off_mac15(),
        ),
        (
            "generalLoginTurnedOffWindows",
            s.general_login_turned_off_windows(),
        ),
        (
            "generalLoginUnrecognisedMac",
            s.general_login_unrecognised_mac(),
        ),
        (
            "generalLoginUnrecognisedWindows",
            s.general_login_unrecognised_windows(),
        ),
        (
            "generalOpenAccessibilitySettings",
            s.general_open_accessibility_settings(),
        ),
        (
            "generalOpenLoginItemsMac13",
            s.general_open_login_items_mac13(),
        ),
        (
            "generalOpenLoginItemsMac15",
            s.general_open_login_items_mac15(),
        ),
        ("generalOpenStartupApps", s.general_open_startup_apps()),
        ("generalResetGridAndGaps", s.general_reset_grid_and_gaps()),
        ("generalRows", s.general_rows()),
        ("generalStepperValue", s.general_stepper_value("sample", 6)),
        (
            "generalStepperValueUnit",
            s.general_stepper_value_unit("sample", 6, "sample"),
        ),
        (
            "generalSummonUnavailable",
            s.general_summon_unavailable("sample"),
        ),
        (
            "gridPreviewCaptionGaps",
            s.grid_preview_caption_gaps(6, 6, 6, "sample"),
        ),
        ("keyAlt", s.key_alt()),
        ("keyBackspace", s.key_backspace()),
        ("keyCtrl", s.key_ctrl()),
        ("keyDelete", s.key_delete()),
        ("keyEnd", s.key_end()),
        ("keyEnter", s.key_enter()),
        ("keyEsc", s.key_esc()),
        ("keyHome", s.key_home()),
        (
            "keyListAnyModifier",
            s.key_list_any_modifier("sample", "sample", "sample", "sample"),
        ),
        ("keyMacEscape", s.key_mac_escape()),
        ("keyMacReturn", s.key_mac_return()),
        ("keyNumEnter", s.key_num_enter()),
        ("keyNumLock", s.key_num_lock()),
        ("keyNumpad", s.key_numpad("sample")),
        ("keyPageDown", s.key_page_down()),
        ("keyPageUp", s.key_page_up()),
        ("keyShift", s.key_shift()),
        ("keySpace", s.key_space()),
        ("keyTab", s.key_tab()),
        ("keyWin", s.key_win()),
        ("l10nProbeLocale", s.l10n_probe_locale()),
        ("l10nProbeScript", s.l10n_probe_script()),
        ("languageNativeName", s.language_native_name()),
        ("languageSystem", s.language_system()),
        ("menuClose", s.menu_close()),
        ("menuCopy", s.menu_copy()),
        ("menuCopyWindows", s.menu_copy_windows()),
        ("menuCut", s.menu_cut()),
        ("menuEdit", s.menu_edit()),
        ("menuHide", s.menu_hide()),
        ("menuHideOthers", s.menu_hide_others()),
        ("menuPaste", s.menu_paste()),
        ("menuRedo", s.menu_redo()),
        ("menuSelectAll", s.menu_select_all()),
        ("menuShowAll", s.menu_show_all()),
        ("menuUndo", s.menu_undo()),
        ("menuWindow", s.menu_window()),
        ("noticeCannotOpen", s.notice_cannot_open()),
        ("noticeCannotSave", s.notice_cannot_save()),
        ("noticeChanged", s.notice_changed()),
        ("noticeDamaged", s.notice_damaged()),
        ("noticeFailed", s.notice_failed()),
        ("noticeImportAgain", s.notice_import_again()),
        ("noticeImportFailed", s.notice_import_failed()),
        ("noticeKeep", s.notice_keep()),
        ("noticeKeepAsk", s.notice_keep_ask()),
        ("noticeKeepQuestion", s.notice_keep_question()),
        ("noticeLastsUntilQuit", s.notice_lasts_until_quit()),
        ("noticeNewer", s.notice_newer()),
        ("noticeReadableQuestion", s.notice_readable_question()),
        ("noticeStopImportQuestion", s.notice_stop_import_question()),
        ("noticeTryAgain", s.notice_try_again()),
        ("noticeUseSaved", s.notice_use_saved()),
        ("onboardingBody", s.onboarding_body()),
        ("onboardingBodyMac27", s.onboarding_body_mac27()),
        ("onboardingGranted", s.onboarding_granted()),
        (
            "onboardingOpenAccessibility",
            s.onboarding_open_accessibility(),
        ),
        ("onboardingTitle", s.onboarding_title()),
        ("onboardingWaiting", s.onboarding_waiting()),
        ("overlayCancelGrid", s.overlay_cancel_grid()),
        ("overlayCapturedWindow", s.overlay_captured_window()),
        ("overlayColumnOne", s.overlay_column_one(6)),
        ("overlayColumnRange", s.overlay_column_range(6, 6)),
        ("overlayColumns", s.overlay_columns(6)),
        ("overlayExtend", s.overlay_extend("sample")),
        ("overlayGridClosed", s.overlay_grid_closed()),
        ("overlayGridHint", s.overlay_grid_hint("sample")),
        (
            "overlayGridLabel",
            s.overlay_grid_label("sample", "sample", "sample"),
        ),
        ("overlayMove", s.overlay_move("sample")),
        ("overlayNoCellsSelected", s.overlay_no_cells_selected()),
        (
            "overlayOpened",
            s.overlay_opened("sample", "sample", "sample", "sample"),
        ),
        ("overlayPlaceAndSave", s.overlay_place_and_save()),
        ("overlayPlaceWindow", s.overlay_place_window()),
        ("overlayPlacingWindow", s.overlay_placing_window()),
        ("overlayRowOne", s.overlay_row_one(6)),
        ("overlayRowRange", s.overlay_row_range(6, 6)),
        ("overlayRows", s.overlay_rows(6)),
        ("overlaySaveHint", s.overlay_save_hint("sample")),
        (
            "overlaySelection",
            s.overlay_selection(
                "sample", "sample", "sample", "sample", "sample", "sample", "sample",
            ),
        ),
        ("overlayUnitPixels", s.overlay_unit_pixels()),
        ("overlayUnitPoints", s.overlay_unit_points()),
        ("readyChangeShortcuts", s.ready_change_shortcuts()),
        ("readyDirectCaption", s.ready_direct_caption()),
        ("readyDone", s.ready_done()),
        ("readyGridCaption", s.ready_grid_caption("sample", "sample")),
        ("readyNoShortcutSet", s.ready_no_shortcut_set()),
        ("readySubtitle", s.ready_subtitle()),
        ("readyTitle", s.ready_title()),
        (
            "readyUnavailableTooltip",
            s.ready_unavailable_tooltip("sample"),
        ),
        ("recordingPressKeys", s.recording_press_keys()),
        ("refusalKeypad", s.refusal_keypad()),
        ("refusalUnregistrable", s.refusal_unregistrable()),
        ("regionNameBottom", s.region_name_bottom("sample")),
        ("regionNameCustom", s.region_name_custom()),
        ("regionNameFullScreen", s.region_name_full_screen()),
        ("regionNameLeft", s.region_name_left("sample")),
        ("regionNameRight", s.region_name_right("sample")),
        ("regionNameTop", s.region_name_top("sample")),
        ("regionSheetAdd", s.region_sheet_add()),
        ("regionSheetAddLabel", s.region_sheet_add_label()),
        ("regionSheetCancel", s.region_sheet_cancel()),
        ("regionSheetClickToRecord", s.region_sheet_click_to_record()),
        ("regionSheetConflict", s.region_sheet_conflict("sample")),
        (
            "regionSheetConflictTaking",
            s.region_sheet_conflict_taking("sample"),
        ),
        ("regionSheetDelete", s.region_sheet_delete()),
        ("regionSheetDeleteLabel", s.region_sheet_delete_label()),
        ("regionSheetHint", s.region_sheet_hint("sample")),
        ("regionSheetName", s.region_sheet_name()),
        (
            "regionSheetRecordCurrent",
            s.region_sheet_record_current("sample"),
        ),
        ("regionSheetRecordNone", s.region_sheet_record_none()),
        ("regionSheetSave", s.region_sheet_save()),
        ("regionSheetSaveLabel", s.region_sheet_save_label()),
        ("regionSheetShortcut", s.region_sheet_shortcut()),
        ("regionSheetTitleEdit", s.region_sheet_title_edit()),
        ("regionSheetTitleNew", s.region_sheet_title_new()),
        ("regionSheetUseHere", s.region_sheet_use_here()),
        ("regionSheetUseHereLabel", s.region_sheet_use_here_label()),
        ("settingsTabAbout", s.settings_tab_about()),
        ("settingsTabGeneral", s.settings_tab_general()),
        ("settingsTabLabel", s.settings_tab_label("sample")),
        ("settingsTabShortcuts", s.settings_tab_shortcuts()),
        ("shortcutNotSet", s.shortcut_not_set()),
        ("shortcutRowBound", s.shortcut_row_bound("sample", "sample")),
        (
            "shortcutRowCollision",
            s.shortcut_row_collision("sample", "sample", "sample"),
        ),
        ("shortcutRowListening", s.shortcut_row_listening("sample")),
        (
            "shortcutRowUnavailable",
            s.shortcut_row_unavailable("sample", "sample"),
        ),
        ("shortcutRowUnbound", s.shortcut_row_unbound("sample")),
        ("shortcutsAddRegion", s.shortcuts_add_region()),
        ("shortcutsAddRegionLabel", s.shortcuts_add_region_label()),
        ("shortcutsClickToSet", s.shortcuts_click_to_set()),
        (
            "shortcutsCollision",
            s.shortcuts_collision("sample", "sample"),
        ),
        (
            "shortcutsDisplaced",
            s.shortcuts_displaced("sample", "sample"),
        ),
        ("shortcutsEditRegion", s.shortcuts_edit_region("sample")),
        ("shortcutsGroupBuiltIn", s.shortcuts_group_built_in()),
        ("shortcutsGroupRegions", s.shortcuts_group_regions()),
        ("shortcutsHint", s.shortcuts_hint("sample")),
        ("shortcutsListening", s.shortcuts_listening("sample")),
        ("shortcutsNotGranted", s.shortcuts_not_granted()),
        (
            "shortcutsRegionDeleted",
            s.shortcuts_region_deleted("sample"),
        ),
        ("shortcutsRegionsHint", s.shortcuts_regions_hint("sample")),
        ("shortcutsRemove", s.shortcuts_remove()),
        ("shortcutsRemoveLabel", s.shortcuts_remove_label("sample")),
        ("shortcutsReset", s.shortcuts_reset()),
        ("shortcutsResetDone", s.shortcuts_reset_done()),
        ("shortcutsSubtitle", s.shortcuts_subtitle()),
        ("shortcutsTitle", s.shortcuts_title()),
        (
            "shortcutsUnavailableTooltip",
            s.shortcuts_unavailable_tooltip("sample"),
        ),
        ("shortcutsUndo", s.shortcuts_undo()),
        ("shortcutsUseHere", s.shortcuts_use_here()),
        ("stepperDecrease", s.stepper_decrease("sample")),
        ("stepperIncrease", s.stepper_increase("sample")),
        ("trayAbout", s.tray_about()),
        ("trayCheckForUpdates", s.tray_check_for_updates()),
        ("trayEnableAccessibility", s.tray_enable_accessibility()),
        ("trayOpenGrid", s.tray_open_grid()),
        ("trayQuit", s.tray_quit()),
        ("traySettings", s.tray_settings()),
        ("trayTooltipUpdate", s.tray_tooltip_update("sample")),
        ("trayUpdateTo", s.tray_update_to("sample")),
    ]
    .into_iter()
    .collect()
}

const LOCALES: [&str; 4] = ["en", "zh", "zh_Hant", "zh_Hant_HK"];

fn core_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn dirs() -> [PathBuf; 2] {
    [core_dir().join("../../lib/l10n"), core_dir().join("l10n")]
}

fn read_arb(dir: &Path, locale: &str) -> (String, Value) {
    let source = fs::read_to_string(dir.join(format!("app_{locale}.arb"))).unwrap();
    let data = serde_json::from_str(&source).unwrap();
    (source, data)
}

fn keys(data: &Value) -> BTreeSet<&str> {
    data.as_object()
        .unwrap()
        .keys()
        .filter(|key| !key.starts_with('@'))
        .map(String::as_str)
        .collect()
}

fn snake_case(key: &str) -> String {
    let mut name = String::new();
    for ch in key.chars() {
        if ch.is_ascii_uppercase() {
            name.push('_');
        }
        name.push(ch.to_ascii_lowercase());
    }
    name
}

fn table() -> String {
    let mut methods = BTreeMap::new();
    for dir in dirs() {
        let (source, template) = read_arb(&dir, "en");
        let translations = LOCALES.map(|locale| read_arb(&dir, locale).1);
        for key in keys(&template) {
            let meta = &template[format!("@{key}")];
            let description = meta["description"].as_str().unwrap();
            let mut signature = String::new();
            let mut arguments = Vec::new();
            if let Some(placeholders) = meta["placeholders"].as_object() {
                // serde_json orders object keys alphabetically. Restore the ARB
                // declaration order for the public positional arguments.
                let entry = &source[source.find(&format!("\"@{key}\"")).unwrap()..];
                let declarations = &entry[entry.find("\"placeholders\"").unwrap()..];
                let mut names: Vec<_> = placeholders.keys().collect();
                names.sort_by_key(|name| declarations.find(&format!("\"{name}\"")).unwrap());
                for name in names {
                    let argument = snake_case(name);
                    let (ty, value) = match placeholders[name]["type"].as_str().unwrap() {
                        "String" => ("&str", argument.clone()),
                        "int" => ("u32", format!("&{argument}.to_string()")),
                        other => panic!("unknown placeholder type {other}"),
                    };
                    signature.push_str(&format!(", {argument}: {ty}"));
                    arguments.push(format!("(\"{name}\", {value})"));
                }
            }
            let texts = translations
                .iter()
                .map(|data| format!("{:?}", data[key].as_str().unwrap()))
                .collect::<Vec<_>>()
                .join(", ");
            let lint = if arguments.len() > 6 {
                "    #[allow(clippy::too_many_arguments)]\n"
            } else {
                ""
            };
            let method = format!(
                "    /// {description}\n{lint}    pub fn {}(self{signature}) -> String {{\n        self.render([{texts}], &[{}])\n    }}\n",
                snake_case(key),
                arguments.join(", "),
            );
            assert!(
                methods.insert(key.to_owned(), method).is_none(),
                "duplicate key {key}"
            );
        }
    }
    assert_eq!(methods.len(), 206);
    format!(
        "// Generated by the strings integration test.\nuse super::Strings;\n\nimpl Strings {{\n{}}}\n",
        methods.into_values().collect::<Vec<_>>().join("\n")
    )
}

#[test]
fn the_table_matches_the_language_files() {
    let expected = table();
    let path = core_dir().join("src/strings/table.rs");
    if std::env::var("ORTHANT_WRITE_STRINGS").as_deref() == Ok("1") {
        fs::write(path, expected).unwrap();
    } else {
        let actual = fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        assert!(
            actual == expected,
            "table.rs differs from the generated table"
        );
    }
}

#[test]
fn every_message_renders() {
    for (lang, locale) in Lang::ALL.into_iter().zip(LOCALES) {
        let rendered = samples(Strings { lang, app: "Name" });
        let mut expected = BTreeSet::new();
        for dir in dirs() {
            let (_, data) = read_arb(&dir, locale);
            expected.extend(keys(&data).into_iter().map(str::to_owned));
        }
        assert_eq!(
            rendered.keys().copied().collect::<BTreeSet<_>>(),
            expected.iter().map(String::as_str).collect()
        );
        for (key, text) in rendered {
            assert!(!text.is_empty(), "{locale}: {key} rendered empty");
            assert!(!text.contains(['{', '}']), "{locale}: {key}: {text}");
            assert!(!text.contains("Orthant"), "{locale}: {key}: {text}");
        }
    }
}

#[test]
fn the_real_name_changes_nothing() {
    for (lang, locale) in Lang::ALL.into_iter().zip(LOCALES) {
        let rendered = samples(Strings {
            lang,
            app: "Orthant",
        });
        for dir in dirs() {
            let (_, template) = read_arb(&dir, "en");
            let (_, data) = read_arb(&dir, locale);
            for key in keys(&template) {
                if template[format!("@{key}")]["placeholders"].is_null() {
                    assert_eq!(
                        rendered[key],
                        data[key].as_str().unwrap(),
                        "{locale}: {key}"
                    );
                }
            }
        }
    }
}

#[test]
fn an_argument_keeps_its_words() {
    let s = Strings {
        lang: Lang::En,
        app: "OrthantDev",
    };
    assert_eq!(
        s.overlay_grid_label("Orthant Notes", "6 columns", "4 rows"),
        "Window grid for Orthant Notes, 6 columns, 4 rows"
    );
    assert_eq!(s.tray_quit(), "Quit OrthantDev");
    assert_eq!(
        s.overlay_grid_label("{rows}", "6 columns", "4 rows"),
        "Window grid for {rows}, 6 columns, 4 rows"
    );
}

#[test]
fn plurals_and_choices_pick_their_form() {
    let s = Strings {
        lang: Lang::En,
        app: "Orthant",
    };
    assert_eq!(s.overlay_columns(1), "1 column");
    assert_eq!(s.overlay_columns(6), "6 columns");
    assert_eq!(s.overlay_move("left"), "Move left");
    assert_eq!(s.overlay_move("x"), "Move");
    assert_eq!(
        s.grid_preview_caption_gaps(6, 4, 8, "pt"),
        "6 × 4 · up to 8 pt gaps"
    );
}

#[test]
fn our_files_agree() {
    let dir = core_dir().join("l10n");
    let files: BTreeSet<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("app_") && name.ends_with(".arb"))
        .collect();
    for locale in LOCALES {
        assert!(files.contains(&format!("app_{locale}.arb")));
    }
    let (_, template) = read_arb(&dir, "en");
    let want = keys(&template);
    assert_eq!(want.len(), 29);
    for key in &want {
        assert!(
            !template[format!("@{key}")]["description"]
                .as_str()
                .unwrap()
                .trim()
                .is_empty()
        );
    }
    for file in files {
        let locale = file
            .strip_prefix("app_")
            .unwrap()
            .strip_suffix(".arb")
            .unwrap();
        let (source, data) = read_arb(&dir, locale);
        assert_eq!(keys(&data), want, "{file}");
        assert!(!source.contains('\u{2014}'), "{file}");
    }
    let (_, hant) = read_arb(&dir, "zh_Hant");
    let (_, hk) = read_arb(&dir, "zh_Hant_HK");
    assert_eq!(
        want.into_iter()
            .filter(|key| hant[key] != hk[key])
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "menuCopy",
            "noticeCannotOpen",
            "noticeDamaged",
            "noticeNewer",
            "noticeChanged",
            "noticeKeepQuestion"
        ])
    );
}

#[test]
fn each_locale_answers_from_its_own_file() {
    for (lang, locale) in Lang::ALL.into_iter().zip(LOCALES) {
        assert_eq!(
            Strings {
                lang,
                app: "Orthant"
            }
            .l10n_probe_locale(),
            locale
        );
    }
}

#[test]
fn hong_kong_inherits_traditional_script() {
    assert_eq!(
        Strings {
            lang: Lang::ZhHantHk,
            app: "Orthant"
        }
        .l10n_probe_script(),
        "Hant"
    );
}

#[test]
fn default_native_names_come_from_their_files() {
    for (lang, name) in Lang::ALL
        .into_iter()
        .zip(["English", "简体中文", "繁體中文", "繁體中文"])
    {
        assert_eq!(
            Strings {
                lang,
                app: "Orthant"
            }
            .language_native_name(),
            name
        );
    }
}

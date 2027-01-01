use super::{about, test_support::*};
use crate::ui::{
    fit,
    testing::{Events, Probe, TestWindow, picture},
    theme::{Theme, tokens},
};
use gpui::{IntoElement, div, prelude::*, px};
use orthant_core::{
    identity::PlatformKind::{self, Mac, Windows},
    languages::Lang::{self, *},
    login_item::LoginItemStatus::*,
    screens::*,
    settings::Settings,
    strings::Strings,
};
use std::time::Duration;

const SIZE: (f32, f32) = (560., 588.);

fn general(platform: PlatformKind, lang: Lang) -> WindowView {
    view(platform, lang, Tab::General, |_| {})
}

fn fields(view: &mut WindowView) -> &mut GeneralView {
    let Screen::Settings(SettingsView {
        pane: Pane::General(g),
        ..
    }) = &mut view.screen
    else {
        panic!()
    };
    g
}

#[test]
fn general_is_where_1_2_0_has_it() {
    for platform in [Mac, Windows] {
        let (mut w, _) = open(general(platform, En), 1., SIZE);
        w.scale_factor(2.);
        assert_eq!(w.tree().all("Tab").len(), 2);
        let [x, y, width, h] = w.bounds("tabs");
        near([x + width / 2., y, h], [280., 14., 36.]);
        let [first, top, _, height] = w.bounds("general");
        near([first, top, height], [x + 3., 17., 30.]);
        near([w.bounds("general-face")[0]], [x + 4.]);
        let [last, top, width, height] = w.bounds("about");
        near([top, height], [17., 30.]);
        near([first + last + width], [560.]);
        let shift = if platform == Mac { 0. } else { 53.5 };
        assert_eq!(drawn(&mut w, "Accessibility"), platform == Mac);
        if platform == Mac {
            near(w.bounds("accessibility-dot"), [156., 79.5, 8., 8.]);
            near(w.bounds("accessibility-row"), [156., 74., 380., 21.]);
            let [left, top, width, _] = label(&mut w, "Accessibility");
            near([left + width, top], [142., 76.]);
        }
        for (word, y) in [
            ("Open grid", 127.5),
            ("Grid", 181.),
            ("Gaps", 254.),
            ("Startup", 365.5),
            ("Language", 419.),
        ] {
            let [left, top, width, _] = label(&mut w, word);
            near([left + width, top], [142., y + 2. - shift]);
        }
        let boxes = w.update(|w, _| {
            w.painted_quads()
                .into_iter()
                .map(|q| {
                    let b = q.bounds.map(|p| p * (1. / w.scale_factor()));
                    [b.origin.x, b.origin.y, b.size.width, b.size.height].map(|x| x.0)
                })
                .collect::<Vec<_>>()
        });
        let lines: Vec<_> = boxes
            .iter()
            .filter(|b| b[2] == 512. && b[3] <= 1.)
            .collect();
        let ys: &[f32] = if platform == Mac {
            &[111., 164.5, 349., 402.5]
        } else {
            &[111., 295.5, 349.]
        };
        assert_eq!(lines.len(), ys.len(), "{lines:?}");
        for (&b, &y) in lines.iter().zip(ys) {
            near(*b, [24., y, 512., 0.5]);
        }
        if platform == Mac {
            let caps = ["key-0", "key-1", "key-2"].map(|id| w.bounds(id));
            let mut next_x = 159.;
            for [x, y, width, height] in caps {
                near([x, y, height], [next_x, 127.5, 21.]);
                assert!(width >= 21., "keycap at {x} is {width} wide");
                next_x = x + width + 3.;
            }
            if cfg!(target_os = "macos") {
                for (cap, x) in caps.into_iter().zip([159., 183., 207.]) {
                    near(cap, [x, 127.5, 21., 21.]);
                }
            }
        }
        for (id, y) in [("columns", 181.), ("rows", 213.), ("gap", 280.)] {
            near(w.bounds(id), [214., y - shift, 53., 26.]);
        }
        for y in [254.5, 366.] {
            let b = boxes
                .iter()
                .find(|b| b[0] == 155. && (b[1] - y + shift).abs() <= 0.5)
                .unwrap();
            near(*b, [155., y - shift, 18., 18.]);
        }
        near(w.bounds("preview"), [340., 181. - shift, 196., 152.]);
        near(w.bounds("language"), [156., 419. - shift, 150., 30.]);
        let [x, y, width, h] = w.bounds("reset");
        near([x + width, y, h], [536., 542., 30.]);
    }
}

fn arrow(w: &mut TestWindow, id: &'static str, up: bool) {
    let [x, y, width, h] = w.bounds(id);
    w.click((x + width - 9., y + h * if up { 0.25 } else { 0.75 }));
}

static GAPS: Settings = Settings {
    grid_cols: 6,
    grid_rows: 6,
    gaps: true,
    gap_size: 8,
};

fn active(platform: PlatformKind) -> WindowView {
    view(platform, En, Tab::General, |f| {
        f.granted = false;
        f.login = Some(RequiresApproval);
        f.settings = &GAPS;
    })
}

#[test]
fn every_control_sends_its_event() {
    let (mut w, events) = open(active(Mac), 1., (560., 850.));
    assert_eq!(w.tree().all("SpinButton").len(), 3);
    let expect = |e| assert_eq!(events.take(), [e]);
    for (id, event) in [
        ("general", UiEvent::Tab(Tab::General)),
        ("about", UiEvent::Tab(Tab::About)),
        ("accessibility", UiEvent::OpenAccessibility),
        ("gaps", UiEvent::ToggleGaps),
        ("login", UiEvent::ToggleLogin),
        ("login-settings", UiEvent::OpenLoginSettings),
        ("reset", UiEvent::ResetGrid),
    ] {
        click(&mut w, id);
        expect(event);
    }
    for (id, number) in [
        ("columns", Number::Columns),
        ("rows", Number::Rows),
        ("gap", Number::Gap),
    ] {
        for up in [true, false] {
            arrow(&mut w, id, up);
            expect(UiEvent::Step { number, up });
        }
    }
    click(&mut w, "language");
    w.press("down enter");
    expect(UiEvent::PickLanguage(Some(En)));
}

#[test]
fn tab_goes_down_the_page() {
    let (mut w, _) = open(active(Mac), 1., (560., 300.));
    let strings = Strings {
        lang: En,
        app: "Orthant",
    };
    for name in [
        "General tab",
        "About tab",
        &strings.general_open_accessibility_settings(),
        "Columns",
        "Rows",
        "Leave gaps",
        "Size",
        "Launch at login",
        &strings.general_open_login_items_mac15(),
        "Language",
        "Reset Grid & Gaps",
    ] {
        w.press("tab");
        assert_eq!(w.focus_label(), name);
    }
}

#[test]
fn general_gives_way_when_text_does_not_fit() {
    for lang in Lang::ALL {
        let (mut w, _) = open(general(PlatformKind::current(), lang), 1., SIZE);
        assert_eq!(w.tree().all("SpinButton").len(), 3);
        assert_eq!(w.bounds("columns")[0], 214.);
        assert_eq!(w.bounds("preview")[0], 340.);
    }
    let mut v = general(Windows, En);
    let (mut w, _) = open(v.clone(), 1.5, SIZE);
    assert!(w.bounds("preview")[1] > w.bounds("gap")[1]);
    assert_eq!(w.bounds("columns")[0], 156. + 58. * 1.5);
    let (mut w, _) = open(v.clone(), 2.25, SIZE);
    assert!(w.bounds("preview")[1] > w.bounds("gap")[1]);
    assert!(label(&mut w, "Grid")[1] < w.bounds("columns")[1]);
    near([w.bounds("columns")[0]], [24. + 58. * 2.25]);
    fields(&mut v).gaps.label = "An unusually long name for this checkbox".into();
    let (mut w, _) = open(v.clone(), 1., SIZE);
    assert!(w.bounds("preview")[1] > w.bounds("gap")[1]);
    assert_eq!(w.bounds("columns")[0], 214.);
    fields(&mut v).grid_label = "An unusually long group label".into();
    let (mut w, _) = open(v, 1., SIZE);
    assert_eq!(w.bounds("columns")[0], 82.);
}

#[test]
fn general_keeps_the_preview_beside_controls_that_fit_at_fractional_scale() {
    let mut v = general(Mac, En);
    fields(&mut v).gap_size.unit = None;
    let (mut w, _) = open_on(v, Mac, 1., (494.4, 588.));
    w.scale_factor(1.25);
    near([w.bounds("columns")[1]], [w.bounds("preview")[1]]);
}

#[test]
fn the_open_language_control_fits_at_every_scale() {
    fit::every_case(|lang, scale, size, display| {
        for platform in [Mac, Windows] {
            let mut w = open_at(general(platform, lang), platform, scale, size, display);
            let name = Strings {
                lang,
                app: "Orthant",
            }
            .general_group_language();
            w.reader_actions(
                &name,
                &[
                    (gpui::AccessibleAction::ScrollIntoView, None),
                    (gpui::AccessibleAction::Expand, None),
                ],
            );
            w.wait(std::time::Duration::from_millis(80));
            assert_eq!(
                w.tree().all("MenuListOption").len(),
                orthant_core::languages::OPTIONS.len() + 1
            );
            let issues = fit::problems(&mut w);
            assert!(
                issues.is_empty(),
                "{platform:?} {lang:?} text={scale} display={display} {size:?}: {issues:?}"
            );
        }
    });
}

#[test]
fn both_tabs_fit_everywhere() {
    use orthant_core::commands::{CommandRef, ShortcutCommand};
    static REFUSED: std::sync::LazyLock<std::collections::BTreeSet<CommandRef>> =
        std::sync::LazyLock::new(|| [CommandRef::BuiltIn(ShortcutCommand::ShowGrid)].into());
    fit::every_case(|lang, scale, size, display| {
        for platform in [Mac, Windows] {
            for (granted, login, refused) in [
                (true, Enabled, false),
                (false, RequiresApproval, false),
                (false, Unsupported, false),
                (true, RequiresApproval, false),
                (true, Unsupported, false),
                (false, Disabled, false),
                (false, RequiresApproval, true),
            ] {
                let v = view(platform, lang, Tab::General, |f| {
                    f.granted = granted;
                    f.login = Some(login);
                    if refused {
                        f.unavailable = &REFUSED;
                    }
                    f.settings = &GAPS;
                });
                let mut w = open_at(v, platform, scale, size, display);
                if refused {
                    let system = if platform == Mac { "macOS" } else { "Windows" };
                    let warning = Strings {
                        lang,
                        app: "Orthant",
                    }
                    .general_summon_unavailable(system);
                    assert!(w.tree().texts().contains(&warning));
                    let width = w.update(|w, _| f32::from(w.pixel_snap(px(15.))));
                    near([w.bounds("chord-warning")[2]], [width]);
                    if display == 2. {
                        assert_eq!(w.bounds("chord-warning")[2], 15.);
                    }
                }
                let issues = fit::problems(&mut w);
                assert!(
                    issues.is_empty(),
                    "{platform:?} {lang:?} text={scale} display={display} {size:?} {granted} {login:?} {refused}: {issues:?}"
                );
            }
        }
        for platform in [Mac, Windows] {
            let mut w = open_at(
                view(platform, lang, Tab::About, |_| {}),
                platform,
                scale,
                size,
                display,
            );
            let issues = fit::problems(&mut w);
            assert!(
                issues.is_empty(),
                "About {platform:?} {lang:?} text={scale} display={display} {size:?}: {issues:?}"
            );
        }
    });
}

#[test]
fn keycaps() {
    let mut v = general(Mac, En);
    let chord = &mut fields(&mut v).open_grid;
    let warning = Strings {
        lang: En,
        app: "Orthant",
    }
    .general_summon_unavailable("macOS");
    chord.warning = Some(warning.clone());
    let (mut w, _) = open(v.clone(), 1., SIZE);
    assert!(drawn(&mut w, "O"));
    w.update(|_, cx| {
        for key in ["⌃", "⌥", "O"] {
            let runs = &cx.global::<Probe>().labels[key].0;
            assert_eq!(
                runs[0].font.family.as_ref(),
                Theme::get(cx).tokens.keycap_family
            );
        }
    });
    let words = w.tree().texts();
    for word in ["⌃⌥O", &warning] {
        assert_eq!(words.iter().filter(|s| s.as_str() == word).count(), 1);
    }
    assert!(!words.iter().any(|s| ["⌃", "⌥", "O"].contains(&s.as_str())));
    near(w.bounds("chord-warning"), [156., 130.5, 15., 15.]);
    let (mut w, _) = open(v.clone(), 2.25, SIZE);
    assert!(w.bounds("key-2")[2] > 21. && w.bounds("key-2")[3] > 21.);
    fields(&mut v).open_grid = ChordView {
        keys: vec![],
        name: "Not set".into(),
        warning: None,
    };
    set(&mut w, v);
    assert!(drawn(&mut w, "Not set"));
    assert!(w.tree().texts().contains(&"Not set".into()));

    // Two combinations in one row must have independent reader nodes.
    let (mut w, _) = crate::ui::testing::control_page(0., |_| {
        let chord = |letter: &str| {
            crate::ui::keycaps(&ChordView {
                keys: vec!["⌃".into(), letter.into()],
                name: format!("⌃{letter}"),
                warning: None,
            })
            .into_any_element()
        };
        div()
            .flex()
            .child(chord("A"))
            .child(chord("B"))
            .into_any_element()
    });
    assert_eq!(w.tree().texts(), ["⌃A", "⌃B", "Other"]);
}

#[test]
fn steppers_and_preview_follow_settings() {
    static LIMITS: Settings = Settings {
        grid_cols: 12,
        grid_rows: 2,
        gaps: false,
        gap_size: 12,
    };
    let (mut w, events) = open(
        view(Mac, En, Tab::General, |f| f.settings = &LIMITS),
        1.,
        SIZE,
    );
    assert!(drawn(&mut w, "12 × 2"));
    let tree = w.tree();
    assert!(tree.texts().contains(&"12 × 2".into()));
    let size = tree.find("SpinButton", "Size");
    assert_eq!(size.value, "12 pt");
    assert!(
        !size
            .actions
            .iter()
            .any(|a| a == "Increment" || a == "Decrement")
    );
    for (id, up) in [("columns", true), ("rows", false), ("gap", true)] {
        arrow(&mut w, id, up);
    }
    assert!(events.borrow().is_empty());
    for (lang, columns, rows, size, caption) in [
        (En, "Columns", "Rows", "Size", "6 × 6 · up to 8 pt gaps"),
        (ZhHans, "列数", "行数", "大小", "6 × 6 · 间距最多 8 pt"),
        (ZhHant, "欄數", "列數", "大小", "6 × 6 · 間距最多 8 pt"),
    ] {
        set(
            &mut w,
            view(Mac, lang, Tab::General, |f| f.settings = &GAPS),
        );
        assert!(drawn(&mut w, caption));
        let tree = w.tree();
        assert!(tree.texts().contains(&caption.to_owned()));
        assert_eq!(tree.all("SpinButton").len(), 3);
        for (name, value) in [(columns, "6"), (rows, "6"), (size, "8 pt")] {
            assert_eq!(tree.find("SpinButton", name).value, value);
        }
    }
    static SINGLE: Settings = Settings {
        gap_size: 1,
        ..GAPS
    };
    set(
        &mut w,
        view(Mac, En, Tab::General, |f| f.settings = &SINGLE),
    );
    assert!(drawn(&mut w, "6 × 6 · up to 1 pt gaps"));
    assert!(w.tree().texts().contains(&"6 × 6 · up to 1 pt gaps".into()));
}

#[test]
fn permission_and_login_show_the_system_answer() {
    let (mut w, events) = open(general(Mac, En), 1., SIZE);
    assert!(drawn(&mut w, "Granted"));
    assert_eq!(
        w.tree().texts(),
        [
            "General tab",
            "About tab",
            "Accessibility",
            "Granted",
            "Open grid",
            "⌃⌥O",
            "Grid",
            "Columns",
            "6",
            "Rows",
            "6",
            "Gaps",
            "Leave gaps",
            "Size",
            "8 pt",
            "6 × 6",
            "Startup",
            "Launch at login",
            "Language",
            "System",
            "Reset Grid & Gaps"
        ]
    );
    let strings = Strings {
        lang: En,
        app: "Orthant",
    };
    assert!(!drawn(
        &mut w,
        &strings.general_open_accessibility_settings()
    ));
    assert_eq!(
        w.tree()
            .find("CheckBox", "Launch at login")
            .toggled
            .as_deref(),
        Some("True")
    );
    for major in [14, 15] {
        set(
            &mut w,
            view(Mac, En, Tab::General, |f| {
                f.granted = false;
                f.mac_version = Some(major);
                f.login = Some(RequiresApproval);
            }),
        );
        assert!(!drawn(&mut w, "Granted"));
        assert!(drawn(&mut w, &strings.general_accessibility_not_granted()));
        let (note, link) = if major == 14 {
            (
                strings.general_login_turned_off_mac13(),
                strings.general_open_login_items_mac13(),
            )
        } else {
            (
                strings.general_login_turned_off_mac15(),
                strings.general_open_login_items_mac15(),
            )
        };
        assert!(drawn(&mut w, &note) && drawn(&mut w, &link));
        let words = w.tree().texts();
        assert!(!words.contains(&"Granted".into()));
        assert!(words.windows(2).any(|pair| pair
            == [
                strings.general_accessibility_not_granted(),
                strings.general_open_accessibility_settings()
            ]));
        assert!(
            words
                .windows(3)
                .any(|row| row == ["Launch at login", &note, &link])
        );
    }
    set(
        &mut w,
        view(Mac, En, Tab::General, |f| f.login = Some(Unsupported)),
    );
    assert!(drawn(&mut w, &strings.general_login_unrecognised_mac()));
    assert!(
        w.tree()
            .texts()
            .contains(&strings.general_login_unrecognised_mac())
    );
    click(&mut w, "login");
    assert_eq!(events.take(), [UiEvent::ToggleLogin]);
    assert_eq!(
        w.tree()
            .find("CheckBox", "Launch at login")
            .toggled
            .as_deref(),
        Some("False")
    );
    set(&mut w, general(Mac, En));
    assert!(!drawn(&mut w, &strings.general_login_unrecognised_mac()));
    assert!(!drawn(&mut w, &strings.general_login_turned_off_mac15()));
}

#[test]
fn language_is_last_and_reports_only_a_change() {
    for platform in [Mac, Windows] {
        for (lang, choice, shown) in [
            (En, None, "System"),
            (En, Some("en"), "English"),
            (En, Some("zh-Hans"), "简体中文"),
            (En, Some("zh-Hant"), "繁體中文"),
            (En, Some("zh-TW"), "繁體中文"),
            (En, Some("fr"), "System"),
            (ZhHans, None, "跟随系统"),
            (ZhHans, Some("zh-Hans"), "简体中文"),
            (ZhHant, Some("zh-Hant"), "繁體中文"),
            (ZhHantHk, Some("zh-Hant-HK"), "繁體中文"),
        ] {
            let (mut w, events) = open(
                view(platform, lang, Tab::General, |f| f.language_choice = choice),
                1.,
                SIZE,
            );
            assert!(drawn(&mut w, shown));
            let strings = Strings {
                lang,
                app: "Orthant",
            };
            assert!(w.bounds("language")[1] > w.bounds("login")[1]);
            let tree = w.tree();
            let button = tree.find("ComboBox", &strings.general_group_language());
            assert_eq!(button.value, shown);
            assert!(button.actions.contains(&"Expand".into()));
            click(&mut w, "language");
            w.wait(Duration::from_millis(200));
            let tree = w.tree();
            let names = tree
                .all("MenuListOption")
                .iter()
                .map(|n| n.label.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                names,
                [
                    strings.language_system().as_str(),
                    "English",
                    "简体中文",
                    "繁體中文"
                ]
            );
            if lang != En {
                chinese(&mut w, true);
            }
            w.press("enter");
            assert!(events.take().is_empty());
            if choice == Some("zh-Hant-HK") {
                click(&mut w, "language");
                w.press("up enter");
                assert_eq!(events.take(), [UiEvent::PickLanguage(Some(ZhHans))]);
            }
            if choice == Some("zh-Hans") {
                click(&mut w, "language");
                w.press("up enter");
                assert_eq!(events.take(), [UiEvent::PickLanguage(Some(En))]);
                click(&mut w, "language");
                w.press("up up enter");
                assert_eq!(events.take(), [UiEvent::PickLanguage(None)]);
            }
        }
    }
}

fn chinese(w: &mut TestWindow, menu: bool) {
    let mut words = w.tree().texts();
    w.update(|_, cx| words.extend(cx.global::<Probe>().labels.keys().map(ToString::to_string)));
    for word in words {
        if !menu || word != "English" {
            assert!(
                orthant_core::strings::testing::english_left(&word, "Orthant").is_empty(),
                "{word}"
            );
        }
    }
}

#[test]
fn tabs_keep_the_language() {
    for lang in [ZhHans, ZhHant, ZhHantHk] {
        let strings = Strings {
            lang,
            app: "Orthant",
        };
        for platform in [Mac, Windows] {
            let (mut w, events) = open(general(platform, lang), 1., SIZE);
            for (tab, name) in [
                (Tab::General, strings.settings_tab_general()),
                (Tab::About, strings.settings_tab_about()),
            ] {
                assert!(drawn(&mut w, &name));
                assert_eq!(
                    w.tree()
                        .find("Tab", &strings.settings_tab_label(&name))
                        .selected,
                    Some(tab == Tab::General)
                );
            }
            chinese(&mut w, false);
            set(
                &mut w,
                view(platform, lang, Tab::General, |f| {
                    f.granted = false;
                    f.login = Some(RequiresApproval);
                    f.settings = &GAPS;
                }),
            );
            let tree = w.tree();
            assert_eq!(
                tree.find("CheckBox", &strings.general_leave_gaps())
                    .toggled
                    .as_deref(),
                Some("True")
            );
            let words = tree.texts();
            if platform == Mac {
                assert!(words.contains(&strings.general_accessibility_not_granted()));
                assert!(words.contains(&strings.general_login_turned_off_mac15()));
                assert!(words.contains(&strings.general_open_accessibility_settings()));
            }
            if platform == Windows {
                assert!(words.contains(&strings.general_login_turned_off_windows()));
            }
            assert!(words.contains(&if platform == Mac {
                strings.general_open_login_items_mac15()
            } else {
                strings.general_open_startup_apps()
            }));
            chinese(&mut w, false);
            click(&mut w, "about");
            assert_eq!(events.take(), [UiEvent::Tab(Tab::About)]);
            set(&mut w, view(platform, lang, Tab::About, |_| {}));
            assert!(drawn(&mut w, &strings.about_version("1.0.0 (2)")));
            assert!(drawn(&mut w, &strings.about_tagline()));
            assert!(w.tree().texts().contains(&strings.about_tagline()));
            assert!(
                w.tree()
                    .texts()
                    .contains(&strings.about_version("1.0.0 (2)"))
            );
            chinese(&mut w, false);
        }
    }
}

fn wheel(w: &mut TestWindow, dy: f32) {
    wheel_at(w, 148., dy);
}

#[test]
fn short_panes_keep_their_place() {
    let (mut w, events) = open(general(Mac, En), 1., (560., 300.));
    wheel(&mut w, -500.);
    let offset = |w: &mut TestWindow| update(w, |s, cx| s.general.read(cx).offset());
    let before = offset(&mut w);
    assert!(before < px(-100.));
    click(&mut w, "language");
    w.press("down down enter");
    assert_eq!(events.take(), [UiEvent::PickLanguage(Some(ZhHans))]);
    set(&mut w, general(Mac, ZhHans));
    assert!(drawn(&mut w, "语言") && drawn(&mut w, "启动"));
    assert_eq!(offset(&mut w), before);
    set(&mut w, view(Mac, ZhHans, Tab::About, |_| {}));
    w.resize((560., 200.));
    wheel(&mut w, -100.);
    let about = update(&mut w, |s, cx| s.about.read(cx).offset());
    assert!(about < px(0.));
    set(&mut w, general(Mac, ZhHans));
    assert_eq!(offset(&mut w), before);
    near([w.bounds("reset")[1]], [154.]);
    set(&mut w, view(Mac, ZhHans, Tab::About, |_| {}));
    assert_eq!(update(&mut w, |s, cx| s.about.read(cx).offset()), about);
}

#[test]
fn every_short_window_control_is_reachable() {
    let (mut mac, _) = open(active(Mac), 1., (560., 360.));
    let [_, y, _, h] = mac.bounds("accessibility");
    assert!(y >= 56. && y + h <= 304.);
    near([mac.bounds("reset")[1]], [314.]);
    let (mut w, events) = open(active(Windows), 1., (560., 300.));
    assert_eq!(w.tree().all("Tab").len(), 2);
    assert!(!w.tree().texts().iter().any(|s| s.contains("Quit")));
    for (id, event) in [
        ("general", UiEvent::Tab(Tab::General)),
        ("about", UiEvent::Tab(Tab::About)),
        (
            "columns",
            UiEvent::Step {
                number: Number::Columns,
                up: true,
            },
        ),
        (
            "rows",
            UiEvent::Step {
                number: Number::Rows,
                up: true,
            },
        ),
        ("gaps", UiEvent::ToggleGaps),
        (
            "gap",
            UiEvent::Step {
                number: Number::Gap,
                up: true,
            },
        ),
        ("login", UiEvent::ToggleLogin),
        ("login-settings", UiEvent::OpenLoginSettings),
        ("language", UiEvent::PickLanguage(Some(En))),
        ("reset", UiEvent::ResetGrid),
    ] {
        for _ in 0..40 {
            let [_, y, _, h] = w.bounds(id);
            if id == "reset" || y + h <= 244. {
                break;
            }
            wheel(&mut w, -40.);
        }
        if matches!(event, UiEvent::Step { .. }) {
            arrow(&mut w, id, true);
        } else {
            click(&mut w, id);
        }
        if id == "language" {
            w.press("down enter");
        }
        assert_eq!(events.take(), [event], "{id}");
        near([w.bounds("reset")[1]], [254.]);
    }
    set(&mut w, view(Windows, En, Tab::About, |_| {}));
    click(&mut w, "general");
    assert_eq!(events.take(), [UiEvent::Tab(Tab::General)]);
}

#[test]
fn about_shows_only_known_versions() {
    for version in ["1.0.0 (2)", "1.0.0 (7)", "1.0.0 (8)", "1.0.1-beta.2", ""] {
        let (mut w, _) = open(view(Mac, En, Tab::About, |f| f.version = version), 1., SIZE);
        assert!(drawn(&mut w, "Orthant"));
        assert!(drawn(&mut w, "A grid-based window manager."));
        assert_eq!(w.tree().find("Tab", "About tab").selected, Some(true));
        assert!(!w.tree().texts().iter().any(|s| s.contains("Quit")));
        let lines = w.update(|_, cx| {
            cx.global::<Probe>()
                .labels
                .keys()
                .filter(|s| s.starts_with("Version"))
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        });
        let mut expected = vec!["General tab", "About tab", "Orthant"];
        expected.extend(lines.iter().map(String::as_str));
        expected.push("A grid-based window manager.");
        assert_eq!(w.tree().texts(), expected);
        if version.is_empty() {
            assert!(lines.is_empty());
        } else {
            assert_eq!(lines, [format!("Version {version}")]);
            let [_, y, _, h] = label(&mut w, &lines[0]);
            near(
                [label(&mut w, "A grid-based window manager.")[1]],
                [y + h + 16.],
            );
        }
    }
}

#[test]
fn the_icon_averages_visible_colour() {
    // Transparent white contributes no colour. The two visible pixels have a 2:1 weight.
    let pixels = [
        90, 0, 0, 200, 0, 60, 0, 100, 255, 255, 255, 0, 255, 255, 255, 0,
    ];
    assert_eq!(about::halve(&pixels, 2), [60, 20, 0, 75]);
    assert_eq!(about::halve(&[0; 16], 2), [0; 4]);
}

fn check_app_icon_bounds(w: &mut TestWindow, mac_y: f32) {
    let [x, y, width, height] = w.bounds("app-icon");
    near([x, width, height], [248., 64., 64.]);
    let [_, tabs_y, _, tabs_height] = w.bounds("tabs");
    let pane_top = tabs_y + tabs_height + 6.;
    let [_, tagline_y, _, tagline_height] = label(w, "A grid-based window manager.");
    // Allow a point of rounding at fractional device scales.
    let content_center = (y + tagline_y + tagline_height) / 2.;
    let pane_center = (pane_top + SIZE.1) / 2.;
    assert!(
        (content_center - pane_center).abs() <= 1.,
        "{content_center} expected {pane_center}"
    );
    if cfg!(target_os = "macos") {
        near([x, y, width, height], [248., mac_y, 64., 64.]);
    }
}

#[test]
fn the_icon_follows_the_window_scale() {
    let (mut w, _) = open(view(Mac, En, Tab::About, |_| {}), 1., SIZE);
    for (scale, expected) in [(1., 64), (1.25, 128), (2., 128), (3., 256), (1., 64)] {
        w.scale_factor(scale);
        let icon = update(&mut w, |s, _| s.icon.clone());
        let size = icon.size(0);
        assert_eq!(
            (size.width.0, size.height.0),
            (expected, expected),
            "scale {scale}"
        );
        let side = expected as usize;
        let center = 4 * (side / 2 * side + side / 2);
        let bgra = &icon.as_bytes(0).unwrap()[center..center + 4];
        assert!(bgra[0].saturating_sub(bgra[2]) > 100 && bgra[3] == 255);
        // GPUI rounds the surrounding text and padding to device pixels.
        let y = if scale == 1.25 { 238.4 } else { 240.5 };
        check_app_icon_bounds(&mut w, y);
    }
}

#[test]
fn the_first_picture_has_the_icon() {
    assert!(about::ICON == include_bytes!("../../../../../assets/app_icon.png"));
    let v = view(Mac, En, Tab::About, |_| {});
    let (mut w, _) = open(v.clone(), 1., SIZE);
    let first = update(&mut w, |s, _| s.icon.size(0));
    assert_eq!((first.width.0, first.height.0), (128, 128));
    check_app_icon_bounds(&mut w, 240.5);
    w.scale_factor(3.);
    let decoded = update(&mut w, |s, _| s.icon.size(0));
    assert_eq!((decoded.width.0, decoded.height.0), (256, 256));
    check_app_icon_bounds(&mut w, 240.5);
    if let Some(pic) = picture(SIZE, 2., move |w, cx| {
        page(w, cx, v, Theme::default(), Events::default())
    }) {
        let [r, _, b, a] = pic.pixel(560, 545);
        assert!(b.saturating_sub(r) > 100 && a == 255);
    }
}

#[test]
fn pictures() {
    let mut missing_renderer = false;
    for lang in Lang::ALL {
        let name = if lang == ZhHantHk {
            "zh-HK"
        } else {
            lang.tag()
        };
        for (shown, pane, sample) in [
            (Shown::Settings(Tab::General), "general", "O"),
            (Shown::Settings(Tab::About), "about", "Orthant"),
            (Shown::Permission, "permission", "permission-sheet"),
            (Shown::Ready, "ready", "ready-grid"),
        ] {
            let v = view(Mac, lang, Tab::General, |f| {
                f.shown = shown;
                f.granted = shown != Shown::Permission;
                f.version = "1.1.1 (11)";
            });
            let (mut w, _) = open(v.clone(), 1., SIZE);
            if matches!(shown, Shown::Settings(_)) {
                assert!(drawn(&mut w, sample));
            } else {
                assert!(w.bounds(sample)[2] > 0.);
            }
            let one_x = (lang == En && shown == Shown::Settings(Tab::About))
                .then_some((false, "light-1x", 1.));
            for (dark, look, scale) in [(false, "light", 2.), (true, "dark", 2.)]
                .into_iter()
                .chain(one_x)
            {
                let v = v.clone();
                let mut palette = tokens(false, dark);
                palette.accent = 0xff007aff;
                let theme = Theme {
                    platform: Mac,
                    tokens: palette,
                    dark,
                    ..Theme::default()
                };
                let Some(pic) = picture(SIZE, scale, move |w, cx| {
                    page(w, cx, v, theme, Events::default())
                }) else {
                    missing_renderer = true;
                    continue;
                };
                pic.save(&format!("{name}-{pane}-{look}"));
            }
        }
    }
    for (name, lang, tab, dark, scale, platform) in [
        ("en-notice-general-light", En, Tab::General, false, 2., Mac),
        ("en-notice-about-dark", En, Tab::About, true, 2., Mac),
        (
            "zh-Hans-notice-general-light",
            ZhHans,
            Tab::General,
            false,
            2.,
            Mac,
        ),
        (
            "zh-Hans-notice-general-light-150",
            ZhHans,
            Tab::General,
            false,
            1.5,
            Windows,
        ),
    ] {
        use orthant_core::recovery::{NoticeStep::AskUseSaved, StoreProblem::ImportFailed};
        let v = super::notice_tests::view_with_notice(
            platform,
            lang,
            tab,
            ImportFailed,
            AskUseSaved,
            true,
        );
        let Screen::Settings(settings) = &v.screen else {
            unreachable!()
        };
        let notice = settings.notice.as_ref().unwrap();
        assert!(notice.buttons.len() > 1, "{name}");
        let (mut w, _) = open_on(v.clone(), platform, 1., SIZE);
        w.scale_factor(scale);
        assert!(
            w.update(|_, cx| {
                cx.global::<Probe>().labels[notice.text.as_str()]
                    .1
                    .line_layouts()
                    .iter()
                    .any(|line| !line.wrap_boundaries().is_empty())
            }),
            "{name}: notice message should wrap"
        );
        let mut palette = tokens(platform == Windows, dark);
        palette.accent = 0xff007aff;
        let theme = Theme {
            platform,
            tokens: palette,
            dark,
            ..Theme::default()
        };
        let Some(pic) = picture(SIZE, scale, move |w, cx| {
            page(w, cx, v, theme, Events::default())
        }) else {
            missing_renderer = true;
            continue;
        };
        pic.save(name);
    }
    assert!(
        !missing_renderer || std::env::var_os("ORTHANT_PICTURES").is_none(),
        "no compatible Metal device for screen pictures"
    );
}

#[test]
fn disabled_gap_box_is_dimmed_twice() {
    let (mut w, _) = open(general(Mac, En), 1., SIZE);
    w.scale_factor(2.);
    let [x, y, width, _] = w.bounds("gap");
    let alpha = w.update(|w, _| {
        crate::ui::testing::shapes(w)
            .into_iter()
            .find(|q| {
                q.bounds.origin.x.0 == x
                    && q.bounds.origin.y.0 == y
                    && q.bounds.size.width.0 == width
            })
            .unwrap()
            .background
            .as_solid()
            .unwrap()
            .a
    });
    assert!((alpha - 0.42 * 0.42).abs() < 0.001, "{alpha}");
}

#[test]
fn keycap_height_reserves_the_drawn_line_at_fractional_scale() {
    let (mut w, _) = open_on(general(Mac, En), Mac, 1., SIZE);
    w.scale_factor(1.75);
    let height = w.bounds("key-0")[3];
    // The line snaps to 24 device pixels and its surrounding space to 12.
    assert!((height - 36. / 1.75).abs() < 0.01, "{height}");
}

#[test]
fn hairlines_survive_at_one_pixel_per_point() {
    for (platform, expected) in [
        (Windows, &[111., 295.5, 349.][..]),
        (Mac, &[111., 164.5, 349., 402.5][..]),
    ] {
        let (mut w, _) = open(general(platform, En), 1., SIZE);
        w.scale_factor(1.);
        let lines = w.update(|w, _| {
            w.painted_quads()
                .iter()
                .filter(|q| q.bounds.size.width.0 == 512. && q.bounds.size.height.0 == 1.)
                .map(|q| q.bounds.origin.y.0)
                .collect::<Vec<_>>()
        });
        assert_eq!(lines.len(), expected.len(), "{lines:?}");
        for (&y, &want) in lines.iter().zip(expected) {
            near([y], [want]);
        }
        assert_eq!(w.bounds("key-0")[3], 21.);
    }
}

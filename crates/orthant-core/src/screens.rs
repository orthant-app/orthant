//! Plain descriptions of the settings and first-launch screens.

use std::collections::{BTreeSet, HashMap};

use crate::bindings::{Binding, combo_symbols, format_combo};
use crate::commands::{CommandRef, ShortcutCommand};
use crate::identity::PlatformKind;
use crate::languages::{Lang, OPTIONS, option_for};
use crate::login_item::LoginItemStatus;
use crate::recovery::{Notice, NoticeAction, NoticeStep, StoreProblem};
use crate::settings::{MAX_GAP_SIZE, MAX_GRID_AXIS, MIN_GRID_AXIS, Settings};
use crate::strings::Strings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    General,
    About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Permission,
    Ready,
    Settings(Tab),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Number {
    Columns,
    Rows,
    Gap,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiEvent {
    Tab(Tab),
    Step { number: Number, up: bool },
    SetNumber { number: Number, value: f64 },
    ToggleGaps,
    ResetGrid,
    PickLanguage(Option<Lang>),
    ToggleLogin,
    OpenLoginSettings,
    OpenAccessibility,
    Done,
    Notice(NoticeAction),
    Closed(u64),
    Active,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Facts<'a> {
    pub strings: Strings,
    pub platform: PlatformKind,
    pub mac_version: Option<u32>,
    pub version: &'a str,
    pub shown: Shown,
    pub showing: u64,
    pub granted: bool,
    pub settings: &'a Settings,
    pub language_choice: Option<&'a str>,
    pub login: Option<LoginItemStatus>,
    pub notice: Option<Notice>,
    pub bindings: &'a [Binding],
    pub unavailable: &'a BTreeSet<CommandRef>,
    pub labels: &'a HashMap<u64, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowView {
    pub lang: Lang,
    pub showing: u64,
    pub screen: Screen,
}

impl WindowView {
    pub(crate) fn notice(&self) -> Option<&NoticeView> {
        match &self.screen {
            Screen::Settings(settings) => settings.notice.as_ref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Permission(PermissionView),
    Ready(ReadyView),
    Settings(SettingsView),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionView {
    pub title: String,
    pub body: String,
    pub button: String,
    pub granted: bool,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyView {
    pub title: String,
    pub subtitle: String,
    pub grid: CardView,
    pub direct: CardView,
    pub done: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardView {
    pub chords: Vec<ChordView>,
    pub caption: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChordView {
    pub keys: Vec<String>,
    pub name: String,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsView {
    pub tabs: Vec<TabView>,
    pub notice: Option<NoticeView>,
    pub pane: Pane,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabView {
    pub tab: Tab,
    pub text: String,
    pub name: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pane {
    General(Box<GeneralView>),
    About(AboutView),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneralView {
    pub accessibility: Option<AccessibilityView>,
    pub open_grid_label: String,
    pub open_grid: ChordView,
    pub grid_label: String,
    pub columns: StepperView,
    pub rows: StepperView,
    pub gaps_label: String,
    pub gaps: CheckView,
    pub gap_size: StepperView,
    pub preview: PreviewView,
    pub startup_label: String,
    pub login: LoginView,
    pub language_label: String,
    pub languages: Vec<LanguageEntry>,
    pub reset: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessibilityView {
    pub label: String,
    pub granted: bool,
    pub text: String,
    pub button: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepperView {
    pub number: Number,
    pub caption: String,
    pub value: u32,
    pub unit: Option<String>,
    pub min: u32,
    pub max: u32,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckView {
    pub label: String,
    pub on: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewView {
    pub cols: u32,
    pub rows: u32,
    pub gap: u32,
    pub caption: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginView {
    pub check: CheckView,
    pub note: Option<String>,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageEntry {
    pub choice: Option<Lang>,
    pub text: String,
    pub chosen: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AboutView {
    pub name: String,
    pub version: Option<String>,
    pub tagline: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeView {
    pub text: String,
    pub buttons: Vec<(String, NoticeAction)>,
}

pub fn describe(facts: &Facts<'_>) -> WindowView {
    let screen = match facts.shown {
        Shown::Permission => Screen::Permission(permission(facts)),
        Shown::Ready => Screen::Ready(ready(facts)),
        Shown::Settings(tab) => Screen::Settings(settings(facts, tab)),
    };
    WindowView {
        lang: facts.strings.lang,
        showing: facts.showing,
        screen,
    }
}

pub fn version_line(release: &str, short: &str, build: &str) -> String {
    if !release.is_empty() {
        release.to_owned()
    } else if short.is_empty() || build.is_empty() {
        String::new()
    } else {
        format!("{short} ({build})")
    }
}

fn permission(facts: &Facts<'_>) -> PermissionView {
    let strings = facts.strings;
    PermissionView {
        title: strings.onboarding_title(),
        body: if facts.mac_version.is_none_or(|major| major >= 27) {
            strings.onboarding_body_mac27()
        } else {
            strings.onboarding_body()
        },
        button: strings.onboarding_open_accessibility(),
        granted: facts.granted,
        status: if facts.granted {
            strings.onboarding_granted()
        } else {
            strings.onboarding_waiting()
        },
    }
}

fn ready(facts: &Facts<'_>) -> ReadyView {
    let strings = facts.strings;
    let (shift, place) = match facts.platform {
        PlatformKind::Mac => ("⇧".into(), "↩".into()),
        PlatformKind::Windows => (strings.key_shift(), strings.key_enter()),
    };
    ReadyView {
        title: strings.ready_title(),
        subtitle: strings.ready_subtitle(),
        grid: CardView {
            chords: vec![chord(
                facts,
                ShortcutCommand::ShowGrid,
                Strings::ready_no_shortcut_set,
                Strings::ready_unavailable_tooltip,
            )],
            caption: strings.ready_grid_caption(&shift, &place),
        },
        direct: CardView {
            chords: [ShortcutCommand::LeftHalf, ShortcutCommand::RightHalf]
                .into_iter()
                .map(|command| {
                    chord(
                        facts,
                        command,
                        Strings::shortcut_not_set,
                        Strings::ready_unavailable_tooltip,
                    )
                })
                .collect(),
            caption: strings.ready_direct_caption(),
        },
        done: strings.ready_done(),
    }
}

fn chord(
    facts: &Facts<'_>,
    command: ShortcutCommand,
    unset: fn(Strings) -> String,
    unavailable: fn(Strings, &str) -> String,
) -> ChordView {
    let command = CommandRef::BuiltIn(command);
    let Some(chord) = facts
        .bindings
        .iter()
        .find(|binding| binding.command == command)
        .and_then(|binding| binding.chord.as_ref())
    else {
        return ChordView {
            keys: Vec::new(),
            name: unset(facts.strings),
            warning: None,
        };
    };
    ChordView {
        keys: combo_symbols(Some(chord), facts.labels, facts.platform, facts.strings),
        name: format_combo(chord, facts.labels, facts.platform, facts.strings),
        warning: facts.unavailable.contains(&command).then(|| {
            let system = match facts.platform {
                PlatformKind::Mac => "macOS",
                PlatformKind::Windows => "Windows",
            };
            unavailable(facts.strings, system)
        }),
    }
}

fn settings(facts: &Facts<'_>, selected: Tab) -> SettingsView {
    let strings = facts.strings;
    let tabs = [
        (Tab::General, strings.settings_tab_general()),
        (Tab::About, strings.settings_tab_about()),
    ]
    .into_iter()
    .map(|(tab, text)| TabView {
        tab,
        name: strings.settings_tab_label(&text),
        text,
        selected: tab == selected,
    })
    .collect();
    SettingsView {
        tabs,
        notice: facts.notice.map(|notice| describe_notice(strings, notice)),
        pane: match selected {
            Tab::General => Pane::General(Box::new(general(facts))),
            Tab::About => Pane::About(AboutView {
                name: strings.app.into(),
                version: (!facts.version.is_empty()).then(|| strings.about_version(facts.version)),
                tagline: strings.about_tagline(),
            }),
        },
    }
}

fn general(facts: &Facts<'_>) -> GeneralView {
    let strings = facts.strings;
    let settings = facts.settings;
    let unit = match facts.platform {
        PlatformKind::Mac => "pt",
        PlatformKind::Windows => "px",
    };
    let gap = settings.effective_gap() as u32;
    let cols = settings.grid_cols;
    let rows = settings.grid_rows;
    GeneralView {
        accessibility: (facts.platform == PlatformKind::Mac).then(|| AccessibilityView {
            label: strings.general_group_accessibility(),
            granted: facts.granted,
            text: if facts.granted {
                strings.general_accessibility_granted()
            } else {
                strings.general_accessibility_not_granted()
            },
            button: (!facts.granted).then(|| strings.general_open_accessibility_settings()),
        }),
        open_grid_label: strings.general_group_open_grid(),
        open_grid: chord(
            facts,
            ShortcutCommand::ShowGrid,
            Strings::shortcut_not_set,
            Strings::general_summon_unavailable,
        ),
        grid_label: strings.general_group_grid(),
        columns: axis_stepper(Number::Columns, strings.general_columns(), cols),
        rows: axis_stepper(Number::Rows, strings.general_rows(), rows),
        gaps_label: strings.general_group_gaps(),
        gaps: CheckView {
            label: strings.general_leave_gaps(),
            on: settings.gaps,
        },
        gap_size: StepperView {
            number: Number::Gap,
            caption: strings.general_gap_size(),
            value: settings.gap_size,
            unit: Some(unit.into()),
            min: 0,
            max: MAX_GAP_SIZE,
            enabled: settings.gaps,
        },
        preview: PreviewView {
            cols,
            rows,
            gap,
            caption: if gap > 0 {
                strings.grid_preview_caption_gaps(cols, rows, gap, unit)
            } else {
                format!("{cols} × {rows}")
            },
        },
        startup_label: strings.general_group_startup(),
        login: login(facts),
        language_label: strings.general_group_language(),
        languages: languages(strings, facts.language_choice),
        reset: strings.general_reset_grid_and_gaps(),
    }
}

fn axis_stepper(number: Number, caption: String, value: u32) -> StepperView {
    StepperView {
        number,
        caption,
        value,
        unit: None,
        min: MIN_GRID_AXIS,
        max: MAX_GRID_AXIS,
        enabled: true,
    }
}

fn login(facts: &Facts<'_>) -> LoginView {
    use LoginItemStatus::*;
    use PlatformKind::*;

    let strings = facts.strings;
    let (note, link) = match (facts.login, facts.platform) {
        (Some(RequiresApproval), Mac) if facts.mac_version.is_some_and(|major| major < 15) => (
            Some(strings.general_login_turned_off_mac13()),
            Some(strings.general_open_login_items_mac13()),
        ),
        (Some(RequiresApproval), Mac) => (
            Some(strings.general_login_turned_off_mac15()),
            Some(strings.general_open_login_items_mac15()),
        ),
        (Some(RequiresApproval), Windows) => (
            Some(strings.general_login_turned_off_windows()),
            Some(strings.general_open_startup_apps()),
        ),
        (Some(Unsupported), Mac) => (Some(strings.general_login_unrecognised_mac()), None),
        (Some(Unsupported), Windows) => (Some(strings.general_login_unrecognised_windows()), None),
        (None | Some(Disabled | Enabled), _) => (None, None),
    };
    LoginView {
        check: CheckView {
            label: strings.general_launch_at_login(),
            on: facts.login == Some(Enabled),
        },
        note,
        link,
    }
}

fn languages(strings: Strings, stored: Option<&str>) -> Vec<LanguageEntry> {
    let selected = option_for(stored);
    std::iter::once(LanguageEntry {
        choice: None,
        text: strings.language_system(),
        chosen: selected.is_none(),
    })
    .chain(OPTIONS.into_iter().map(|lang| LanguageEntry {
        choice: Some(lang),
        text: Strings { lang, ..strings }.language_native_name(),
        chosen: selected == Some(lang),
    }))
    .collect()
}

fn describe_notice(strings: Strings, notice: Notice) -> NoticeView {
    use NoticeStep::{AskKeep, AskUseSaved, Offer};
    use StoreProblem::*;

    let space = if strings.lang == Lang::En { " " } else { "" };
    let (text, actions) = match notice.step {
        Offer => {
            let (sentence, actions): (_, &[NoticeAction]) = match notice.problem {
                CannotOpen => (strings.notice_cannot_open(), &[NoticeAction::TryAgain]),
                SaveFailed => (strings.notice_cannot_save(), &[NoticeAction::TryAgain]),
                Damaged => (strings.notice_damaged(), &[NoticeAction::AskKeep]),
                Newer => (strings.notice_newer(), &[NoticeAction::AskKeep]),
                Changed => (strings.notice_changed(), &[NoticeAction::AskKeep]),
                ImportFailed => (
                    strings.notice_import_failed(),
                    &[NoticeAction::ImportAgain, NoticeAction::AskKeep],
                ),
            };
            (
                format!("{sentence}{space}{}", strings.notice_lasts_until_quit()),
                actions,
            )
        }
        AskKeep => {
            let question = if notice.problem == ImportFailed {
                strings.notice_stop_import_question()
            } else {
                strings.notice_keep_question()
            };
            (question, &[NoticeAction::Keep, NoticeAction::Cancel][..])
        }
        AskUseSaved => (
            strings.notice_readable_question(),
            &[
                NoticeAction::UseSaved,
                NoticeAction::Keep,
                NoticeAction::Cancel,
            ][..],
        ),
    };
    NoticeView {
        text: if notice.failed {
            format!("{}{space}{text}", strings.notice_failed())
        } else {
            text
        },
        buttons: actions
            .iter()
            .map(|&action| {
                let label = match action {
                    NoticeAction::TryAgain => strings.notice_try_again(),
                    NoticeAction::ImportAgain => strings.notice_import_again(),
                    NoticeAction::AskKeep => strings.notice_keep_ask(),
                    NoticeAction::Keep => strings.notice_keep(),
                    NoticeAction::UseSaved => strings.notice_use_saved(),
                    NoticeAction::Cancel => strings.region_sheet_cancel(),
                };
                (label, action)
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::default_bindings;
    use crate::chord::KeyChord;
    use crate::commands::ShortcutCommand::{LeftHalf, RightHalf, ShowGrid};
    use crate::identity::{HotkeyProfile, PlatformKind::*};
    use crate::login_item::LoginItemStatus::*;
    use crate::mods::Mods;
    use crate::recovery::{
        NoticeAction::*,
        NoticeStep::{self, AskUseSaved, Offer},
        StoreProblem::*,
    };
    use crate::strings::testing::english_left;

    fn check(test: impl FnOnce(Facts<'_>)) {
        test(Facts {
            strings: Strings {
                lang: Lang::En,
                app: "Orthant",
            },
            platform: Mac,
            mac_version: Some(14),
            version: "1.0.0 (2)",
            shown: Shown::Settings(Tab::General),
            showing: 23,
            granted: true,
            settings: &Settings::default(),
            language_choice: None,
            login: Some(Disabled),
            notice: None,
            bindings: &default_bindings(Mac, HotkeyProfile::Prod),
            unavailable: &BTreeSet::new(),
            labels: &HashMap::new(),
        });
    }

    fn settings_view(facts: &Facts<'_>) -> SettingsView {
        let Screen::Settings(view) = describe(facts).screen else {
            unreachable!("expected settings");
        };
        view
    }

    fn general(facts: &Facts<'_>) -> GeneralView {
        let Pane::General(view) = settings_view(facts).pane else {
            unreachable!("expected General");
        };
        *view
    }

    fn about(facts: &Facts<'_>) -> AboutView {
        let Pane::About(view) = settings_view(facts).pane else {
            unreachable!("expected About");
        };
        view
    }

    fn permission(facts: &Facts<'_>) -> PermissionView {
        let Screen::Permission(view) = describe(facts).screen else {
            unreachable!("expected permission");
        };
        view
    }

    fn ready(facts: &Facts<'_>) -> ReadyView {
        let Screen::Ready(view) = describe(facts).screen else {
            unreachable!("expected ready");
        };
        view
    }

    #[test]
    fn settings_tabs_say_what_they_show() {
        check(|mut facts| {
            for selected in [Tab::General, Tab::About] {
                facts.shown = Shown::Settings(selected);
                let view = describe(&facts);
                assert_eq!((view.lang, view.showing), (Lang::En, 23));
                assert_eq!(
                    settings_view(&facts).tabs,
                    [
                        TabView {
                            tab: Tab::General,
                            text: "General".into(),
                            name: "General tab".into(),
                            selected: selected == Tab::General,
                        },
                        TabView {
                            tab: Tab::About,
                            text: "About".into(),
                            name: "About tab".into(),
                            selected: selected == Tab::About,
                        },
                    ]
                );
                assert!(settings_view(&facts).notice.is_none());
                assert_eq!(view, describe(&facts));
            }
        });
    }

    #[test]
    fn accessibility_shows_the_mac_grant_only() {
        check(|mut facts| {
            assert_eq!(
                general(&facts).accessibility,
                Some(AccessibilityView {
                    label: "Accessibility".into(),
                    granted: true,
                    text: "Granted".into(),
                    button: None,
                })
            );
            facts.granted = false;
            assert_eq!(
                general(&facts).accessibility,
                Some(AccessibilityView {
                    label: "Accessibility".into(),
                    granted: false,
                    text: "Not granted. Shortcuts and the grid do nothing".into(),
                    button: Some("Open Accessibility Settings…".into()),
                })
            );
            facts.platform = Windows;
            for granted in [false, true] {
                facts.granted = granted;
                assert!(general(&facts).accessibility.is_none());
            }
        });
    }

    #[test]
    fn the_words_follow_the_macos_version() {
        check(|mut facts| {
            for (version, page, privacy_list) in [
                (Some(14), "Login Items", "Accessibility"),
                (Some(15), "Login Items & Extensions", "Accessibility"),
                (Some(26), "Login Items & Extensions", "Accessibility"),
                (
                    Some(27),
                    "Login Items & Extensions",
                    "Device Control and Data Access",
                ),
                (
                    None,
                    "Login Items & Extensions",
                    "Device Control and Data Access",
                ),
            ] {
                facts.mac_version = version;
                facts.login = Some(RequiresApproval);
                facts.shown = Shown::Settings(Tab::General);
                let login = general(&facts).login;
                assert_eq!(login.link, Some(format!("Open {page}…")));
                assert_eq!(
                    login.note,
                    Some(format!(
                        "Turned off in System Settings ▸ General ▸ {page}, so Orthant will not start automatically."
                    ))
                );

                facts.shown = Shown::Permission;
                assert_eq!(
                    permission(&facts).body,
                    format!(
                        "Orthant moves your windows using macOS Accessibility. Enable “Orthant” under Privacy & Security ▸ {privacy_list} and Orthant will pick it up straight away."
                    )
                );
            }

            facts.platform = Windows;
            facts.shown = Shown::Settings(Tab::General);
            for version in [Some(14), Some(15), None] {
                facts.mac_version = version;
                let login = general(&facts).login;
                assert_eq!(login.link.as_deref(), Some("Open Startup Apps…"));
                assert_eq!(
                    login.note.as_deref(),
                    Some(
                        "Turned off in Settings ▸ Apps ▸ Startup, so Orthant will not start automatically."
                    )
                );
            }
        });
    }

    #[test]
    fn the_login_row_claims_only_what_the_system_said() {
        check(|mut facts| {
            for (platform, unknown) in [
                (
                    Mac,
                    "macOS reported a login-item state Orthant does not recognise. Switching this on may still work.",
                ),
                (
                    Windows,
                    "Windows reported a startup state Orthant does not recognise. Switching this on may still work.",
                ),
            ] {
                facts.platform = platform;
                for (status, on, note, link) in [
                    (None, false, false, false),
                    (Some(Disabled), false, false, false),
                    (Some(Enabled), true, false, false),
                    (Some(Unsupported), false, true, false),
                    (Some(RequiresApproval), false, true, true),
                ] {
                    facts.login = status;
                    let login = general(&facts).login;
                    assert_eq!(login.check.label, "Launch at login");
                    assert_eq!(
                        (login.check.on, login.note.is_some(), login.link.is_some()),
                        (on, note, link)
                    );
                    if status == Some(Unsupported) {
                        assert_eq!(login.note.as_deref(), Some(unknown));
                    }
                }
            }
        });
    }

    #[test]
    fn chinese_login_messages_name_the_whole_system_path() {
        check(|mut facts| {
            facts.login = Some(RequiresApproval);
            for (lang, platform, version, note, link) in [
                (
                    Lang::ZhHans,
                    Mac,
                    14,
                    "已在“系统设置 ▸ 通用 ▸ 登录项”中关闭，因此 Orthant 不会自动启动。",
                    "打开登录项…",
                ),
                (
                    Lang::ZhHans,
                    Mac,
                    15,
                    "已在“系统设置 ▸ 通用 ▸ 登录项与扩展”中关闭，因此 Orthant 不会自动启动。",
                    "打开登录项与扩展…",
                ),
                (
                    Lang::ZhHans,
                    Windows,
                    15,
                    "已在“设置 ▸ 应用 ▸ 启动”中关闭，因此 Orthant 不会自动启动。",
                    "打开启动应用…",
                ),
                (
                    Lang::ZhHant,
                    Mac,
                    14,
                    "已在「系統設定 ▸ 一般 ▸ 登入項目」中關閉，因此 Orthant 不會自動啟動。",
                    "開啟登入項目⋯",
                ),
                (
                    Lang::ZhHant,
                    Mac,
                    15,
                    "已在「系統設定 ▸ 一般 ▸ 登入項目與延伸功能」中關閉，因此 Orthant 不會自動啟動。",
                    "開啟登入項目與延伸功能⋯",
                ),
                (
                    Lang::ZhHant,
                    Windows,
                    15,
                    "已在「設定 ▸ 應用程式 ▸ 啟動」中關閉，因此 Orthant 不會自動啟動。",
                    "開啟啟動應用程式⋯",
                ),
            ] {
                facts.strings.lang = lang;
                facts.platform = platform;
                facts.mac_version = Some(version);
                let login = general(&facts).login;
                assert_eq!(
                    (login.note.as_deref(), login.link.as_deref()),
                    (Some(note), Some(link))
                );
            }
        });
    }

    #[test]
    fn the_gap_uses_each_platforms_unit_and_the_preview_uses_the_effective_gap() {
        check(|facts| {
            for (platform, unit) in [(Mac, "pt"), (Windows, "px")] {
                for (gaps, gap_size, gap) in [(false, 16, 0), (true, 16, 16), (true, 0, 0)] {
                    let settings = Settings {
                        grid_cols: 8,
                        grid_rows: 3,
                        gaps,
                        gap_size,
                    };
                    let view = general(&Facts {
                        platform,
                        settings: &settings,
                        ..facts.clone()
                    });
                    assert_eq!(view.gap_size.unit.as_deref(), Some(unit));
                    assert_eq!(
                        facts.strings.general_stepper_value_unit(
                            &view.gap_size.caption,
                            view.gap_size.value,
                            view.gap_size.unit.as_deref().unwrap(),
                        ),
                        format!("Size {gap_size} {unit}")
                    );
                    assert_eq!(view.gap_size.value, gap_size);
                    assert_eq!(view.gap_size.enabled, gaps);
                    assert_eq!(view.gaps.on, gaps);
                    assert_eq!(
                        (view.preview.cols, view.preview.rows, view.preview.gap),
                        (8, 3, gap)
                    );
                    assert_eq!(
                        view.preview.caption,
                        if gap == 0 {
                            "8 × 3".into()
                        } else {
                            format!("8 × 3 · up to 16 {unit} gaps")
                        }
                    );
                }
                let settings = Settings {
                    gaps: true,
                    ..Settings::default()
                };
                let view = general(&Facts {
                    platform,
                    settings: &settings,
                    ..facts.clone()
                });
                assert_eq!(view.preview.caption, format!("6 × 6 · up to 8 {unit} gaps"));
            }
        });
    }

    #[test]
    fn steppers_describe_independent_ranges_and_whole_spoken_values() {
        check(|mut facts| {
            let view = general(&facts);
            assert_eq!(
                view.columns,
                StepperView {
                    number: Number::Columns,
                    caption: "Columns".into(),
                    value: 6,
                    unit: None,
                    min: 2,
                    max: 12,
                    enabled: true,
                }
            );
            assert_eq!(
                view.rows,
                StepperView {
                    number: Number::Rows,
                    caption: "Rows".into(),
                    ..view.columns.clone()
                }
            );
            assert_eq!(
                view.gap_size,
                StepperView {
                    number: Number::Gap,
                    caption: "Size".into(),
                    value: 8,
                    unit: Some("pt".into()),
                    min: 0,
                    max: 64,
                    enabled: false,
                }
            );
            let settings = Settings {
                grid_cols: 2,
                grid_rows: 12,
                gaps: true,
                gap_size: 64,
            };
            let bounds = general(&Facts {
                settings: &settings,
                ..facts.clone()
            });
            assert_eq!(bounds.columns.value, bounds.columns.min);
            assert_eq!(bounds.rows.value, bounds.rows.max);
            assert_eq!(bounds.gap_size.value, bounds.gap_size.max);

            for (lang, expected) in [
                (Lang::En, ["Columns 6", "Rows 6", "Size 8 pt"]),
                (Lang::ZhHans, ["列数 6", "行数 6", "大小 8 pt"]),
                (Lang::ZhHant, ["欄數 6", "列數 6", "大小 8 pt"]),
            ] {
                facts.strings.lang = lang;
                let view = general(&facts);
                assert_eq!(
                    [&view.columns, &view.rows, &view.gap_size].map(|stepper| {
                        match &stepper.unit {
                            Some(unit) => facts.strings.general_stepper_value_unit(
                                &stepper.caption,
                                stepper.value,
                                unit,
                            ),
                            None => facts
                                .strings
                                .general_stepper_value(&stepper.caption, stepper.value),
                        }
                    }),
                    expected
                );
            }
        });
    }

    #[test]
    fn the_language_list_folds_hong_kong_in() {
        check(|mut facts| {
            for (tag, picked) in [
                (None, None),
                (Some("fr"), None),
                (Some("en"), Some(Lang::En)),
                (Some("zh-Hans"), Some(Lang::ZhHans)),
                (Some("zh-Hant"), Some(Lang::ZhHant)),
                (Some("zh-TW"), Some(Lang::ZhHant)),
                (Some("zh-Hant-HK"), Some(Lang::ZhHant)),
            ] {
                facts.language_choice = tag;
                let entries = general(&facts).languages;
                assert_eq!(
                    entries
                        .iter()
                        .filter(|entry| entry.chosen)
                        .map(|entry| entry.choice)
                        .collect::<Vec<_>>(),
                    [picked],
                    "{tag:?}"
                );
            }
            for (lang, system) in [
                (Lang::En, "System"),
                (Lang::ZhHans, "跟随系统"),
                (Lang::ZhHant, "跟隨系統"),
                (Lang::ZhHantHk, "跟隨系統"),
            ] {
                facts.strings.lang = lang;
                assert_eq!(
                    general(&facts)
                        .languages
                        .iter()
                        .map(|entry| (entry.choice, entry.text.as_str()))
                        .collect::<Vec<_>>(),
                    [
                        (None, system),
                        (Some(Lang::En), "English"),
                        (Some(Lang::ZhHans), "简体中文"),
                        (Some(Lang::ZhHant), "繁體中文")
                    ]
                );
            }
        });
    }

    #[test]
    fn a_shortcut_is_one_name() {
        check(|facts| {
            let grid = CommandRef::BuiltIn(ShowGrid);
            assert_eq!(
                general(&facts).open_grid,
                ChordView {
                    keys: ["⌃", "⌥", "O"].map(str::to_owned).into(),
                    name: "⌃⌥O".into(),
                    warning: None
                }
            );

            let rebound = KeyChord::us(
                0x0007_0017,
                Mods {
                    meta: true,
                    shift: true,
                    ..Mods::NONE
                },
            )
            .unwrap();
            let bindings = [Binding {
                command: grid.clone(),
                chord: Some(rebound),
            }];
            let refused = [grid.clone()].into();
            let changed = Facts {
                bindings: &bindings,
                unavailable: &refused,
                ..facts.clone()
            };
            let general_chord = general(&changed).open_grid;
            assert_eq!(general_chord.keys, ["⇧", "⌘", "T"]);
            assert_eq!(general_chord.name, "⇧⌘T");
            assert_eq!(
                general_chord.warning.as_deref(),
                Some(
                    "macOS or another app already uses this combination, so it never reaches Orthant."
                )
            );
            let chinese = general(&Facts {
                strings: Strings {
                    lang: Lang::ZhHans,
                    ..facts.strings
                },
                ..changed.clone()
            });
            assert_eq!(
                chinese.open_grid.warning.as_deref(),
                Some("macOS 或其他应用已使用此组合键，因此 Orthant 收不到它。")
            );
            let label = HashMap::from([(rebound.label_key(Mac), "Z".into())]);
            let view = ready(&Facts {
                shown: Shown::Ready,
                labels: &label,
                ..changed
            });
            assert_eq!(view.grid.chords[0].keys, ["⇧", "⌘", "Z"]);
            assert_eq!(view.grid.chords[0].name, "⇧⌘Z");
            assert_eq!(
                view.grid.chords[0].warning.as_deref(),
                Some(
                    "macOS or another app already uses this combination, so it never reaches Orthant.\nPick a different one below."
                )
            );

            let bindings = [
                Binding::unbound(grid),
                Binding::unbound(CommandRef::BuiltIn(LeftHalf)),
            ];
            let changed = Facts {
                bindings: &bindings,
                unavailable: &refused,
                ..facts.clone()
            };
            let view = ready(&Facts {
                shown: Shown::Ready,
                ..changed.clone()
            });
            let general_chord = general(&changed).open_grid;
            assert_eq!(general_chord.name, "Not set");
            assert_eq!(view.grid.chords[0].name, "No shortcut set");
            assert_eq!(view.direct.chords[0].name, "Not set");
            assert_eq!(view.direct.chords[1].name, "Not set");
            for chord in [
                &general_chord,
                &view.grid.chords[0],
                &view.direct.chords[0],
                &view.direct.chords[1],
            ] {
                assert!(chord.keys.is_empty());
                assert_eq!(chord.warning, None);
            }

            let chinese = general(&Facts {
                strings: Strings {
                    lang: Lang::ZhHans,
                    ..facts.strings
                },
                ..changed
            });
            assert_eq!(chinese.open_grid.name, "未设置");
        });
    }

    #[test]
    fn ready_explains_both_ways_in_each_platforms_words() {
        check(|mut facts| {
            facts.shown = Shown::Ready;
            let view = ready(&facts);
            assert_eq!(view.title, "Orthant is ready");
            assert_eq!(view.subtitle, "Two ways to put a window where you want it.");
            assert_eq!(view.done, "Done");
            assert_eq!(view.grid.chords[0].keys, ["⌃", "⌥", "O"]);
            assert_eq!(view.direct.chords.len(), 2);
            assert_eq!(
                view.direct.chords[0].keys.last().map(String::as_str),
                Some("←")
            );
            assert_eq!(
                view.direct.chords[1].keys.last().map(String::as_str),
                Some("→")
            );
            let refusal = [
                CommandRef::BuiltIn(LeftHalf),
                CommandRef::BuiltIn(RightHalf),
            ]
            .into();
            let refused = ready(&Facts {
                unavailable: &refusal,
                ..facts.clone()
            });
            assert!(refused.grid.chords[0].warning.is_none());
            assert!(
                refused
                    .direct
                    .chords
                    .iter()
                    .all(|chord| chord.warning.is_some())
            );

            for (platform, shift, place, system, keys, name) in [
                (Mac, "⇧", "↩", "macOS", vec!["⌃", "⌥", "O"], "⌃⌥O"),
                (
                    Windows,
                    "Shift",
                    "Enter",
                    "Windows",
                    vec!["Win", "Ctrl", "Shift", "O"],
                    "Win+Ctrl+Shift+O",
                ),
            ] {
                let bindings = default_bindings(platform, HotkeyProfile::Prod);
                let unavailable = [CommandRef::BuiltIn(ShowGrid)].into();
                let facts = Facts {
                    platform,
                    bindings: &bindings,
                    unavailable: &unavailable,
                    ..facts.clone()
                };
                let view = ready(&facts);
                assert_eq!(view.grid.chords[0].keys, keys);
                assert_eq!(view.grid.chords[0].name, name);
                assert_eq!(
                    view.grid.caption,
                    format!(
                        "Opens the grid. Drag across it to pick any block: thirds, two-thirds, anything. Or use the arrow keys, {shift} to extend, {place} to place."
                    )
                );
                assert_eq!(
                    view.direct.caption,
                    "Snaps straight to a half, a quarter, or full screen. No aiming, and you can add shapes of your own, like the third one."
                );
                let warning = format!(
                    "{system} or another app already uses this combination, so it never reaches Orthant."
                );
                assert_eq!(
                    view.grid.chords[0].warning,
                    Some(format!("{warning}\nPick a different one below."))
                );
                assert_eq!(
                    general(&Facts {
                        shown: Shown::Settings(Tab::General),
                        ..facts
                    })
                    .open_grid
                    .warning,
                    Some(warning)
                );
            }
        });
    }

    #[test]
    fn ready_says_what_it_means_in_simplified_chinese() {
        check(|mut facts| {
            facts.shown = Shown::Ready;
            facts.platform = Windows;
            facts.strings.lang = Lang::ZhHans;
            let mut bindings = default_bindings(Windows, HotkeyProfile::Prod);
            bindings.retain(|binding| binding.command != CommandRef::BuiltIn(ShowGrid));
            let unavailable = [CommandRef::BuiltIn(LeftHalf)].into();
            let view = ready(&Facts {
                bindings: &bindings,
                unavailable: &unavailable,
                ..facts
            });
            assert_eq!(view.title, "Orthant 已就绪");
            assert_eq!(view.done, "完成");
            assert_eq!(view.grid.chords[0].name, "未设置快捷键");
            assert!(view.grid.caption.contains("Shift 加方向键扩展，Enter 放置"));
            assert!(
                view.direct.chords[0]
                    .warning
                    .as_deref()
                    .unwrap_or_default()
                    .starts_with("Windows 或其他应用已使用此组合键")
            );
        });
    }

    #[test]
    fn permission_explains_the_grant_and_updates_its_status() {
        check(|mut facts| {
            facts.shown = Shown::Permission;
            facts.granted = false;
            let waiting = permission(&facts);
            assert_eq!(waiting.title, "Orthant needs Accessibility permission");
            assert_eq!(waiting.button, "Open Accessibility Settings");
            assert_eq!(waiting.status, "Waiting for permission…");
            assert!(!waiting.granted);
            facts.granted = true;
            let granted = permission(&facts);
            assert_eq!(granted.status, "Permission granted");
            assert!(granted.granted);
        });
    }

    #[test]
    fn chinese_permission_names_the_regional_macos_panes() {
        check(|mut facts| {
            facts.shown = Shown::Permission;
            for (lang, old, new) in [
                (
                    Lang::ZhHans,
                    "隐私与安全性 ▸ 辅助功能",
                    "隐私与安全 ▸ 设备控制和数据访问",
                ),
                (
                    Lang::ZhHant,
                    "隱私權與安全性 ▸ 輔助使用",
                    "隱私權與安全性 ▸ 裝置控制和資料取用",
                ),
                (
                    Lang::ZhHantHk,
                    "私隱與保安 ▸ 輔助使用",
                    "私隱與保安 ▸ 裝置控制和資料取用權限",
                ),
            ] {
                facts.strings.lang = lang;
                facts.mac_version = Some(26);
                let view = permission(&facts);
                assert!(view.body.contains(old), "{}", view.body);
                assert!(!view.body.contains(new), "{}", view.body);
                facts.mac_version = Some(27);
                let view = permission(&facts);
                assert!(view.body.contains(new), "{}", view.body);
                assert!(!view.body.contains(old), "{}", view.body);
            }
        });
    }

    #[test]
    fn local_versions_need_both_numbers() {
        assert_eq!(version_line("", "1.0.0", "2"), "1.0.0 (2)");
        assert_eq!(version_line("", "1.0.0", "4"), "1.0.0 (4)");
        assert_ne!(
            version_line("", "1.0.0", "1"),
            version_line("", "1.0.0", "2")
        );
        for (short, build) in [("", ""), ("1.0.0", ""), ("", "2")] {
            assert_eq!(version_line("", short, build), "");
        }
    }

    #[test]
    fn a_release_name_wins_even_on_matching_or_missing_build_numbers() {
        assert_eq!(version_line("1.0.1-beta.2", "1.0.0", "5"), "1.0.1-beta.2");
        assert_eq!(version_line("1.0.1", "1.0.1", "5"), "1.0.1");
        assert_eq!(version_line("1.0.0-beta.3", "1.0.0", "3"), "1.0.0-beta.3");
        assert_eq!(version_line("1.0.0", "1.0.0", "4"), "1.0.0");
        assert_eq!(version_line("1.0.1", "", ""), "1.0.1");
    }

    #[test]
    fn the_test_app_shows_its_commit() {
        assert_eq!(version_line("", "0.0.0", "4aaac8a"), "0.0.0 (4aaac8a)");
    }

    #[test]
    fn about_names_the_app_and_localizes_only_known_versions() {
        check(|mut facts| {
            facts.shown = Shown::Settings(Tab::About);
            for (version, expected) in [
                ("1.0.0 (2)", Some("Version 1.0.0 (2)")),
                ("1.0.0 (7)", Some("Version 1.0.0 (7)")),
                ("1.0.0 (8)", Some("Version 1.0.0 (8)")),
                ("1.0.1-beta.2", Some("Version 1.0.1-beta.2")),
                ("", None),
            ] {
                facts.version = version;
                let view = about(&facts);
                assert_eq!(view.name, "Orthant");
                assert_eq!(view.version.as_deref(), expected);
                assert_eq!(view.tagline, "A grid-based window manager.");
            }
            facts.version = "1.0.0 (2)";
            for (lang, tagline) in [
                (Lang::ZhHans, "基于网格的窗口管理工具。"),
                (Lang::ZhHant, "以格線為基礎的視窗管理工具。"),
                (Lang::ZhHantHk, "以格線為基礎的視窗管理工具。"),
            ] {
                facts.strings.lang = lang;
                let view = about(&facts);
                assert_eq!(view.name, "Orthant");
                assert_eq!(view.version.as_deref(), Some("版本 1.0.0 (2)"));
                assert_eq!(view.tagline, tagline);
            }
        });
    }

    #[test]
    fn a_notice_says_what_happened_and_what_fits() {
        check(|mut facts| {
            for lang in Lang::ALL {
                facts.strings.lang = lang;
                let s = facts.strings;
                let space = if lang == Lang::En { " " } else { "" };
                let keep = (s.notice_keep(), Keep);
                let cancel = (s.region_sheet_cancel(), Cancel);
                let ask_keep = (s.notice_keep_ask(), AskKeep);
                for (problem, sentence, offer_buttons) in [
                    (
                        CannotOpen,
                        s.notice_cannot_open(),
                        vec![(s.notice_try_again(), TryAgain)],
                    ),
                    (
                        SaveFailed,
                        s.notice_cannot_save(),
                        vec![(s.notice_try_again(), TryAgain)],
                    ),
                    (Damaged, s.notice_damaged(), vec![ask_keep.clone()]),
                    (Newer, s.notice_newer(), vec![ask_keep.clone()]),
                    (Changed, s.notice_changed(), vec![ask_keep.clone()]),
                    (
                        ImportFailed,
                        s.notice_import_failed(),
                        vec![(s.notice_import_again(), ImportAgain), ask_keep.clone()],
                    ),
                ] {
                    for (step, text, buttons) in [
                        (
                            Offer,
                            format!("{sentence}{space}{}", s.notice_lasts_until_quit()),
                            offer_buttons,
                        ),
                        (
                            NoticeStep::AskKeep,
                            if problem == ImportFailed {
                                s.notice_stop_import_question()
                            } else {
                                s.notice_keep_question()
                            },
                            vec![keep.clone(), cancel.clone()],
                        ),
                        (
                            AskUseSaved,
                            s.notice_readable_question(),
                            vec![
                                (s.notice_use_saved(), UseSaved),
                                keep.clone(),
                                cancel.clone(),
                            ],
                        ),
                    ] {
                        for failed in [false, true] {
                            facts.notice = Some(Notice {
                                problem,
                                step,
                                failed,
                            });
                            let text = if failed {
                                format!("{}{space}{text}", s.notice_failed())
                            } else {
                                text.clone()
                            };
                            for tab in [Tab::General, Tab::About] {
                                facts.shown = Shown::Settings(tab);
                                assert_eq!(
                                    settings_view(&facts).notice,
                                    Some(NoticeView {
                                        text: text.clone(),
                                        buttons: buttons.clone()
                                    }),
                                    "{lang:?} {tab:?} {problem:?} {step:?} failed={failed}"
                                );
                            }
                        }
                    }
                }
            }
        });
    }

    fn screen_words(screen: Screen) -> Vec<String> {
        fn chord_words(chord: ChordView) -> impl Iterator<Item = String> {
            chord
                .keys
                .into_iter()
                .chain([chord.name])
                .chain(chord.warning)
        }

        match screen {
            Screen::Permission(view) => vec![view.title, view.body, view.button, view.status],
            Screen::Ready(view) => {
                let mut words = vec![
                    view.title,
                    view.subtitle,
                    view.done,
                    view.grid.caption,
                    view.direct.caption,
                ];
                for chord in view.grid.chords.into_iter().chain(view.direct.chords) {
                    words.extend(chord_words(chord));
                }
                words
            }
            Screen::Settings(view) => {
                let mut words: Vec<_> = view
                    .tabs
                    .into_iter()
                    .flat_map(|tab| [tab.text, tab.name])
                    .collect();
                if let Some(notice) = view.notice {
                    words.push(notice.text);
                    words.extend(notice.buttons.into_iter().map(|(label, _)| label));
                }
                match view.pane {
                    Pane::About(about) => {
                        words.extend([about.name, about.tagline]);
                        words.extend(about.version);
                    }
                    Pane::General(general) => {
                        words.extend([
                            general.open_grid_label,
                            general.grid_label,
                            general.gaps_label,
                            general.gaps.label,
                            general.preview.caption,
                            general.startup_label,
                            general.language_label,
                            general.login.check.label,
                            general.reset,
                        ]);
                        words.extend(chord_words(general.open_grid));
                        words.extend(general.login.note);
                        words.extend(general.login.link);
                        if let Some(accessibility) = general.accessibility {
                            words.extend([accessibility.label, accessibility.text]);
                            words.extend(accessibility.button);
                        }
                        for stepper in [general.columns, general.rows, general.gap_size] {
                            words.push(stepper.caption);
                            words.extend(stepper.unit);
                        }
                        for entry in general.languages {
                            // The English entry is intentionally written in its own language.
                            if entry.choice == Some(Lang::En) {
                                assert_eq!(entry.text, "English");
                            } else {
                                words.push(entry.text);
                            }
                        }
                    }
                }
                words
            }
        }
    }

    #[test]
    fn no_screen_mixes_languages() {
        check(|mut facts| {
            let check_words = |facts: &Facts<'_>| {
                for text in screen_words(describe(facts).screen) {
                    assert!(
                        !text.is_empty(),
                        "{:?} {:?} has an empty label",
                        facts.strings.lang,
                        facts.shown
                    );
                    assert_eq!(
                        english_left(&text, facts.strings.app),
                        Vec::<String>::new(),
                        "{:?} {:?}: {text}",
                        facts.strings.lang,
                        facts.shown
                    );
                }
            };
            let refused = [ShowGrid, LeftHalf, RightHalf]
                .map(CommandRef::BuiltIn)
                .into();
            for lang in [Lang::ZhHans, Lang::ZhHant, Lang::ZhHantHk] {
                facts.strings.lang = lang;
                for platform in [Mac, Windows] {
                    let bound = default_bindings(platform, HotkeyProfile::Prod);
                    let unbound = [ShowGrid, LeftHalf, RightHalf]
                        .map(|command| Binding::unbound(CommandRef::BuiltIn(command)));
                    let mut facts = Facts {
                        platform,
                        unavailable: &refused,
                        ..facts.clone()
                    };
                    for version in [Some(14), Some(15), Some(27), None] {
                        facts.mac_version = version;
                        for granted in [false, true] {
                            facts.granted = granted;
                            facts.shown = Shown::Permission;
                            check_words(&facts);
                        }
                    }
                    for bindings in [bound.as_slice(), unbound.as_slice()] {
                        facts.bindings = bindings;
                        facts.shown = Shown::Ready;
                        check_words(&facts);
                    }
                    for version in [Some(14), Some(15), Some(27), None] {
                        facts.mac_version = version;
                        for granted in [false, true] {
                            facts.granted = granted;
                            for login in [
                                None,
                                Some(Disabled),
                                Some(Enabled),
                                Some(RequiresApproval),
                                Some(Unsupported),
                            ] {
                                facts.login = login;
                                facts.shown = Shown::Settings(Tab::General);
                                for gaps in [false, true] {
                                    let settings = Settings {
                                        gaps,
                                        ..Settings::default()
                                    };
                                    for bindings in [bound.as_slice(), unbound.as_slice()] {
                                        check_words(&Facts {
                                            settings: &settings,
                                            bindings,
                                            ..facts.clone()
                                        });
                                    }
                                }
                            }
                        }
                    }
                    for (version, tab) in [
                        ("", Tab::About),
                        ("1.0.0 (2)", Tab::About),
                        ("1.0.0 (2)", Tab::General),
                    ] {
                        facts.version = version;
                        facts.shown = Shown::Settings(tab);
                        check_words(&facts);
                        for problem in [
                            CannotOpen,
                            SaveFailed,
                            Damaged,
                            Newer,
                            Changed,
                            ImportFailed,
                        ] {
                            for step in [Offer, NoticeStep::AskKeep, AskUseSaved] {
                                for failed in [false, true] {
                                    check_words(&Facts {
                                        notice: Some(Notice {
                                            problem,
                                            step,
                                            failed,
                                        }),
                                        ..facts.clone()
                                    });
                                }
                            }
                        }
                    }
                }
            }
        });
    }
}

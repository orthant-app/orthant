use super::test_support::*;
use crate::ui::{
    fit,
    testing::{Mouse, Probe, TestWindow},
    theme::{Theme, color, tokens},
};
use orthant_core::{
    bindings::{Binding, default_bindings, with_rebind},
    chord::{KeyChord, hid},
    commands::{
        CommandRef,
        ShortcutCommand::{self, LeftHalf, RightHalf, ShowGrid},
    },
    identity::{
        HotkeyProfile,
        PlatformKind::{self, Mac, Windows},
    },
    languages::Lang::{self, *},
    mods::Mods,
    screens::{Shown, Tab, UiEvent, WindowView},
    strings::Strings,
};
use std::collections::BTreeSet;

static NO_REFUSALS: BTreeSet<CommandRef> = BTreeSet::new();
const SIZE: (f32, f32) = (560., 588.);
const ALL_MODS: Mods = Mods {
    ctrl: true,
    shift: true,
    alt: true,
    meta: true,
};

pub(super) fn ready(platform: PlatformKind, lang: Lang) -> WindowView {
    ready_with(platform, lang, None, &BTreeSet::new())
}

fn ready_with(
    platform: PlatformKind,
    lang: Lang,
    bindings: Option<&[Binding]>,
    unavailable: &BTreeSet<CommandRef>,
) -> WindowView {
    view_with_bindings(platform, lang, Tab::General, bindings, unavailable, |f| {
        f.shown = Shown::Ready
    })
}

fn bind(platform: PlatformKind, commands: &[(ShortcutCommand, Option<KeyChord>)]) -> Vec<Binding> {
    commands.iter().fold(
        default_bindings(platform, HotkeyProfile::Prod),
        |bindings, &(command, chord)| {
            with_rebind(
                &bindings,
                Binding {
                    command: CommandRef::BuiltIn(command),
                    chord,
                },
                platform,
            )
        },
    )
}

fn center([x, _, width, _]: [f32; 4]) -> f32 {
    x + width / 2.
}

fn right([x, _, width, _]: [f32; 4]) -> f32 {
    x + width
}

fn bottom([_, y, _, height]: [f32; 4]) -> f32 {
    y + height
}

#[test]
fn both_screens_are_where_1_2_0_has_them() {
    let (mut w, _) = open(ready(Mac, En), 1., SIZE);
    w.scale_factor(2.);
    let grid = w.bounds("ready-grid");
    let direct = w.bounds("ready-direct");
    near(
        [grid[0], right(grid), direct[0], right(direct)],
        [34., 274., 286., 526.],
    );
    near(
        [
            grid[1],
            grid[3],
            right(w.bounds("ready-done")),
            bottom(w.bounds("ready-done")),
        ],
        [direct[1], direct[3], 526., 566.],
    );
    let subtitle = label(&mut w, "Two ways to put a window where you want it.");
    near(
        [grid[1] + grid[3] / 2.],
        [(bottom(subtitle) + 24. + w.bounds("ready-done")[1] - 20.) / 2.],
    );
    near([label(&mut w, "Orthant is ready")[1]], [34.]);
    let (mut w, _) = open(ready(Mac, En), 1., SIZE);
    let paths = w.paths();
    let glyphs = paths
        .iter()
        .filter(|p| p.color.as_solid() == Some(color(tokens(false, false).glyph_outline)))
        .count();
    assert_eq!(glyphs, 4);
}

#[test]
fn both_tiers_show_the_live_bindings() {
    let defaults = ready(Mac, En);
    let (mut w, _) = open(defaults, 1., SIZE);
    assert!(w.tree().texts().contains(&"Orthant is ready".into()));
    for key in ["O", "←", "→"] {
        assert!(drawn(&mut w, key), "{key}");
    }
    let bindings = bind(
        Mac,
        &[(
            ShowGrid,
            KeyChord::us(
                0x0007_0017,
                Mods {
                    meta: true,
                    shift: true,
                    ..Mods::NONE
                },
            ),
        )],
    );
    set(
        &mut w,
        ready_with(Mac, En, Some(&bindings), &BTreeSet::new()),
    );
    for key in ["T", "⌘", "⇧"] {
        assert!(drawn(&mut w, key), "{key}");
    }
    assert!(!drawn(&mut w, "O"));
    assert!(w.tree().texts().contains(&"⇧⌘T".into()));
    assert!(!w.tree().texts().contains(&"T".into()));
}

#[test]
fn only_bound_refused_chords_get_a_warning() {
    let commands = |keys: &[ShortcutCommand]| {
        keys.iter()
            .copied()
            .map(CommandRef::BuiltIn)
            .collect::<BTreeSet<_>>()
    };
    let (mut w, _) = open(ready(Mac, En), 1., SIZE);
    let warnings = |w: &mut TestWindow| {
        w.tree()
            .all("Label")
            .iter()
            .filter(|n| !n.description.is_empty())
            .count()
    };
    assert_eq!(warnings(&mut w), 0);
    let refused = commands(&[ShowGrid]);
    set(&mut w, ready_with(Mac, En, None, &refused));
    assert_eq!(warnings(&mut w), 1);
    assert!(drawn(&mut w, "O"));
    let refused = commands(&[LeftHalf, RightHalf]);
    set(&mut w, ready_with(Mac, En, None, &refused));
    assert_eq!(warnings(&mut w), 2);
    let refused = commands(&[ShowGrid, LeftHalf, RightHalf]);
    let cleared = bind(
        Mac,
        &[(ShowGrid, None), (LeftHalf, None), (RightHalf, None)],
    );
    set(&mut w, ready_with(Mac, En, Some(&cleared), &refused));
    assert_eq!(warnings(&mut w), 0);
    let texts = w.tree().texts();
    assert!(texts.contains(&"No shortcut set".into()));
    assert_eq!(texts.iter().filter(|s| s.as_str() == "Not set").count(), 2);
}

#[test]
fn ready_uses_the_words_and_key_names_of_each_platform() {
    let refused = [CommandRef::BuiltIn(ShowGrid)].into();
    let bindings = bind(Mac, &[(ShowGrid, None), (LeftHalf, None)]);
    for (platform, system, shift, place) in [
        (Mac, "macOS", "⇧", "↩"),
        (Windows, "Windows", "Shift", "Enter"),
    ] {
        let (mut w, _) = open_on(ready_with(platform, En, None, &refused), platform, 1., SIZE);
        let tree = w.tree();
        let words = tree.texts();
        for sentence in [
            "Orthant is ready".into(),
            "Two ways to put a window where you want it.".into(),
            format!("Opens the grid. Drag across it to pick any block: thirds, two-thirds, anything. Or use the arrow keys, {shift} to extend, {place} to place."),
            "Snaps straight to a half, a quarter, or full screen. No aiming, and you can add shapes of your own, like the third one.".into(),
        ] {
            assert!(words.contains(&sentence), "{words:?}");
        }
        tree.find("Button", "Done");
        assert!(tree.all("Label").iter().any(|n| n.description == format!("{system} or another app already uses this combination, so it never reaches Orthant.\nPick a different one below.")), "{tree:?}");
        let tip = format!(
            "{system} or another app already uses this combination, so it never reaches Orthant.\nPick a different one below."
        );
        let mark = w.bounds("ready-grid-warning-0");
        w.mouse(Mouse::Move, (center(mark), mark[1] + mark[3] / 2.));
        w.wait(std::time::Duration::from_millis(80));
        assert!(drawn(&mut w, &tip), "missing {system} tooltip");
        set(
            &mut w,
            ready_with(platform, En, Some(&bindings), &BTreeSet::new()),
        );
        let words = w.tree().texts();
        assert!(words.contains(&"No shortcut set".into()));
        assert!(words.contains(&"Not set".into()));
    }
}

#[test]
fn ready_reads_each_sentence_and_chord_in_order() {
    let refused = [CommandRef::BuiltIn(ShowGrid)].into();
    let (mut w, _) = open_on(ready_with(Mac, En, None, &refused), Mac, 1., SIZE);
    assert_eq!(
        w.tree().texts(),
        [
            "Orthant is ready",
            "Two ways to put a window where you want it.",
            "macOS or another app already uses this combination, so it never reaches Orthant.\nPick a different one below.",
            "⌃⌥O",
            "Opens the grid. Drag across it to pick any block: thirds, two-thirds, anything. Or use the arrow keys, ⇧ to extend, ↩ to place.",
            "⌃⌥←",
            "⌃⌥→",
            "Snaps straight to a half, a quarter, or full screen. No aiming, and you can add shapes of your own, like the third one.",
            "Done",
        ]
    );
}

#[test]
fn ready_chinese_includes_the_captions_unset_names_and_warning() {
    for platform in [Mac, Windows] {
        let cleared = bind(platform, &[(ShowGrid, None), (LeftHalf, None)]);
        let refused = [CommandRef::BuiltIn(ShowGrid), CommandRef::BuiltIn(LeftHalf)].into();
        for lang in [ZhHans, ZhHant, ZhHantHk] {
            let strings = Strings {
                lang,
                app: "Orthant",
            };
            let system = if platform == Mac { "macOS" } else { "Windows" };
            let (mut w, _) = open_on(
                ready_with(platform, lang, None, &refused),
                platform,
                1.,
                SIZE,
            );
            let tree = w.tree();
            assert_eq!(
                tree.all("Label")
                    .iter()
                    .filter(|node| node.description == strings.ready_unavailable_tooltip(system))
                    .count(),
                2
            );
            let words = tree.texts();
            assert!(words.contains(&strings.ready_title()));
            assert!(words.contains(&strings.ready_subtitle()));
            assert!(words.contains(&strings.ready_direct_caption()));
            assert_chinese(&words);
            tree.find("Button", &strings.ready_done());
            set(
                &mut w,
                ready_with(platform, lang, Some(&cleared), &BTreeSet::new()),
            );
            let words = w.tree().texts();
            assert!(words.contains(&strings.ready_no_shortcut_set()));
            assert!(words.contains(&strings.shortcut_not_set()));
            assert_chinese(&words);
            if (platform, lang) == (Windows, ZhHans) {
                let refused = [CommandRef::BuiltIn(LeftHalf)].into();
                let unset = bind(platform, &[(ShowGrid, None)]);
                set(&mut w, ready_with(platform, lang, Some(&unset), &refused));
                let tree = w.tree();
                tree.find("Button", "完成");
                let words = tree.texts();
                for expected in ["Orthant 已就绪", "未设置快捷键"] {
                    assert!(words.contains(&expected.to_owned()), "{words:?}");
                }
                assert!(
                    words
                        .iter()
                        .any(|s| s.contains("Shift 加方向键扩展，Enter 放置"))
                );
                assert!(tree.all("Label").iter().any(|n| {
                    n.description
                        .starts_with("Windows 或其他应用已使用此组合键")
                }));
            }
        }
    }
}

fn assert_chinese(words: &[String]) {
    for word in words {
        let text = [
            "Orthant", "Windows", "macOS", "Win", "Ctrl", "Shift", "Enter", "Alt", "⌃⌥O", "+O",
        ]
        .into_iter()
        .fold(word.clone(), |text, label| text.replace(label, ""));
        assert!(
            !text.contains(|ch: char| ch.is_ascii_alphabetic()),
            "{word:?}"
        );
    }
}

#[test]
fn mac_chords_and_their_warnings_share_a_centred_line() {
    let refused = [
        CommandRef::BuiltIn(ShowGrid),
        CommandRef::BuiltIn(RightHalf),
    ]
    .into();
    for width in [560., 600.] {
        for warn in [false, true] {
            let v = ready_with(Mac, En, None, if warn { &refused } else { &NO_REFUSALS });
            let (mut w, _) = open_on(v, Mac, 1., (width, SIZE.1));
            w.scale_factor(2.);
            let a = w.bounds("ready-grid-chord-0");
            let b = w.bounds("ready-direct-chord-0");
            let c = w.bounds("ready-direct-chord-1");
            let grid = w.bounds("ready-grid");
            let direct = w.bounds("ready-direct");
            near(
                [center(a), (b[0] + right(c)) / 2., c[0] - right(b)],
                [center(grid), center(direct), 8.],
            );
            near(
                [a[1], b[1], c[1], a[3], b[3], c[3]],
                [b[1], b[1], b[1], 21., 21., 21.],
            );
            if warn {
                let icon = w.bounds("ready-direct-warning-1");
                let keys = w.bounds("ready-direct-keys-1");
                near(
                    [
                        icon[0],
                        keys[0] - right(icon),
                        icon[1] + icon[3] / 2.,
                        icon[2],
                        icon[3],
                    ],
                    [c[0], 5., c[1] + c[3] / 2., 14., 14.],
                );
                let icon = w.bounds("ready-grid-warning-0");
                let keys = w.bounds("ready-grid-keys-0");
                near(
                    [icon[0], keys[0] - right(icon), icon[1] + icon[3] / 2.],
                    [a[0], 5., a[1] + a[3] / 2.],
                );
            }
        }
    }
}

#[test]
fn windows_chords_wrap_whole_and_centre_with_their_warnings() {
    let refused = [CommandRef::BuiltIn(RightHalf)].into();
    for warn in [false, true] {
        let (mut w, _) = open_on(
            ready_with(
                Windows,
                En,
                None,
                if warn { &refused } else { &NO_REFUSALS },
            ),
            Windows,
            1.,
            (560., 588.),
        );
        w.scale_factor(2.);
        let a = w.bounds("ready-direct-chord-0");
        let b = w.bounds("ready-direct-chord-1");
        let mid = center(w.bounds("ready-direct"));
        near(
            [center(a), center(b), b[1] - bottom(a), a[3], b[3]],
            [mid, mid, 6., 21., 21.],
        );
        if warn {
            let icon = w.bounds("ready-direct-warning-1");
            let keys = w.bounds("ready-direct-keys-1");
            near(
                [
                    icon[0],
                    keys[0] - right(icon),
                    icon[1] + icon[3] / 2.,
                    icon[2],
                ],
                [b[0], 5., b[1] + b[3] / 2., 14.],
            );
        }
    }
}

#[test]
fn short_windows_chords_share_a_line_eight_points_apart() {
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    let bindings = bind(
        Windows,
        &[
            (LeftHalf, KeyChord::us(0x0007_0004, ctrl)),
            (RightHalf, KeyChord::us(0x0007_0005, ctrl)),
        ],
    );
    let (mut w, _) = open_on(
        ready_with(Windows, En, Some(&bindings), &BTreeSet::new()),
        Windows,
        1.,
        SIZE,
    );
    w.scale_factor(2.);
    let a = w.bounds("ready-direct-chord-0");
    let b = w.bounds("ready-direct-chord-1");
    near(
        [a[1], a[3], b[3], b[0] - right(a), (a[0] + right(b)) / 2.],
        [b[1], 21., 21., 8., center(w.bounds("ready-direct"))],
    );
}

#[test]
fn chords_shrink_or_wrap() {
    let left = (LeftHalf, KeyChord::us(hid::ARROW_LEFT, ALL_MODS));
    let right_half = (RightHalf, KeyChord::us(hid::ARROW_RIGHT, ALL_MODS));
    let bindings = bind(Mac, &[left, right_half]);
    let (mut w, _) = open_on(
        ready_with(Mac, En, Some(&bindings), &BTreeSet::new()),
        Mac,
        1.,
        SIZE,
    );
    w.scale_factor(2.);
    let a = w.bounds("ready-direct-chord-0");
    let b = w.bounds("ready-direct-chord-1");
    let card = w.bounds("ready-direct");
    assert!(a[3] < 21. && a[2] < 120. && b[2] < 120., "{a:?} {b:?}");
    near(
        [a[1], a[3], (a[0] + right(b)) / 2.],
        [b[1], b[3], center(card)],
    );
    assert!(a[0] >= card[0] + 16. && right(b) <= right(card) - 16.);

    let bindings = bind(Windows, &[(ShowGrid, KeyChord::us(0x0007_002a, ALL_MODS))]);
    let (mut w, _) = open_on(
        ready_with(Windows, En, Some(&bindings), &BTreeSet::new()),
        Windows,
        2.25,
        SIZE,
    );
    w.scale_factor(2.);
    let chord = w.bounds("ready-grid-chord-0");
    let card = w.bounds("ready-grid");
    assert!(
        chord[0] >= card[0] + 16. && right(chord) <= right(card) - 16.,
        "{card:?} {chord:?}"
    );
    assert!(chord[3] < 39., "{chord:?}");
    near([center(chord)], [center(card)]);
}

#[test]
fn short_ready_reaches_done_and_sends_it_once() {
    let (mut w, events) = open_on(ready(Windows, En), Windows, 2.25, (560., 290.));
    assert!(bottom(w.bounds("ready-done")) > 290.);
    w.press("tab");
    w.wait(std::time::Duration::from_millis(80));
    assert_eq!(w.focus_label(), "Done");
    assert!(bottom(w.bounds("ready-done")) <= 290.);
    click(&mut w, "ready-done");
    assert_eq!(*events.borrow(), [UiEvent::Done]);
    w.press("enter");
    assert_eq!(*events.borrow(), [UiEvent::Done; 2]);
}

#[test]
fn ready_button_uses_the_platform_foreground() {
    for platform in [Mac, Windows] {
        let (mut w, _) = open_on(ready(platform, En), platform, 1., SIZE);
        w.update(|w, cx| {
            cx.global_mut::<Theme>().tokens = tokens(platform == Windows, true);
            w.refresh();
        });
        let ink = w.update(|_, cx| cx.global::<Probe>().labels["Done"].0[0].color);
        assert_eq!(
            ink,
            color(if platform == Mac {
                0xffffffff
            } else {
                0xff000000
            })
        );
    }
}

#[test]
fn long_chords_stay_inside_the_card_at_fractional_scales() {
    for platform in [Mac, Windows] {
        let bindings = bind(
            platform,
            &[
                (ShowGrid, KeyChord::us(0x0007_002a, ALL_MODS)),
                (LeftHalf, KeyChord::us(0x0007_002b, ALL_MODS)),
                (RightHalf, KeyChord::us(0x0007_0028, ALL_MODS)),
            ],
        );
        let v = ready_with(platform, En, Some(&bindings), &NO_REFUSALS);
        let (mut w, _) = open_on(v, platform, 2.25, SIZE);
        for display in [1.25, 1.5, 1.75, 2.25, 2.5] {
            w.scale_factor(display);
            let inset = w.update(|w, _| f32::from(w.pixel_snap(gpui::px(17.))));
            for (card, chords) in [
                ("ready-grid", &["ready-grid-chord-0"][..]),
                (
                    "ready-direct",
                    &["ready-direct-chord-0", "ready-direct-chord-1"][..],
                ),
            ] {
                let outer = w.bounds(card);
                for chord in chords {
                    let inner = w.bounds(chord);
                    assert!(
                        inner[0] >= outer[0] + inset - 0.01
                            && right(inner) <= right(outer) - inset + 0.01,
                        "{platform:?} {display} {chord}: {inner:?} inside {outer:?} with inset {inset}"
                    );
                }
            }
            let issues = fit::problems(&mut w);
            assert!(issues.is_empty(), "{platform:?} {display}: {issues:?}");
        }
    }
}

#[test]
fn all_of_it_fits_everywhere() {
    for platform in [Mac, Windows] {
        for mode in 0..3 {
            let refused = [
                CommandRef::BuiltIn(ShowGrid),
                CommandRef::BuiltIn(LeftHalf),
                CommandRef::BuiltIn(RightHalf),
            ]
            .into();
            let bindings = bind(
                platform,
                &[
                    (ShowGrid, KeyChord::us(0x0007_002a, ALL_MODS)),
                    (LeftHalf, None),
                    (RightHalf, None),
                ],
            );
            fit::every_case(|lang, scale, size, display| {
                let v = ready_with(
                    platform,
                    lang,
                    (mode == 2).then_some(bindings.as_slice()),
                    if mode > 0 { &refused } else { &NO_REFUSALS },
                );
                let mut w = open_at(v, platform, scale, size, display);
                let issues = fit::problems(&mut w);
                assert!(
                    issues.is_empty(),
                    "{platform:?} {lang:?} text={scale} display={display} {size:?} mode={mode}: {issues:#?}"
                );
            });
        }
    }
}

//! Shortcut defaults, rebinding, and the labels shown in menus.

use std::collections::{BTreeSet, HashMap};

use crate::chord::{KeyChord, hid, us_physical_for};
use crate::commands::{CommandRef, CustomRegion, ShortcutCommand};
use crate::identity::{HotkeyProfile, PlatformKind};
use crate::mods::Mods;

/// A command and its optional shortcut. A stored unbound entry overrides a default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub command: CommandRef,
    pub chord: Option<KeyChord>,
}

impl Binding {
    pub const fn unbound(command: CommandRef) -> Self {
        Self {
            command,
            chord: None,
        }
    }
}

pub fn default_bindings(platform: PlatformKind, profile: HotkeyProfile) -> Vec<Binding> {
    let (summon, mods) = match (platform, profile) {
        (PlatformKind::Mac, HotkeyProfile::Prod) => (
            hid::O,
            Mods {
                ctrl: true,
                alt: true,
                ..Mods::NONE
            },
        ),
        (PlatformKind::Windows, HotkeyProfile::Prod) => (
            hid::O,
            Mods {
                meta: true,
                ctrl: true,
                shift: true,
                ..Mods::NONE
            },
        ),
        (PlatformKind::Mac, HotkeyProfile::Dev) => (
            hid::G,
            Mods {
                ctrl: true,
                alt: true,
                shift: true,
                ..Mods::NONE
            },
        ),
        // Holding Win keeps the dev family clear of AltGr and Shift+AltGr.
        (PlatformKind::Windows, HotkeyProfile::Dev) => (
            hid::G,
            Mods {
                meta: true,
                alt: true,
                shift: true,
                ..Mods::NONE
            },
        ),
    };
    let keys = [
        summon,
        hid::ARROW_LEFT,
        hid::ARROW_RIGHT,
        hid::ARROW_UP,
        hid::ARROW_DOWN,
        hid::U,
        hid::I,
        hid::J,
        hid::K,
        hid::ENTER,
        hid::C,
    ];
    ShortcutCommand::ALL
        .into_iter()
        .zip(keys)
        .map(|(command, key)| Binding {
            command: CommandRef::BuiltIn(command),
            chord: KeyChord::us(key, mods),
        })
        .collect()
}

/// Compare shortcuts independently of their commands.
pub fn same_shortcut(a: &Binding, b: &Binding, platform: PlatformKind) -> bool {
    match (a.chord, b.chord) {
        (Some(a), Some(b)) => a.same_chord_as(&b, platform),
        (None, None) => true,
        _ => false,
    }
}

/// The first other command holding the candidate's chord.
pub fn conflict_for<'a>(
    bindings: &'a [Binding],
    candidate: &Binding,
    platform: PlatformKind,
) -> Option<&'a CommandRef> {
    candidate.chord?;
    bindings
        .iter()
        .find(|b| b.command != candidate.command && same_shortcut(b, candidate, platform))
        .map(|b| &b.command)
}

/// Apply the update in place in the list or append a new entry, clearing its conflicts.
pub fn with_rebind(bindings: &[Binding], updated: Binding, platform: PlatformKind) -> Vec<Binding> {
    let mut out = bindings.to_vec();
    let mut found = false;
    for binding in &mut out {
        if binding.command == updated.command {
            *binding = updated.clone();
            found = true;
        } else if updated.chord.is_some() && same_shortcut(binding, &updated, platform) {
            binding.chord = None;
        }
    }
    if !found {
        out.push(updated);
    }
    out
}

/// Reconcile stored entries with the built-ins and current custom regions.
pub fn complete_bindings(
    stored: &[Binding],
    regions: &[CustomRegion],
    defaults: &[Binding],
) -> Vec<Binding> {
    let stored: HashMap<_, _> = stored.iter().map(|b| (&b.command, b)).collect();
    let defaults: HashMap<_, _> = defaults.iter().map(|b| (&b.command, b)).collect();
    live_commands(regions)
        .map(|command| {
            let fallback = match command {
                CommandRef::BuiltIn(_) => defaults.get(&command),
                CommandRef::Custom(_) => None,
            };
            stored
                .get(&command)
                .or(fallback)
                .map(|binding| (*binding).clone())
                .unwrap_or_else(|| Binding::unbound(command))
        })
        .collect()
}

pub fn reset_bindings(regions: &[CustomRegion], defaults: &[Binding]) -> Vec<Binding> {
    complete_bindings(&[], regions, defaults)
}

/// Restore only commands that still exist, then keep live entries missing
/// from the snapshot unless their chord conflicts with a restored one.
pub fn restore_bindings(
    restored: &[Binding],
    current: &[Binding],
    regions: &[CustomRegion],
    platform: PlatformKind,
) -> Vec<Binding> {
    let live: Vec<_> = live_commands(regions).collect();
    let mut out: Vec<_> = restored
        .iter()
        .filter(|b| live.contains(&b.command))
        .cloned()
        .collect();
    for command in live {
        if out.iter().any(|b| b.command == command) {
            continue;
        }
        let binding = current
            .iter()
            .find(|b| b.command == command)
            .filter(|b| conflict_for(&out, b, platform).is_none())
            .cloned()
            .unwrap_or_else(|| Binding::unbound(command));
        out.push(binding);
    }
    out
}

fn live_commands(regions: &[CustomRegion]) -> impl Iterator<Item = CommandRef> {
    ShortcutCommand::ALL
        .into_iter()
        .map(CommandRef::BuiltIn)
        .chain(regions.iter().map(|r| CommandRef::Custom(r.id.clone())))
}

/// Platform-specific shortcut spelling and menu spacing.
pub struct KeyWords {
    platform: PlatformKind,
    joiner: &'static str,
    pub menu_gap: &'static str,
}

impl KeyWords {
    pub const fn of(platform: PlatformKind) -> Self {
        let (joiner, menu_gap) = match platform {
            PlatformKind::Mac => ("", "   "),
            PlatformKind::Windows => ("+", "\t"),
        };
        Self {
            platform,
            joiner,
            menu_gap,
        }
    }

    pub fn menu_item(&self, label: &str, shortcut: &str) -> String {
        format!("{label}{}{shortcut}", self.menu_gap)
    }

    fn modifier_names(&self, mods: Mods) -> impl Iterator<Item = &'static str> {
        let ordered = match self.platform {
            PlatformKind::Mac => [
                (mods.ctrl, "⌃"),
                (mods.alt, "⌥"),
                (mods.shift, "⇧"),
                (mods.meta, "⌘"),
            ],
            PlatformKind::Windows => [
                (mods.meta, "Win"),
                (mods.ctrl, "Ctrl"),
                (mods.alt, "Alt"),
                (mods.shift, "Shift"),
            ],
        };
        ordered
            .into_iter()
            .filter_map(|(held, name)| held.then_some(name))
    }
}

/// The individual keycaps of a chord, in platform order.
pub fn combo_symbols(
    chord: Option<&KeyChord>,
    labels: &HashMap<u64, String>,
    platform: PlatformKind,
) -> Vec<String> {
    let Some(chord) = chord else {
        return Vec::new();
    };
    let label_key = chord.label_key(platform);
    let label = labels.get(&label_key).cloned().unwrap_or_else(|| {
        let physical = match platform {
            PlatformKind::Mac => Some(chord.physical),
            PlatformKind::Windows => us_physical_for(chord.logical),
        };
        physical
            .and_then(|key| key_symbol(key, platform))
            .unwrap_or_else(|| format!("key:0x{label_key:x}"))
    });
    KeyWords::of(platform)
        .modifier_names(chord.mods)
        .map(str::to_owned)
        .chain(std::iter::once(label))
        .collect()
}

pub fn format_combo(
    chord: &KeyChord,
    labels: &HashMap<u64, String>,
    platform: PlatformKind,
) -> String {
    combo_symbols(Some(chord), labels, platform).join(KeyWords::of(platform).joiner)
}

/// The combo alone, if it can fire. Menus apply their own spacing.
pub fn combo_label_for(
    bindings: &[Binding],
    command: &CommandRef,
    unavailable: &BTreeSet<CommandRef>,
    labels: &HashMap<u64, String>,
    trusted: bool,
    platform: PlatformKind,
) -> Option<String> {
    if !trusted || unavailable.contains(command) {
        return None;
    }
    let chord = bindings.iter().find(|b| &b.command == command)?.chord?;
    Some(format_combo(&chord, labels, platform))
}

fn key_symbol(physical: u32, platform: PlatformKind) -> Option<String> {
    let (mac, win) = match physical {
        hid::ARROW_LEFT => ("←", "←"),
        hid::ARROW_RIGHT => ("→", "→"),
        hid::ARROW_UP => ("↑", "↑"),
        hid::ARROW_DOWN => ("↓", "↓"),
        hid::ENTER => ("↩", "Enter"),
        hid::ESCAPE => ("⎋", "Esc"),
        hid::NUMPAD_ENTER => ("⌤", "Num Enter"),
        0x0007_002A => ("⌫", "Backspace"),
        0x0007_002B => ("⇥", "Tab"),
        0x0007_002C => ("␣", "Space"),
        0x0007_004A => ("↖", "Home"),
        0x0007_004B => ("⇞", "PgUp"),
        0x0007_004C => ("⌦", "Del"),
        0x0007_004D => ("↘", "End"),
        0x0007_004E => ("⇟", "PgDn"),
        0x0007_0053 => ("⌧", "Num Lock"),
        _ => return common_key_symbol(physical),
    };
    Some(
        match platform {
            PlatformKind::Mac => mac,
            PlatformKind::Windows => win,
        }
        .to_owned(),
    )
}

fn common_key_symbol(physical: u32) -> Option<String> {
    let label = match physical {
        0x0007_0004..=0x0007_0027 | 0x0007_002D..=0x0007_0033 | 0x0007_0035..=0x0007_0038 => {
            let logical = KeyChord::us(physical, Mods::NONE)?.logical;
            return Some(
                char::from_u32(logical as u32)?
                    .to_ascii_uppercase()
                    .to_string(),
            );
        }
        0x0007_0034 => "'",
        0x0007_0064 => "§",
        0x0007_0087 => "_",
        0x0007_0089 => "¥",
        0x0007_003A..=0x0007_0045 => return Some(format!("F{}", physical - 0x0007_003A + 1)),
        0x0007_0068..=0x0007_006F => return Some(format!("F{}", physical - 0x0007_0068 + 13)),
        0x0007_0054 => "Num /",
        0x0007_0055 => "Num *",
        0x0007_0056 => "Num -",
        0x0007_0057 => "Num +",
        0x0007_0059..=0x0007_0061 => return Some(format!("Num {}", physical - 0x0007_0059 + 1)),
        0x0007_0062 => "Num 0",
        0x0007_0063 => "Num .",
        0x0007_0067 => "Num =",
        0x0007_0085 => "Num ,",
        _ => return None,
    };
    Some(label.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord::hid;
    use crate::commands::ShortcutCommand::{self, Center, LeftHalf, RightHalf, ShowGrid};
    use crate::identity::HotkeyProfile::{Dev, Prod};
    use crate::identity::PlatformKind::{Mac, Windows};
    use crate::mods::Mods;

    const CTRL: Mods = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    const ALL_MODS: Mods = Mods {
        ctrl: true,
        alt: true,
        shift: true,
        meta: true,
    };

    const fn built_in(command: ShortcutCommand) -> CommandRef {
        CommandRef::BuiltIn(command)
    }

    fn bound(command: CommandRef, physical: u32) -> Binding {
        Binding {
            command,
            chord: Some(KeyChord::us(physical, CTRL).unwrap()),
        }
    }

    fn region(id: &str) -> CustomRegion {
        CustomRegion::new(id.into(), id.into(), 3, 1, 0, 1, 0, 0).unwrap()
    }

    #[test]
    fn defaults_use_the_profile_modifier_family_and_ten_direct_keys() {
        let directs = [
            hid::ARROW_LEFT,
            hid::ARROW_RIGHT,
            hid::ARROW_UP,
            hid::ARROW_DOWN,
            hid::U,
            hid::I,
            hid::J,
            hid::K,
            hid::ENTER,
            hid::C,
        ];
        for (platform, profile, summon, mask) in [
            (Mac, Prod, hid::O, 0x1800),
            (Mac, Dev, hid::G, 0x1A00),
            (Windows, Prod, hid::O, 0xE),
            (Windows, Dev, hid::G, 0xD),
        ] {
            let actual = default_bindings(platform, profile);
            let keys = std::iter::once(summon).chain(directs);
            assert_eq!(actual.len(), 11);
            for ((binding, command), physical) in actual.iter().zip(ShortcutCommand::ALL).zip(keys)
            {
                assert_eq!(binding.command, built_in(command));
                let chord = binding.chord.unwrap();
                assert_eq!(chord.physical, physical);
                assert_eq!(Some(chord), KeyChord::us(physical, chord.mods));
                let actual_mask = match platform {
                    Mac => chord.mods.carbon_mask(),
                    Windows => chord.mods.windows_flags(),
                };
                assert_eq!(actual_mask, mask);
                if (platform, profile) == (Windows, Dev) {
                    assert!(
                        chord.mods.meta && !chord.mods.ctrl && chord.mods.alt && chord.mods.shift
                    );
                }
            }
        }
    }

    #[test]
    fn shortcut_equality_includes_unbound_and_uses_the_platform_key() {
        let original = bound(built_in(ShowGrid), hid::O);
        let chord = original.chord.unwrap();
        let different_logical = Binding {
            command: built_in(LeftHalf),
            chord: Some(KeyChord {
                logical: 0x67,
                ..chord
            }),
        };
        let different_physical = Binding {
            command: built_in(Center),
            chord: Some(KeyChord {
                physical: hid::G,
                ..chord
            }),
        };
        let unbound = Binding::unbound(built_in(ShowGrid));
        assert!(same_shortcut(&original, &different_logical, Mac));
        assert!(!same_shortcut(&original, &different_logical, Windows));
        assert!(!same_shortcut(&original, &different_physical, Mac));
        assert!(same_shortcut(&original, &different_physical, Windows));
        assert!(same_shortcut(
            &unbound,
            &Binding::unbound(built_in(Center)),
            Mac
        ));
        assert!(!same_shortcut(&unbound, &original, Mac));
    }

    #[test]
    fn conflict_ignores_the_same_command_and_unbound_rows() {
        let kept = bound(built_in(ShowGrid), hid::O);
        let unbound = Binding::unbound(built_in(LeftHalf));
        let rival = bound(built_in(Center), hid::O);
        let existing = [kept.clone(), unbound.clone(), rival];
        assert_eq!(conflict_for(&existing, &kept, Mac), Some(&built_in(Center)));
        assert_eq!(conflict_for(&existing, &unbound, Mac), None);
        assert_eq!(conflict_for(&existing[..2], &kept, Mac), None);
    }

    #[test]
    fn rebinding_replaces_or_appends_and_clears_the_competing_chord() {
        let before = [
            bound(built_in(ShowGrid), hid::O),
            Binding::unbound(built_in(LeftHalf)),
            bound(built_in(RightHalf), hid::G),
        ];
        let left = bound(built_in(LeftHalf), hid::O);
        let center = bound(built_in(Center), hid::O);
        let after = with_rebind(&before, left.clone(), Mac);
        assert_eq!(
            after,
            [
                Binding::unbound(built_in(ShowGrid)),
                left,
                before[2].clone()
            ]
        );
        assert_eq!(
            with_rebind(&after, center.clone(), Mac),
            [
                Binding::unbound(built_in(ShowGrid)),
                Binding::unbound(built_in(LeftHalf)),
                before[2].clone(),
                center
            ]
        );
        // Older or hand-edited data can have more than one command on this chord.
        let duplicates = [
            bound(built_in(ShowGrid), hid::O),
            bound(built_in(LeftHalf), hid::O),
        ];
        assert_eq!(
            with_rebind(&duplicates, bound(built_in(Center), hid::O), Mac),
            [
                Binding::unbound(built_in(ShowGrid)),
                Binding::unbound(built_in(LeftHalf)),
                bound(built_in(Center), hid::O)
            ]
        );
    }

    #[test]
    fn completion_preserves_explicit_unbinding_and_live_region_order() {
        let defaults = [
            bound(built_in(ShowGrid), hid::O),
            bound(built_in(LeftHalf), hid::ARROW_LEFT),
        ];
        let live = [region("z"), region("a")];
        let custom = bound(CommandRef::Custom("a".into()), hid::U);
        let cleared = Binding::unbound(built_in(ShowGrid));
        let stored = [
            custom.clone(),
            bound(CommandRef::Custom("deleted".into()), hid::C),
            defaults[0].clone(),
            cleared.clone(),
        ];
        let completed = complete_bindings(&stored, &live, &defaults);
        assert_eq!(completed.len(), 13);
        assert_eq!(
            completed
                .iter()
                .take(11)
                .map(|b| b.command.clone())
                .collect::<Vec<_>>(),
            ShortcutCommand::ALL.map(built_in)
        );
        assert_eq!(completed[0], cleared);
        assert_eq!(completed[1], defaults[1]);
        assert_eq!(
            completed[11..],
            [Binding::unbound(CommandRef::Custom("z".into())), custom]
        );
    }

    #[test]
    fn reset_restores_defaults_and_keeps_regions_unbound() {
        let defaults = [bound(built_in(ShowGrid), hid::O)];
        let reset = reset_bindings(&[region("a")], &defaults);
        assert_eq!(reset.len(), 12);
        assert_eq!(reset.first(), Some(&defaults[0]));
        assert_eq!(
            reset.last(),
            Some(&Binding::unbound(CommandRef::Custom("a".into())))
        );
    }

    #[test]
    fn undo_preserves_new_rows_unless_the_restored_chord_claims_theirs() {
        let summon = bound(built_in(ShowGrid), hid::O);
        let left = bound(built_in(LeftHalf), hid::ARROW_LEFT);
        let live = [
            region("kept"),
            region("clash"),
            region("free"),
            region("new"),
        ];
        let kept = bound(CommandRef::Custom("kept".into()), hid::C);
        let clash = bound(CommandRef::Custom("clash".into()), hid::O);
        let free = bound(CommandRef::Custom("free".into()), hid::U);
        let snapshot = [
            kept.clone(),
            summon.clone(),
            bound(CommandRef::Custom("deleted".into()), hid::G),
        ];
        let current = [left.clone(), clash.clone(), free.clone()];
        let restored = restore_bindings(&snapshot, &current, &live, Mac);
        assert_eq!(restored.len(), 15);
        assert_eq!(restored[..3], [kept, summon, left]);
        assert_eq!(
            restored[12..],
            [
                Binding::unbound(clash.command),
                free,
                Binding::unbound(CommandRef::Custom("new".into()))
            ]
        );
    }

    #[test]
    fn combo_uses_platform_modifier_order_layout_and_menu_spacing() {
        let chord = KeyChord::us(hid::O, ALL_MODS).unwrap();
        let labels = HashMap::from([
            (u64::from(hid::O), "Ä".into()),
            (u64::from(b'o'), "Ö".into()),
        ]);
        assert_eq!(
            combo_symbols(Some(&chord), &labels, Mac),
            ["⌃", "⌥", "⇧", "⌘", "Ä"]
        );
        assert_eq!(
            combo_symbols(Some(&chord), &labels, Windows),
            ["Win", "Ctrl", "Alt", "Shift", "Ö"]
        );
        assert!(combo_symbols(None, &labels, Mac).is_empty());
        assert_eq!(
            KeyWords::of(Mac).menu_item("Open Grid", &format_combo(&chord, &labels, Mac)),
            "Open Grid   ⌃⌥⇧⌘Ä"
        );
        assert_eq!(
            KeyWords::of(Windows).menu_item("Open Grid", &format_combo(&chord, &labels, Windows)),
            "Open Grid\tWin+Ctrl+Alt+Shift+Ö"
        );
    }

    #[test]
    fn combo_uses_named_keys_and_a_logical_us_fallback_on_windows() {
        let labels = HashMap::new();
        let enter = KeyChord::us(hid::ENTER, CTRL).unwrap();
        let numpad = KeyChord::us(0x0007_0059, CTRL).unwrap();
        let translated = KeyChord {
            physical: hid::O,
            logical: u64::from(b';'),
            mods: CTRL,
        };
        let quote = KeyChord::us(0x0007_0034, CTRL).unwrap();
        let unknown = KeyChord {
            logical: 0x1234,
            ..translated
        };
        assert_eq!(format_combo(&enter, &labels, Mac), "⌃↩");
        assert_eq!(format_combo(&enter, &labels, Windows), "Ctrl+Enter");
        assert_eq!(format_combo(&numpad, &labels, Mac), "⌃Num 1");
        assert_eq!(format_combo(&translated, &labels, Windows), "Ctrl+;");
        assert_eq!(format_combo(&quote, &labels, Windows), "Ctrl+'");
        assert_eq!(format_combo(&unknown, &labels, Windows), "Ctrl+key:0x1234");
    }

    #[test]
    fn combo_label_requires_a_trusted_available_bound_command() {
        let command = built_in(ShowGrid);
        let bindings = [bound(command.clone(), hid::O)];
        let labels = HashMap::new();
        let available = BTreeSet::new();
        assert_eq!(
            combo_label_for(&bindings, &command, &available, &labels, true, Mac).as_deref(),
            Some("⌃O")
        );
        assert_eq!(
            combo_label_for(
                &bindings,
                &command,
                &BTreeSet::from([command.clone()]),
                &labels,
                true,
                Mac
            ),
            None
        );
        assert_eq!(
            combo_label_for(&bindings, &command, &available, &labels, false, Mac),
            None
        );
        assert_eq!(
            combo_label_for(
                &[Binding::unbound(command.clone())],
                &command,
                &available,
                &labels,
                true,
                Mac
            ),
            None
        );
        assert_eq!(
            combo_label_for(&bindings, &built_in(Center), &available, &labels, true, Mac),
            None
        );
    }
}

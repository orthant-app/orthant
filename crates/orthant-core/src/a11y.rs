//! Accessibility tree and announcements for the active grid panel.
//!
//! The words come from the localized string table, and
//! the keys and unit are `OverlayCopy`'s: Return and points on macOS, Enter
//! and physical pixels on Windows.

use crate::geometry::WinRect;
use crate::selection::{CellBlock, GridDirection};
use crate::session::PanelState;
use crate::strings::Strings;
use std::sync::OnceLock;

/// What one of the grid's buttons does when an assistive client presses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum A11yAction {
    Move(GridDirection),
    Extend(GridDirection),
    /// `commitCurrent`: place the window on the selection.
    Place,
    /// `onCancel`: close the grid, which Orthant sends as `hide`.
    Cancel,
}

impl A11yAction {
    /// Orthant's order (:387-400) without its Save: Move for each direction,
    /// Extend for each, then Place and Cancel.
    pub const ALL: [A11yAction; 10] = [
        A11yAction::Move(GridDirection::Left),
        A11yAction::Move(GridDirection::Right),
        A11yAction::Move(GridDirection::Up),
        A11yAction::Move(GridDirection::Down),
        A11yAction::Extend(GridDirection::Left),
        A11yAction::Extend(GridDirection::Right),
        A11yAction::Extend(GridDirection::Up),
        A11yAction::Extend(GridDirection::Down),
        A11yAction::Place,
        A11yAction::Cancel,
    ];

    /// The button's label: `overlayMove`, `overlayExtend`,
    /// `overlayPlaceWindow`, `overlayCancelGrid`.
    pub fn label(self, strings: Strings) -> String {
        use GridDirection::*;
        let direction = |d| match d {
            Left => "left",
            Right => "right",
            Up => "up",
            Down => "down",
        };
        match self {
            A11yAction::Move(d) => strings.overlay_move(direction(d)),
            A11yAction::Extend(d) => strings.overlay_extend(direction(d)),
            A11yAction::Place => strings.overlay_place_window(),
            A11yAction::Cancel => strings.overlay_cancel_grid(),
        }
    }

    /// The `name=` of an `overlay a11y action:` line.
    pub fn name(self) -> &'static str {
        use GridDirection::*;
        match self {
            A11yAction::Move(Left) => "move-left",
            A11yAction::Move(Right) => "move-right",
            A11yAction::Move(Up) => "move-up",
            A11yAction::Move(Down) => "move-down",
            A11yAction::Extend(Left) => "extend-left",
            A11yAction::Extend(Right) => "extend-right",
            A11yAction::Extend(Up) => "extend-up",
            A11yAction::Extend(Down) => "extend-down",
            A11yAction::Place => "place",
            A11yAction::Cancel => "cancel",
        }
    }
}

/// The platform's words for the overlay (`OverlayCopy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Words {
    Mac,
    Windows,
}

impl Words {
    pub fn current() -> Words {
        if cfg!(target_os = "windows") {
            Words::Windows
        } else {
            Words::Mac
        }
    }

    /// The key that places (`keyMacReturn`; Windows' Enter legend).
    fn place(self, strings: Strings) -> String {
        match self {
            Words::Mac => strings.key_mac_return(),
            Words::Windows => strings.key_enter(),
        }
    }

    /// What a target's numbers count (`overlayUnitPoints`, `overlayUnitPixels`).
    fn unit(self, strings: Strings) -> String {
        match self {
            Words::Mac => strings.overlay_unit_points(),
            Words::Windows => strings.overlay_unit_pixels(),
        }
    }
}

/// One of the grid's resident buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub action: A11yAction,
    pub label: String,
    /// Flutter's `enabled: action != null`: a disabled button has no action
    /// at all, only the disabled state.
    pub enabled: bool,
}

/// What an announcement says, as Orthant's overlay says it: the grid opening
/// (`OverlayCopy.opened`, overlay_main.dart:121-124), a selection change
/// (`moveSelection`'s `announce`), a placement (`_notePlacing`, :244, on every
/// commit, whatever made it) and any other dismissal (`hidden`, :184).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnounceKind {
    Open,
    Selection,
    Placing,
    Closed,
}

impl AnnounceKind {
    /// The `what=` of an `overlay announce:` line.
    pub fn name(self) -> &'static str {
        match self {
            AnnounceKind::Open => "open",
            AnnounceKind::Selection => "selection",
            AnnounceKind::Placing => "placing",
            AnnounceKind::Closed => "closed",
        }
    }
}

/// `overlayPlacingWindow`.
pub fn placing_text(strings: Strings) -> String {
    strings.overlay_placing_window()
}
/// `overlayGridClosed`.
pub fn closed_text(strings: Strings) -> String {
    strings.overlay_grid_closed()
}

/// `OverlayCopy.opened` (`overlayOpened`): spoken by the active panel when a
/// grid opens; an empty app name is `overlayCapturedWindow`.
pub fn opened_text(app: &str, (cols, rows): (u32, u32), words: Words, strings: Strings) -> String {
    let captured;
    let target = if app.is_empty() {
        captured = strings.overlay_captured_window();
        &captured
    } else {
        app
    };
    strings.overlay_opened(
        target,
        &strings.overlay_columns(cols),
        &strings.overlay_rows(rows),
        &words.place(strings),
    )
}

/// The last selection change to speak, as a live region: a new `seq` is a new
/// node, so the same words said twice are still announced twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveRegion {
    pub seq: u64,
    pub text: String,
}

/// What the active panel exposes: one labelled group with a value, a
/// selected state and a description (Flutter's hint), holding the buttons; and
/// beside it the chip's app name as text, as Flutter's `Text` widget is
/// (grid_overlay.dart:521-545; the chip's icon has no label).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridNode {
    pub label: String,
    pub value: String,
    pub selected: bool,
    pub description: String,
    pub buttons: Vec<Button>,
    pub live: Option<LiveRegion>,
    pub chip: String,
}

/// What a panel's tree is built from, besides its state.
#[derive(Clone, Copy, Debug)]
pub struct GridFacts<'a> {
    pub app: &'a str,
    pub grid: (u32, u32),
    pub words: Words,
    pub strings: Strings,
    /// Whether an assistive client has this panel's tree (GPUI's
    /// `is_a11y_active`): the tree is built only then, as Flutter builds
    /// semantics only once they are enabled.
    pub a11y_active: bool,
}

/// What `state`'s panel exposes, or None for an inactive panel, which exposes
/// nothing (`ExcludeSemantics(excluding: !widget.active)`, :441), and when no
/// assistive client has the tree. `target` is where the selection would
/// land, in global placement units; `spoken` the live region's announcement,
/// when that path is chosen.
pub fn grid_node(
    state: &PanelState,
    target: Option<WinRect>,
    facts: &GridFacts,
    spoken: Option<LiveRegion>,
) -> Option<GridNode> {
    if !state.active || !facts.a11y_active {
        return None;
    }
    let (grid, app, words) = (facts.grid, facts.app, facts.words);
    // `_effectiveBlock != null`: a hover counts, as a 1x1 block.
    let selected = state.block.is_some();
    let buttons = A11yAction::ALL
        .iter()
        .map(|&action| Button {
            action,
            label: action.label(facts.strings),
            enabled: match action {
                A11yAction::Place => selected,
                _ => true,
            },
        })
        .collect();
    Some(GridNode {
        label: grid_label(app, grid, facts.strings),
        value: selection_description(state.block, target, words, facts.strings),
        selected,
        description: grid_hint(words, facts.strings),
        buttons,
        live: spoken,
        chip: app.to_string(),
    })
}

/// `overlayGridLabel(app, overlayColumns(cols), overlayRows(rows))`.
pub fn grid_label(app: &str, (cols, rows): (u32, u32), strings: Strings) -> String {
    strings.overlay_grid_label(
        app,
        &strings.overlay_columns(cols),
        &strings.overlay_rows(rows),
    )
}

/// `overlayGridHint(place)`, the grid's accessibility hint.
pub fn grid_hint(words: Words, strings: Strings) -> String {
    strings.overlay_grid_hint(&words.place(strings))
}

/// `_selectionDescription` (:360): the rows and columns, then where the
/// window would land. Also what an announcement says.
pub fn selection_description(
    block: Option<CellBlock>,
    target: Option<WinRect>,
    words: Words,
    strings: Strings,
) -> String {
    let (Some(b), Some(t)) = (block, target) else {
        return strings.overlay_no_cells_selected();
    };
    let row = if b.r0 == b.r1 {
        strings.overlay_row_one(b.r0 + 1)
    } else {
        strings.overlay_row_range(b.r0 + 1, b.r1 + 1)
    };
    let col = if b.c0 == b.c1 {
        strings.overlay_column_one(b.c0 + 1)
    } else {
        strings.overlay_column_range(b.c0 + 1, b.c1 + 1)
    };
    strings.overlay_selection(
        &row,
        &col,
        &number(t.x),
        &number(t.y),
        &number(t.width),
        &number(t.height),
        &words.unit(strings),
    )
}

/// `NumberFormat('0.#')` as `intl` computes it: at most one decimal, whole
/// numbers bare, no grouping separator, the fraction rounded half away from
/// zero after splitting off the integer part, and "-0" said as 0.
pub fn number(v: f64) -> String {
    let negative = v < 0.0;
    let a = v.abs();
    let mut whole = a.floor();
    let mut tenths = ((a - whole) * 10.0).round();
    if tenths >= 10.0 {
        whole += 1.0;
        tenths -= 10.0;
    }
    let digits = if tenths == 0.0 {
        format!("{whole:.0}")
    } else {
        format!("{whole:.0}.{tenths:.0}")
    };
    if negative && digits != "0" {
        format!("-{digits}")
    } else {
        digits
    }
}

/// How a selection change is spoken, chosen by `ORTHANT_ANNOUNCE` at start-up: `live` (the default) through a live region in
/// AccessKit's tree, `native` through the platform's own announcement
/// (`NSAccessibilityAnnouncementRequestedNotification` on macOS,
/// `UiaRaiseNotificationEvent` on Windows), or `none`, a control that speaks
/// nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnnouncePath {
    #[default]
    Live,
    Native,
    Off,
}

impl AnnouncePath {
    pub const ENV: &'static str = "ORTHANT_ANNOUNCE";

    /// The variable's value: unset means `live`; anything else must be one of
    /// the three names.
    pub fn parse(value: Option<&str>) -> Result<AnnouncePath, String> {
        match value {
            None | Some("live") => Ok(AnnouncePath::Live),
            Some("native") => Ok(AnnouncePath::Native),
            Some("none") => Ok(AnnouncePath::Off),
            Some(other) => Err(format!(
                "{}={other:?}: must be live, native or none",
                AnnouncePath::ENV
            )),
        }
    }

    /// The `path=` of an `overlay announce:` line, and the `a11y: announce=` value.
    pub fn name(self) -> &'static str {
        match self {
            AnnouncePath::Live => "live",
            AnnouncePath::Native => "native",
            AnnouncePath::Off => "none",
        }
    }
}

static ANNOUNCE: OnceLock<AnnouncePath> = OnceLock::new();

/// Sets the run's path once, at start-up; a second call changes nothing.
pub fn set_announce_path(path: AnnouncePath) {
    let _ = ANNOUNCE.set(path);
}

/// The run's path: `live` until start-up sets one.
pub fn announce_path() -> AnnouncePath {
    ANNOUNCE.get().copied().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::Lang;
    use crate::session::{DisplayId, DisplayInfo, Session, SessionId};

    const ENGLISH: Strings = Strings {
        lang: Lang::En,
        app: "Orthant",
    };

    /// A 1440x900 display at the origin, Orthant's default 6 by 6 grid.
    fn session() -> Session {
        let d = DisplayInfo {
            id: DisplayId(1),
            frame: WinRect::new(0.0, 25.0, 1440.0, 875.0),
            scale: 1.0,
        };
        let e = DisplayInfo {
            id: DisplayId(2),
            frame: WinRect::new(1440.0, 0.0, 1920.0, 1080.0),
            scale: 1.0,
        };
        Session::new(SessionId(1), vec![d, e], DisplayId(1))
    }

    fn facts(s: &Session, words: Words, a11y_active: bool) -> GridFacts<'static> {
        GridFacts {
            app: "fixture-app",
            grid: s.grid(),
            words,
            strings: ENGLISH,
            a11y_active,
        }
    }

    fn node(s: &Session, d: u32, words: Words) -> Option<GridNode> {
        let state = s.panel(DisplayId(d)).unwrap();
        let target = s.target_of(DisplayId(d)).map(|c| c.rect);
        grid_node(&state, target, &facts(s, words, true), None)
    }

    #[test]
    fn the_group_is_labelled_described_and_unselected_at_first() {
        let n = node(&session(), 1, Words::Mac).expect("the active panel exposes the grid");
        assert_eq!(n.label, "Window grid for fixture-app, 6 columns, 6 rows");
        assert_eq!(n.value, "No cells selected.");
        assert!(!n.selected);
        assert_eq!(
            n.description,
            "Arrow keys move. Shift and arrow keys extend. Return places the window. Escape cancels."
        );
        assert_eq!(n.live, None);
    }

    #[test]
    fn ten_resident_buttons_in_orthants_order() {
        let n = node(&session(), 1, Words::Mac).unwrap();
        let labels: Vec<&str> = n.buttons.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Move left",
                "Move right",
                "Move up",
                "Move down",
                "Extend left",
                "Extend right",
                "Extend up",
                "Extend down",
                "Place window",
                "Cancel grid",
            ]
        );
        assert_eq!(
            n.buttons.iter().map(|b| b.action).collect::<Vec<_>>(),
            A11yAction::ALL
        );
    }

    #[test]
    fn place_is_disabled_until_something_is_selected() {
        let mut s = session();
        let enabled = |s: &Session| -> Vec<bool> {
            node(s, 1, Words::Mac)
                .unwrap()
                .buttons
                .iter()
                .map(|b| b.enabled)
                .collect()
        };
        assert_eq!(
            enabled(&s),
            [true, true, true, true, true, true, true, true, false, true]
        );
        assert!(s.move_selection(GridDirection::Right, false));
        assert_eq!(enabled(&s), [true; 10], "a selection enables Place");
        let n = node(&s, 1, Words::Mac).unwrap();
        assert!(n.selected);
    }

    #[test]
    fn the_value_names_rows_columns_and_the_target() {
        let mut s = session();
        assert!(s.move_selection(GridDirection::Right, false));
        let n = node(&s, 1, Words::Mac).unwrap();
        let b = s.panel(DisplayId(1)).unwrap().block.unwrap();
        let t = s.target_of(DisplayId(1)).unwrap().rect;
        let expected = format!(
            "Row {}, column {}. Target: x {}, y {}, width {}, height {} points.",
            b.r0 + 1,
            b.c0 + 1,
            number(t.x),
            number(t.y),
            number(t.width),
            number(t.height)
        );
        assert_eq!(n.value, expected);
        // A block spanning rows and columns says ranges.
        assert!(s.move_selection(GridDirection::Down, true));
        assert!(s.move_selection(GridDirection::Right, true));
        let v = node(&s, 1, Words::Mac).unwrap().value;
        assert!(
            v.starts_with("Rows ") && v.contains(" to ") && v.contains(", columns "),
            "{v}"
        );
    }

    #[test]
    fn the_exact_sentence_for_a_known_block() {
        let b = CellBlock {
            c0: 0,
            r0: 1,
            c1: 1,
            r1: 1,
        };
        let t = WinRect::new(0.0, 170.8333, 480.0, 145.8333);
        assert_eq!(
            selection_description(Some(b), Some(t), Words::Mac, ENGLISH),
            "Row 2, columns 1 to 2. Target: x 0, y 170.8, width 480, height 145.8 points."
        );
        assert_eq!(
            selection_description(
                Some(CellBlock {
                    c0: 2,
                    r0: 0,
                    c1: 2,
                    r1: 3
                }),
                Some(t),
                Words::Windows,
                ENGLISH
            ),
            "Rows 1 to 4, column 3. Target: x 0, y 170.8, width 480, height 145.8 pixels."
        );
        assert_eq!(
            selection_description(Some(b), None, Words::Mac, ENGLISH),
            "No cells selected."
        );
    }

    #[test]
    fn windows_says_enter_and_pixels() {
        let n = node(&session(), 1, Words::Windows).unwrap();
        assert_eq!(
            n.description,
            "Arrow keys move. Shift and arrow keys extend. Enter places the window. Escape cancels."
        );
    }

    #[test]
    fn nothing_is_exposed_on_an_inactive_panel() {
        let mut s = session();
        assert_eq!(
            node(&s, 2, Words::Mac),
            None,
            "display 2 is not under the pointer"
        );
        assert!(s.pointer_entered(DisplayId(2)));
        assert!(
            node(&s, 1, Words::Mac).is_none(),
            "the panel left behind exposes nothing"
        );
        assert!(node(&s, 2, Words::Mac).is_some());
    }

    #[test]
    fn a_live_region_carries_what_was_spoken() {
        let mut s = session();
        assert!(s.move_selection(GridDirection::Left, false));
        s.speak("first".into());
        s.speak("second".into());
        let (seq, text) = s.spoken().unwrap();
        assert_eq!(
            (seq, text.as_str()),
            (2, "second"),
            "each announcement is a new one"
        );
        let state = s.panel(DisplayId(1)).unwrap();
        let n = grid_node(
            &state,
            None,
            &facts(&s, Words::Mac, true),
            Some(LiveRegion { seq, text }),
        )
        .unwrap();
        assert_eq!(
            n.live,
            Some(LiveRegion {
                seq: 2,
                text: "second".into()
            })
        );
    }

    #[test]
    fn no_tree_without_an_assistive_client() {
        // Built only while GPUI reports an active client.
        let s = session();
        let state = s.panel(DisplayId(1)).unwrap();
        assert!(grid_node(&state, None, &facts(&s, Words::Mac, false), None).is_none());
        assert!(grid_node(&state, None, &facts(&s, Words::Mac, true), None).is_some());
    }

    #[test]
    fn the_chip_is_text_on_the_active_panel() {
        let n = node(&session(), 1, Words::Mac).unwrap();
        assert_eq!(n.chip.as_str(), "fixture-app");
        assert!(
            node(&session(), 2, Words::Mac).is_none(),
            "an inactive panel shows none"
        );
    }

    #[test]
    fn singular_columns_and_rows() {
        assert_eq!(
            grid_label("a", (1, 1), ENGLISH),
            "Window grid for a, 1 column, 1 row"
        );
        assert_eq!(
            grid_label("a", (6, 1), ENGLISH),
            "Window grid for a, 6 columns, 1 row"
        );
        assert_eq!(
            grid_label("a", (1, 4), ENGLISH),
            "Window grid for a, 1 column, 4 rows"
        );
    }

    #[test]
    fn orthants_other_sentences() {
        assert_eq!(
            opened_text("fixture-app", (6, 6), Words::Mac, ENGLISH),
            "Grid open for fixture-app. 6 columns, 6 rows. Arrow keys move, Shift and arrows extend, Return places, Escape cancels."
        );
        assert_eq!(
            opened_text("", (1, 1), Words::Windows, ENGLISH),
            "Grid open for the captured window. 1 column, 1 row. Arrow keys move, Shift and arrows extend, Enter places, Escape cancels."
        );
        assert_eq!(
            (
                placing_text(ENGLISH).as_str(),
                closed_text(ENGLISH).as_str()
            ),
            ("Placing window.", "Grid closed.")
        );
        assert_eq!(
            [
                AnnounceKind::Open,
                AnnounceKind::Selection,
                AnnounceKind::Placing,
                AnnounceKind::Closed
            ]
            .map(AnnounceKind::name),
            ["open", "selection", "placing", "closed"]
        );
    }

    #[test]
    fn seq_never_repeats_within_a_session() {
        // Fix round 2: a new seq is always a new node, a change of panel included.
        let mut s = session();
        s.speak("one".into());
        assert!(s.pointer_entered(DisplayId(2)));
        s.speak("two".into());
        assert_eq!(
            s.spoken(),
            Some((2, "two".to_string())),
            "seq 1 was the first panel's"
        );
    }

    #[test]
    fn a_change_of_panel_drops_the_old_sentence() {
        // Fix round 1, Part B Minor 1: `spoken` belongs to the panel that
        // spoke it; the newly active panel must not re-speak it.
        let mut s = session();
        assert!(s.move_selection(GridDirection::Right, false));
        s.speak("Row 1, column 1.".into());
        assert!(s.pointer_entered(DisplayId(2)));
        assert_eq!(s.spoken(), None, "the old panel's sentence went with it");
        s.speak("next".into());
        assert_eq!(s.spoken().map(|(_, t)| t), Some("next".to_string()));
    }

    #[test]
    fn numbers_read_as_orthant_formats_them() {
        assert_eq!(number(240.0), "240");
        assert_eq!(number(157.5), "157.5");
        assert_eq!(number(145.8333), "145.8");
        assert_eq!(
            number(146.25),
            "146.3",
            "intl rounds the tenths half away from zero"
        );
        assert_eq!(number(1279.96), "1280", "a carry into the whole part");
        assert_eq!(number(1280.0), "1280", "no grouping separator");
        assert_eq!(number(-0.04), "0", "never -0");
        assert_eq!(number(-2.5), "-2.5");
        assert_eq!(number(0.0), "0");
    }

    #[test]
    fn labels_and_names_are_distinct_and_have_no_em_dash() {
        let labels: std::collections::BTreeSet<String> =
            A11yAction::ALL.iter().map(|a| a.label(ENGLISH)).collect();
        let names: std::collections::BTreeSet<&str> =
            A11yAction::ALL.iter().map(|a| a.name()).collect();
        assert_eq!((labels.len(), names.len()), (10, 10));
        for s in labels
            .iter()
            .map(String::as_str)
            .chain(names.iter().copied())
        {
            assert!(!s.contains('\u{2014}'), "{s}");
        }
        assert!(!grid_hint(Words::Mac, ENGLISH).contains('\u{2014}'));
    }

    #[test]
    fn the_announce_path_is_live_unless_told() {
        assert_eq!(AnnouncePath::parse(None), Ok(AnnouncePath::Live));
        assert_eq!(AnnouncePath::parse(Some("live")), Ok(AnnouncePath::Live));
        assert_eq!(
            AnnouncePath::parse(Some("native")),
            Ok(AnnouncePath::Native)
        );
        assert_eq!(AnnouncePath::parse(Some("none")), Ok(AnnouncePath::Off));
        for bad in ["", "Live", "both", "native "] {
            assert!(
                AnnouncePath::parse(Some(bad)).is_err(),
                "{bad:?} was accepted"
            );
        }
        assert_eq!(
            [AnnouncePath::Live, AnnouncePath::Native, AnnouncePath::Off].map(AnnouncePath::name),
            ["live", "native", "none"]
        );
    }

    #[test]
    fn a_chinese_grid_has_no_english() {
        use crate::strings::testing::english_left;
        for lang in [Lang::ZhHans, Lang::ZhHant, Lang::ZhHantHk] {
            let strings = Strings {
                lang,
                app: "Orthant",
            };
            for words in [Words::Mac, Words::Windows] {
                let mut s = session();
                let facts = GridFacts {
                    strings,
                    ..facts(&s, words, true)
                };
                let mut texts = vec![
                    opened_text("fixture-app", s.grid(), words, strings),
                    opened_text("", s.grid(), words, strings),
                    placing_text(strings),
                    closed_text(strings),
                ];
                for (dir, extend) in [
                    (GridDirection::Right, false),
                    (GridDirection::Down, true),
                    (GridDirection::Right, true),
                ] {
                    let state = s.panel(DisplayId(1)).unwrap();
                    let n = grid_node(
                        &state,
                        s.target_of(DisplayId(1)).map(|c| c.rect),
                        &facts,
                        None,
                    )
                    .unwrap();
                    texts.extend([n.label, n.value, n.description, n.chip]);
                    texts.extend(n.buttons.into_iter().map(|b| b.label));
                    s.move_selection(dir, extend);
                }
                let state = s.panel(DisplayId(1)).unwrap();
                let n = grid_node(
                    &state,
                    s.target_of(DisplayId(1)).map(|c| c.rect),
                    &facts,
                    None,
                )
                .unwrap();
                texts.push(n.value);
                for text in texts {
                    assert!(
                        english_left(&text, "fixture-app").is_empty(),
                        "{lang:?} {words:?}: {text}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_grid_label_names_the_app_then_columns_and_rows_in_chinese() {
        let s = session();
        let state = s.panel(DisplayId(1)).unwrap();
        for (lang, expected) in [
            (Lang::ZhHans, "Google Chrome的窗口网格，6 列，6 行"),
            (Lang::ZhHant, "Google Chrome的視窗格線，6 欄，6 列"),
        ] {
            let facts = GridFacts {
                app: "Google Chrome",
                strings: Strings { lang, ..ENGLISH },
                ..facts(&s, Words::Mac, true)
            };
            let node = grid_node(&state, None, &facts, None).unwrap();
            assert_eq!(node.label, expected, "{lang:?}");
        }
    }

    #[test]
    fn the_commands_are_the_tables_one_per_direction() {
        let strings = Strings {
            lang: Lang::ZhHant,
            app: "Orthant",
        };
        let s = session();
        let state = s.panel(DisplayId(1)).unwrap();
        let n = grid_node(
            &state,
            None,
            &GridFacts {
                strings,
                ..facts(&s, Words::Mac, true)
            },
            None,
        )
        .unwrap();
        let directions = ["left", "right", "up", "down"];
        let expected: Vec<_> = directions
            .iter()
            .map(|d| strings.overlay_move(d))
            .chain(directions.iter().map(|d| strings.overlay_extend(d)))
            .chain([
                strings.overlay_place_window(),
                strings.overlay_cancel_grid(),
            ])
            .collect();
        assert_eq!(
            n.buttons.into_iter().map(|b| b.label).collect::<Vec<_>>(),
            expected
        );
    }
}

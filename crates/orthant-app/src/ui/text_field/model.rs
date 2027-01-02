use std::ops::Range;

use gpui::Keystroke;
use orthant_core::identity::PlatformKind;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unit {
    Character,
    Word,
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Edit {
    Move {
        unit: Unit,
        forward: bool,
        select: bool,
    },
    Delete {
        unit: Unit,
        forward: bool,
    },
    SelectAll,
    Swap,
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    Submit,
    Cancel,
}

pub(crate) fn command(platform: PlatformKind, key: &Keystroke) -> Option<Edit> {
    use Edit::*;
    use PlatformKind::*;
    use Unit::*;

    let m = key.modifiers;
    let mac = platform == Mac;
    let modifiers = (m.control, m.alt, m.platform);
    let plain = (false, false, false);
    let ctrl = (true, false, false);
    let alt = (false, true, false);
    let cmd = (false, false, true);
    let word = if mac { alt } else { ctrl };
    let primary = if mac { cmd } else { ctrl };

    let name = key.key.as_str();
    if m.function {
        return (mac && name == "enter" && modifiers == plain && !m.shift).then_some(Submit);
    }
    let forward = matches!(name, "right" | "down" | "end" | "f" | "e" | "n");
    let unit = match name {
        "left" | "right" if modifiers == plain => Some(Character),
        "left" | "right" if modifiers == word => Some(Word),
        "left" | "right" if mac && modifiers == cmd => Some(Line),
        "up" | "down" if modifiers == plain || (mac && (modifiers == alt || modifiers == cmd)) => {
            Some(Line)
        }
        "home" | "end" if platform == Windows && (modifiers == plain || modifiers == ctrl) => {
            Some(Line)
        }
        "b" | "f" if mac && modifiers == ctrl && !m.shift => Some(Character),
        "a" | "e" | "p" | "n" if mac && modifiers == ctrl && !m.shift => Some(Line),
        _ => None,
    };
    if let Some(unit) = unit {
        return Some(Move {
            unit,
            forward,
            select: m.shift,
        });
    }

    if modifiers == primary {
        match (name, m.shift) {
            ("x", false) => return Some(Cut),
            ("c", false) => return Some(Copy),
            ("v", false) => return Some(Paste),
            ("a", false) => return Some(SelectAll),
            ("z", false) => return Some(Undo),
            ("z", true) => return Some(Redo),
            ("y", false) if platform == Windows => return Some(Redo),
            _ => {}
        }
    }

    if platform == Windows {
        match name {
            "delete" if modifiers == plain && m.shift => return Some(Cut),
            "insert" if modifiers == plain && m.shift => return Some(Paste),
            "insert" if modifiers == ctrl && !m.shift => return Some(Copy),
            _ => {}
        }
    }

    if m.shift && !matches!(name, "backspace" | "delete") {
        return None;
    }
    let forward = matches!(name, "delete" | "d" | "k");
    let unit = match name {
        "backspace" | "delete" if modifiers == plain => Character,
        "backspace" | "delete" if modifiers == word => Word,
        "backspace" | "delete" if mac && modifiers == cmd => Line,
        "h" | "d" if mac && modifiers == ctrl => Character,
        "k" if mac && modifiers == ctrl => Line,
        "t" if mac && modifiers == ctrl => return Some(Swap),
        "enter" if modifiers == plain => return Some(Submit),
        "escape" if modifiers == plain => return Some(Cancel),
        _ => return None,
    };
    Some(Delete { unit, forward })
}

#[derive(Clone)]
struct State {
    text: String,
    anchor: usize,
    caret: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Typing,
    Backspace,
    DeleteForward,
}

struct Composition {
    // The inserted bytes may have joined a neighbouring grapheme. Keep the
    // exact range here so the input method replaces only its own text.
    range: Range<usize>,
    before: State,
}

pub(crate) struct FieldModel {
    state: State,
    composition: Option<Composition>,
    undo: Vec<State>,
    redo: Vec<State>,
    group: Option<Group>,
}

impl FieldModel {
    pub fn new(text: &str) -> Self {
        let text = single_line(text);
        let end = text.len();
        Self {
            state: State {
                text,
                anchor: end,
                caret: end,
            },
            composition: None,
            undo: Vec::new(),
            redo: Vec::new(),
            group: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.state.text
    }

    pub fn selection(&self) -> Range<usize> {
        ordered(self.state.anchor, self.state.caret)
    }

    pub fn caret(&self) -> usize {
        self.state.caret
    }

    pub fn composing(&self) -> Option<Range<usize>> {
        self.composition.as_ref().map(|c| {
            floor_boundary(self.text(), c.range.start)..ceil_boundary(self.text(), c.range.end)
        })
    }

    pub fn apply(&mut self, platform: PlatformKind, edit: &Edit) -> bool {
        use Edit::*;
        if matches!(edit, Copy | Cut | Paste | Submit | Cancel) {
            return false;
        }
        self.end_composition();
        match *edit {
            Move {
                unit,
                forward,
                select,
            } => {
                let range = self.selection();
                let target = if unit == Unit::Character && !select && !range.is_empty() {
                    if forward { range.end } else { range.start }
                } else {
                    self.step(platform, unit, forward)
                };
                let anchor = if select { self.state.anchor } else { target };
                self.select(anchor, target);
            }
            Delete { unit, forward } => {
                let selection = self.selection();
                let group = if selection.is_empty() && unit == Unit::Character {
                    Some(if forward {
                        Group::DeleteForward
                    } else {
                        Group::Backspace
                    })
                } else {
                    None
                };
                let range = if selection.is_empty() {
                    ordered(self.caret(), self.step(platform, unit, forward))
                } else {
                    selection
                };
                self.replace_edit(range, "", group);
            }
            SelectAll => self.select(0, self.text().len()),
            Swap => self.swap(),
            Undo => {
                self.group = None;
                if let Some(state) = self.undo.pop() {
                    self.redo.push(std::mem::replace(&mut self.state, state));
                }
            }
            Redo => {
                self.group = None;
                if let Some(state) = self.redo.pop() {
                    self.undo.push(std::mem::replace(&mut self.state, state));
                }
            }
            Copy | Cut | Paste | Submit | Cancel => return false,
        }
        true
    }

    pub fn select(&mut self, anchor: usize, caret: usize) {
        self.end_composition();
        self.group = None;
        self.set_selection(anchor, caret);
    }

    fn set_selection(&mut self, anchor: usize, caret: usize) {
        self.state.anchor = floor_boundary(self.text(), anchor);
        self.state.caret = floor_boundary(self.text(), caret);
    }

    pub fn select_word_at(&mut self, at: usize) {
        let at = floor_boundary(self.text(), at.min(self.text().len().saturating_sub(1)));
        let range = self
            .text()
            .split_word_bound_indices()
            .find(|(start, word)| at < start + word.len())
            .map(|(start, word)| {
                floor_boundary(self.text(), start)..ceil_boundary(self.text(), start + word.len())
            })
            .unwrap_or(0..0);
        self.select(range.start, range.end);
    }

    // An explicit replacement (including a paste) is its own undo step.
    pub fn insert(&mut self, range: Option<Range<usize>>, text: &str) {
        let text = single_line(text);
        let group = if range.is_none() && text.graphemes(true).count() == 1 {
            Some(Group::Typing)
        } else {
            None
        };
        let range = self.replacement_range(range);
        if self.composition.is_some() {
            self.replace(range, &text);
            self.end_composition();
        } else {
            self.replace_edit(range, &text, group);
        }
    }

    pub fn compose(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
    ) {
        let range = self.replacement_range(range);
        let before = self
            .composition
            .take()
            .map_or_else(|| self.state.clone(), |c| c.before);
        self.group = None;
        // Selection offsets are relative to the supplied marked text.
        let selected = selected.map(|r| {
            let offset = |at| single_line(&text[..floor_boundary(text, at)]).len();
            (offset(r.start), offset(r.end))
        });
        let text = single_line(text);
        let start = range.start;
        self.replace(range, &text);
        if let Some((anchor, caret)) = selected {
            self.set_selection(start + anchor, start + caret);
        }
        if text.is_empty() {
            self.record(before, None);
        } else {
            self.composition = Some(Composition {
                range: start..start + text.len(),
                before,
            });
        }
    }

    pub fn end_composition(&mut self) {
        if let Some(composition) = self.composition.take() {
            self.record(composition.before, None);
        }
    }

    pub fn to_utf16(&self, bytes: Range<usize>) -> Range<usize> {
        let offset = |at| {
            self.text()[..floor_boundary(self.text(), at)]
                .encode_utf16()
                .count()
        };
        ordered(offset(bytes.start), offset(bytes.end))
    }

    #[allow(clippy::wrong_self_convention)] // Offsets are relative to this field.
    pub fn from_utf16(&self, utf16: Range<usize>) -> Range<usize> {
        let offset = |at, round_up| {
            let mut units = 0;
            for (byte, grapheme) in self.text().grapheme_indices(true) {
                if units == at {
                    return byte;
                }
                units += grapheme.encode_utf16().count();
                if units > at {
                    return if round_up {
                        byte + grapheme.len()
                    } else {
                        byte
                    };
                }
            }
            self.text().len()
        };
        let range = ordered(utf16.start, utf16.end);
        offset(range.start, false)..offset(range.end, !range.is_empty())
    }

    fn replacement_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        if let Some(range) = range {
            let range = ordered(range.start, range.end);
            // An input method can return the visible mark or the exact bytes it supplied.
            if let Some(composition) = &self.composition
                && let Some(marked) = self.composing()
                && marked.start <= range.start
                && range.end <= marked.end
                && range.start <= composition.range.start
                && composition.range.end <= range.end
            {
                return composition.range.clone();
            }
            let start = floor_boundary(self.text(), range.start);
            let end = if range.is_empty() {
                start
            } else {
                ceil_boundary(self.text(), range.end)
            };
            start..end
        } else if let Some(composition) = &self.composition {
            composition.range.clone()
        } else {
            self.selection()
        }
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        let end = range.start + text.len();
        self.state.text.replace_range(range, text);
        let caret = ceil_boundary(self.text(), end);
        self.set_selection(caret, caret);
    }

    fn replace_edit(&mut self, range: Range<usize>, text: &str, group: Option<Group>) {
        let before = self.state.clone();
        self.replace(range, text);
        self.record(before, group);
    }

    fn record(&mut self, before: State, group: Option<Group>) {
        if self.text() != before.text {
            if group.is_none() || group != self.group {
                self.undo.push(before);
            }
            self.redo.clear();
            self.group = group;
        }
    }

    fn step(&self, platform: PlatformKind, unit: Unit, forward: bool) -> usize {
        let text = self.text();
        let caret = self.caret();
        match (unit, forward) {
            (Unit::Line, false) => 0,
            (Unit::Line, true) => text.len(),
            (Unit::Character, false) => floor_boundary(text, caret.saturating_sub(1)),
            (Unit::Character, true) => text
                .grapheme_indices(true)
                .map(|(at, _)| at)
                .find(|&at| at > caret)
                .unwrap_or(text.len()),
            (Unit::Word, false) => text
                .unicode_word_indices()
                .map(|(start, _)| floor_boundary(text, start))
                .take_while(|&start| start < caret)
                .last()
                .unwrap_or(0),
            (Unit::Word, true) => text
                .unicode_word_indices()
                .map(|(start, word)| {
                    if platform == PlatformKind::Mac {
                        ceil_boundary(text, start + word.len())
                    } else {
                        floor_boundary(text, start)
                    }
                })
                .find(|&at| at > caret)
                .unwrap_or(text.len()),
        }
    }

    fn swap(&mut self) {
        if !self.selection().is_empty() {
            return;
        }
        let end = self.step(PlatformKind::Mac, Unit::Character, true);
        let middle = floor_boundary(self.text(), end.saturating_sub(1));
        let start = floor_boundary(self.text(), middle.saturating_sub(1));
        if start < middle && middle < end {
            let swapped = format!(
                "{}{}",
                &self.text()[middle..end],
                &self.text()[start..middle]
            );
            self.replace_edit(start..end, &swapped, None);
        }
    }
}

fn ordered(a: usize, b: usize) -> Range<usize> {
    a.min(b)..a.max(b)
}

fn floor_boundary(text: &str, at: usize) -> usize {
    if at >= text.len() {
        return text.len();
    }
    text.grapheme_indices(true)
        .map(|(byte, _)| byte)
        .take_while(|&byte| byte <= at)
        .last()
        .unwrap_or(0)
}

fn ceil_boundary(text: &str, at: usize) -> usize {
    text.grapheme_indices(true)
        .map(|(byte, _)| byte)
        .find(|&byte| byte >= at)
        .unwrap_or(text.len())
}

fn single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;
    use unicode_segmentation::UnicodeSegmentation;

    use Edit::*;
    use PlatformKind::*;
    use Unit::*;

    fn movement(unit: Unit, forward: bool, select: bool) -> Edit {
        Move {
            unit,
            forward,
            select,
        }
    }

    fn deletion(unit: Unit, forward: bool) -> Edit {
        Delete { unit, forward }
    }

    #[test]
    fn every_key_does_its_job() {
        let common = [
            ("left", movement(Character, false, false)),
            ("right", movement(Character, true, false)),
            ("up", movement(Line, false, false)),
            ("down", movement(Line, true, false)),
            ("shift-left", movement(Character, false, true)),
            ("shift-right", movement(Character, true, true)),
            ("shift-up", movement(Line, false, true)),
            ("shift-down", movement(Line, true, true)),
            ("backspace", deletion(Character, false)),
            ("shift-backspace", deletion(Character, false)),
            ("delete", deletion(Character, true)),
            ("enter", Submit),
            ("escape", Cancel),
        ];
        let mac = [
            ("ctrl-b", movement(Character, false, false)),
            ("ctrl-f", movement(Character, true, false)),
            ("alt-left", movement(Word, false, false)),
            ("alt-right", movement(Word, true, false)),
            ("cmd-left", movement(Line, false, false)),
            ("cmd-right", movement(Line, true, false)),
            ("alt-up", movement(Line, false, false)),
            ("alt-down", movement(Line, true, false)),
            ("cmd-up", movement(Line, false, false)),
            ("cmd-down", movement(Line, true, false)),
            ("ctrl-a", movement(Line, false, false)),
            ("ctrl-e", movement(Line, true, false)),
            ("ctrl-p", movement(Line, false, false)),
            ("ctrl-n", movement(Line, true, false)),
            ("shift-alt-left", movement(Word, false, true)),
            ("shift-alt-right", movement(Word, true, true)),
            ("shift-cmd-left", movement(Line, false, true)),
            ("shift-cmd-right", movement(Line, true, true)),
            ("shift-alt-up", movement(Line, false, true)),
            ("shift-alt-down", movement(Line, true, true)),
            ("shift-cmd-up", movement(Line, false, true)),
            ("shift-cmd-down", movement(Line, true, true)),
            ("ctrl-h", deletion(Character, false)),
            ("alt-backspace", deletion(Word, false)),
            ("cmd-backspace", deletion(Line, false)),
            ("ctrl-d", deletion(Character, true)),
            ("alt-delete", deletion(Word, true)),
            ("cmd-delete", deletion(Line, true)),
            ("ctrl-k", deletion(Line, true)),
            ("shift-alt-backspace", deletion(Word, false)),
            ("shift-cmd-backspace", deletion(Line, false)),
            ("shift-delete", deletion(Character, true)),
            ("shift-alt-delete", deletion(Word, true)),
            ("shift-cmd-delete", deletion(Line, true)),
            ("cmd-x", Cut),
            ("cmd-c", Copy),
            ("cmd-v", Paste),
            ("cmd-a", SelectAll),
            ("cmd-z", Undo),
            ("shift-cmd-z", Redo),
            ("ctrl-t", Swap),
            ("fn-enter", Submit),
        ];
        let windows = [
            ("ctrl-left", movement(Word, false, false)),
            ("ctrl-right", movement(Word, true, false)),
            ("home", movement(Line, false, false)),
            ("end", movement(Line, true, false)),
            ("ctrl-home", movement(Line, false, false)),
            ("ctrl-end", movement(Line, true, false)),
            ("shift-ctrl-left", movement(Word, false, true)),
            ("shift-ctrl-right", movement(Word, true, true)),
            ("shift-home", movement(Line, false, true)),
            ("shift-end", movement(Line, true, true)),
            ("shift-ctrl-home", movement(Line, false, true)),
            ("shift-ctrl-end", movement(Line, true, true)),
            ("ctrl-backspace", deletion(Word, false)),
            ("ctrl-delete", deletion(Word, true)),
            ("shift-ctrl-backspace", deletion(Word, false)),
            ("shift-ctrl-delete", deletion(Word, true)),
            ("ctrl-x", Cut),
            ("ctrl-c", Copy),
            ("ctrl-v", Paste),
            ("shift-delete", Cut),
            ("ctrl-insert", Copy),
            ("shift-insert", Paste),
            ("ctrl-a", SelectAll),
            ("ctrl-z", Undo),
            ("ctrl-y", Redo),
            ("ctrl-shift-z", Redo),
        ];

        for (platform, table) in [(Mac, mac.as_slice()), (Windows, windows.as_slice())] {
            let expected: Vec<_> = common
                .iter()
                .chain(table)
                .map(|(key, edit)| (Keystroke::parse(key).unwrap(), *edit))
                .collect();
            for (key, edit) in &expected {
                assert_eq!(command(platform, key), Some(*edit), "{platform:?}: {key:?}");
            }
            // All modifier combinations, including those reserved for ordinary text input.
            let keys = [
                "left",
                "right",
                "up",
                "down",
                "home",
                "end",
                "backspace",
                "delete",
                "insert",
                "enter",
                "escape",
                "space",
                "tab",
                "pageup",
                "pagedown",
                "f1",
                "a",
                "b",
                "c",
                "d",
                "e",
                "f",
                "g",
                "h",
                "i",
                "j",
                "k",
                "l",
                "m",
                "n",
                "o",
                "p",
                "q",
                "r",
                "s",
                "t",
                "u",
                "v",
                "w",
                "x",
                "y",
                "z",
                "0",
                "1",
                ",",
                "-",
                "é",
                "设",
            ];
            for key in keys {
                for mask in 0..32 {
                    let stroke = Keystroke {
                        key: key.to_owned(),
                        modifiers: Modifiers {
                            control: mask & 1 != 0,
                            alt: mask & 2 != 0,
                            shift: mask & 4 != 0,
                            platform: mask & 8 != 0,
                            function: mask & 16 != 0,
                        },
                        key_char: None,
                    };
                    let edit = expected
                        .iter()
                        .find(|(key, _)| key.key == stroke.key && key.modifiers == stroke.modifiers)
                        .map(|(_, edit)| *edit);
                    assert_eq!(command(platform, &stroke), edit, "{platform:?}: {stroke:?}");
                }
            }
        }
    }

    #[test]
    fn a_visible_character_moves_and_deletes_whole() {
        for platform in [Mac, Windows] {
            for character in ["e\u{301}", "👨‍👩‍👧", "🇨🇦"] {
                let mut field = FieldModel::new(&format!("a{character}b"));
                field.select(1, 1);
                assert!(field.apply(platform, &movement(Character, true, false)));
                assert_eq!(field.caret(), 1 + character.len());
                field.apply(platform, &deletion(Character, false));
                assert_eq!(field.text(), "ab");
                assert_eq!(field.selection(), 1..1);
                field.apply(platform, &Undo);
                field.select(1, 1);
                field.apply(platform, &deletion(Character, true));
                assert_eq!(field.text(), "ab");
            }
        }
    }

    #[test]
    fn words_are_split_as_in_1_2_0() {
        for parts in [
            &["设", "置", "窗", "口"][..],
            &["左", "上", " ", "1", "/", "4"],
            &["Editor's", " ", "window"],
            &["Left", " ", "¾", ",", " ", "two", "-", "thirds"],
        ] {
            let text = parts.concat();
            let mut field = FieldModel::new(&text);
            let mut start = 0;
            for part in parts {
                let end = start + part.len();
                for at in start..end {
                    field.select_word_at(at);
                    assert_eq!(field.selection(), start..end, "{text:?}: {at}");
                }
                start = end;
            }
            field.select_word_at(text.len());
            assert_eq!(
                field.selection(),
                text.len() - parts.last().unwrap().len()..text.len()
            );
        }
    }

    #[test]
    fn word_steps_follow_the_system() {
        for (platform, first_stop) in [(Mac, 4), (Windows, 5)] {
            let mut field = FieldModel::new("Left half");
            field.select(0, 0);
            field.apply(platform, &movement(Word, true, false));
            assert_eq!(field.caret(), first_stop);
            field.apply(platform, &movement(Word, true, false));
            assert_eq!(field.caret(), 9);
            field.apply(platform, &movement(Word, false, false));
            assert_eq!(field.caret(), 5);
            field.apply(platform, &movement(Word, false, false));
            assert_eq!(field.caret(), 0);
        }
    }

    #[test]
    fn arrows_collapse_a_selection() {
        for platform in [Mac, Windows] {
            let mut field = FieldModel::new("Left half");
            for (anchor, caret) in [(2, 7), (7, 2)] {
                field.select(anchor, caret);
                field.apply(platform, &movement(Character, false, false));
                assert_eq!(field.selection(), 2..2);
                field.select(anchor, caret);
                field.apply(platform, &movement(Character, true, false));
                assert_eq!(field.selection(), 7..7);
            }
            field.apply(platform, &movement(Character, false, true));
            assert_eq!(field.selection(), 6..7);
            assert_eq!(field.caret(), 6);
            field.apply(platform, &movement(Character, true, true));
            assert_eq!(field.selection(), 7..7);
            field.apply(platform, &movement(Line, false, true));
            assert_eq!(field.selection(), 0..7);
        }
    }

    #[test]
    fn undo_goes_back_in_sensible_steps() {
        let mut field = FieldModel::new("");
        for letter in ["L", "e", "f", "t"] {
            field.insert(None, letter);
        }
        assert_eq!(field.text(), "Left");
        field.insert(Some(4..4), " half");
        for _ in 0..2 {
            field.apply(Mac, &deletion(Character, false));
        }
        assert_eq!(field.text(), "Left ha");
        field.compose(None, "zuo", None);
        field.compose(None, "左", None);
        field.end_composition();
        assert_eq!(field.text(), "Left ha左");
        for expected in ["Left ha", "Left half", "Left", ""] {
            field.apply(Mac, &Undo);
            assert_eq!(field.text(), expected);
        }
        for expected in ["Left", "Left half", "Left ha", "Left ha左"] {
            field.apply(Mac, &Redo);
            assert_eq!(field.text(), expected);
        }
        field.apply(Mac, &Undo);
        field.insert(None, "x");
        field.apply(Mac, &Redo);
        assert_eq!(field.text(), "Left hax");

        let mut field = FieldModel::new("Left half");
        field.apply(Mac, &SelectAll);
        for letter in ["R", "i", "g", "h", "t"] {
            field.insert(None, letter);
        }
        assert_eq!(field.text(), "Right");
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "Left half");
        assert_eq!(field.selection(), 0..9);
        field.apply(Mac, &Redo);
        assert_eq!(field.text(), "Right");
        assert_eq!(field.selection(), 5..5);
    }

    #[test]
    fn a_composition_replaces_only_itself() {
        let mut field = FieldModel::new("Left ");
        field.select(5, 5);
        field.compose(None, "zuo", Some(1..2));
        assert_eq!(field.text(), "Left zuo");
        assert_eq!(field.composing(), Some(5..8));
        assert_eq!(field.selection(), 6..7);
        field.compose(None, "左", None);
        assert_eq!(field.text(), "Left 左");
        assert_eq!(field.composing(), Some(5..8));
        assert_eq!(field.selection(), 8..8);
        assert!(!field.apply(Mac, &Cancel));
        assert_eq!(field.text(), "Left 左");
        field.end_composition();
        assert_eq!(field.composing(), None);
        field.insert(None, "!");
        assert_eq!(field.text(), "Left 左!");
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "Left 左");
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "Left ");

        field.compose(None, "zuo", None);
        field.insert(None, "左");
        assert_eq!(field.text(), "Left 左");
        assert_eq!(field.composing(), None);
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "Left ");

        // A marked combining character can join the preceding grapheme.
        let mut field = FieldModel::new("e");
        field.select(1, 1);
        field.compose(None, "\u{301}", None);
        assert_eq!(field.composing(), Some(0..3));
        field.insert(None, "\u{300}");
        assert_eq!(field.text(), "e\u{300}");
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "e");

        field.compose(None, "zuo", None);
        field.compose(None, "", None);
        assert_eq!(field.text(), "e");
        assert_eq!(field.composing(), None);
    }

    #[test]
    fn a_nonempty_replacement_covers_whole_characters() {
        let mut field = FieldModel::new("a👍b");
        field.insert(Some(2..4), "x");
        assert_eq!(field.text(), "axb");

        let mut field = FieldModel::new("ae\u{301}b");
        field.compose(Some(2..3), "x", None);
        assert_eq!(field.text(), "axb");
        assert_eq!(field.composing(), Some(1..2));

        let mut field = FieldModel::new("a👍b");
        field.insert(Some(2..2), "x");
        assert_eq!(field.text(), "ax👍b");

        let mut field = FieldModel::new("a👍b");
        let (start, end) = (4, 2);
        field.insert(Some(start..end), "x");
        assert_eq!(field.text(), "axb");
    }

    #[test]
    fn utf16_replacements_cover_whole_characters() {
        let mut field = FieldModel::new("a👍b");
        assert_eq!(field.from_utf16(1..2), 1..5);
        assert_eq!(field.from_utf16(2..2), 1..1);
        let (start, end) = (2, 1);
        assert_eq!(field.from_utf16(start..end), 1..5);
        field.insert(Some(field.from_utf16(1..2)), "x");
        assert_eq!(field.text(), "axb");

        let mut field = FieldModel::new("ae\u{301}b");
        assert_eq!(field.from_utf16(2..3), 1..4);
        field.compose(Some(field.from_utf16(2..3)), "x", None);
        assert_eq!(field.text(), "axb");
    }

    #[test]
    fn explicit_composition_range_preserves_neighbouring_text() {
        for range in [0..3, 1..3] {
            let mut field = FieldModel::new("e");
            field.compose(None, "\u{301}", None);
            assert_eq!(field.composing(), Some(0..3));
            field.compose(Some(range), "\u{300}", None);
            assert_eq!(field.text(), "e\u{300}");
            assert_eq!(field.composing(), Some(0..3));
            field.insert(field.composing(), "\u{301}");
            assert_eq!(field.text(), "e\u{301}");
            assert_eq!(field.composing(), None);
            field.apply(Mac, &Undo);
            assert_eq!(field.text(), "e");
        }
    }

    #[test]
    fn explicit_utf16_composition_range_preserves_neighbouring_text() {
        for units in [0..2, 1..2] {
            let mut field = FieldModel::new("e");
            field.compose(None, "\u{301}", None);
            let range = field.from_utf16(units);
            field.insert(Some(range), "\u{300}");
            assert_eq!(field.text(), "e\u{300}");
            assert_eq!(field.composing(), None);
            field.apply(Mac, &Undo);
            assert_eq!(field.text(), "e");
        }
    }

    #[test]
    fn cancelling_a_composition_over_a_selection_leaves_it_deleted() {
        let mut field = FieldModel::new("Left half");
        field.select(5, 9);
        field.compose(None, "zuo", None);
        assert_eq!(field.text(), "Left zuo");
        assert_eq!(field.composing(), Some(5..8));
        field.compose(field.composing(), "", None);
        assert_eq!(field.text(), "Left ");
        assert_eq!(field.composing(), None);
        assert_eq!(field.selection(), 5..5);
        field.apply(Mac, &Undo);
        assert_eq!(field.text(), "Left half");
        assert_eq!(field.selection(), 5..9);
    }

    #[test]
    fn pasted_line_breaks_become_spaces() {
        let mut field = FieldModel::new("");
        field.insert(None, "a\r\nb\nc");
        assert_eq!(field.text(), "a b c");
        field.apply(Mac, &SelectAll);
        field.insert(None, "a\rb");
        assert_eq!(field.text(), "a b");
    }

    #[test]
    fn utf16_and_bytes_agree() {
        let text = "a👍设é";
        let field = FieldModel::new(text);
        for (byte, utf16) in [(0, 0), (1, 1), (5, 3), (8, 4), (10, 5)] {
            assert_eq!(field.to_utf16(byte..byte), utf16..utf16);
            assert_eq!(field.from_utf16(utf16..utf16), byte..byte);
        }
        assert_eq!(field.from_utf16(2..usize::MAX), 1..text.len());
        assert_eq!(field.to_utf16(2..usize::MAX), 1..5);

        let text = "a👍设e\u{301}👨‍👩‍👧🇨🇦";
        let boundaries: Vec<_> = text
            .grapheme_indices(true)
            .map(|(at, _)| at)
            .chain([text.len()])
            .collect();
        for start in (0..=text.len() + 1).chain([usize::MAX]) {
            for end in (0..=text.len() + 1).chain([usize::MAX]) {
                let mut field = FieldModel::new(text);
                let expected = |at| *boundaries.iter().rfind(|&&b| b <= at).unwrap();
                field.select(start, end);
                assert_eq!(field.caret(), expected(end));
                assert_eq!(
                    field.selection(),
                    expected(start.min(end))..expected(start.max(end))
                );
                let bytes = field.from_utf16(field.to_utf16(start..end));
                assert_eq!(bytes, field.selection());
                let bytes = field.from_utf16(start..end);
                assert!(boundaries.contains(&bytes.start));
                assert!(boundaries.contains(&bytes.end));
                assert!(bytes.start <= bytes.end);
                field.select_word_at(start);
                assert!(boundaries.contains(&field.selection().start));
                assert!(boundaries.contains(&field.selection().end));
                field.insert(Some(start..end), "中");
                assert!(
                    field
                        .text()
                        .grapheme_indices(true)
                        .map(|(at, _)| at)
                        .chain([field.text().len()])
                        .any(|at| at == field.caret())
                );
                let mut field = FieldModel::new(text);
                field.compose(Some(start..end), "中", Some(end..start));
                assert!(
                    field
                        .text()
                        .grapheme_indices(true)
                        .map(|(at, _)| at)
                        .chain([field.text().len()])
                        .any(|at| at == field.caret())
                );
                field.insert(None, "字");
                assert!(
                    field
                        .text()
                        .grapheme_indices(true)
                        .map(|(at, _)| at)
                        .chain([field.text().len()])
                        .any(|at| at == field.caret())
                );
            }
        }
    }

    #[test]
    fn edits_use_the_selection_and_swap_whole_characters() {
        let mut field = FieldModel::new("a🇨🇦b");
        field.apply(Mac, &SelectAll);
        assert_eq!(field.selection(), 0..field.text().len());
        field.insert(None, "abc");
        field.select(1, 2);
        field.apply(Mac, &deletion(Line, true));
        assert_eq!(field.text(), "ac");
        field.insert(None, "🇨🇦");
        field.apply(Mac, &Swap);
        assert_eq!(field.text(), "ac🇨🇦");
        field.apply(Mac, &Swap);
        assert_eq!(field.text(), "a🇨🇦c");
        for edit in [Copy, Cut, Paste, Submit, Cancel] {
            assert!(!field.apply(Mac, &edit));
        }
    }
}

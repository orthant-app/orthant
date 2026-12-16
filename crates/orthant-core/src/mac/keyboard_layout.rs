//! Normalize translated macOS labels without changing the registered position.

use std::collections::HashMap;

use crate::chord::hid_from_mac_keycode;

/// Keypad translations look like ordinary digits and operators. Keep their
/// dedicated labels instead.
pub const KEYPAD_CARBON_CODES: &[u16] = &[
    65, 67, 69, 71, 75, 76, 78, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91, 92, 95,
];

/// Normalize a label consisting of one scalar that Rust displays unescaped.
pub fn display_label(translated: &str) -> Option<String> {
    display_label_with(translated, is_one_scalar, is_unescaped)
}

/// Normalize a label using the platform's grapheme and Unicode category
/// checks. The printable predicate must reject control, format, private-use,
/// unassigned and separator scalars, and allow combining marks. Rust strings
/// already exclude surrogates.
pub fn display_label_with(
    translated: &str,
    is_one_character: impl Fn(&str) -> bool,
    is_printable_scalar: impl Fn(char) -> bool,
) -> Option<String> {
    if !is_one_character(translated) || !translated.chars().all(is_printable_scalar) {
        return None;
    }
    let upper = translated.to_uppercase();
    Some(if is_one_character(&upper) {
        upper
    } else {
        translated.to_owned()
    })
}

fn is_one_scalar(text: &str) -> bool {
    text.chars().count() == 1
}

fn is_unescaped(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_graphic();
    }
    c.escape_debug().eq(std::iter::once(c))
}

/// Map translated Carbon codes to the physical keys used by shortcut labels.
pub fn map_carbon_labels(
    translated: impl IntoIterator<Item = (u16, impl AsRef<str>)>,
) -> HashMap<u64, String> {
    map_carbon_labels_with(translated, is_one_scalar, is_unescaped)
}

/// Map Carbon codes with the checks described by [display_label_with].
pub fn map_carbon_labels_with(
    translated: impl IntoIterator<Item = (u16, impl AsRef<str>)>,
    is_one_character: impl Fn(&str) -> bool,
    is_printable_scalar: impl Fn(char) -> bool,
) -> HashMap<u64, String> {
    translated
        .into_iter()
        .filter_map(|(code, text)| {
            if KEYPAD_CARBON_CODES.contains(&code) {
                return None;
            }
            let physical = hid_from_mac_keycode(code)?;
            let label = display_label_with(text.as_ref(), &is_one_character, &is_printable_scalar)?;
            Some((u64::from(physical), label))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uppercases_one_visible_character_without_expanding_it() {
        for (input, expected) in [("a", "A"), ("1", "1"), ("ö", "Ö"), ("ß", "ß")] {
            assert_eq!(display_label(input).as_deref(), Some(expected), "{input:?}");
        }
    }

    #[test]
    fn native_character_count_preserves_composed_labels() {
        // The native keyboard adapter supplies Swift-equivalent grapheme counts.
        fn one_character(s: &str) -> bool {
            s.chars().count() == 1 || matches!(s, "e\u{301}" | "E\u{301}" | "a\u{200D}" | "🇨🇦")
        }

        let printable = |c| c == '\u{301}' || is_unescaped(c);
        assert_eq!(
            display_label_with("e\u{301}", one_character, printable).as_deref(),
            Some("E\u{301}")
        );
        assert_eq!(
            display_label_with("🇨🇦", one_character, printable).as_deref(),
            Some("🇨🇦")
        );
        assert_eq!(
            display_label_with("ß", one_character, printable).as_deref(),
            Some("ß")
        );
        assert_eq!(
            display_label_with("a\u{200D}", one_character, printable),
            None
        );
        assert_eq!(
            map_carbon_labels_with([(0, "e\u{301}")], one_character, printable),
            HashMap::from([(0x0007_0004, "E\u{301}".to_owned())])
        );
    }

    #[test]
    fn rejects_non_printing_scalars_and_multiple_characters() {
        for input in [
            "",
            "ab",
            "e\u{301}x",
            "\t",
            "\u{85}",
            "\u{200D}",
            "\u{FEFF}",
            "\u{F700}",
            "\u{F0000}",
            "\u{0378}",
            "\u{10FFFF}",
            " ",
            "\u{00A0}",
            "\u{2028}",
            "\u{2029}",
            "a\u{200D}",
        ] {
            assert_eq!(display_label(input), None, "{input:?}");
        }
    }

    #[test]
    fn maps_only_bindable_printable_non_keypad_positions() {
        let keypad = [
            65, 67, 69, 71, 75, 76, 78, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91, 92, 95,
        ];
        assert_eq!(KEYPAD_CARBON_CODES, &keypad);
        let labels = map_carbon_labels(keypad.map(|code| (code, "1")).into_iter().chain([
            (0, "q"),
            (31, "r"),
            (36, "\r"),
            (49, " "),
            (53, "e"),
            (128, "z"),
        ]));
        assert_eq!(
            labels,
            HashMap::from([(0x0007_0004, "Q".to_owned()), (0x0007_0012, "R".to_owned())])
        );
    }
}

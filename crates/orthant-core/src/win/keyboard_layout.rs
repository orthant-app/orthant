//! Normalize MapVirtualKeyEx character results for shortcut display.

use std::collections::HashMap;

use crate::chord::windows_key_of;

/// Key the layout's printable labels by Windows shortcut key id. The low word
/// contains the character even when the high bit marks a dead key.
pub fn map_windows_labels(
    translated: impl IntoIterator<Item = (u16, u32)>,
) -> HashMap<u64, String> {
    translated
        .into_iter()
        .filter_map(|(vk, mapped)| {
            let key = windows_key_of(vk)?;
            let c = char::from_u32(mapped & 0xFFFF)?;
            // Dart's trim also treats a byte-order mark as whitespace.
            if matches!(c, '\0' | '\u{FEFF}') || c.is_whitespace() {
                return None;
            }
            Some((key, c.to_uppercase().collect()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_dead_key_flags_and_maps_oem_aliases_to_their_windows_ids() {
        let labels = map_windows_labels([
            (0xBA, u32::from('é')),
            (0xC0, 0x8000_0000 | u32::from('^')),
            (0xC1, u32::from('/')),
            (0xC2, u32::from(',')),
            (0xDE, u32::from('ß')),
            (0xE1, u32::from('¤')),
            (0xE2, u32::from('<')),
            (0xDB, 0x8000_0000),
            (0xDC, 0),
            (0xDD, u32::from(' ')),
            (0xBB, 0xD800),
            (0xBC, 0xFEFF),
            (0xFF, u32::from('?')),
        ]);
        assert_eq!(
            labels,
            HashMap::from([
                (0x3B, "É".to_owned()),
                (0x60, "^".to_owned()),
                (0xC1, "/".to_owned()),
                (0xC2, ",".to_owned()),
                (0x22, "SS".to_owned()),
                (0xE1, "¤".to_owned()),
                (0xE2, "<".to_owned()),
            ])
        );
    }
}

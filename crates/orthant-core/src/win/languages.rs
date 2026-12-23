/// Read the Windows multi-string, keeping its preference order.
pub fn parse_preferred(units: &[u16]) -> Vec<String> {
    units
        .split(|unit| *unit == 0)
        .take_while(|name| !name.is_empty())
        .filter_map(|name| preferred_name(&String::from_utf16_lossy(name)))
        .collect()
}

fn preferred_name(name: &str) -> Option<String> {
    // Match the old embedder's handling of private use and extra subtags.
    let parts: Vec<_> = name.split('-').take_while(|part| *part != "x").collect();
    let language = parts.first().filter(|part| !part.is_empty())?;
    match parts.len() {
        2 | 3 => Some(
            parts
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-"),
        ),
        _ => Some((*language).to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::languages::{Lang, parse_language_tag, resolve};

    fn read(text: &str) -> Vec<String> {
        parse_preferred(&text.encode_utf16().collect::<Vec<_>>())
    }

    #[test]
    fn multi_string_keeps_order_and_stops_at_the_empty_entry() {
        assert_eq!(
            read("zh-TW\0zh-Hant\0en-US\0\0"),
            ["zh-TW", "zh-Hant", "en-US"]
        );
        assert_eq!(read("en-US\0\0"), ["en-US"]);
        for input in ["", "\0\0", "\0"] {
            assert!(read(input).is_empty());
        }
        assert_eq!(read("en-US\0\0zh-CN\0\0"), ["en-US"]);
        assert_eq!(read("zh-CN\0en-US"), ["zh-CN", "en-US"]);
    }

    #[test]
    fn language_names_are_split_as_the_embedder_does() {
        for (name, language, script, region) in [
            ("zh-TW", "zh", None, Some("TW")),
            ("zh-CN", "zh", None, Some("CN")),
            ("zh-HK", "zh", None, Some("HK")),
            ("zh-Hant-TW", "zh", Some("Hant"), Some("TW")),
            ("zh-Hans-CN", "zh", Some("Hans"), Some("CN")),
            ("sr-Latn-RS", "sr", Some("Latn"), Some("RS")),
            ("zh-Hant", "zh", Some("Hant"), None),
            ("zh-Hans", "zh", Some("Hans"), None),
            ("en-US", "en", None, Some("US")),
            ("es-419", "es", None, Some("419")),
            ("en", "en", None, None),
            ("fil", "fil", None, None),
            ("en-US-x-foo", "en", None, Some("US")),
            ("zh-Hant-x-private", "zh", Some("Hant"), None),
            ("de-DE-1996-u", "de", None, None),
        ] {
            let names = read(name);
            assert_eq!(names.len(), 1, "{name}");
            let tag = parse_language_tag(&names[0]).unwrap();
            assert_eq!(tag.language, language, "{name}");
            assert_eq!(tag.script.as_deref(), script, "{name}");
            assert_eq!(tag.region.as_deref(), region, "{name}");
        }
        for name in ["", "x-foo", "-US"] {
            assert!(read(name).is_empty(), "{name}");
        }
        assert_eq!(read("zh-TW\0x-foo\0en-US\0\0"), ["zh-TW", "en-US"]);
    }

    #[test]
    fn windows_names_resolve_in_order() {
        use Lang::*;
        for (input, expected) in [
            ("zh-TW\0en-US\0\0", ZhHant),
            ("zh-CN\0en-US\0\0", ZhHans),
            ("zh-Hant-TW\0\0", ZhHant),
            ("zh-HK\0zh-Hant\0en-US\0\0", ZhHantHk),
            ("en-US\0\0", En),
            ("ja-JP\0en-US\0zh-TW\0\0", En),
        ] {
            assert_eq!(resolve(&read(input), None), expected, "{input:?}");
        }
    }
}

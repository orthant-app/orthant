#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    ZhHans,
    ZhHant,
    ZhHantHk,
}

impl Lang {
    pub const ALL: [Self; 4] = [Self::En, Self::ZhHans, Self::ZhHant, Self::ZhHantHk];

    pub fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhHans => "zh-Hans",
            Self::ZhHant => "zh-Hant",
            Self::ZhHantHk => "zh-Hant-HK",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageTag {
    pub language: String,
    pub script: Option<String>,
    pub region: Option<String>,
}

pub fn parse_language_tag(tag: &str) -> Option<LanguageTag> {
    let mut parts = tag.split(['-', '_']).peekable();
    let language = parts.next()?;
    if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let script = if parts
        .peek()
        .is_some_and(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        let mut script = parts.next()?.to_ascii_lowercase();
        script[..1].make_ascii_uppercase();
        Some(script)
    } else {
        None
    };
    let region = if parts.peek().is_some_and(|s| {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic()))
            || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
    }) {
        Some(parts.next()?.to_ascii_uppercase())
    } else {
        None
    };
    if !parts.all(|s| (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())) {
        return None;
    }
    Some(LanguageTag {
        language: language.to_ascii_lowercase(),
        script,
        region,
    })
}

fn normalize(mut tag: LanguageTag) -> LanguageTag {
    if tag.language == "zh" && tag.script.is_none() {
        let script = match tag.region.as_deref() {
            Some("TW" | "HK" | "MO") => "Hant",
            _ => "Hans",
        };
        tag.script = Some(script.into());
    }
    tag
}

fn covers(have: &LanguageTag, want: &LanguageTag) -> bool {
    let have = normalize(have.clone());
    let want = normalize(want.clone());
    have.language == want.language && (have.script.is_none() || have.script == want.script)
}

fn best_match<'a>(wanted: &LanguageTag, supported: &'a [LanguageTag]) -> Option<&'a LanguageTag> {
    let mut matches = supported.iter().filter(|have| covers(have, wanted));
    if wanted.region.is_some()
        && let Some(exact) = matches.clone().find(|have| have.region == wanted.region)
    {
        return Some(exact);
    }
    matches
        .clone()
        .find(|have| have.region.is_none())
        .or_else(|| matches.next())
}

fn with_system_region<'a>(
    chosen: &LanguageTag,
    preferred: &[LanguageTag],
    supported: &'a [LanguageTag],
) -> Option<&'a LanguageTag> {
    // Only the first preferred language that the choice covers can supply a region.
    let first = preferred.iter().find(|want| covers(chosen, want))?;
    let region = first.region.as_ref()?;
    let variant = best_match(first, supported)?;
    let group = normalize(chosen.clone());
    let normalized = normalize(variant.clone());
    (normalized.region.as_ref() == Some(region)
        && normalized.language == group.language
        && normalized.script == group.script)
        .then_some(variant)
}

fn resolve_from<'a>(
    preferred: &[String],
    choice: Option<&str>,
    supported: &'a [LanguageTag],
    fallback: &'a LanguageTag,
) -> &'a LanguageTag {
    let preferred: Vec<_> = preferred
        .iter()
        .filter_map(|tag| parse_language_tag(tag))
        .collect();
    if let Some(parsed) = choice.and_then(parse_language_tag)
        && let Some(chosen) = best_match(&parsed, supported)
    {
        if parsed.region.is_some() {
            return chosen;
        }
        return with_system_region(chosen, &preferred, supported).unwrap_or(chosen);
    }
    preferred
        .iter()
        .find_map(|want| best_match(want, supported))
        .unwrap_or(fallback)
}

fn options_for(supported: &[LanguageTag]) -> Vec<&LanguageTag> {
    let mut groups: Vec<&LanguageTag> = Vec::new();
    for tag in supported {
        let normalized = normalize(tag.clone());
        if let Some(group) = groups.iter_mut().find(|have| {
            let have = normalize((**have).clone());
            have.language == normalized.language && have.script == normalized.script
        }) {
            if group.region.is_some() && tag.region.is_none() {
                *group = tag;
            }
        } else {
            groups.push(tag);
        }
    }
    groups.sort_by_key(|tag| tag.language != "en");
    groups
}

fn option_tag_for<'a>(
    choice: Option<&str>,
    options: &[&'a LanguageTag],
) -> Option<&'a LanguageTag> {
    let wanted = parse_language_tag(choice?)?;
    options.iter().copied().find(|have| covers(have, &wanted))
}

pub fn resolve(preferred: &[String], choice: Option<&str>) -> Lang {
    let supported = Lang::ALL.map(|lang| parse_language_tag(lang.tag()).unwrap());
    let selected = resolve_from(preferred, choice, &supported, &supported[0]);
    Lang::ALL[supported.iter().position(|tag| tag == selected).unwrap()]
}

pub const OPTIONS: [Lang; 3] = [Lang::En, Lang::ZhHans, Lang::ZhHant];

pub fn option_for(choice: Option<&str>) -> Option<Lang> {
    let supported = Lang::ALL.map(|lang| parse_language_tag(lang.tag()).unwrap());
    let options = options_for(&supported);
    let selected = option_tag_for(choice, &options)?;
    Lang::ALL
        .into_iter()
        .zip(&supported)
        .find_map(|(lang, tag)| (tag == selected).then_some(lang))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(tag: &str) -> LanguageTag {
        parse_language_tag(tag).unwrap_or_else(|| LanguageTag {
            language: "und".into(),
            script: None,
            region: None,
        })
    }

    fn prefs(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).into()).collect()
    }

    #[test]
    fn supported_languages_are_exactly_the_four() {
        assert_eq!(
            Lang::ALL.map(Lang::tag),
            ["en", "zh-Hans", "zh-Hant", "zh-Hant-HK"]
        );
        assert_eq!(
            Lang::ALL.map(|lang| p(lang.tag()).language),
            ["en", "zh", "zh", "zh"]
        );
    }

    #[test]
    fn parses_language_script_region_and_case() {
        let tag = LanguageTag {
            language: "zh".into(),
            script: Some("Hant".into()),
            region: Some("TW".into()),
        };
        for input in [
            "zh-Hant-TW",
            "zh_Hant_TW",
            "ZH-hant-tw",
            "zh-Hant-TW-x-private",
        ] {
            assert_eq!(parse_language_tag(input), Some(tag.clone()), "{input}");
        }
        assert_eq!(p("zh-Hant").script.as_deref(), Some("Hant"));
        assert_eq!(p("zh-HK").script, None);
        assert_eq!(p("zh-HK").region.as_deref(), Some("HK"));
        assert_eq!(p("es-419").region.as_deref(), Some("419"));
        assert_eq!(p("EN").language, "en");
        assert_eq!(p("zh").language, "zh");
    }

    #[test]
    fn junk_matches_nothing() {
        for junk in [
            "",
            "!!",
            " ",
            "-",
            "_",
            "--",
            "zh-",
            "-zh",
            "zh--Hant",
            "zh-!!",
            "12",
            "x",
            "zh-Hant-TW-!!",
            "中文",
        ] {
            assert_eq!(parse_language_tag(junk), None, "{junk}");
            assert_eq!(resolve(&[], Some(junk)), Lang::En, "{junk}");
        }
        assert_eq!(resolve(&prefs(&["zh-TW"]), Some("!!")), Lang::ZhHant);
    }

    #[test]
    fn normalizes_chinese_without_overriding_explicit_scripts() {
        for (tag, script) in [
            ("zh-TW", "Hant"),
            ("zh-HK", "Hant"),
            ("zh-MO", "Hant"),
            ("zh-CN", "Hans"),
            ("zh-SG", "Hans"),
            ("zh", "Hans"),
        ] {
            let parsed = p(tag);
            let normalized = normalize(parsed.clone());
            assert_eq!(normalized.script.as_deref(), Some(script), "{tag}");
            assert_eq!(normalized.region, parsed.region);
        }
        for tag in [
            "zh-Hans-HK",
            "zh-Hant-CN",
            "zh-Latn",
            "en",
            "en-US",
            "ja-JP",
            "fr",
            "pt-BR",
            "zh-Hant",
            "zh-Hant-HK",
        ] {
            assert_eq!(normalize(p(tag)), p(tag), "{tag}");
        }
        assert_eq!(normalize(p("zh")), p("zh-Hans"));
    }

    #[test]
    fn system_preferences_resolve_in_order() {
        use Lang::*;
        let cases: &[(&[&str], Lang)] = &[
            (&[], En),
            (&["en-US"], En),
            (&["en-GB", "zh-CN"], En),
            (&["zh-Hans-CN"], ZhHans),
            (&["zh-CN"], ZhHans),
            (&["zh"], ZhHans),
            (&["zh-SG"], ZhHans),
            (&["zh-Hant-TW"], ZhHant),
            (&["zh-TW"], ZhHant),
            (&["zh-MO"], ZhHant),
            (&["zh-Hant-MO"], ZhHant),
            (&["zh-Hant"], ZhHant),
            (&["zh-Hant-HK"], ZhHantHk),
            (&["zh-HK"], ZhHantHk),
            (&["zh-Hans-HK"], ZhHans),
            (&["ja-JP", "en-US", "zh-TW"], En),
            (&["ja-JP", "zh-TW"], ZhHant),
            (&["fr-FR"], En),
            (&["zh-Latn"], En),
        ];
        for (tags, expected) in cases {
            assert_eq!(resolve(&prefs(tags), None), *expected, "{tags:?}");
        }
    }

    #[test]
    fn fallback_and_scriptless_supported_language() {
        let supported = [
            LanguageTag {
                language: "en".into(),
                script: None,
                region: None,
            },
            LanguageTag {
                language: "zh".into(),
                script: None,
                region: None,
            },
        ];
        assert_eq!(
            resolve_from(&prefs(&["en-Latn"]), None, &supported, &supported[1]),
            &supported[0]
        );
        assert_eq!(
            resolve_from(&prefs(&["fr-FR"]), None, &supported, &supported[1]),
            &supported[1]
        );
        assert_eq!(
            resolve_from(&prefs(&["zh-CN"]), None, &supported, &supported[0]),
            &supported[1]
        );
    }

    #[test]
    fn explicit_choices_and_the_regional_fold() {
        use Lang::*;
        let cases: &[(&str, &[&str], Lang)] = &[
            ("en", &["zh-TW"], En),
            ("zh-Hant", &["en-US"], ZhHant),
            ("zh-Hans", &["en-US", "zh-TW"], ZhHans),
            ("zh-Hant-HK", &["en-US"], ZhHantHk),
            ("zh-HK", &["en-US"], ZhHantHk),
            ("zh-Hant", &["en-US", "zh-Hant-HK"], ZhHantHk),
            ("zh-Hant", &["zh-HK"], ZhHantHk),
            ("zh-Hant", &["zh-TW", "zh-HK"], ZhHant),
            ("zh-Hant", &["zh-HK", "zh-TW"], ZhHantHk),
            ("zh-Hant", &["zh-CN", "en-US", "zh-HK"], ZhHantHk),
            ("zh-Hant", &["zh-Hant", "zh-HK"], ZhHant),
            ("zh-Hans", &["zh-HK"], ZhHans),
            ("zh-Hans", &["zh-Hant-HK"], ZhHans),
            ("zh-Hant", &["zh-TW"], ZhHant),
            ("en", &["en-GB"], En),
            ("zh-Hant-TW", &["zh-HK"], ZhHant),
            ("ja", &["zh-TW"], ZhHant),
            ("ja", &[], En),
            ("", &["zh-TW"], ZhHant),
            ("!!", &["zh-TW"], ZhHant),
            ("!!", &["ja-JP", "en-US", "zh-TW"], En),
            ("zh-CN", &["en-US"], ZhHans),
            ("zh-TW", &["en-US"], ZhHant),
            ("en-GB", &["zh-TW"], En),
        ];
        for (choice, tags, expected) in cases {
            assert_eq!(
                resolve(&prefs(tags), Some(choice)),
                *expected,
                "{choice}, {tags:?}"
            );
        }
    }

    #[test]
    fn the_fold_never_crosses_languages() {
        let supported = [
            LanguageTag {
                language: "en".into(),
                script: None,
                region: None,
            },
            LanguageTag {
                language: "de".into(),
                script: None,
                region: None,
            },
            LanguageTag {
                language: "de".into(),
                script: None,
                region: Some("AT".into()),
            },
            LanguageTag {
                language: "en".into(),
                script: None,
                region: Some("GB".into()),
            },
        ];
        assert_eq!(
            resolve_from(&prefs(&["de-AT"]), Some("en"), &supported, &supported[0]),
            &supported[0]
        );
        assert_eq!(
            resolve_from(
                &prefs(&["de-AT", "en-GB"]),
                Some("en"),
                &supported,
                &supported[0]
            ),
            &supported[3]
        );
    }

    #[test]
    fn picker_groups_and_prefers_the_regionless_name() {
        let supported = [p("zh"), p("zh-Hant-HK"), p("zh-Hant"), p("en")];
        assert_eq!(
            options_for(&supported),
            vec![&supported[3], &supported[0], &supported[2]]
        );
        assert_eq!(OPTIONS.map(Lang::tag), ["en", "zh-Hans", "zh-Hant"]);
        let names = OPTIONS.map(|lang| {
            crate::strings::Strings {
                lang,
                app: "Orthant",
            }
            .language_native_name()
        });
        assert_eq!(names, ["English", "简体中文", "繁體中文"]);
    }

    #[test]
    fn stored_choices_belong_to_their_option() {
        use Lang::*;
        for (choice, expected) in [
            ("zh-Hant-HK", ZhHant),
            ("zh-TW", ZhHant),
            ("zh-Hant", ZhHant),
            ("zh-CN", ZhHans),
            ("zh-Hans", ZhHans),
            ("zh", ZhHans),
            ("en-GB", En),
            ("en", En),
        ] {
            assert_eq!(option_for(Some(choice)), Some(expected), "{choice}");
        }
        for choice in [None, Some("ja"), Some(""), Some("!!"), Some("zh-Latn")] {
            assert_eq!(option_for(choice), None);
        }
    }

    #[test]
    fn a_next_language_needs_no_resolver_change() {
        let supported = [p("en"), p("ja"), p("zh"), p("zh-Hant"), p("zh-Hant-HK")];
        let options = options_for(&supported);
        assert_eq!(
            options,
            vec![&supported[0], &supported[1], &supported[2], &supported[3]]
        );
        for (tags, choice, expected) in [
            (vec!["ja-JP"], None, 1),
            (vec!["ja-JP", "en-US", "zh-TW"], None, 1),
            (vec!["en-US"], Some("ja"), 1),
            (vec!["zh-HK"], None, 4),
            (vec!["fr-FR"], None, 0),
        ] {
            assert_eq!(
                resolve_from(&prefs(&tags), choice, &supported, &supported[0]),
                &supported[expected]
            );
        }
        assert_eq!(option_tag_for(Some("ja-JP"), &options), Some(&supported[1]));
    }
}

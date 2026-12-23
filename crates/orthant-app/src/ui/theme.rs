use gpui::{App, Global, Hsla, Rgba};
use orthant_core::{identity::PlatformKind, languages::Lang};

/// How a focused control is outlined (`FocusRingStyle`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusRingStyle {
    /// macOS: the accent at half strength, 3 pt wide, just outside the control.
    Halo,
    /// Windows (WinUI's focus visual): a 2 px outer stroke in `focus_outer`
    /// and a 1 px inner one in `focus_inner`.
    DoubleStroke,
}

/// `PlatformTokens`, colours as `0xAARRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformTokens {
    pub window_background: u32,
    pub content_background: u32,
    pub row_highlight: u32,
    pub separator: u32,
    pub label_primary: u32,
    pub label_secondary: u32,
    pub label_tertiary: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub link: u32,
    pub keycap_fill: u32,
    pub keycap_border: u32,
    pub keycap_shadow: u32,
    pub glyph_outline: u32,
    pub warning: u32,
    pub focus_ring: FocusRingStyle,
    pub focus_outer: u32,
    pub focus_inner: u32,
    pub keycap_family: &'static str,
}

/// The OS's accent (`AccentColors`): a fill for each appearance and, on
/// Windows, WinUI's link shades.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentColors {
    pub light: u32,
    pub dark: u32,
    pub link_light: Option<u32>,
    pub link_dark: Option<u32>,
}

/// `PlatformTokens.macLight`.
pub const MAC_LIGHT: PlatformTokens = PlatformTokens {
    window_background: 0xFFECECEE,
    content_background: 0xFFFFFFFF,
    row_highlight: 0x0A000000,
    separator: 0x14000000,
    label_primary: 0xE6000000,
    label_secondary: 0x8C000000,
    label_tertiary: 0x59000000,
    accent: 0xFF007AFF,
    on_accent: 0xFFFFFFFF,
    link: 0xFF0068DA,
    keycap_fill: 0xFFFDFDFD,
    keycap_border: 0x24000000,
    keycap_shadow: 0x14000000,
    glyph_outline: 0x40000000,
    warning: 0xFFC93400,
    focus_ring: FocusRingStyle::Halo,
    focus_outer: 0x00000000,
    focus_inner: 0x00000000,
    keycap_family: "Menlo",
};

/// `PlatformTokens.macDark`.
pub const MAC_DARK: PlatformTokens = PlatformTokens {
    window_background: 0xFF1E1E1F,
    content_background: 0xFF2C2C2E,
    row_highlight: 0x14FFFFFF,
    separator: 0x1AFFFFFF,
    label_primary: 0xE6FFFFFF,
    label_secondary: 0x8CFFFFFF,
    label_tertiary: 0x59FFFFFF,
    accent: 0xFF0A84FF,
    on_accent: 0xFFFFFFFF,
    link: 0xFF419CFF,
    keycap_fill: 0xFF3A3A3C,
    keycap_border: 0x33FFFFFF,
    keycap_shadow: 0x33000000,
    glyph_outline: 0x59FFFFFF,
    warning: 0xFFFF9F0A,
    focus_ring: FocusRingStyle::Halo,
    focus_outer: 0x00000000,
    focus_inner: 0x00000000,
    keycap_family: "Menlo",
};

/// `PlatformTokens.windowsLight`: macOS's palette with Windows' own accent
/// (the default blue's shades), what it draws on it, its links, its focus
/// ring (WinUI's `FocusStrokeColorOuter` and `...Inner`) and its UI font for
/// the keycaps.
pub const WINDOWS_LIGHT: PlatformTokens = PlatformTokens {
    accent: 0xFF0067C0,
    on_accent: 0xFFFFFFFF,
    link: 0xFF003E92,
    focus_ring: FocusRingStyle::DoubleStroke,
    focus_outer: 0xE4000000,
    focus_inner: 0xB3FFFFFF,
    keycap_family: "Segoe UI",
    ..MAC_LIGHT
};

/// `PlatformTokens.windowsDark`.
pub const WINDOWS_DARK: PlatformTokens = PlatformTokens {
    accent: 0xFF4CC2FF,
    on_accent: 0xFF000000,
    link: 0xFF99EBFF,
    focus_ring: FocusRingStyle::DoubleStroke,
    focus_outer: 0xFFFFFFFF,
    focus_inner: 0xB3000000,
    keycap_family: "Segoe UI",
    ..MAC_DARK
};

/// The base tokens, without the user's accent.
pub fn tokens(windows: bool, dark: bool) -> PlatformTokens {
    match (windows, dark) {
        (false, false) => MAC_LIGHT,
        (false, true) => MAC_DARK,
        (true, false) => WINDOWS_LIGHT,
        (true, true) => WINDOWS_DARK,
    }
}

/// `PlatformTokens.of`: the tokens in an appearance with the user's accent
/// when the OS gave one. A link follows the accent on Windows (WinUI's link
/// shade, made readable on the window and on a card) and never on macOS.
pub fn of(windows: bool, dark: bool, accent: Option<AccentColors>) -> PlatformTokens {
    let base = tokens(windows, dark);
    let Some(accent) = accent else { return base };
    let shade = if dark { accent.dark } else { accent.light };
    if !windows {
        return PlatformTokens {
            accent: shade,
            ..base
        };
    }
    let link = if dark {
        accent.link_dark
    } else {
        accent.link_light
    }
    .unwrap_or(shade);
    PlatformTokens {
        accent: shade,
        link: readable(link, &[base.window_background, base.content_background]),
        ..base
    }
}

/// Flutter's `Color.computeLuminance` (WCAG relative luminance).
pub fn luminance(argb: u32) -> f64 {
    let lin = |shift: u32| {
        let c = ((argb >> shift) & 0xFF) as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(16) + 0.7152 * lin(8) + 0.0722 * lin(0)
}

/// The contrast ratio of two colours (`_readable`'s `ratio`).
pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    if x > y {
        (x + 0.05) / (y + 0.05)
    } else {
        (y + 0.05) / (x + 0.05)
    }
}

/// `Color.lerp` on 8-bit channels, rounded.
fn lerp(a: u32, b: u32, t: f64) -> u32 {
    let mut out = 0;
    for shift in [24, 16, 8, 0] {
        let (x, y) = (((a >> shift) & 0xFF) as f64, ((b >> shift) & 0xFF) as f64);
        out |= ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << shift;
    }
    out
}

/// `_readable`: `color`, or as little darker (lighter on dark grounds) as
/// reads at 4.5:1 on every one of `grounds`, in fiftieths of the way.
pub fn readable(color: u32, grounds: &[u32]) -> u32 {
    let reads = |c: u32| grounds.iter().all(|g| contrast(c, *g) >= 4.5);
    let towards = if luminance(grounds[0]) > 0.5 {
        0xFF000000
    } else {
        0xFFFFFFFF
    };
    let mut c = color;
    let mut step = 1;
    while step <= 50 && !reads(c) {
        c = lerp(color, towards, step as f64 / 50.0);
        step += 1;
    }
    c
}

/// A token as GPUI's colour.
pub fn color(argb: u32) -> Hsla {
    let channel = |shift: u32| ((argb >> shift) & 0xFF) as f32 / 255.0;
    Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: channel(24),
    }
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)] // Used when the native appearance reader arrives.
pub(crate) struct Appearance {
    pub dark: bool,
    pub accent: Option<AccentColors>,
    pub text_scale: f32,
    pub reduce_motion: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Theme {
    pub tokens: PlatformTokens,
    pub platform: PlatformKind,
    pub dark: bool,
    pub lang: Lang,
    pub text_scale: f32,
    pub reduce_motion: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            tokens: tokens(PlatformKind::current() == PlatformKind::Windows, false),
            platform: PlatformKind::current(),
            dark: false,
            lang: Lang::En,
            text_scale: 1.0,
            reduce_motion: false,
        }
    }
}
impl Global for Theme {}
impl Theme {
    pub fn get(cx: &App) -> &Theme {
        cx.global::<Theme>()
    }
    #[allow(dead_code)] // Used by the native appearance reader.
    pub fn set_appearance(cx: &mut App, a: Appearance) {
        let previous = cx.try_global::<Theme>().copied().unwrap_or_default();
        let next = Self {
            tokens: of(previous.platform == PlatformKind::Windows, a.dark, a.accent),
            dark: a.dark,
            text_scale: a.text_scale,
            reduce_motion: a.reduce_motion,
            ..previous
        };
        Self::set(cx, next);
    }
    #[allow(dead_code)] // Used by the language picker.
    pub fn set_language(cx: &mut App, lang: Lang) {
        let previous = cx.try_global::<Theme>().copied().unwrap_or_default();
        Self::set(cx, Self { lang, ..previous });
    }

    fn set(cx: &mut App, theme: Theme) {
        if cx.try_global::<Theme>() != Some(&theme) {
            cx.set_global(theme);
            cx.refresh_windows();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;
    use gpui::{Context, Empty, IntoElement, Render, Window};
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn color_reads_argb() {
        let c: Rgba = color(0x80FF0000).into();
        assert!(
            (c.r - 1.0).abs() < 1e-6 && c.g == 0.0 && c.b == 0.0,
            "{c:?}"
        );
        assert!((c.a - 128.0 / 255.0).abs() < 1e-6, "{c:?}");
    }

    fn accent_from_palette(palette: &str) -> AccentColors {
        let colors: Vec<_> = palette
            .split_whitespace()
            .map(|hex| 0xFF000000 | u32::from_str_radix(hex, 16).unwrap())
            .collect();
        AccentColors {
            light: colors[4],
            dark: colors[1],
            link_light: Some(colors[5]),
            link_dark: Some(colors[0]),
        }
    }
    /// Every value is Orthant's, read from its source,
    /// the Windows variants' `copyWith` included.
    #[test]
    fn the_tokens_are_orthants() {
        let dart =
            include_str!("../../../../lib/settings/platform_theme.dart").replace("\r\n", "\n");
        let block = |start: &str| -> String {
            let at = dart.find(start).expect(start);
            dart[at..].split(");").next().unwrap().to_string()
        };
        let colours = |t: &PlatformTokens| {
            [
                ("windowBackground", t.window_background),
                ("contentBackground", t.content_background),
                ("rowHighlight", t.row_highlight),
                ("separator", t.separator),
                ("labelPrimary", t.label_primary),
                ("labelSecondary", t.label_secondary),
                ("labelTertiary", t.label_tertiary),
                ("accent", t.accent),
                ("onAccent", t.on_accent),
                ("link", t.link),
                ("keycapFill", t.keycap_fill),
                ("keycapBorder", t.keycap_border),
                ("keycapShadow", t.keycap_shadow),
                ("glyphOutline", t.glyph_outline),
                ("warning", t.warning),
                ("focusOuter", t.focus_outer),
                ("focusInner", t.focus_inner),
            ]
        };
        let ring = |s: FocusRingStyle| match s {
            FocusRingStyle::Halo => "FocusRingStyle.halo",
            FocusRingStyle::DoubleStroke => "FocusRingStyle.doubleStroke",
        };
        for (name, t) in [("macLight", MAC_LIGHT), ("macDark", MAC_DARK)] {
            let b = block(&format!("static const {name} = PlatformTokens("));
            for (field, v) in colours(&t) {
                assert!(
                    b.contains(&format!("{field}: Color(0x{v:08X})")),
                    "{name}.{field} is not 0x{v:08X}"
                );
            }
            assert!(
                b.contains(&format!("focusRing: {},", ring(t.focus_ring))),
                "{name}.focusRing"
            );
            assert!(
                b.contains(&format!("keycapFamily: '{}'", t.keycap_family)),
                "{name}.keycapFamily"
            );
        }
        for (name, t, base) in [
            ("windowsLight", WINDOWS_LIGHT, MAC_LIGHT),
            ("windowsDark", WINDOWS_DARK, MAC_DARK),
        ] {
            let b = block(&format!("static final {name} = "));
            // A field the block names is that value; one it leaves out is
            // macOS's.
            for ((field, v), (_, from)) in colours(&t).into_iter().zip(colours(&base)) {
                if b.contains(&format!("\n    {field}:")) {
                    assert!(
                        b.contains(&format!("{field}: const Color(0x{v:08X})")),
                        "{name}.{field} is not 0x{v:08X}"
                    );
                } else {
                    assert_eq!(v, from, "{name} keeps macOS's {field}");
                }
            }
            assert!(
                b.contains(&format!("focusRing: {},", ring(t.focus_ring))),
                "{name}.focusRing"
            );
            assert!(
                b.contains(&format!("keycapFamily: '{}'", t.keycap_family)),
                "{name}.keycapFamily"
            );
        }
        // Every Dart token is represented. The constructor's
        // `required this.` fields are the 17 colours checked above, the ring
        // style and the keycap family.
        let ctor = dart
            .split("const PlatformTokens({")
            .nth(1)
            .and_then(|t| t.split("});").next())
            .expect("the constructor");
        assert_eq!(
            ctor.matches("required this.").count(),
            colours(&MAC_LIGHT).len() + 2,
            "PlatformTokens has an unported field"
        );
    }

    /// `platform_theme_test.dart`: macOS's link never follows the accent;
    /// Windows' is WinUI's link shade, one past the fill.
    #[test]
    fn a_link_follows_the_accent_on_windows_only() {
        let purple = AccentColors {
            light: 0xFF953D96,
            dark: 0xFFA550A7,
            link_light: Some(0xFF5B0C6D),
            link_dark: Some(0xFFEFACF2),
        };
        assert_eq!(of(false, false, Some(purple)).link, 0xFF0068DA);
        assert_eq!(of(false, true, Some(purple)).link, 0xFF419CFF);
        assert_eq!(of(false, true, Some(purple)).accent, 0xFFA550A7);
        assert_eq!(
            of(true, false, Some(purple)),
            PlatformTokens {
                accent: 0xFF953D96,
                link: 0xFF5B0C6D,
                ..WINDOWS_LIGHT
            }
        );
        assert_eq!(
            of(true, true, Some(purple)),
            PlatformTokens {
                accent: 0xFFA550A7,
                link: 0xFFEFACF2,
                ..WINDOWS_DARK
            }
        );
        assert_eq!(of(true, false, None), WINDOWS_LIGHT);
    }

    /// `platform_theme_test.dart`: yellow gold's #9B5D00 reads 4.495:1 on
    /// #ECECEE, so it is darkened just past the line; a fill with no link
    /// shade is made readable the same way.
    #[test]
    fn a_link_that_does_not_read_is_moved_only_as_far_as_it_must() {
        let blue = accent_from_palette("99EBFF 4CC2FF 0091F8 0078D4 0067C0 003E92 001A68 F7630C");
        assert_eq!(of(true, false, Some(blue)).link, 0xFF003E92);
        let gold = accent_from_palette("FFE845 FFD52A FFC20D FFB900 E19D00 9B5D00 5C2100 00B294");
        let t = of(true, false, Some(gold));
        assert_ne!(t.link, 0xFF9B5D00);
        assert!(
            contrast(t.link, t.window_background) >= 4.5,
            "{:08X}",
            t.link
        );
        assert!(
            contrast(t.link, t.window_background) < 4.7,
            "no further than needed: {:08X}",
            t.link
        );
        let fill_only = AccentColors {
            light: 0xFF953D96,
            dark: 0xFFA550A7,
            link_light: None,
            link_dark: None,
        };
        let d = of(true, true, Some(fill_only));
        assert_eq!(d.accent, 0xFFA550A7);
        assert!(
            contrast(d.link, d.content_background) >= 4.5,
            "{:08X}",
            d.link
        );
    }

    #[test]
    fn every_windows_link_reads_on_both_surfaces_and_mac_links_on_cards() {
        for palette in [
            "99EBFF 4CC2FF 0091F8 0078D4 0067C0 003E92 001A68 F7630C",
            "FB9D8B F46762 EF2733 E81123 D20E1E 9E0912 6F0306 69797E",
            "FFE845 FFD52A FFC20D FFB900 E19D00 9B5D00 5C2100 00B294",
            "89F1A5 3AE872 14AE4C 10893E 0E7835 08521F 032E0B 00B7C3",
            "EFACF2 D95BE6 AB1DBE 881798 7B148B 5B0C6D 3F0451 BF0077",
            "E7E5E4 BDB9B8 8E8988 7A7574 696363 403B3A 1B1515 EA005E",
        ] {
            for windows in [false, true] {
                for dark in [false, true] {
                    for accent in [None, Some(accent_from_palette(palette))] {
                        let t = of(windows, dark, accent);
                        for ground in [t.window_background, t.content_background] {
                            // The fixed macOS light link is 4.458:1 on the window,
                            // and Dart adjusts only Windows links.
                            if !windows && !dark && ground == t.window_background {
                                continue;
                            }
                            assert!(contrast(t.link, ground) >= 4.5, "{palette}: {t:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_new_theme_redraws() {
        struct Draws(Rc<Cell<usize>>);
        impl Render for Draws {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                Empty
            }
        }
        let draws = Rc::new(Cell::new(0));
        let observed = draws.clone();
        let mut window = TestWindow::open((100., 100.), move |_, _| Draws(observed));
        let before = draws.get();
        let a = Appearance {
            dark: false,
            accent: Some(accent_from_palette(
                "EFACF2 D95BE6 AB1DBE 881798 7B148B 5B0C6D 3F0451 BF0077",
            )),
            text_scale: 1.,
            reduce_motion: false,
        };
        window.update(|_, cx| Theme::set_appearance(cx, a));
        assert!(draws.get() > before, "changed accent did not redraw");
        assert_eq!(
            window.update(|_, cx| Theme::get(cx).tokens.accent),
            a.accent.unwrap().light
        );
        let before = draws.get();
        window.update(|_, cx| Theme::set_appearance(cx, a));
        assert_eq!(draws.get(), before);
        window.update(|_, cx| Theme::set_language(cx, Lang::ZhHant));
        assert!(draws.get() > before);
        assert_eq!(window.update(|_, cx| Theme::get(cx).lang), Lang::ZhHant);
        let before = draws.get();
        window.update(|_, cx| Theme::set_language(cx, Lang::ZhHant));
        assert_eq!(draws.get(), before);
    }
}

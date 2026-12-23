use super::theme::Theme;
use gpui::{
    App, Font, FontFallbacks, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, StyledText, TextRun, TextStyle, Window, div, px,
};
use orthant_core::{identity::PlatformKind, languages::Lang};

#[derive(IntoElement)]
pub(crate) struct Text {
    content: SharedString,
    size: f32,
    color: Option<u32>,
    weight: FontWeight,
    factor: f32,
    lang: Option<Lang>,
    one_line: bool,
    centered: bool,
}

#[allow(dead_code)] // Used by the upcoming window controls.
pub(crate) fn text(content: impl Into<SharedString>, size: f32) -> Text {
    Text {
        content: content.into(),
        size,
        color: None,
        weight: FontWeight::NORMAL,
        factor: 1.43,
        lang: None,
        one_line: false,
        centered: false,
    }
}

impl Text {
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn color(mut self, argb: u32) -> Self {
        self.color = Some(argb);
        self
    }
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn weight(mut self, w: FontWeight) -> Self {
        self.weight = w;
        self
    }
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn times(mut self, factor: f32) -> Self {
        self.factor = factor;
        self
    }
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn lang(mut self, lang: Lang) -> Self {
        self.lang = Some(lang);
        self
    }
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn one_line(mut self) -> Self {
        self.one_line = true;
        self
    }
    #[allow(dead_code)] // Used by the upcoming window controls.
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    fn resolved_font(&self, theme: &Theme) -> Font {
        font(theme.platform, self.lang.unwrap_or(theme.lang), self.weight)
    }
}

impl RenderOnce for Text {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::get(cx);
        let font = self.resolved_font(theme);
        let color = super::theme::color(self.color.unwrap_or(theme.tokens.label_primary));
        let size = self.size * theme.text_scale;
        let style = TextStyle {
            font_family: font.family.clone(),
            font_fallbacks: font.fallbacks.clone(),
            font_weight: font.weight,
            color,
            font_size: px(size).into(),
            ..TextStyle::default()
        };
        let keycap = keycap_font(theme.platform, self.lang.unwrap_or(theme.lang));
        let (content, runs) = symbol_runs(&self.content, &style, &keycap, window);
        let mut label = div()
            .font(font)
            .text_color(color)
            .text_size(px(size))
            .line_height(px(line_height(self.size, self.factor, theme.text_scale)));
        if self.one_line {
            label = label.whitespace_nowrap().text_ellipsis().min_w(px(0.));
        }
        if self.centered {
            label = label.text_center();
        }
        label.child(StyledText::new(content).with_runs(runs))
    }
}

pub(crate) fn line_height(size: f32, factor: f32, scale: f32) -> f32 {
    (size * scale * factor).round()
}

pub(crate) fn font(platform: PlatformKind, lang: Lang, weight: FontWeight) -> Font {
    let fallback = match (platform, lang) {
        (_, Lang::En) => None,
        (PlatformKind::Mac, Lang::ZhHans) => Some("PingFang SC"),
        (PlatformKind::Mac, Lang::ZhHant) => Some("PingFang TC"),
        (PlatformKind::Mac, Lang::ZhHantHk) => Some("PingFang HK"),
        (PlatformKind::Windows, Lang::ZhHans) => Some("Microsoft YaHei UI"),
        (PlatformKind::Windows, Lang::ZhHant | Lang::ZhHantHk) => Some("Microsoft JhengHei UI"),
    };
    Font {
        weight,
        fallbacks: fallback.map(|family| FontFallbacks::from_fonts(vec![family.into()])),
        ..Font::default()
    }
}

pub(crate) fn keycap_font(platform: PlatformKind, lang: Lang) -> Font {
    Font {
        family: match platform {
            PlatformKind::Mac => "Menlo",
            PlatformKind::Windows => "Segoe UI",
        }
        .into(),
        ..font(platform, lang, FontWeight::NORMAL)
    }
}

// Only key symbols can require a text presentation selector. Ordinary text,
// including deliberately entered emoji, keeps its usual shaping.
fn symbol_runs(
    content: &str,
    style: &TextStyle,
    keycap: &Font,
    window: &Window,
) -> (SharedString, Vec<TextRun>) {
    const SYMBOLS: &str = "←→↑↓↩⎋⌤⌫⇥␣↖⇞⌦↘⇟⌧⌃⌥⇧⌘";
    if !content.chars().any(|ch| SYMBOLS.contains(ch)) {
        return (content.into(), vec![style.to_run(content.len())]);
    }
    let mut output = String::with_capacity(content.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut chars = content.chars().peekable();
    while let Some(ch) = chars.next() {
        let mut piece = ch.to_string();
        let mut run = style.to_run(piece.len());
        if SYMBOLS.contains(ch) {
            if chars.peek() == Some(&'\u{fe0e}') {
                piece.push(chars.next().unwrap());
            }
            let emoji = |piece: &str, run: &TextRun| {
                let mut run = run.clone();
                run.len = piece.len();
                window
                    .text_system()
                    .layout_line(
                        piece,
                        style.font_size.to_pixels(window.rem_size()),
                        &[run],
                        None,
                    )
                    .runs
                    .iter()
                    .flat_map(|r| r.glyphs.iter())
                    .any(|g| g.is_emoji)
            };
            if emoji(&piece, &run) {
                if !piece.ends_with('\u{fe0e}') {
                    piece.push('\u{fe0e}');
                }
                if emoji(&piece, &run) {
                    run.font = keycap.clone();
                }
            }
        }
        run.len = piece.len();
        output.push_str(&piece);
        if let Some(last) = runs.last_mut().filter(|last| last.font == run.font) {
            last.len += run.len;
        } else {
            runs.push(run);
        }
    }
    (output.into(), runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;
    use gpui::{Context, Empty, InteractiveElement, Render};

    #[test]
    fn line_heights_are_orthants() {
        for (size, factor, scale, expected) in [
            (12.5, 1.43, 1., 18.),
            (13., 1.43, 1., 19.),
            (10.5, 1.43, 1., 15.),
            (12., 1.43, 1., 17.),
            (11.5, 1.45, 1., 17.),
            (12.5, 1.45, 1., 18.),
            (11.5, 1.25, 1., 14.),
            (12.5, 1.43, 2.25, 40.),
        ] {
            assert_eq!(
                line_height(size, factor, scale),
                expected,
                "{size}, {factor}, {scale}"
            );
        }
    }

    #[test]
    fn each_language_asks_for_its_own_fonts() {
        for (platform, lang, fallback, keycap) in [
            (PlatformKind::Mac, Lang::En, None, "Menlo"),
            (
                PlatformKind::Mac,
                Lang::ZhHans,
                Some("PingFang SC"),
                "Menlo",
            ),
            (
                PlatformKind::Mac,
                Lang::ZhHant,
                Some("PingFang TC"),
                "Menlo",
            ),
            (
                PlatformKind::Mac,
                Lang::ZhHantHk,
                Some("PingFang HK"),
                "Menlo",
            ),
            (PlatformKind::Windows, Lang::En, None, "Segoe UI"),
            (
                PlatformKind::Windows,
                Lang::ZhHans,
                Some("Microsoft YaHei UI"),
                "Segoe UI",
            ),
            (
                PlatformKind::Windows,
                Lang::ZhHant,
                Some("Microsoft JhengHei UI"),
                "Segoe UI",
            ),
            (
                PlatformKind::Windows,
                Lang::ZhHantHk,
                Some("Microsoft JhengHei UI"),
                "Segoe UI",
            ),
        ] {
            let f = font(platform, lang, FontWeight::SEMIBOLD);
            assert_eq!(f.family.as_ref(), ".SystemUIFont");
            assert_eq!(f.weight, FontWeight::SEMIBOLD);
            let k = keycap_font(platform, lang);
            assert_eq!(k.family.as_ref(), keycap);
            for f in [f, k] {
                assert_eq!(
                    f.fallbacks.as_ref().map(|f| f.fallback_list()),
                    fallback.map(|s| vec![s.to_string()]).as_deref(),
                    "{platform:?} {lang:?}"
                );
            }
        }
    }

    #[test]
    fn an_entry_keeps_its_own_font() {
        let theme = Theme {
            lang: Lang::ZhHans,
            platform: PlatformKind::Mac,
            ..Theme::default()
        };
        let f = text("繁體中文", 12.5)
            .lang(Lang::ZhHant)
            .resolved_font(&theme);
        assert_eq!(
            f.fallbacks.as_ref().map(|f| f.fallback_list()),
            Some(["PingFang TC".to_owned()].as_slice())
        );
    }

    #[test]
    fn every_language_is_as_tall() {
        struct Label(Lang, &'static str);
        impl Render for Label {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().items_start().child(
                    div()
                        .debug_selector(|| "label".into())
                        .child(text(self.1, 12.5).lang(self.0)),
                )
            }
        }
        for (lang, label) in
            Lang::ALL
                .into_iter()
                .zip(["English", "简体中文", "繁體中文", "香港中文"])
        {
            let mut window = TestWindow::open((200., 100.), move |_, _| Label(lang, label));
            assert_eq!(window.bounds("label")[3], 18., "{lang:?}");
        }
    }

    #[test]
    fn no_symbol_turns_into_an_emoji() {
        let mut window = TestWindow::open((100., 100.), |_, _| Empty);
        window.update(|window, _| {
            let platform = PlatformKind::current();
            for lang in Lang::ALL {
                let keycap = keycap_font(platform, lang);
                for f in [font(platform, lang, FontWeight::NORMAL), keycap.clone()] {
                    let style = TextStyle {
                        font_family: f.family.clone(),
                        font_fallbacks: f.fallbacks.clone(),
                        font_weight: f.weight,
                        font_size: px(12.5).into(),
                        ..TextStyle::default()
                    };
                    for symbol in "←→↑↓↩⎋⌤⌫⇥␣↖⇞⌦↘⇟⌧⌃⌥⇧⌘".chars()
                    {
                        let (content, runs) =
                            symbol_runs(&symbol.to_string(), &style, &keycap, window);
                        let shape =
                            window
                                .text_system()
                                .layout_line(content, px(12.5), &runs, None);
                        assert!(
                            shape.runs.iter().any(|run| !run.glyphs.is_empty()),
                            "{symbol}"
                        );
                        assert!(
                            shape
                                .runs
                                .iter()
                                .flat_map(|run| run.glyphs.iter())
                                .all(|glyph| !glyph.is_emoji && glyph.id.0 != 0),
                            "{symbol} {lang:?} {f:?}"
                        );
                    }
                }
            }
        });
    }
}

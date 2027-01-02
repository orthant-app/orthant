use super::theme::Theme;
use gpui::{
    App, Font, FontFallbacks, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, StyledText, TextRun,
    TextStyle, Window, div, px,
};
use orthant_core::{identity::PlatformKind, languages::Lang};

#[derive(IntoElement)]
pub(crate) struct Text {
    content: SharedString,
    read: Option<&'static str>,
    size: f32,
    scale: f32,
    color: Option<u32>,
    weight: FontWeight,
    factor: f32,
    lang: Option<Lang>,
    keycap: bool,
    tabular: bool,
    one_line: bool,
    centered: bool,
}

pub(crate) fn text(content: impl Into<SharedString>, size: f32) -> Text {
    Text {
        content: content.into(),
        read: None,
        size,
        scale: 1.,
        color: None,
        weight: FontWeight::NORMAL,
        factor: 1.43,
        lang: None,
        keycap: false,
        tabular: false,
        one_line: false,
        centered: false,
    }
}

impl Text {
    // Only for words that aren't already part of a control's name or value.
    pub fn read(mut self, id: &'static str) -> Self {
        self.read = Some(id);
        self
    }

    pub fn color(mut self, argb: u32) -> Self {
        self.color = Some(argb);
        self
    }
    pub fn weight(mut self, w: FontWeight) -> Self {
        self.weight = w;
        self
    }
    pub fn times(mut self, factor: f32) -> Self {
        self.factor = factor;
        self
    }
    pub fn lang(mut self, lang: Lang) -> Self {
        self.lang = Some(lang);
        self
    }
    pub fn one_line(mut self) -> Self {
        self.one_line = true;
        self
    }
    pub fn centered(mut self) -> Self {
        self.centered = true;
        self
    }

    pub(super) fn keycap(mut self) -> Self {
        self.keycap = true;
        self
    }

    pub fn tabular(mut self) -> Self {
        self.tabular = true;
        self
    }

    fn resolved_font(&self, theme: &Theme) -> Font {
        if self.keycap {
            keycap_font(theme.platform, theme.lang)
        } else {
            font(theme.platform, self.lang.unwrap_or(theme.lang), self.weight)
        }
    }

    fn style(&self, theme: &Theme) -> TextStyle {
        let mut font = self.resolved_font(theme);
        if self.tabular {
            font.features = gpui::FontFeatures(vec![("tnum".into(), 1)].into());
        }
        let color = super::theme::color(self.color.unwrap_or(theme.tokens.label_primary));
        let size = self.size * theme.text_scale * self.scale;
        TextStyle {
            font_family: font.family,
            font_features: font.features,
            font_fallbacks: font.fallbacks,
            font_weight: font.weight,
            color,
            font_size: px(size).into(),
            ..TextStyle::default()
        }
    }

    pub(super) fn scaled(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    pub(super) fn metrics(
        &self,
        width: Option<gpui::Pixels>,
        window: &Window,
        cx: &App,
    ) -> TextMetrics {
        let theme = Theme::get(cx);
        let style = self.style(theme);
        let keycap = keycap_font(theme.platform, self.lang.unwrap_or(theme.lang));
        let (content, runs) = symbol_runs(&self.content, &style, &keycap, window);
        let size = px(self.size * theme.text_scale * self.scale);
        let line_height =
            window.pixel_snap(px(
                line_height(self.size, self.factor, theme.text_scale) * self.scale
            ));
        let lines = window
            .text_system()
            .shape_text(content, size, &runs, width, None)
            .expect("text shapes for measurement");
        let mut height = px(0.);
        let mut last_width = px(0.);
        for line in lines {
            let layout = &*line;
            height += layout.size(line_height).height;
            last_width = visual_widths(layout).last().unwrap_or_default();
        }
        TextMetrics {
            last_width,
            height,
            line_height,
        }
    }

    fn label(self, window: &mut Window, cx: &mut App) -> (gpui::Div, StyledText) {
        let theme = Theme::get(cx);
        let style = self.style(theme);
        let font = style.font();
        let color = style.color;
        let size = self.size * theme.text_scale * self.scale;
        let keycap = keycap_font(theme.platform, self.lang.unwrap_or(theme.lang));
        let (content, runs) = symbol_runs(&self.content, &style, &keycap, window);
        let mut label = div()
            .font(font)
            .text_color(color)
            .text_size(px(size))
            .line_height(px(
                line_height(self.size, self.factor, theme.text_scale) * self.scale
            ));
        if self.one_line {
            label = label.whitespace_nowrap().text_ellipsis().min_w(px(0.));
        }
        if self.centered {
            label = label.text_center();
        }
        #[cfg(test)]
        let drawn = runs.clone();
        let text = StyledText::new(content).with_runs(runs);
        #[cfg(test)]
        if cx.has_global::<super::testing::Probe>() {
            cx.global_mut::<super::testing::Probe>()
                .labels
                .insert(self.content, (drawn, text.layout().clone()));
        }
        (label, text)
    }
}

// GPUI reports the wrapping width for the whole paragraph. The glyph
// positions give the width of each painted line within that space.
pub(super) fn visual_widths(
    line: &gpui::WrappedLineLayout,
) -> impl Iterator<Item = gpui::Pixels> + '_ {
    line.wrap_boundaries()
        .iter()
        .map(|b| line.runs()[b.run_ix].glyphs[b.glyph_ix].position.x)
        .chain(std::iter::once(line.unwrapped_layout.width))
        .scan(px(0.), |start, end| {
            Some(end - std::mem::replace(start, end))
        })
}

// GPUI rounds measured text widths up to a point, then up to a device pixel.
pub(super) fn measured_width(width: gpui::Pixels, window: &Window) -> gpui::Pixels {
    let scale = window.scale_factor();
    (width.ceil() * scale).ceil() / scale
}

pub(super) struct TextMetrics {
    pub last_width: gpui::Pixels,
    pub height: gpui::Pixels,
    pub line_height: gpui::Pixels,
}

impl RenderOnce for Text {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(test)]
        let (name, centered, unset_label) = (
            self.content.clone(),
            self.centered,
            self.read == Some(super::keycap::UNSET_LABEL),
        );
        let read = self.read.map(|id| (id, self.content.clone()));
        let (label, content) = self.label(window, cx);
        #[cfg(test)]
        let layout = content.layout().clone();
        let label = label.child(content);
        let label = match read {
            Some((id, value)) => label
                .id(id)
                .role(Role::Label)
                .aria_value(value)
                .into_any_element(),
            None => label.into_any_element(),
        };
        #[cfg(test)]
        let label = super::fit::text(name, layout, centered, unset_label, label);
        label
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
        // The Windows icon-title font can contain Han glyphs and bypass the fallback.
        family: match platform {
            PlatformKind::Mac => ".SystemUIFont",
            PlatformKind::Windows => "Segoe UI",
        }
        .into(),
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
    fn metrics_match_the_height_of_the_drawn_lines_at_fractional_scale() {
        struct Sample;

        impl gpui::Render for Sample {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .w(px(100.))
                    .child(text("First line\nSecond line", 12.))
            }
        }

        let mut w = super::super::testing::TestWindow::open((100., 100.), |_, cx| {
            cx.set_global(super::super::testing::Probe::default());
            Sample
        });
        w.scale_factor(1.25);
        w.update(|w, cx| {
            let words = "First line\nSecond line";
            let drawn = &cx.global::<super::super::testing::Probe>().labels[words].1;
            let measured = text(words, 12.).metrics(Some(px(100.)), w, cx);
            assert_eq!(measured.height, drawn.bounds().size.height);
        });
    }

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
            let primary = match platform {
                PlatformKind::Mac => ".SystemUIFont",
                PlatformKind::Windows => "Segoe UI",
            };
            assert_eq!(f.family.as_ref(), primary, "{platform:?} {lang:?}");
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

    fn label_bounds(scale: f32, make: fn() -> Text, width: f32) -> [f32; 4] {
        struct Label(fn() -> Text, f32);
        impl Render for Label {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().items_start().child(
                    div()
                        .max_w(px(self.1))
                        .debug_selector(|| "label".into())
                        .child((self.0)()),
                )
            }
        }
        let mut window = TestWindow::open((400., 200.), move |_, cx| {
            cx.set_global(Theme {
                text_scale: scale,
                ..Theme::default()
            });
            Label(make, width)
        });
        window.bounds("label")
    }

    #[test]
    fn drawn_text_uses_the_line_factor() {
        assert_eq!(
            label_bounds(1., || text("Orthant", 11.5).times(1.45), 400.)[3],
            17.
        );
        assert_eq!(
            label_bounds(1., || text("Orthant", 11.5).times(1.25), 400.)[3],
            14.
        );
    }

    #[test]
    fn drawn_text_follows_the_scale() {
        let normal = label_bounds(1., || text("Orthant", 12.5), 400.);
        let enlarged = label_bounds(2.25, || text("Orthant", 12.5), 400.);
        assert_eq!(normal[3], 18.);
        assert_eq!(enlarged[3], 40.);
        assert!(enlarged[2] > normal[2] * 2., "{normal:?} vs {enlarged:?}");
    }

    #[test]
    fn one_line_does_not_wrap() {
        let wrapping = label_bounds(1., || text("One two three four", 12.5), 45.);
        let single = label_bounds(1., || text("One two three four", 12.5).one_line(), 45.);
        assert!(wrapping[3] > 18., "{wrapping:?}");
        assert_eq!(single[3], 18.);
    }

    #[test]
    fn the_drawn_text_keeps_its_weight() {
        use gpui::TextLayout;
        use std::{cell::RefCell, rc::Rc};

        const SAMPLE: &str = "Orthant has bold letters";
        struct Label(Rc<RefCell<Option<TextLayout>>>);
        impl Render for Label {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let text = text(SAMPLE, 12.5).weight(FontWeight::BOLD);
                assert_eq!(text.resolved_font(Theme::get(cx)).weight, FontWeight::BOLD);
                let (label, content) = text.label(window, cx);
                *self.0.borrow_mut() = Some(content.layout().clone());
                label.child(content)
            }
        }
        let layout = Rc::new(RefCell::new(None));
        let observed = layout.clone();
        let mut window = TestWindow::open((200., 100.), move |_, _| Label(observed));
        window.update(|window, cx| {
            let theme = Theme::get(cx);
            let shape_width = |weight| {
                let run = TextRun {
                    font: font(theme.platform, theme.lang, weight),
                    ..TextStyle::default().to_run(SAMPLE.len())
                };
                f32::from(
                    window
                        .text_system()
                        .layout_line(SAMPLE, px(12.5), &[run], None)
                        .width,
                )
            };
            let bold = shape_width(FontWeight::BOLD);
            let regular = shape_width(FontWeight::NORMAL);
            assert!((bold - regular).abs() > 0.1, "{bold} vs {regular}");
            let layout = layout.borrow();
            let lines = layout.as_ref().unwrap().line_layouts();
            assert!(!lines[0].runs().is_empty());
            assert!(lines[0].wrap_boundaries().is_empty());
            // The same face can have several GPUI IDs when other languages load it.
            let drawn = f32::from(lines[0].width());
            assert!(
                (drawn - bold).abs() < 0.1,
                "drawn {drawn}, bold {bold}, regular {regular}"
            );
        });
    }

    #[test]
    fn centered_text_requests_center_alignment() {
        let mut window = TestWindow::open((100., 100.), |_, _| Empty);
        window.update(|window, cx| {
            let (mut left, _) = text("Orthant", 12.5).label(window, cx);
            let (mut centered, _) = text("Orthant", 12.5).centered().label(window, cx);
            assert_ne!(left.text_style().text_align, Some(gpui::TextAlign::Center));
            assert_eq!(
                centered.text_style().text_align,
                Some(gpui::TextAlign::Center)
            );
        });
    }

    #[test]
    fn text_requests_both_colours() {
        let mut window = TestWindow::open((100., 100.), |_, _| Empty);
        window.update(|window, cx| {
            let default = super::super::theme::color(Theme::get(cx).tokens.label_primary);
            let explicit = super::super::theme::color(0xFF008000);
            let (mut label, _) = text("Orthant", 12.5).label(window, cx);
            assert_eq!(label.text_style().color, Some(default));
            let (mut label, _) = text("Orthant", 12.5).color(0xFF008000).label(window, cx);
            assert_eq!(label.text_style().color, Some(explicit));
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn text_and_icon_draw_their_colours() {
        use crate::ui::{
            icons::{Icon, icon},
            testing::picture,
        };
        struct Sample;
        impl Render for Sample {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .bg(gpui::white())
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(60.))
                            .child(text("HH", 32.).color(0xFFFF0000).centered()),
                    )
                    .child(div().h(px(60.)).child(text("HH", 32.)))
                    .child(
                        div()
                            .h(px(60.))
                            .child(icon(Icon::CheckCircle, 40., 0xFF0000FF)),
                    )
            }
        }
        let image = picture((200., 180.), 1., |_, cx| {
            let mut theme = Theme::default();
            theme.tokens.label_primary = 0xFF008000;
            cx.set_global(theme);
            Sample
        })
        .expect("off-screen rendering should be available");
        for (row, channel) in [(0, 0), (1, 1), (2, 2)] {
            let mut xs = Vec::new();
            for y in row * 60..(row + 1) * 60 {
                for x in 0..200 {
                    let p = image.pixel(x, y);
                    if (0..3)
                        .filter(|&c| c != channel)
                        .all(|c| p[channel] > p[c].saturating_add(40))
                    {
                        xs.push(x);
                    }
                }
            }
            assert!(xs.len() > 10, "missing colour in row {row}");
            let (left, right) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
            if row == 0 {
                assert!(
                    (left + right).abs_diff(199) <= 8,
                    "centered: {left}..{right}"
                );
            } else if row == 1 {
                assert!(right < 100, "left aligned: {left}..{right}");
            }
        }
    }

    #[test]
    fn raw_keycap_font_draws_every_symbol() {
        let mut window = TestWindow::open((100., 100.), |_, _| Empty);
        window.update(|window, _| {
            for lang in Lang::ALL {
                let font = keycap_font(PlatformKind::current(), lang);
                for symbol in "←→↑↓↩⎋⌤⌫⇥␣↖⇞⌦↘⇟⌧⌃⌥⇧⌘".chars()
                {
                    let content = symbol.to_string();
                    let runs = [TextRun {
                        font: font.clone(),
                        ..TextStyle::default().to_run(content.len())
                    }];
                    let shape = window
                        .text_system()
                        .layout_line(content, px(12.5), &runs, None);
                    assert!(
                        shape.runs.iter().any(|run| !run.glyphs.is_empty()),
                        "{symbol} {lang:?}"
                    );
                    assert!(
                        shape
                            .runs
                            .iter()
                            .flat_map(|run| run.glyphs.iter())
                            .all(|glyph| !glyph.is_emoji && glyph.id.0 != 0),
                        "{symbol} {lang:?} {font:?}"
                    );
                }
            }
        });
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

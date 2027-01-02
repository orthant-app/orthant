use gpui::{AssetSource, IntoElement, SharedString, Styled, px, svg};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Icon {
    Tune,
    Info,
    Up,
    Down,
    Unfold,
    Check,
    #[cfg_attr(not(test), allow(dead_code))]
    CheckCircle,
    #[cfg_attr(not(test), allow(dead_code))]
    More,
    Warning,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Self::Tune => "icons/tune.svg",
            Self::Info => "icons/info_outline.svg",
            Self::Up => "icons/arrow_drop_up.svg",
            Self::Down => "icons/arrow_drop_down.svg",
            Self::Unfold => "icons/unfold_more.svg",
            Self::Check => "icons/check.svg",
            Self::CheckCircle => "icons/check_circle.svg",
            Self::More => "icons/more_horiz.svg",
            Self::Warning => "icons/warning_amber_rounded.svg",
        }
    }
}

pub(crate) fn icon(
    icon: Icon,
    size: f32,
    argb: u32,
) -> impl IntoElement + gpui::InteractiveElement {
    // Use the embedded bytes so the same element works on GPUI's test platform.
    svg()
        .data(Icons::bytes(icon.path()).expect("embedded icon"))
        .size(px(size))
        .flex_shrink_0()
        .text_color(super::theme::color(argb))
}

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const FILES: &[(&str, &[u8])] = &[
            $((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../../assets/icons/", $name, ".svg"))),)*
        ];
    };
}

icons!(
    "tune",
    "info_outline",
    "arrow_drop_up",
    "arrow_drop_down",
    "unfold_more",
    "check",
    "check_circle",
    "more_horiz",
    "warning_amber_rounded"
);

pub struct Icons;
impl Icons {
    fn bytes(path: &str) -> Option<&'static [u8]> {
        FILES
            .iter()
            .find(|(file, _)| *file == path)
            .map(|(_, bytes)| *bytes)
    }
}
impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(Self::bytes(path).map(Cow::Borrowed))
    }
    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .map(|(file, _)| *file)
            .filter(|file| file.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;
    use gpui::{Context, InteractiveElement, ParentElement, Render, SvgRenderer, Window, div};
    use std::sync::Arc;

    const ALL: [(Icon, &str); 9] = [
        (Icon::Tune, "tune"),
        (Icon::Info, "info_outline"),
        (Icon::Up, "arrow_drop_up"),
        (Icon::Down, "arrow_drop_down"),
        (Icon::Unfold, "unfold_more"),
        (Icon::Check, "check"),
        (Icon::CheckCircle, "check_circle"),
        (Icon::More, "more_horiz"),
        (Icon::Warning, "warning_amber_rounded"),
    ];

    #[test]
    fn each_icon_points_to_its_file() {
        for (glyph, name) in ALL {
            assert_eq!(glyph.path(), format!("icons/{name}.svg"), "{glyph:?}");
        }
    }

    #[test]
    fn the_icon_requests_its_colour() {
        let mut glyph = icon(Icon::Check, 24., 0xFF008000).into_any_element();
        let style = glyph.downcast_mut::<gpui::Svg>().unwrap().text_style();
        assert_eq!(style.color, Some(super::super::theme::color(0xFF008000)));
    }

    #[test]
    fn the_icons_load() {
        struct Glyph(Icon, f32);
        impl Render for Glyph {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().items_start().child(
                    div()
                        .debug_selector(|| "icon".into())
                        .child(icon(self.0, self.1, 0xFF008000)),
                )
            }
        }
        let source = Arc::new(Icons);
        assert_eq!(source.list("icons/").unwrap().len(), ALL.len());
        let renderer = SvgRenderer::new(source.clone());
        for (glyph, name) in ALL {
            let path = format!("icons/{name}.svg");
            let bytes = source.load(&path).unwrap().expect(&path);
            for size in [13., 24.] {
                let parsed = renderer.parse_svg(&bytes).unwrap();
                let dimensions = gpui::size((size as i32).into(), (size as i32).into());
                let image = renderer
                    .render_parsed(&parsed, gpui::SvgSize::ExactSize(dimensions))
                    .unwrap();
                assert_eq!(image.size(0).width.0, size as i32);
                assert_eq!(image.size(0).height.0, size as i32);
                assert!(
                    image
                        .as_bytes(0)
                        .unwrap()
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|p| p[3] > 0),
                    "{path}"
                );
                let mut window = TestWindow::open((100., 100.), move |_, cx| {
                    super::super::theme::Theme::set_appearance(
                        cx,
                        super::super::theme::Appearance {
                            dark: false,
                            accent: None,
                            text_scale: 2.25,
                            reduce_motion: false,
                        },
                    );
                    Glyph(glyph, size)
                });
                assert_eq!(window.bounds("icon")[2..], [size, size]);
            }
        }
        assert!(source.load("icons/missing.svg").unwrap().is_none());
    }
}

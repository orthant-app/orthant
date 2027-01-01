use super::{
    Press, control,
    text::{line_height, text},
    theme::{PlatformTokens, Theme, color},
};
use gpui::{
    App, BoxShadow, FontWeight, IntoElement, PathBuilder, Pixels, RenderOnce, Role, Window, canvas,
    div, fill, outline, point, prelude::*, px,
};
use orthant_core::screens::CheckView;

const PUSH_INSET_Y: f32 = 5.;

pub(super) fn push_button_height(window: &Window, scale: f32) -> Pixels {
    let snap = |points| window.pixel_snap(px(points));
    snap(line_height(12.5, 1.43, scale)) + 2. * (snap(PUSH_INSET_Y) + snap(1.))
}

pub(crate) fn push_button(id: &'static str, label: &str, press: Press) -> impl IntoElement {
    control(id, Role::Button, label.to_owned(), press)
        .ring(6., 3.)
        .child(Face::Push(label.to_owned()))
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the screens.
pub(crate) fn main_button(
    id: &'static str,
    text: &str,
    padding: f32,
    press: Press,
) -> impl IntoElement {
    control(id, Role::Button, text.to_owned(), press).child(Face::Main(text.to_owned(), padding))
}

pub(crate) fn link(id: &'static str, label: &str, press: Press) -> impl IntoElement {
    control(id, Role::Button, label.to_owned(), press)
        .ring(4., 2.)
        .child(Face::Link(label.to_owned()))
}

pub(crate) fn checkbox(id: &'static str, view: &CheckView, press: Press) -> impl IntoElement {
    let on = view.on;
    control(id, Role::CheckBox, view.label.clone(), press)
        .ring(4., 3.)
        .node(move |node| node.set_toggled(on.into()))
        .child(Face::Check(view.clone()))
}

#[derive(IntoElement)]
enum Face {
    Push(String),
    Main(String, f32),
    Link(String),
    Check(CheckView),
}

fn foreground(t: &PlatformTokens) -> u32 {
    t.on_accent
}

impl RenderOnce for Face {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::get(cx).tokens;
        match self {
            Self::Push(label) => div()
                .px(px(11.))
                .py(px(PUSH_INSET_Y))
                .rounded(px(6.))
                .border_1()
                .border_color(color(t.keycap_border))
                .bg(color(t.content_background))
                .shadow(vec![
                    BoxShadow::new(px(0.), px(1.), color(t.keycap_shadow)).blur_radius(px(1.)),
                ])
                .child(text(label, 12.5))
                .into_any_element(),
            Self::Main(label, padding) => {
                let accent = color(t.accent);
                let ink = foreground(&t);
                div()
                    .id("fill")
                    .flex()
                    .justify_center()
                    .items_center()
                    .rounded(px(7.))
                    .min_h(px(32.))
                    .min_w(px(56.))
                    .px(px(padding))
                    // 1.2.0 uses 16 across and 14 vertically on the permission
                    // onboarding screen, 20 across and 12 on the ready screen.
                    // Compact density takes 8 points off each vertical inset.
                    .py(px(if padding == 16. { 14. } else { 12. } - 8.))
                    .bg(accent)
                    .hover(|s| s.bg(accent.blend(color(ink).alpha(0.08))))
                    .active(|s| s.bg(accent.blend(color(ink).alpha(0.10))))
                    .child(
                        text(label, 13.)
                            .weight(FontWeight::MEDIUM)
                            .color(ink)
                            .centered(),
                    )
                    .into_any_element()
            }
            Self::Link(label) => text(label, 12.5).color(t.link).into_any_element(),
            Self::Check(view) => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let rect = bounds.dilate(px(1.));
                            if view.on {
                                window.paint_quad(fill(rect, color(t.accent)).corner_radii(px(2.)));
                                let at = |x, y| rect.origin + point(px(x), px(y));
                                let mut tick = PathBuilder::stroke(px(2.));
                                tick.move_to(at(2.7, 8.1));
                                tick.line_to(at(7.2, 12.6));
                                tick.line_to(at(15.3, 4.5));
                                window.paint_path(tick.build().unwrap(), color(foreground(&t)));
                            } else {
                                window.paint_quad(
                                    outline(rect, color(t.keycap_border), gpui::BorderStyle::Solid)
                                        .corner_radii(px(2.)),
                                );
                            }
                        },
                    )
                    .size(px(16.))
                    .flex_shrink_0(),
                )
                .child(text(view.label, 13.))
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        testing::TestWindow,
        theme::{Theme, color},
    };
    use gpui::{Context, Render, Window, px};
    use std::rc::Rc;

    struct Controls;
    impl Render for Controls {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let press: Press = Rc::new(|_, _| {});
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_start()
                .p(px(10.))
                .child(push_button("push", "Reset", press.clone()))
                .child(main_button("main", "OK", 16., press.clone()))
                .child(checkbox(
                    "check",
                    &CheckView {
                        label: "Gaps".into(),
                        on: true,
                    },
                    press,
                ))
        }
    }

    #[test]
    fn buttons_keep_their_sizes_and_follow_the_accent() {
        let mut w = TestWindow::open((220., 140.), |_, _| Controls);
        let accent = 0xFF953D96;
        w.update(|w, cx| {
            cx.global_mut::<Theme>().tokens.accent = accent;
            w.refresh();
        });
        let fills = |w: &mut TestWindow, accent| {
            w.update(|w, _| {
                crate::ui::testing::shapes(w)
                    .into_iter()
                    .filter(|q| q.background.as_solid() == Some(color(accent)))
                    .map(|q| (q.bounds.size.width.0, q.bounds.size.height.0))
                    .collect::<Vec<_>>()
            })
        };
        let initial = fills(&mut w, accent);
        assert_eq!(initial.len(), 2, "{initial:?}");
        assert!(initial[0].0 >= 56.);
        assert_eq!(initial[0].1, 32.);
        assert_eq!(initial[1], (18., 18.));
        assert_eq!(w.bounds("push")[3], 30.);
        w.update(|w, cx| {
            cx.global_mut::<Theme>().tokens.accent = 0xFFE0383E;
            w.refresh();
        });
        assert_eq!(fills(&mut w, 0xFFE0383E), initial);
        assert!(fills(&mut w, accent).is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn tick_and_main_button_text_use_the_platform_foreground() {
        use crate::ui::theme::tokens;
        for windows in [false, true] {
            for dark in [false, true] {
                assert_eq!(
                    foreground(&tokens(windows, dark)),
                    if windows && dark {
                        0xFF000000
                    } else {
                        0xFFFFFFFF
                    }
                );
                let image = crate::ui::testing::picture((220., 140.), 2., move |_, cx| {
                    cx.set_global(Theme {
                        tokens: tokens(windows, dark),
                        dark,
                        ..Theme::default()
                    });
                    Controls
                })
                .expect("off-screen rendering should be available");
                for (xs, ys) in [(50..104, 94..130), (24..49, 154..171)] {
                    let mut ink = 0;
                    for x in xs {
                        for y in ys.clone() {
                            let [r, g, b, _] = image.pixel(x, y);
                            if if windows && dark {
                                r.max(g).max(b) < 60
                            } else {
                                r.min(g).min(b) > 215
                            } {
                                ink += 1;
                            }
                        }
                    }
                    assert!(ink > 6, "{windows} {dark} {ink}");
                }
            }
        }
    }
}

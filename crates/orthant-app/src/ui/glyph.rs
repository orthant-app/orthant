use super::theme::{Theme, color};
use super::{paint_path, preview::rounded_rect};
use gpui::{Bounds, IntoElement, PathBuilder, canvas, point, prelude::*, px, size};
use orthant_core::{
    commands::{RegionCommand, rect_for_command},
    geometry::{WinRect, grid_block},
};

#[cfg_attr(not(test), allow(dead_code))] // Used by the ready screen.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Glyph {
    Grid,
    LeftHalf,
    RightHalf,
    TopRight,
    BottomRight,
    Maximize,
    LeftTwoThirds,
}

#[cfg_attr(not(test), allow(dead_code))] // Used by the ready screen.
pub(crate) fn glyph(shape: Glyph) -> impl IntoElement {
    diagram(unit(shape))
}

fn unit(shape: Glyph) -> Option<WinRect> {
    let frame = WinRect::new(0., 0., 1., 1.);
    let command = match shape {
        Glyph::Grid => return None,
        Glyph::LeftTwoThirds => return Some(grid_block(frame, 3, 1, 0, 1, 0, 0, 0., 1.)),
        Glyph::LeftHalf => RegionCommand::LeftHalf,
        Glyph::RightHalf => RegionCommand::RightHalf,
        Glyph::TopRight => RegionCommand::TopRight,
        Glyph::BottomRight => RegionCommand::BottomRight,
        Glyph::Maximize => RegionCommand::Maximize,
    };
    Some(rect_for_command(command, frame, frame, 0., 1.))
}

fn diagram(region: Option<WinRect>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), w, cx| {
            let t = Theme::get(cx).tokens;
            let screen = rounded_rect(PathBuilder::stroke(px(1.)), bounds.dilate(px(-0.5)), 3.);
            paint_path(w, cx, screen, color(t.glyph_outline));
            let mut paint = |x, y, width, height, inset: f32, radius: f32| {
                let rect = Bounds::new(
                    bounds.origin + point(px(x), px(y)),
                    size(px(width), px(height)),
                );
                let fill = rounded_rect(PathBuilder::fill(), rect.dilate(px(-inset)), radius);
                paint_path(w, cx, fill, color(t.accent));
            };
            if let Some(r) = region {
                let width = r.width as f32 * 26.;
                let height = r.height as f32 * 18.;
                let inset = (width.min(height) / 4.).min(1.5);
                paint(
                    r.x as f32 * 26.,
                    r.y as f32 * 18.,
                    width,
                    height,
                    inset,
                    1.5,
                );
            } else {
                for col in 0..3 {
                    for row in 0..3 {
                        paint(
                            3. + col as f32 * 20. / 3.,
                            3. + row as f32 * 4.,
                            20. / 3.,
                            4.,
                            0.75,
                            0.75,
                        );
                    }
                }
            }
        },
    )
    .w(px(26.))
    .h(px(18.))
    .flex_shrink_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        Glyph::*,
        testing::{TestWindow, picture},
        theme::{Theme, color},
    };
    use gpui::{Context, Render, Window, div, px};
    use orthant_core::geometry::grid_block;

    #[test]
    fn glyphs_show_the_placement() {
        for (shape, expected) in [
            (LeftTwoThirds, WinRect::new(0., 0., 2. / 3., 1.)),
            (LeftHalf, WinRect::new(0., 0., 0.5, 1.)),
            (RightHalf, WinRect::new(0.5, 0., 0.5, 1.)),
            (TopRight, WinRect::new(0.5, 0., 0.5, 0.5)),
            (BottomRight, WinRect::new(0.5, 0.5, 0.5, 0.5)),
            (Maximize, WinRect::new(0., 0., 1., 1.)),
        ] {
            assert_eq!(unit(shape), Some(expected), "{shape:?}");
        }
        assert_eq!(unit(Grid), None);
        struct Lattice;
        impl Render for Lattice {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::ui::glyph(Grid)
            }
        }
        let mut w = TestWindow::open((26., 18.), |_, _| Lattice);
        assert_eq!(accent_area(&mut w).len(), 9);
        assert!(w.tree().texts().is_empty());
        assert_eq!(w.paths().len(), 10);
    }

    fn accent_area(w: &mut TestWindow) -> Vec<f32> {
        let accent = w.update(|_, cx| color(Theme::get(cx).tokens.accent));
        w.paths()
            .iter()
            .filter(|p| p.color.as_solid() == Some(accent))
            .map(|p| p.bounds.size.width.0 * p.bounds.size.height.0)
            .collect()
    }

    #[test]
    fn a_twelfth_still_paints() {
        struct Region(WinRect);
        impl Render for Region {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(26.)).child(diagram(Some(self.0)))
            }
        }
        let thin = grid_block(WinRect::new(0., 0., 1., 1.), 12, 12, 0, 0, 0, 0, 0., 1.);
        let half = WinRect::new(0., 0., 0.5, 1.);
        let area = |rect| {
            let mut w = TestWindow::open((26., 18.), move |_, _| Region(rect));
            w.scale_factor(4.);
            accent_area(&mut w).iter().sum::<f32>()
        };
        let small = area(thin);
        assert!(small > 0. && area(half) > 3. * small);
        let count = |rect| {
            picture((26., 18.), 4., move |_, _| Region(rect)).map(|pic| {
                (0..104 * 72)
                    .filter(|i| {
                        let [r, _, b, a] = pic.pixel(i % 104, i / 104);
                        a > 200 && b.saturating_sub(r) > 40
                    })
                    .count()
            })
        };
        if let Some(n) = count(thin) {
            assert!(n > 0 && count(half).unwrap() > 3 * n);
        }
    }
}

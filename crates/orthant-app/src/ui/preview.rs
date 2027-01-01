use super::{
    text::text,
    theme::{Theme, color},
};
use gpui::{
    App, Bounds, IntoElement, PathBuilder, Pixels, RenderOnce, Window, canvas, div, point,
    prelude::*, px, size,
};
use orthant_core::{
    geometry::{WinRect, grid_block},
    screens::PreviewView,
};

pub(crate) fn grid_preview(view: &PreviewView) -> impl IntoElement {
    Preview(view.clone())
}

#[derive(IntoElement)]
struct Preview(PreviewView);

// Show the tightest placement, a single cell on a 1600 point display.
fn cell(view: &PreviewView, col: u32, row: u32) -> WinRect {
    let rect = grid_block(
        WinRect::new(0., 0., 1600., 1000.),
        view.cols,
        view.rows,
        col,
        col,
        row,
        row,
        view.gap.into(),
        1.,
    );
    let scale = 176. / 1600.;
    WinRect::new(
        rect.x * scale,
        rect.y * scale,
        rect.width * scale,
        rect.height * scale,
    )
}

pub(super) fn rounded_rect(
    mut path: PathBuilder,
    rect: Bounds<Pixels>,
    radius: f32,
) -> PathBuilder {
    let r = px(radius).min(rect.size.width.min(rect.size.height) / 2.);
    let radii = point(r, r);
    let (left, right, top, bottom) = (rect.left(), rect.right(), rect.top(), rect.bottom());
    path.move_to(point(left + r, top));
    path.line_to(point(right - r, top));
    path.arc_to(radii, px(0.), false, true, point(right, top + r));
    path.line_to(point(right, bottom - r));
    path.arc_to(radii, px(0.), false, true, point(right - r, bottom));
    path.line_to(point(left + r, bottom));
    path.arc_to(radii, px(0.), false, true, point(left, bottom - r));
    path.line_to(point(left, top + r));
    path.arc_to(radii, px(0.), false, true, point(left + r, top));
    path.close();
    path
}

impl RenderOnce for Preview {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = Theme::get(cx).tokens;
        let ink = color(t.glyph_outline);
        let caption = text(self.0.caption.clone(), 10.5)
            .read("grid-caption")
            .centered()
            .color(t.label_tertiary);
        let grid = canvas(
            |_, _, _| (),
            move |bounds, (), w, cx| {
                for col in 0..self.0.cols {
                    for row in 0..self.0.rows {
                        let r = cell(&self.0, col, row);
                        let rect = Bounds::new(
                            bounds.origin + point(px(r.x as f32), px(r.y as f32)),
                            size(px(r.width as f32), px(r.height as f32)),
                        );
                        let rect = rect.dilate(px(-0.25));
                        let fill = rounded_rect(PathBuilder::fill(), rect, 1.5);
                        let edge = rounded_rect(PathBuilder::stroke(px(0.5)), rect, 1.5);
                        super::paint_path(w, cx, fill, ink.alpha(0.30));
                        super::paint_path(w, cx, edge, ink.alpha(0.55));
                    }
                }
            },
        )
        .w(px(176.))
        .h(px(110.))
        .flex_shrink_0();
        let card = div()
            .debug_selector(|| "preview".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(196.))
            .p(px(9.))
            .gap(px(7.))
            .bg(color(t.content_background))
            .border_1()
            .border_color(color(t.separator))
            .rounded(px(8.))
            .child(grid)
            .child(caption);
        #[cfg(test)]
        let card = super::fit::fixed_box("preview", card);
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::testing::TestWindow;
    use gpui::{Context, Render, Window};

    #[test]
    fn preview_edges_keep_their_fractional_positions() {
        let (mut w, _) = crate::ui::testing::control_page(0., |_| {
            grid_preview(&PreviewView {
                cols: 6,
                rows: 6,
                gap: 0,
                caption: "Grid".into(),
            })
            .into_any_element()
        });
        w.scale_factor(2.);
        let paths = w.paths();
        assert_eq!(paths.len(), 72);
        let fill = paths[0];
        let stroke = paths[1];
        assert_eq!(fill.color.as_solid().unwrap().a, 0.3);
        assert_eq!(stroke.color.as_solid().unwrap().a, 0.55);
        assert!((fill.bounds.origin.x.0 - 20.5).abs() < 0.01);
        assert!((stroke.bounds.origin.x.0 - 20.).abs() < 0.01);
        assert!((stroke.bounds.size.width.0 - 58.66667).abs() < 0.01);
        assert!((fill.bounds.size.width.0 - 57.66667).abs() < 0.01);
    }

    #[test]
    fn the_preview_scales_single_cell_gaps() {
        let mut view = PreviewView {
            cols: 6,
            rows: 6,
            gap: 8,
            caption: String::new(),
        };
        assert!((cell(&view, 0, 0).x - 8. * 176. / 1600.).abs() < 0.001);
        view.gap = 64;
        for cols in 2..=12 {
            for rows in 2..=12 {
                view.cols = cols;
                view.rows = rows;
                let first = cell(&view, 0, 0);
                assert!(
                    first.width > 0. && first.height > 0. && first.x > 0.,
                    "{view:?}"
                );
                let last = cell(&view, cols - 1, rows - 1);
                assert!((last.x + last.width + first.x - 176.).abs() < 0.001);
                assert!((last.y + last.height + first.y - 110.).abs() < 0.001);
            }
        }
        assert!(cell(&view, 0, 0).x < 64. * 176. / 1600.);
    }

    #[test]
    fn extreme_grids_paint_every_cell() {
        struct Preview(PreviewView);
        impl Render for Preview {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                grid_preview(&self.0)
            }
        }
        for (n, gap) in [(2, 0), (12, 0), (12, 64)] {
            let mut w = TestWindow::open((196., 200.), move |_, _| {
                Preview(PreviewView {
                    cols: n,
                    rows: n,
                    gap,
                    caption: "Grid".into(),
                })
            });
            let scale = w.update(|w, _| w.scale_factor());
            let paths = w.paths();
            assert_eq!(paths.len(), 2 * n as usize * n as usize);
            for pair in paths.as_chunks::<2>().0 {
                assert_eq!(pair[0].color.as_solid().unwrap().a, 0.30);
                assert_eq!(pair[1].color.as_solid().unwrap().a, 0.55);
                for path in pair {
                    let width = path.bounds.size.width.0 / scale;
                    assert!(width > 0. && width < 100. && path.bounds.size.height.0 > 0.);
                }
            }
        }
    }
}

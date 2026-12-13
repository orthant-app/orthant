//! The overlay grid's selection logic, ported from Orthant's
//! `lib/overlay/grid_selection.dart`: which cell a point is in, the block a
//! drag or the keyboard spans, where that block lands, and where its preview
//! draws in the panel.

use crate::geometry::{WinRect, grid_block};

/// One cell of the overlay grid, zero-indexed from the top-left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Cell {
    pub col: u32,
    pub row: u32,
}

/// A rectangular block of cells, inclusive at both ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellBlock {
    pub c0: u32,
    pub r0: u32,
    pub c1: u32,
    pub r1: u32,
}

/// Which way an arrow key moves the grid selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GridDirection {
    Left,
    Right,
    Up,
    Down,
}

impl GridDirection {
    pub const ALL: [GridDirection; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];
}

/// The cell containing `local`, a point in grid-local coordinates within a
/// grid of size `grid` divided into `cols` x `rows`. Clamped: the pointer
/// routinely leaves the grid mid-drag, and an edge cell is the useful answer
/// there (`pointToCell`).
pub fn point_to_cell(local: (f64, f64), grid: (f64, f64), cols: u32, rows: u32) -> Cell {
    debug_assert!(cols > 0 && rows > 0, "a grid has at least one cell");
    let cell_w = grid.0 / f64::from(cols);
    let cell_h = grid.1 / f64::from(rows);
    // Dart's `floor().clamp(0, n - 1)` on an int; clamping the float first is
    // the same answer and keeps the cast in range.
    let index = |v: f64, n: u32| v.floor().clamp(0.0, f64::from(n - 1)) as u32;
    Cell {
        col: index(local.0 / cell_w, cols),
        row: index(local.1 / cell_h, rows),
    }
}

/// The block spanned by a drag from `anchor` to `focus`, in either direction
/// (`blockFrom`).
pub fn block_from(anchor: Cell, focus: Cell) -> CellBlock {
    CellBlock {
        c0: anchor.col.min(focus.col),
        r0: anchor.row.min(focus.row),
        c1: anchor.col.max(focus.col),
        r1: anchor.row.max(focus.row),
    }
}

/// The selection, as `(anchor, focus)`, after an arrow press
/// (`moveSelectionFor`). Nothing selected starts at the top-left cell,
/// whichever arrow; a bare arrow collapses to one cell and walks it; with
/// `extend` the anchor stays and the focus moves. Clamped at the edges, never
/// wrapped. Always answers both cells; `Option` keeps the Dart record's
/// nullable inputs and outputs one shape.
pub fn move_selection_for(
    anchor: Option<Cell>,
    focus: Option<Cell>,
    dir: GridDirection,
    extend: bool,
    cols: u32,
    rows: u32,
) -> (Option<Cell>, Option<Cell>) {
    let Some(focus) = focus else {
        let start = Cell { col: 0, row: 0 };
        return (Some(start), Some(start));
    };
    let (dc, dr): (i64, i64) = match dir {
        GridDirection::Left => (-1, 0),
        GridDirection::Right => (1, 0),
        GridDirection::Up => (0, -1),
        GridDirection::Down => (0, 1),
    };
    debug_assert!(cols > 0 && rows > 0, "a grid has at least one cell");
    let step = |v: u32, d: i64, n: u32| (i64::from(v) + d).clamp(0, i64::from(n) - 1) as u32;
    let moved = Cell {
        col: step(focus.col, dc, cols),
        row: step(focus.row, dr, rows),
    };
    if extend {
        (Some(anchor.unwrap_or(focus)), Some(moved))
    } else {
        (Some(moved), Some(moved))
    }
}

/// Where a window covering `block` lands on a `cols` x `rows` grid over
/// `display`, in global placement space (`targetRect`). Delegates to
/// `grid_block`, the single placement formula; `scale` converts the
/// device-independent `gap`, and is 1 on macOS.
pub fn target_rect(
    block: CellBlock,
    display: WinRect,
    cols: u32,
    rows: u32,
    gap: f64,
    scale: f64,
) -> WinRect {
    grid_block(
        display, cols, rows, block.c0, block.c1, block.r0, block.r1, gap, scale,
    )
}

/// A global rect in panel-local coordinates (`previewToLocal`): subtract the
/// display origin, divide by its `scale`. The panel covers the display's
/// visible frame exactly.
pub fn preview_to_local(global: WinRect, display: WinRect, scale: f64) -> WinRect {
    WinRect::new(
        (global.x - display.x) / scale,
        (global.y - display.y) / scale,
        global.width / scale,
        global.height / scale,
    )
}

#[cfg(test)]
mod tests {
    //! Every test of Orthant's `test/grid_selection_test.dart`, cited by name,
    //! with its expected values as it states them. `expect(a, b)` on rects is
    //! exact equality in Dart and is `assert_eq!` here. The gap-dependent
    //! `targetRect` cases also run at gaps 0, 8 and 64 against the fixture
    //! (see `geometry::tests`, which holds the reader and the tolerance).

    use super::*;
    use crate::geometry::tests::{GAPS, assert_rect_near, placement, placements};

    const fn cell(col: u32, row: u32) -> Cell {
        Cell { col, row }
    }

    /// `CellBlock(c0, c1, r0, r1)` in the Dart's argument order, so each
    /// expected block reads as its test writes it.
    const fn blk(c0: u32, c1: u32, r0: u32, r1: u32) -> CellBlock {
        CellBlock { c0, r0, c1, r1 }
    }

    const fn rect(x: f64, y: f64, w: f64, h: f64) -> WinRect {
        WinRect::new(x, y, w, h)
    }

    /// 100 x 60 per cell at 6 x 6.
    const GRID: (f64, f64) = (600.0, 360.0);
    const FRAME: WinRect = rect(0.0, 0.0, 1200.0, 600.0);
    const SECOND: WinRect = rect(1440.0, 25.0, 1200.0, 600.0);
    const HIDPI: WinRect = rect(561.0, -2160.0, 3840.0, 2088.0);

    // ---- arrow-key selection ------------------------------------------

    /// The Dart test's `move` helper: bare arrow, 6 x 6, unless told.
    fn mv(
        anchor: Option<Cell>,
        focus: Option<Cell>,
        d: GridDirection,
        extend: bool,
        cols: u32,
        rows: u32,
    ) -> (Cell, Cell) {
        let (a, f) = move_selection_for(anchor, focus, d, extend, cols, rows);
        (a.expect("an anchor"), f.expect("a focus"))
    }

    fn bare(anchor: Option<Cell>, focus: Option<Cell>, d: GridDirection) -> (Cell, Cell) {
        mv(anchor, focus, d, false, 6, 6)
    }

    fn shift(anchor: Cell, focus: Cell, d: GridDirection) -> (Cell, Cell) {
        mv(Some(anchor), Some(focus), d, true, 6, 6)
    }

    /// 'the first press selects the top-left cell, whichever arrow it was'
    #[test]
    fn the_first_press_selects_the_top_left_cell_whichever_arrow() {
        for d in GridDirection::ALL {
            assert_eq!(bare(None, None, d), (cell(0, 0), cell(0, 0)), "{d:?}");
        }
    }

    /// 'a bare arrow walks a single cell'
    #[test]
    fn a_bare_arrow_walks_a_single_cell() {
        let s = bare(Some(cell(2, 2)), Some(cell(2, 2)), GridDirection::Right);
        assert_eq!(s, (cell(3, 2), cell(3, 2)));
        let s = bare(Some(s.0), Some(s.1), GridDirection::Down);
        assert_eq!(s, (cell(3, 3), cell(3, 3)));
    }

    /// 'a bare arrow collapses a block instead of sliding it'
    #[test]
    fn a_bare_arrow_collapses_a_block_instead_of_sliding_it() {
        let (a, f) = bare(Some(cell(1, 1)), Some(cell(4, 3)), GridDirection::Left);
        assert_eq!(a, f);
        assert_eq!(f, cell(3, 3));
    }

    /// 'shift extends from the anchor'
    #[test]
    fn shift_extends_from_the_anchor() {
        let (a, f) = shift(cell(1, 1), cell(1, 1), GridDirection::Right);
        assert_eq!(a, cell(1, 1));
        assert_eq!(f, cell(2, 1));
        assert_eq!(block_from(a, f), blk(1, 2, 1, 1));
    }

    /// 'shift shrinks coming back, and crosses the anchor cleanly'
    #[test]
    fn shift_shrinks_coming_back_and_crosses_the_anchor_cleanly() {
        let s = (cell(2, 2), cell(4, 2));
        let s = shift(s.0, s.1, GridDirection::Left);
        assert_eq!(block_from(s.0, s.1), blk(2, 3, 2, 2));
        let s = shift(s.0, s.1, GridDirection::Left);
        let s = shift(s.0, s.1, GridDirection::Left);
        assert_eq!(s.1, cell(1, 2));
        assert_eq!(block_from(s.0, s.1), blk(1, 2, 2, 2));
    }

    /// 'the edges clamp rather than wrap'
    #[test]
    fn the_edges_clamp_rather_than_wrap() {
        assert_eq!(
            bare(None, Some(cell(0, 0)), GridDirection::Left).1,
            cell(0, 0)
        );
        assert_eq!(
            bare(None, Some(cell(0, 0)), GridDirection::Up).1,
            cell(0, 0)
        );
        assert_eq!(
            bare(None, Some(cell(5, 5)), GridDirection::Right).1,
            cell(5, 5)
        );
        assert_eq!(
            bare(None, Some(cell(5, 5)), GridDirection::Down).1,
            cell(5, 5)
        );
    }

    /// 'clamping respects a non-square grid'
    #[test]
    fn clamping_respects_a_non_square_grid() {
        assert_eq!(
            mv(None, Some(cell(9, 1)), GridDirection::Right, false, 10, 3).1,
            cell(9, 1)
        );
        assert_eq!(
            mv(None, Some(cell(9, 2)), GridDirection::Down, false, 10, 3).1,
            cell(9, 2)
        );
    }

    /// 'an extended selection at the edge stops without losing the anchor'
    #[test]
    fn an_extended_selection_at_the_edge_stops_without_losing_the_anchor() {
        let (a, f) = shift(cell(4, 0), cell(5, 0), GridDirection::Right);
        assert_eq!(a, cell(4, 0), "the anchor never moves");
        assert_eq!(f, cell(5, 0));
    }

    /// Extending with a focus but no anchor anchors at the old focus (the
    /// Dart's `anchor ?? focus`), not at the moved cell. No Dart test states
    /// it; added at review.
    #[test]
    fn extending_with_no_anchor_anchors_at_the_old_focus() {
        let (a, f) = mv(None, Some(cell(2, 2)), GridDirection::Right, true, 6, 6);
        assert_eq!(a, cell(2, 2));
        assert_eq!(f, cell(3, 2));
        assert_eq!(block_from(a, f), blk(2, 3, 2, 2));
    }

    // ---- pointToCell ---------------------------------------------------

    /// 'maps a point to the cell containing it'
    #[test]
    fn maps_a_point_to_the_cell_containing_it() {
        assert_eq!(point_to_cell((0.0, 0.0), GRID, 6, 6), cell(0, 0));
        assert_eq!(point_to_cell((150.0, 90.0), GRID, 6, 6), cell(1, 1));
        assert_eq!(point_to_cell((599.0, 359.0), GRID, 6, 6), cell(5, 5));
    }

    /// 'clamps outside the grid instead of returning an invalid index'
    #[test]
    fn clamps_outside_the_grid_instead_of_returning_an_invalid_index() {
        assert_eq!(point_to_cell((-40.0, -40.0), GRID, 6, 6), cell(0, 0));
        assert_eq!(point_to_cell((9999.0, 9999.0), GRID, 6, 6), cell(5, 5));
    }

    // ---- blockFrom -----------------------------------------------------

    /// 'normalises a top-left to bottom-right drag'
    #[test]
    fn normalises_a_top_left_to_bottom_right_drag() {
        assert_eq!(block_from(cell(1, 1), cell(3, 2)), blk(1, 3, 1, 2));
    }

    /// 'normalises a bottom-right to top-left drag identically'
    #[test]
    fn normalises_a_bottom_right_to_top_left_drag_identically() {
        assert_eq!(block_from(cell(3, 2), cell(1, 1)), blk(1, 3, 1, 2));
    }

    /// 'a single cell is a 1x1 block'
    #[test]
    fn a_single_cell_is_a_1x1_block() {
        assert_eq!(block_from(cell(2, 4), cell(2, 4)), blk(2, 2, 4, 4));
    }

    // ---- targetRect ----------------------------------------------------

    /// 'the whole grid is the whole visible frame'
    #[test]
    fn the_whole_grid_is_the_whole_visible_frame() {
        assert_eq!(target_rect(blk(0, 5, 0, 5), FRAME, 6, 6, 0.0, 1.0), FRAME);
    }

    /// 'the left half is exactly half'
    #[test]
    fn the_left_half_is_exactly_half() {
        assert_eq!(
            target_rect(blk(0, 2, 0, 5), FRAME, 6, 6, 0.0, 1.0),
            rect(0.0, 0.0, 600.0, 600.0)
        );
    }

    /// 'the left two-thirds is exactly two-thirds'
    #[test]
    fn the_left_two_thirds_is_exactly_two_thirds() {
        assert_eq!(
            target_rect(blk(0, 3, 0, 5), FRAME, 6, 6, 0.0, 1.0),
            rect(0.0, 0.0, 800.0, 600.0)
        );
    }

    /// 'a rect is offset by the display origin'
    #[test]
    fn a_rect_is_offset_by_the_display_origin() {
        assert_eq!(
            target_rect(blk(0, 2, 0, 5), SECOND, 6, 6, 0.0, 1.0),
            rect(1440.0, 25.0, 600.0, 600.0)
        );
    }

    /// 'honours a non-zero gap via the shared formula'
    #[test]
    fn honours_a_non_zero_gap_via_the_shared_formula() {
        assert_eq!(
            target_rect(blk(0, 5, 0, 5), FRAME, 6, 6, 10.0, 1.0),
            rect(10.0, 10.0, 1180.0, 580.0)
        );
    }

    /// 'converts the gap with the display scale, exactly as gridBlock does':
    /// stated at a 16 pt gap; the fixture's `scaled_150` and `scaled_100`
    /// rows hold 0, 8 and 64, where the scaled and unscaled rects differ at
    /// 8 and 64 and coincide at 0.
    #[test]
    fn converts_the_gap_with_the_display_scale_exactly_as_grid_block_does() {
        let b = blk(0, 2, 0, 2);
        let scaled = target_rect(b, HIDPI, 6, 6, 16.0, 1.5);
        assert_eq!(scaled, grid_block(HIDPI, 6, 6, 0, 2, 0, 2, 16.0, 1.5));
        assert_ne!(
            scaled,
            target_rect(b, HIDPI, 6, 6, 16.0, 1.0),
            "ignoring the scale places a 16 px gap where 24 belongs"
        );
        for gap in GAPS {
            let scaled = target_rect(b, HIDPI, 6, 6, gap, 1.5);
            let plain = target_rect(b, HIDPI, 6, 6, gap, 1.0);
            assert_eq!(scaled, grid_block(HIDPI, 6, 6, 0, 2, 0, 2, gap, 1.5));
            assert_rect_near(
                scaled,
                placement("scaled_150", gap),
                &format!("scaled at {gap}"),
            );
            assert_rect_near(
                plain,
                placement("scaled_100", gap),
                &format!("unscaled at {gap}"),
            );
            assert_eq!(
                scaled == plain,
                gap == 0.0,
                "scale matters exactly when there is a gap, at {gap}"
            );
        }
    }

    /// Every `targetRect` case of the fixture at gaps 0, 8 and 64: the tests
    /// in this group and 'a configurable grid', each named in its row.
    #[test]
    fn target_rect_matches_orthant_at_gaps_0_8_and_64() {
        let rows: Vec<_> = placements()
            .into_iter()
            .filter(|(r, _)| r.via == "targetRect")
            .collect();
        assert!(rows.len() >= 3 * 15, "the fixture lost its targetRect rows");
        for (r, want) in rows {
            let b = CellBlock {
                c0: r.c0,
                r0: r.r0,
                c1: r.c1,
                r1: r.r1,
            };
            let got = target_rect(b, r.frame, r.cols, r.rows, r.gap, r.scale);
            assert_rect_near(got, want, &format!("{} at gap {}", r.name, r.gap));
        }
    }

    // ---- previewToLocal ------------------------------------------------

    /// 'subtracts the display origin so the preview draws in panel space'
    #[test]
    fn subtracts_the_display_origin_so_the_preview_draws_in_panel_space() {
        let global = rect(1440.0, 25.0, 600.0, 600.0);
        assert_eq!(
            preview_to_local(global, SECOND, 1.0),
            rect(0.0, 0.0, 600.0, 600.0)
        );
    }

    /// 'divides by the scale: panel-local logical pixels, not display units'
    #[test]
    fn divides_by_the_scale_panel_local_logical_pixels_not_display_units() {
        let global = rect(561.0 + 300.0, -2160.0 + 150.0, 1500.0, 900.0);
        assert_eq!(
            preview_to_local(global, HIDPI, 1.5),
            rect(200.0, 100.0, 1000.0, 600.0)
        );
    }

    /// 'is the inverse of origin + local x scale'
    #[test]
    fn is_the_inverse_of_origin_plus_local_times_scale() {
        let frame = rect(-1733.0, -1958.0, 2294.0, 1366.0);
        let local = rect(12.5, 40.0, 300.0, 220.0);
        let global = rect(
            frame.x + local.x * 1.5,
            frame.y + local.y * 1.5,
            local.width * 1.5,
            local.height * 1.5,
        );
        assert_eq!(preview_to_local(global, frame, 1.5), local);
    }

    // ---- a configurable grid -------------------------------------------

    /// 'pointToCell honours a non-square grid'
    #[test]
    fn point_to_cell_honours_a_non_square_grid() {
        let size = (100.0, 100.0);
        assert_eq!(point_to_cell((26.0, 13.0), size, 4, 8), cell(1, 1));
        assert_eq!(point_to_cell((99.0, 99.0), size, 4, 8), cell(3, 7));
        assert_eq!(point_to_cell((500.0, -20.0), size, 4, 8), cell(3, 0));
    }

    /// 'targetRect divides by the grid it is given'
    #[test]
    fn target_rect_divides_by_the_grid_it_is_given() {
        assert_eq!(
            target_rect(blk(0, 0, 0, 0), FRAME, 4, 4, 0.0, 1.0),
            rect(0.0, 0.0, 300.0, 150.0)
        );
        assert_eq!(
            target_rect(blk(0, 0, 0, 0), FRAME, 8, 8, 0.0, 1.0),
            rect(0.0, 0.0, 150.0, 75.0)
        );
    }

    /// 'a full selection is the whole display at every grid size'
    #[test]
    fn a_full_selection_is_the_whole_display_at_every_grid_size() {
        for n in [2, 4, 6, 8, 12] {
            assert_eq!(
                target_rect(blk(0, n - 1, 0, n - 1), FRAME, n, n, 0.0, 1.0),
                FRAME,
                "covering every cell must mean the display at {n} x {n}"
            );
        }
    }

    /// 'gaps inset the outer edge and separate the cells'
    #[test]
    fn gaps_inset_the_outer_edge_and_separate_the_cells() {
        let frame = rect(0.0, 0.0, 1000.0, 1000.0);
        assert_eq!(
            target_rect(blk(0, 0, 0, 1), frame, 2, 2, 10.0, 1.0),
            rect(10.0, 10.0, 485.0, 980.0)
        );
    }

    /// 'a full selection with gaps is the display minus the edge inset'
    #[test]
    fn a_full_selection_with_gaps_is_the_display_minus_the_edge_inset() {
        let frame = rect(0.0, 0.0, 1000.0, 1000.0);
        assert_eq!(
            target_rect(blk(0, 5, 0, 5), frame, 6, 6, 10.0, 1.0),
            rect(10.0, 10.0, 980.0, 980.0),
            "the gutters are consumed by the span; only the edge remains"
        );
    }

    /// A gap-dependent case at 8 must differ from the same case at 0: the
    /// fixture, not this test, says by how much. Guards the fixture itself
    /// against a generator that ignored its gap.
    #[test]
    fn the_fixture_differs_by_gap() {
        for name in ["whole_grid", "inset_column", "full_with_gaps", "scaled_150"] {
            assert_ne!(placement(name, 0.0), placement(name, 8.0), "{name}");
            assert_ne!(placement(name, 8.0), placement(name, 64.0), "{name}");
        }
    }
}

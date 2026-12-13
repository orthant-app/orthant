//! The grid's placement geometry, ported from Orthant's Dart:
//! `lib/core/geometry.dart` (`WinRect`, `kMinPlacedCell`, `gapForPlacement`,
//! `gridBlock`) and `lib/core/grid_config.dart` (the overlay's size constants
//! and `gridCellsSizeFor`).
//!
//! All geometry is top-left-origin global placement space: points on macOS,
//! physical pixels on Windows. Gaps and the size floor are device-independent
//! and converted by a display's `scale`, here and nowhere else.
//!
//! Every operation is written in the order the Dart writes it, so the two
//! compute the same IEEE doubles (Rust contracts no multiply-add without
//! being asked).

/// A rectangle in global placement space, top-left origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WinRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl WinRect {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// The grid a fresh install starts with (`kDefaultGridCols`, `kDefaultGridRows`).
pub const DEFAULT_GRID_COLS: u32 = 6;
pub const DEFAULT_GRID_ROWS: u32 = 6;
/// The cell area's width as a fraction of the display's (`kGridWidthFraction`).
pub const GRID_WIDTH_FRACTION: f64 = 0.25;
/// Clamps on the cell area's width, in points (`kGridMinWidth`, `kGridMaxWidth`).
pub const GRID_MIN_WIDTH: f64 = 280.0;
pub const GRID_MAX_WIDTH: f64 = 560.0;
/// Floor on a miniature cell's height, in points (`kGridMinCellHeight`).
pub const GRID_MIN_CELL_HEIGHT: f64 = 22.0;
/// The smallest cell a placement may produce, device-independent (`kMinPlacedCell`).
pub const MIN_PLACED_CELL: f64 = 40.0;

/// The on-screen size of the overlay's cell area for a display of `width` x
/// `height` points: a fraction of the width, clamped, carrying the display's
/// aspect ratio unless that would make a row shorter than the floor
/// (`gridCellsSizeFor`).
pub fn grid_cells_size_for(width: f64, height: f64, rows: u32) -> (f64, f64) {
    let w = (width * GRID_WIDTH_FRACTION).clamp(GRID_MIN_WIDTH, GRID_MAX_WIDTH);
    let proportional = w * (height / width);
    (w, proportional.max(f64::from(rows) * GRID_MIN_CELL_HEIGHT))
}

/// The gap `grid_block` actually uses for the block `c0..=c1` x `r0..=r1`
/// (`gapForPlacement`): the requested `gap`, reduced only as far as keeps the
/// block at or above `MIN_PLACED_CELL`, and measured against the block, not
/// the grid. In `frame`'s units.
#[allow(clippy::too_many_arguments)]
pub fn gap_for_placement(
    frame: WinRect,
    cols: u32,
    rows: u32,
    c0: u32,
    c1: u32,
    r0: u32,
    r1: u32,
    gap: f64,
    scale: f64,
) -> f64 {
    if gap <= 0.0 {
        return 0.0;
    }
    debug_assert!(cols > 0 && rows > 0, "a grid has at least one cell");
    debug_assert!(c0 <= c1 && r0 <= r1, "a block runs low to high");
    // Both sizes are device-independent and the frame is not: each is
    // converted once, here. At scale 1 both products are exact.
    let g = gap * scale;
    let floor = MIN_PLACED_CELL * scale;
    // `span/n * extent - g * (span/n + 1) >= floor`, solved for g, multiplied
    // through by n, as the Dart states it.
    let limit = |extent: f64, n: u32, span: u32| {
        (f64::from(span) * extent - floor * f64::from(n)) / f64::from(span + n)
    };
    let w = limit(frame.width, cols, c1 - c0 + 1);
    let h = limit(frame.height, rows, r1 - r0 + 1);
    let most = if w < h { w } else { h };
    if most <= 0.0 {
        return 0.0; // even zero gap cannot reach the floor; cells still divide the frame
    }
    if g < most { g } else { most }
}

/// The rect of the block `c0..=c1` x `r0..=r1` on a `cols` x `rows` grid over
/// `frame`, outer edges inset by the gap and cells separated by it
/// (`gridBlock`). The single placement formula.
#[allow(clippy::too_many_arguments)]
pub fn grid_block(
    frame: WinRect,
    cols: u32,
    rows: u32,
    c0: u32,
    c1: u32,
    r0: u32,
    r1: u32,
    gap: f64,
    scale: f64,
) -> WinRect {
    debug_assert!(cols > 0 && rows > 0, "a grid has at least one cell");
    let gap = gap_for_placement(frame, cols, rows, c0, c1, r0, r1, gap, scale);
    let usable_x = frame.x + gap;
    let usable_y = frame.y + gap;
    let usable_w = frame.width - 2.0 * gap;
    let usable_h = frame.height - 2.0 * gap;
    let cell_w = (usable_w - f64::from(cols - 1) * gap) / f64::from(cols);
    let cell_h = (usable_h - f64::from(rows - 1) * gap) / f64::from(rows);
    let x = usable_x + f64::from(c0) * (cell_w + gap);
    let y = usable_y + f64::from(r0) * (cell_h + gap);
    let w = f64::from(c1 - c0 + 1) * cell_w + f64::from(c1 - c0) * gap;
    let h = f64::from(r1 - r0 + 1) * cell_h + f64::from(r1 - r0) * gap;
    WinRect::new(x, y, w, h)
}

#[cfg(test)]
pub(crate) mod tests {
    //! Orthant's `test/grid_config_test.dart` (the `gridCellsSizeFor` tests)
    //! and `test/geometry_test.dart` (the `gridBlock` and gap-clamping tests),
    //! each cited by name. Values a Dart test states are copied as it states
    //! them and compared as it compares them: `expect(a, b)` on doubles is
    //! exact equality, `closeTo` keeps its tolerance.
    //!
    //! Where a test states a gap-dependent case at one gap only, it also runs
    //! at gaps 0, 8 and 64 against `tests/fixtures/geometry_expectations.json`,
    //! which `geometry_expectations_test.dart` writes by
    //! calling Orthant's own functions. Those values are compared within
    //! `FIXTURE_TOLERANCE`.

    use super::*;
    use serde_json::Value;

    /// `kMinGridAxis`, `kMaxGridAxis`, `kMaxGapSize` (`lib/settings/settings.dart`):
    /// the steppers' bounds, which the gap clamp has to survive.
    const MIN_GRID_AXIS: u32 = 2;
    const MAX_GRID_AXIS: u32 = 12;
    const MAX_GAP_SIZE: u32 = 64;

    /// The gaps every gap-dependent case runs at: off, a typical gap, the
    /// largest the settings allow.
    pub(crate) const GAPS: [f64; 3] = [0.0, 8.0, 64.0];

    /// Absolute tolerance for values read from the fixture. Rust and Dart
    /// compute the same IEEE doubles here (same operations, same order), but
    /// the values travel through JSON: Dart writes the shortest round-tripping
    /// decimal, and serde_json's default float parser (no `float_roundtrip`
    /// feature) may land one ULP away. One ULP of a coordinate under 8192 is
    /// under 2e-12; 1e-9 is Orthant's own `closeTo` tolerance in
    /// `geometry_test.dart`, far below anything a window could show, and far
    /// above the parser's error. Gap-sensitive values differ by whole points.
    pub(crate) const FIXTURE_TOLERANCE: f64 = 1e-9;

    const FIXTURE: &str = include_str!("../tests/fixtures/geometry_expectations.json");

    pub(crate) fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture is JSON")
    }

    pub(crate) fn num(v: &Value) -> f64 {
        v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
    }

    pub(crate) fn uint(v: &Value) -> u32 {
        v.as_u64()
            .unwrap_or_else(|| panic!("not an unsigned integer: {v}")) as u32
    }

    pub(crate) fn rect_of(v: &Value) -> WinRect {
        let a = v.as_array().expect("a rect is [x, y, width, height]");
        WinRect::new(num(&a[0]), num(&a[1]), num(&a[2]), num(&a[3]))
    }

    /// One fixture row's inputs: frame, cols, rows, (c0, c1, r0, r1), gap, scale.
    pub(crate) struct Row {
        pub name: String,
        pub via: String,
        pub frame: WinRect,
        pub cols: u32,
        pub rows: u32,
        pub c0: u32,
        pub c1: u32,
        pub r0: u32,
        pub r1: u32,
        pub gap: f64,
        pub scale: f64,
    }

    pub(crate) fn row(v: &Value) -> Row {
        let b = &v["block"];
        Row {
            name: v["name"].as_str().expect("name").to_owned(),
            via: v["via"].as_str().expect("via").to_owned(),
            frame: rect_of(&v["frame"]),
            cols: uint(&v["cols"]),
            rows: uint(&v["rows"]),
            c0: uint(&b["c0"]),
            c1: uint(&b["c1"]),
            r0: uint(&b["r0"]),
            r1: uint(&b["r1"]),
            gap: num(&v["gap"]),
            scale: num(&v["scale"]),
        }
    }

    pub(crate) fn assert_rect_near(got: WinRect, want: WinRect, what: &str) {
        let pairs = [
            ("x", got.x, want.x),
            ("y", got.y, want.y),
            ("width", got.width, want.width),
            ("height", got.height, want.height),
        ];
        for (field, g, w) in pairs {
            assert!(
                (g - w).abs() <= FIXTURE_TOLERANCE,
                "{what}: {field} is {g}, Orthant gives {w} (got {got:?}, want {want:?})"
            );
        }
    }

    /// The fixture's placement rows, at every gap.
    pub(crate) fn placements() -> Vec<(Row, WinRect)> {
        fixture()["placements"]
            .as_array()
            .expect("placements")
            .iter()
            .map(|v| (row(v), rect_of(&v["rect"])))
            .collect()
    }

    /// The fixture's placement for `name` at `gap`.
    pub(crate) fn placement(name: &str, gap: f64) -> WinRect {
        placements()
            .into_iter()
            .find(|(r, _)| r.name == name && r.gap == gap)
            .unwrap_or_else(|| panic!("no placement {name} at gap {gap}"))
            .1
    }

    fn gaps_used() -> Vec<(Row, f64)> {
        fixture()["gaps_used"]
            .as_array()
            .expect("gaps_used")
            .iter()
            .map(|v| (row(v), num(&v["gap_used"])))
            .collect()
    }

    fn gap_used(name: &str, gap: f64) -> f64 {
        gaps_used()
            .into_iter()
            .find(|(r, _)| r.name == name && r.gap == gap)
            .unwrap_or_else(|| panic!("no gap row {name} at gap {gap}"))
            .1
    }

    fn block(
        frame: WinRect,
        (cols, rows): (u32, u32),
        c0: u32,
        c1: u32,
        r0: u32,
        r1: u32,
        gap: f64,
    ) -> WinRect {
        grid_block(frame, cols, rows, c0, c1, r0, r1, gap, 1.0)
    }

    /// `effectiveGapFor`: `gapForPlacement` at a single cell, as the Dart
    /// defines it. Not part of the port's interface; the tests that call it
    /// in Dart call this.
    fn effective_gap_for(frame: WinRect, cols: u32, rows: u32, gap: f64) -> f64 {
        gap_for_placement(frame, cols, rows, 0, 0, 0, 0, gap, 1.0)
    }

    // ---- test/grid_config_test.dart ------------------------------------

    /// 'the grid divides into halves and thirds on both axes'
    #[test]
    fn the_grid_divides_into_halves_and_thirds_on_both_axes() {
        assert_eq!(DEFAULT_GRID_COLS % 2, 0);
        assert_eq!(DEFAULT_GRID_COLS % 3, 0);
        assert_eq!(DEFAULT_GRID_ROWS % 2, 0);
        assert_eq!(DEFAULT_GRID_ROWS % 3, 0);
    }

    /// 'the cell area is a fraction of the display width'
    #[test]
    fn the_cell_area_is_a_fraction_of_the_display_width() {
        let (w, _) = grid_cells_size_for(1470.0, 956.0, DEFAULT_GRID_ROWS);
        assert!((w - 367.5).abs() <= 0.01, "{w}");
    }

    /// 'a very wide display clamps rather than growing without bound'
    #[test]
    fn a_very_wide_display_clamps_rather_than_growing_without_bound() {
        assert_eq!(
            grid_cells_size_for(3440.0, 1440.0, DEFAULT_GRID_ROWS).0,
            GRID_MAX_WIDTH
        );
    }

    /// 'a very small display clamps up to stay hittable'
    #[test]
    fn a_very_small_display_clamps_up_to_stay_hittable() {
        assert_eq!(
            grid_cells_size_for(800.0, 600.0, DEFAULT_GRID_ROWS).0,
            GRID_MIN_WIDTH
        );
    }

    /// 'the CELL AREA carries the display aspect ratio, so the grid reads as a
    /// miniature of the screen'
    #[test]
    fn the_cell_area_carries_the_display_aspect_ratio() {
        let (w, h) = grid_cells_size_for(1600.0, 1000.0, DEFAULT_GRID_ROWS);
        assert!((h / w - 1000.0 / 1600.0).abs() <= 0.0001);
    }

    /// 'every ordinary display keeps its aspect ratio in the cell area'
    #[test]
    fn every_ordinary_display_keeps_its_aspect_ratio_in_the_cell_area() {
        for (dw, dh) in [
            (1470.0, 956.0),
            (1920.0, 1050.0),
            (2560.0, 1440.0),
            (3440.0, 1440.0),
        ] {
            let (w, h) = grid_cells_size_for(dw, dh, DEFAULT_GRID_ROWS);
            assert!(
                (h / w - dh / dw).abs() <= 0.0001,
                "cells must match the display ratio for {dw}x{dh}"
            );
        }
    }

    /// 'an extreme ultrawide trades exact proportion for a hittable row'
    #[test]
    fn an_extreme_ultrawide_trades_exact_proportion_for_a_hittable_row() {
        let (_, h) = grid_cells_size_for(7680.0, 1440.0, DEFAULT_GRID_ROWS);
        assert!(h / f64::from(DEFAULT_GRID_ROWS) >= GRID_MIN_CELL_HEIGHT);
        let (w, h) = grid_cells_size_for(1920.0, 1050.0, DEFAULT_GRID_ROWS);
        assert!((h / w - 1050.0 / 1920.0).abs() <= 0.0001);
    }

    /// 'the row floor tracks the live grid, not a fixed six'
    #[test]
    fn the_row_floor_tracks_the_live_grid_not_a_fixed_six() {
        for rows in [4, 6, 12] {
            let (_, h) = grid_cells_size_for(7680.0, 1440.0, rows);
            assert!(
                h / f64::from(rows) >= GRID_MIN_CELL_HEIGHT,
                "every row must clear the floor at {rows} rows"
            );
        }
    }

    // ---- test/geometry_test.dart: gridBlock ----------------------------

    /// 'WinRect has value equality'
    #[test]
    fn win_rect_has_value_equality() {
        assert_eq!(
            WinRect::new(1.0, 2.0, 3.0, 4.0),
            WinRect::new(1.0, 2.0, 3.0, 4.0)
        );
        assert!(WinRect::new(1.0, 2.0, 3.0, 4.0) != WinRect::new(0.0, 2.0, 3.0, 4.0));
    }

    /// 'gridBlock with no gap: left half of a 2x2 grid'
    #[test]
    fn grid_block_with_no_gap_left_half_of_a_2x2_grid() {
        let f = WinRect::new(0.0, 0.0, 1440.0, 900.0);
        assert_eq!(
            block(f, (2, 2), 0, 0, 0, 1, 0.0),
            WinRect::new(0.0, 0.0, 720.0, 900.0)
        );
    }

    /// 'gridBlock with no gap: top-right quarter'
    #[test]
    fn grid_block_with_no_gap_top_right_quarter() {
        let f = WinRect::new(0.0, 0.0, 1440.0, 900.0);
        assert_eq!(
            block(f, (2, 2), 1, 1, 0, 0, 0.0),
            WinRect::new(720.0, 0.0, 720.0, 450.0)
        );
    }

    /// 'gridBlock with gap insets edges and gutters'
    #[test]
    fn grid_block_with_gap_insets_edges_and_gutters() {
        let f = WinRect::new(0.0, 0.0, 1000.0, 1000.0);
        assert_eq!(
            block(f, (2, 2), 0, 0, 0, 0, 10.0),
            WinRect::new(10.0, 10.0, 485.0, 485.0)
        );
        assert_eq!(
            block(f, (2, 2), 1, 1, 0, 0, 10.0),
            WinRect::new(505.0, 10.0, 485.0, 485.0)
        );
    }

    /// 'gridBlock spanning both columns (maximize) with gap = frame minus edge'
    #[test]
    fn grid_block_spanning_both_columns_with_gap_is_frame_minus_edge() {
        let f = WinRect::new(0.0, 0.0, 1000.0, 1000.0);
        assert_eq!(
            block(f, (2, 2), 0, 1, 0, 1, 10.0),
            WinRect::new(10.0, 10.0, 980.0, 980.0)
        );
    }

    /// Every `gridBlock` case of the fixture, at gaps 0, 8 and 64: the four
    /// tests above, 'placement does not depend on the grid a block is written
    /// on', 'windows that keep their gap tile exactly' and 'a frame too small
    /// for any gap falls back to none', each named in the fixture row.
    #[test]
    fn grid_block_matches_orthant_at_gaps_0_8_and_64() {
        let rows: Vec<_> = placements()
            .into_iter()
            .filter(|(r, _)| r.via == "gridBlock")
            .collect();
        assert!(rows.len() >= 3 * 10, "the fixture lost its gridBlock rows");
        for (r, want) in rows {
            let got = grid_block(
                r.frame, r.cols, r.rows, r.c0, r.c1, r.r0, r.r1, r.gap, r.scale,
            );
            assert_rect_near(got, want, &format!("{} at gap {}", r.name, r.gap));
        }
    }

    /// Every `gapForPlacement` case of the fixture, at gaps 0, 8 and 64.
    #[test]
    fn gap_for_placement_matches_orthant_at_gaps_0_8_and_64() {
        let rows = gaps_used();
        assert!(rows.len() >= 3 * 9, "the fixture lost its gap rows");
        for (r, want) in rows {
            let got = gap_for_placement(
                r.frame, r.cols, r.rows, r.c0, r.c1, r.r0, r.r1, r.gap, r.scale,
            );
            assert!(
                (got - want).abs() <= FIXTURE_TOLERANCE,
                "{} at gap {}: {got}, Orthant gives {want}",
                r.name,
                r.gap
            );
        }
    }

    // ---- test/geometry_test.dart: gap clamping -------------------------

    /// A 13" MacBook's visible frame, the smallest display Orthant ships on.
    const LAPTOP: WinRect = WinRect::new(0.0, 25.0, 1280.0, 775.0);
    const WIDE: WinRect = WinRect::new(0.0, 0.0, 1440.0, 800.0);

    /// 'the settings bounds cannot produce a non-positive cell' (already every
    /// gap 0..=64, so 0, 8 and 64 among them)
    #[test]
    fn the_settings_bounds_cannot_produce_a_non_positive_cell() {
        for cols in MIN_GRID_AXIS..=MAX_GRID_AXIS {
            for rows in MIN_GRID_AXIS..=MAX_GRID_AXIS {
                for gap in 0..=MAX_GAP_SIZE {
                    let r = block(LAPTOP, (cols, rows), 0, 0, 0, 0, f64::from(gap));
                    assert!(
                        r.width > 0.0,
                        "{cols} x {rows} at {gap}pt gave width {}",
                        r.width
                    );
                    assert!(
                        r.height > 0.0,
                        "{cols} x {rows} at {gap}pt gave height {}",
                        r.height
                    );
                }
            }
        }
    }

    /// 'a block stays inside the frame at every allowed setting': stated at
    /// `kMaxGapSize` (64); run at 0, 8 and 64.
    #[test]
    fn a_block_stays_inside_the_frame_at_every_allowed_setting() {
        for gap in GAPS {
            for cols in MIN_GRID_AXIS..=MAX_GRID_AXIS {
                for rows in MIN_GRID_AXIS..=MAX_GRID_AXIS {
                    let r = block(LAPTOP, (cols, rows), 0, cols - 1, 0, rows - 1, gap);
                    assert!(r.x >= LAPTOP.x);
                    assert!(r.y >= LAPTOP.y);
                    assert!(r.x + r.width <= LAPTOP.x + LAPTOP.width + 0.001);
                    assert!(r.y + r.height <= LAPTOP.y + LAPTOP.height + 0.001);
                }
            }
        }
    }

    /// 'a gap that fits is used exactly as given'
    #[test]
    fn a_gap_that_fits_is_used_exactly_as_given() {
        assert_eq!(effective_gap_for(LAPTOP, 6, 6, 8.0), 8.0);
        assert_eq!(effective_gap_for(LAPTOP, 2, 2, 64.0), 64.0);
        assert_eq!(
            block(
                WinRect::new(0.0, 0.0, 1000.0, 1000.0),
                (2, 2),
                0,
                0,
                0,
                0,
                10.0
            ),
            WinRect::new(10.0, 10.0, 485.0, 485.0)
        );
    }

    /// 'an impossible gap is reduced, not rejected': stated at 64, where it
    /// is the point; the fixture's `laptop_one_cell_12x12` covers 0 and 8,
    /// where nothing is reduced (both bounds would be false there).
    #[test]
    fn an_impossible_gap_is_reduced_not_rejected() {
        let g = effective_gap_for(LAPTOP, 12, 12, 64.0);
        assert!(g < 64.0);
        assert!(g > 0.0);
        for gap in GAPS {
            assert!(
                (effective_gap_for(LAPTOP, 12, 12, gap) - gap_used("laptop_one_cell_12x12", gap))
                    .abs()
                    <= FIXTURE_TOLERANCE
            );
        }
    }

    /// 'the grid-wide clamp is the placement clamp at its worst case' (its
    /// own loop runs 0, 8 and 64). In Rust `effective_gap_for` is the test
    /// helper above, defined as the Dart defines it, so this cannot fail
    /// unless the helper changes; ported for completeness, and backed by the
    /// fixture's `laptop_one_cell_*` rows, which are Orthant's own values.
    #[test]
    fn the_grid_wide_clamp_is_the_placement_clamp_at_its_worst_case() {
        for n in [2, 4, 6, 8, 12] {
            for gap in GAPS {
                assert_eq!(
                    effective_gap_for(LAPTOP, n, n, gap),
                    gap_for_placement(LAPTOP, n, n, 0, 0, 0, 0, gap, 1.0),
                    "{n} x {n} at {gap}"
                );
                let want = gap_used(&format!("laptop_one_cell_{n}x{n}"), gap);
                assert!(
                    (effective_gap_for(LAPTOP, n, n, gap) - want).abs() <= FIXTURE_TOLERANCE,
                    "{n} x {n} at {gap}"
                );
            }
        }
    }

    /// 'a bigger block keeps more of the gap it asked for': stated at 64; the
    /// fixture gives 0 and 8, where neither block is clamped and the strict
    /// `lessThan` does not hold (the two are equal).
    #[test]
    fn a_bigger_block_keeps_more_of_the_gap_it_asked_for() {
        let gap_for =
            |c0, c1, r0, r1, gap| gap_for_placement(WIDE, 12, 12, c0, c1, r0, r1, gap, 1.0);
        assert_eq!(
            gap_for(0, 5, 0, 11, 64.0),
            64.0,
            "a left half is not at risk"
        );
        assert!(
            (gap_for(0, 0, 0, 0, 64.0) - 320.0 / 13.0).abs() <= 1e-9,
            "one cell of twelfths still needs the clamp"
        );
        assert!(gap_for(0, 0, 0, 0, 64.0) < gap_for(0, 5, 0, 11, 64.0));
        for gap in GAPS {
            assert!(
                (gap_for(0, 5, 0, 11, gap) - gap_used("left_half_12x12", gap)).abs()
                    <= FIXTURE_TOLERANCE
            );
            assert!(
                (gap_for(0, 0, 0, 0, gap) - gap_used("one_cell_12x12", gap)).abs()
                    <= FIXTURE_TOLERANCE
            );
            assert!(gap_for(0, 0, 0, 0, gap) <= gap_for(0, 5, 0, 11, gap));
        }
    }

    /// 'the floor holds for the block, whatever the grid': stated at 64; run
    /// at 0, 8 and 64.
    #[test]
    fn the_floor_holds_for_the_block_whatever_the_grid() {
        for gap in GAPS {
            for c0 in 0..12 {
                for c1 in c0..12 {
                    let r = block(WIDE, (12, 12), c0, c1, 0, 0, gap);
                    assert!(
                        r.width >= MIN_PLACED_CELL - 1e-9,
                        "columns {c0}..{c1} at {gap}"
                    );
                    assert!(
                        r.height >= MIN_PLACED_CELL - 1e-9,
                        "columns {c0}..{c1} at {gap}"
                    );
                    assert!(r.x + r.width <= WIDE.width + 1e-9);
                }
            }
        }
    }

    /// 'placement does not depend on the grid a block is written on': stated
    /// at 64, including `thirds.x == 64`, the requested gap surviving; run at
    /// 0, 8 and 64, where `thirds.x` is the fixture's value (the gap itself).
    #[test]
    fn placement_does_not_depend_on_the_grid_a_block_is_written_on() {
        let place = |cols, rows, c1, r1, gap| block(WIDE, (cols, rows), 0, c1, 0, r1, gap);
        assert_eq!(place(3, 1, 1, 0, 64.0).x, 64.0);
        for gap in GAPS {
            let thirds = place(3, 1, 1, 0, gap);
            assert!(
                (place(6, 6, 3, 5, gap).width - thirds.width).abs() <= 1e-9,
                "at {gap}"
            );
            assert!(
                (place(6, 6, 3, 5, gap).x - thirds.x).abs() <= 1e-9,
                "at {gap}"
            );
            assert!(
                (place(12, 12, 7, 11, gap).width - thirds.width).abs() <= 1e-9,
                "at {gap}"
            );
            assert!(
                (place(12, 12, 7, 11, gap).x - thirds.x).abs() <= 1e-9,
                "at {gap}"
            );
            assert!(
                (thirds.x - placement("thirds_3x1", gap).x).abs() <= FIXTURE_TOLERANCE,
                "at {gap}"
            );
        }
    }

    /// 'a block loses gap only when it would otherwise go under the floor':
    /// stated at 64; the classification runs at 0, 8 and 64. Its last two
    /// assertions (both branches non-empty) hold only at 64: at 0 and 8 every
    /// block of this frame fits, so nothing is reduced, which the loop
    /// asserts instead.
    #[test]
    fn a_block_loses_gap_only_when_it_would_otherwise_go_under_the_floor() {
        for g in GAPS {
            let size_at = |extent: f64, span: u32| {
                (f64::from(span) / 12.0) * extent - g * (f64::from(span) / 12.0 + 1.0)
            };
            let (mut kept, mut reduced) = (0, 0);
            for c0 in 0..12 {
                for c1 in c0..12 {
                    for r0 in 0..12 {
                        for r1 in r0..12 {
                            let used = gap_for_placement(WIDE, 12, 12, c0, c1, r0, r1, g, 1.0);
                            let fits = size_at(1440.0, c1 - c0 + 1) >= MIN_PLACED_CELL
                                && size_at(800.0, r1 - r0 + 1) >= MIN_PLACED_CELL;
                            let at = format!("cols {c0}..{c1}, rows {r0}..{r1} at gap {g}");
                            if fits {
                                assert_eq!(used, g, "gap was reduced for {at}, which fits");
                                kept += 1;
                            } else {
                                assert!(used < g, "gap was kept for {at}");
                                reduced += 1;
                            }
                        }
                    }
                }
            }
            assert!(kept > 0);
            if g == 64.0 {
                assert!(reduced > 0);
            } else {
                assert_eq!(reduced, 0, "nothing on this frame needs reducing at {g}");
            }
        }
    }

    /// 'windows that keep their gap tile exactly': stated at 64; run at 0, 8
    /// and 64 (the fixture's `tile_*` rows hold Orthant's rects).
    #[test]
    fn windows_that_keep_their_gap_tile_exactly() {
        for gap in GAPS {
            for split in [1, 2, 3, 4, 6, 8, 11] {
                let left = block(WIDE, (12, 12), 0, split - 1, 0, 11, gap);
                let right = block(WIDE, (12, 12), split, 11, 0, 11, gap);
                assert!(
                    (right.x - (left.x + left.width) - gap).abs() <= 1e-9,
                    "split at {split}, gap {gap}"
                );
            }
        }
    }

    /// 'the floor holds for the block, whatever the grid', where the width
    /// binds: a portrait frame (800 x 1280) and the laptop at 12 x 2, at gaps
    /// 0, 8 and 64. Every other clamped case is height-bound. The fixture's
    /// `portrait_*` and `laptop_12x2_one_cell` rows hold Orthant's values.
    #[test]
    fn the_floor_holds_where_the_width_binds() {
        let portrait = WinRect::new(0.0, 0.0, 800.0, 1280.0);
        for gap in GAPS {
            for c0 in 0..12 {
                for c1 in c0..12 {
                    let r = block(portrait, (12, 12), c0, c1, 0, 0, gap);
                    assert!(
                        r.width >= MIN_PLACED_CELL - 1e-9,
                        "columns {c0}..{c1} at {gap}: {}",
                        r.width
                    );
                    assert!(r.x + r.width <= portrait.width + 1e-9);
                }
            }
            let r = block(LAPTOP, (12, 2), 0, 0, 0, 0, gap);
            assert!(
                r.width >= MIN_PLACED_CELL - 1e-9,
                "laptop 12 x 2 at {gap}: {}",
                r.width
            );
        }
        // At 64 the width is what clamps: the gap used is the width's limit,
        // well under the height's.
        assert!(gap_used("portrait_one_cell", 64.0) < 64.0);
        assert!(gap_used("laptop_12x2_one_cell", 64.0) < 64.0);
        assert_eq!(gap_used("portrait_two_columns", 64.0), 64.0);
    }

    // ---- test/display_scale_test.dart: gridBlock on a scaled display ---

    /// 'the gap is device-independent: 16 at scale 1.5 is 24 pixels'
    #[test]
    fn the_gap_is_device_independent_16_at_scale_1_5_is_24_pixels() {
        let frame = WinRect::new(1920.0, 0.0, 2880.0, 1560.0); // 150 %, physical pixels
        let r = grid_block(frame, 2, 2, 0, 0, 0, 1, 16.0, 1.5);
        assert_eq!(r, grid_block(frame, 2, 2, 0, 0, 0, 1, 24.0, 1.0));
        assert_eq!(r.x, 1920.0 + 24.0);
        assert_eq!(r.width, (2880.0 - 3.0 * 24.0) / 2.0);
    }

    /// 'the size floor scales too, so a cell never drops under 40 points':
    /// stated at a 30 pt gap; the fixture's `scaled_floor` rows hold 0, 8 and
    /// 64 (clamped at 64, where the cell is again exactly 80 px).
    #[test]
    fn the_size_floor_scales_too_so_a_cell_never_drops_under_40_points() {
        let square = WinRect::new(0.0, 0.0, 1000.0, 1000.0);
        let r = grid_block(square, 10, 1, 0, 0, 0, 0, 30.0, 2.0);
        assert!(
            (r.width - MIN_PLACED_CELL * 2.0).abs() <= 1e-9,
            "{}",
            r.width
        );
        for gap in GAPS {
            let r = grid_block(square, 10, 1, 0, 0, 0, 0, gap, 2.0);
            assert!(
                r.width >= MIN_PLACED_CELL * 2.0 - 1e-9,
                "at {gap}: {}",
                r.width
            );
            assert!(
                (gap_for_placement(square, 10, 1, 0, 0, 0, 0, gap, 2.0)
                    - gap_used("scaled_floor", gap))
                .abs()
                    <= FIXTURE_TOLERANCE
            );
        }
    }

    /// 'a frame too small for any gap falls back to none': stated at 64; the
    /// fixture's `tiny_one_cell` rows hold 0, 8 and 64.
    #[test]
    fn a_frame_too_small_for_any_gap_falls_back_to_none() {
        let tiny = WinRect::new(0.0, 0.0, 200.0, 120.0);
        assert_eq!(effective_gap_for(tiny, 12, 12, 64.0), 0.0);
        for gap in GAPS {
            let r = block(tiny, (12, 12), 0, 0, 0, 0, gap);
            assert!(r.width > 0.0);
            assert!(r.height > 0.0);
        }
    }
}

//! Built-in shortcuts and user-defined regions, with 1.2.0's persisted names.

use crate::geometry::{WinRect, grid_block};
use crate::platform::{DisplayInfo, Rect};

const MAX_REGION_AXIS: u32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionCommand {
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Maximize,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutCommand {
    ShowGrid,
    LeftHalf,
    RightHalf,
    TopHalf,
    BottomHalf,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Maximize,
    Center,
}

impl ShortcutCommand {
    pub const ALL: [Self; 11] = [
        Self::ShowGrid,
        Self::LeftHalf,
        Self::RightHalf,
        Self::TopHalf,
        Self::BottomHalf,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
        Self::Maximize,
        Self::Center,
    ];

    pub const fn json_name(self) -> &'static str {
        match self {
            Self::ShowGrid => "showGrid",
            Self::LeftHalf => "leftHalf",
            Self::RightHalf => "rightHalf",
            Self::TopHalf => "topHalf",
            Self::BottomHalf => "bottomHalf",
            Self::TopLeft => "topLeft",
            Self::TopRight => "topRight",
            Self::BottomLeft => "bottomLeft",
            Self::BottomRight => "bottomRight",
            Self::Maximize => "maximize",
            Self::Center => "center",
        }
    }

    pub fn from_json_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| command.json_name() == name)
    }

    pub const fn region(self) -> Option<RegionCommand> {
        Some(match self {
            Self::ShowGrid => return None,
            Self::LeftHalf => RegionCommand::LeftHalf,
            Self::RightHalf => RegionCommand::RightHalf,
            Self::TopHalf => RegionCommand::TopHalf,
            Self::BottomHalf => RegionCommand::BottomHalf,
            Self::TopLeft => RegionCommand::TopLeft,
            Self::TopRight => RegionCommand::TopRight,
            Self::BottomLeft => RegionCommand::BottomLeft,
            Self::BottomRight => RegionCommand::BottomRight,
            Self::Maximize => RegionCommand::Maximize,
            Self::Center => RegionCommand::Center,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandRef {
    BuiltIn(ShortcutCommand),
    Custom(String),
}

impl CommandRef {
    const CUSTOM_PREFIX: &str = "custom:";

    pub fn json_name(&self) -> String {
        match self {
            Self::BuiltIn(command) => command.json_name().into(),
            Self::Custom(id) => format!("{}{id}", Self::CUSTOM_PREFIX),
        }
    }

    pub fn try_parse(name: &str) -> Option<Self> {
        if let Some(id) = name.strip_prefix(Self::CUSTOM_PREFIX) {
            return (!id.is_empty()).then(|| Self::Custom(id.into()));
        }
        ShortcutCommand::from_json_name(name).map(Self::BuiltIn)
    }
}

/// A saved cell block with its own grid dimensions, independent of live settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomRegion {
    pub id: String,
    pub name: String,
    pub cols: u32,
    pub rows: u32,
    pub c0: u32,
    pub c1: u32,
    pub r0: u32,
    pub r1: u32,
}

impl CustomRegion {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: String,
        name: String,
        cols: u32,
        rows: u32,
        c0: u32,
        c1: u32,
        r0: u32,
        r1: u32,
    ) -> Option<Self> {
        if id.is_empty()
            // Dart's String.trim also treats the BOM as whitespace.
            || name.chars().all(|c| c.is_whitespace() || c == '\u{feff}')
            || !(1..=MAX_REGION_AXIS).contains(&cols)
            || !(1..=MAX_REGION_AXIS).contains(&rows)
            || c0 > c1
            || c1 >= cols
            || r0 > r1
            || r1 >= rows
        {
            return None;
        }
        Some(Self {
            id,
            name,
            cols,
            rows,
            c0,
            c1,
            r0,
            r1,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionNameKind {
    FullScreen,
    Left,
    Right,
    Top,
    Bottom,
    Custom,
}

/// The name kind and reduced fraction for a valid block on its grid.
pub fn suggest_region(
    cols: u32,
    rows: u32,
    c0: u32,
    c1: u32,
    r0: u32,
    r1: u32,
) -> (RegionNameKind, String) {
    use RegionNameKind::*;
    let full_width = c0 == 0 && c1 == cols - 1;
    let full_height = r0 == 0 && r1 == rows - 1;
    if full_width && full_height {
        (FullScreen, String::new())
    } else if full_height && c0 == 0 {
        (Left, fraction(c1 + 1, cols))
    } else if full_height && c1 == cols - 1 {
        (Right, fraction(cols - c0, cols))
    } else if full_width && r0 == 0 {
        (Top, fraction(r1 + 1, rows))
    } else if full_width && r1 == rows - 1 {
        (Bottom, fraction(rows - r0, rows))
    } else {
        (Custom, String::new())
    }
}

fn fraction(n: u32, d: u32) -> String {
    let (mut a, mut b) = (n, d);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    match (n / a, d / a) {
        (1, 2) => "½",
        (1, 3) => "⅓",
        (2, 3) => "⅔",
        (1, 4) => "¼",
        (3, 4) => "¾",
        (1, 5) => "⅕",
        (2, 5) => "⅖",
        (3, 5) => "⅗",
        (4, 5) => "⅘",
        (1, 6) => "⅙",
        (5, 6) => "⅚",
        (1, 8) => "⅛",
        (3, 8) => "⅜",
        (5, 8) => "⅝",
        (7, 8) => "⅞",
        (n, d) => return format!("{n}/{d}"),
    }
    .into()
}

/// The stable English suggestion written to preferences.
pub fn suggest_region_name(cols: u32, rows: u32, c0: u32, c1: u32, r0: u32, r1: u32) -> String {
    let (kind, fraction) = suggest_region(cols, rows, c0, c1, r0, r1);
    match kind {
        RegionNameKind::FullScreen => "Full screen".into(),
        RegionNameKind::Left => format!("Left {fraction}"),
        RegionNameKind::Right => format!("Right {fraction}"),
        RegionNameKind::Top => format!("Top {fraction}"),
        RegionNameKind::Bottom => format!("Bottom {fraction}"),
        RegionNameKind::Custom => "Custom region".into(),
    }
}

pub fn is_generated_name(region: &CustomRegion) -> bool {
    region.name
        == suggest_region_name(
            region.cols,
            region.rows,
            region.c0,
            region.c1,
            region.r0,
            region.r1,
        )
}

/// Refines each axis to a multiple of its saved denominator so the region
/// can be edited at the live grid's granularity without changing its shape.
pub fn refine_for_editing(region: &CustomRegion, grid_cols: u32, grid_rows: u32) -> CustomRegion {
    let cols = finer_axis(region.cols, grid_cols);
    let rows = finer_axis(region.rows, grid_rows);
    let col_factor = cols / region.cols;
    let row_factor = rows / region.rows;
    CustomRegion {
        cols,
        rows,
        c0: region.c0 * col_factor,
        c1: (region.c1 + 1) * col_factor - 1,
        r0: region.r0 * row_factor,
        r1: (region.r1 + 1) * row_factor - 1,
        ..region.clone()
    }
}

fn finer_axis(stored: u32, wanted: u32) -> u32 {
    if wanted <= stored || wanted > MAX_REGION_AXIS {
        return stored;
    }
    let multiple = wanted.div_ceil(stored) * stored;
    if multiple <= MAX_REGION_AXIS {
        multiple
    } else {
        stored
    }
}

/// Computes a built-in placement within the display's visible frame.
/// Center preserves the current size up to the gap-inset frame.
pub fn rect_for_command(
    command: RegionCommand,
    frame: WinRect,
    current: WinRect,
    gap: f64,
    scale: f64,
) -> WinRect {
    let (c0, c1, r0, r1) = match command {
        RegionCommand::LeftHalf => (0, 0, 0, 1),
        RegionCommand::RightHalf => (1, 1, 0, 1),
        RegionCommand::TopHalf => (0, 1, 0, 0),
        RegionCommand::BottomHalf => (0, 1, 1, 1),
        RegionCommand::TopLeft => (0, 0, 0, 0),
        RegionCommand::TopRight => (1, 1, 0, 0),
        RegionCommand::BottomLeft => (0, 0, 1, 1),
        RegionCommand::BottomRight => (1, 1, 1, 1),
        RegionCommand::Maximize => (0, 1, 0, 1),
        RegionCommand::Center => {
            let g = gap * scale;
            let w = current.width.min(frame.width - 2.0 * g);
            let h = current.height.min(frame.height - 2.0 * g);
            return WinRect::new(
                frame.x + (frame.width - w) / 2.0,
                frame.y + (frame.height - h) / 2.0,
                w,
                h,
            );
        }
    };
    grid_block(frame, 2, 2, c0, c1, r0, r1, gap, scale)
}

/// Returns the placement for a shortcut, if it names a region.
pub fn rect_for(
    command: &CommandRef,
    frame: WinRect,
    current: WinRect,
    regions: &[CustomRegion],
    gap: f64,
    scale: f64,
) -> Option<WinRect> {
    match command {
        CommandRef::BuiltIn(command) => Some(rect_for_command(
            command.region()?,
            frame,
            current,
            gap,
            scale,
        )),
        CommandRef::Custom(id) => {
            let region = regions.iter().find(|region| region.id == *id)?;
            Some(grid_block(
                frame,
                region.cols,
                region.rows,
                region.c0,
                region.c1,
                region.r0,
                region.r1,
                gap,
                scale,
            ))
        }
    }
}

/// Whether the rectangles share positive area.
pub fn overlaps(a: WinRect, b: WinRect) -> bool {
    overlap_area(a, b) > 0.0
}

fn overlap_area(a: WinRect, b: WinRect) -> f64 {
    let w = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
    let h = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
    w.max(0.0) * h.max(0.0)
}

fn visible_frame(rect: Rect) -> WinRect {
    WinRect::new(rect.x, rect.y, rect.w, rect.h)
}

/// Chooses the largest visible overlap, keeping the earlier display on ties
/// and the first if the window overlaps none.
pub fn display_containing(window: WinRect, displays: &[DisplayInfo]) -> Option<DisplayInfo> {
    let (first, rest) = displays.split_first()?;
    let mut best = first;
    let mut best_area = overlap_area(window, visible_frame(first.visible));
    for display in rest {
        let area = overlap_area(window, visible_frame(display.visible));
        if area > best_area {
            best = display;
            best_area = area;
        }
    }
    Some(*best)
}

/// If the platform reports no displays, use the cursor's display only when
/// the window is already on it.
pub fn resolve_direct_display(
    window: WinRect,
    displays: &[DisplayInfo],
    cursor_display: Option<&DisplayInfo>,
) -> Option<DisplayInfo> {
    display_containing(window, displays).or_else(|| {
        cursor_display
            .filter(|display| overlaps(window, visible_frame(display.visible)))
            .copied()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::DisplayId;

    #[test]
    fn shortcut_names_and_region_mapping_keep_the_persisted_order() {
        use RegionCommand as R;
        let expected = [
            ("showGrid", None),
            ("leftHalf", Some(R::LeftHalf)),
            ("rightHalf", Some(R::RightHalf)),
            ("topHalf", Some(R::TopHalf)),
            ("bottomHalf", Some(R::BottomHalf)),
            ("topLeft", Some(R::TopLeft)),
            ("topRight", Some(R::TopRight)),
            ("bottomLeft", Some(R::BottomLeft)),
            ("bottomRight", Some(R::BottomRight)),
            ("maximize", Some(R::Maximize)),
            ("center", Some(R::Center)),
        ];
        for (command, (name, region)) in ShortcutCommand::ALL.into_iter().zip(expected) {
            assert_eq!(command.json_name(), name);
            assert_eq!(ShortcutCommand::from_json_name(name), Some(command));
            assert_eq!(command.region(), region);
        }
    }

    #[test]
    fn command_refs_round_trip_only_recognized_names_and_nonempty_custom_ids() {
        for invalid in ["", "custom:", "unknown", "ShowGrid"] {
            assert_eq!(CommandRef::try_parse(invalid), None);
        }
        for (name, reference) in [
            ("showGrid", CommandRef::BuiltIn(ShortcutCommand::ShowGrid)),
            ("custom:abc", CommandRef::Custom("abc".into())),
        ] {
            assert_eq!(CommandRef::try_parse(name), Some(reference.clone()));
            assert_eq!(reference.json_name(), name);
        }
    }

    #[test]
    fn rejects_regions_with_invalid_identity_dimensions_or_bounds() {
        for (id, name, cols, rows, c0, c1, r0, r1) in [
            ("", "Reading", 2, 2, 0, 0, 0, 0),
            ("abc", " \t", 2, 2, 0, 0, 0, 0),
            ("abc", " \t\u{feff}\u{2002}\u{feff}", 2, 2, 0, 0, 0, 0),
            ("abc", "Reading", 0, 2, 0, 0, 0, 0),
            ("abc", "Reading", 2, 0, 0, 0, 0, 0),
            ("abc", "Reading", 13, 2, 0, 0, 0, 0),
            ("abc", "Reading", 2, 13, 0, 0, 0, 0),
            ("abc", "Reading", 2, 2, 1, 0, 0, 0),
            ("abc", "Reading", 2, 2, 0, 0, 1, 0),
            ("abc", "Reading", 2, 2, 0, 2, 0, 0),
            ("abc", "Reading", 2, 2, 0, 0, 0, 2),
        ] {
            assert!(
                CustomRegion::new(id.into(), name.into(), cols, rows, c0, c1, r0, r1).is_none(),
                "{id:?} {name:?} {cols}x{rows}, {c0}..={c1}, {r0}..={r1}"
            );
        }
        assert!(CustomRegion::new("abc".into(), "Reading".into(), 12, 1, 11, 11, 0, 0).is_some());
    }

    #[test]
    fn names_edge_regions_with_reduced_fractions() {
        for (span, cols, fraction) in [
            (1, 2, "½"),
            (1, 3, "⅓"),
            (2, 3, "⅔"),
            (8, 12, "⅔"),
            (1, 4, "¼"),
            (3, 4, "¾"),
            (1, 5, "⅕"),
            (2, 5, "⅖"),
            (3, 5, "⅗"),
            (4, 5, "⅘"),
            (1, 6, "⅙"),
            (5, 6, "⅚"),
            (1, 8, "⅛"),
            (3, 8, "⅜"),
            (5, 8, "⅝"),
            (7, 8, "⅞"),
            (3, 7, "3/7"),
        ] {
            assert_eq!(
                suggest_region(cols, 1, 0, span - 1, 0, 0),
                (RegionNameKind::Left, fraction.into())
            );
            assert_eq!(
                suggest_region_name(cols, 1, 0, span - 1, 0, 0),
                format!("Left {fraction}")
            );
        }
        for (cols, rows, c0, c1, r0, r1, name) in [
            (4, 4, 0, 3, 0, 3, "Full screen"),
            (4, 4, 1, 3, 0, 3, "Right ¾"),
            (2, 4, 0, 1, 0, 0, "Top ¼"),
            (2, 4, 0, 1, 3, 3, "Bottom ¼"),
            (4, 4, 0, 2, 0, 2, "Custom region"),
        ] {
            assert_eq!(suggest_region_name(cols, rows, c0, c1, r0, r1), name);
        }
    }

    #[test]
    fn a_generated_name_matches_only_the_shapes_exact_stored_english() {
        for (name, generated) in [
            ("Left ⅔", true),
            ("Left ½", false),
            ("left ⅔", false),
            ("Left ⅔ ", false),
            ("Gauche ⅔", false),
            ("Reading", false),
        ] {
            let region = CustomRegion::new("abc".into(), name.into(), 3, 1, 0, 1, 0, 0).unwrap();
            assert_eq!(is_generated_name(&region), generated, "{name:?}");
        }
    }

    #[test]
    fn refining_uses_the_smallest_fitting_multiple_without_moving_the_region() {
        let region = CustomRegion::new("abc".into(), "Reading".into(), 3, 1, 0, 1, 0, 0).unwrap();
        let refined = refine_for_editing(&region, 5, 4);
        assert_eq!(
            refined,
            CustomRegion::new("abc".into(), "Reading".into(), 6, 4, 0, 3, 0, 3).unwrap()
        );
        let frame = WinRect::new(0.0, 0.0, 1200.0, 750.0);
        let command = CommandRef::Custom("abc".into());
        let expected = Some(WinRect::new(12.0, 12.0, 780.0, 726.0));
        for region in [region, refined] {
            assert_eq!(
                rect_for(&command, frame, frame, &[region], 8.0, 1.5),
                expected
            );
        }

        let region = CustomRegion::new("abc".into(), "Reading".into(), 7, 11, 1, 3, 4, 7).unwrap();
        assert_eq!(refine_for_editing(&region, 12, 12), region);
    }

    #[test]
    fn direct_regions_use_the_scaled_gap_on_visible_placement_space() {
        use RegionCommand::*;
        let frame = WinRect::new(-100.0, 50.0, 1200.0, 900.0);
        let current = WinRect::new(20.0, 30.0, 300.0, 200.0);
        for (command, expected) in [
            (LeftHalf, WinRect::new(-88.0, 62.0, 582.0, 876.0)),
            (RightHalf, WinRect::new(506.0, 62.0, 582.0, 876.0)),
            (TopHalf, WinRect::new(-88.0, 62.0, 1176.0, 432.0)),
            (BottomHalf, WinRect::new(-88.0, 506.0, 1176.0, 432.0)),
            (TopLeft, WinRect::new(-88.0, 62.0, 582.0, 432.0)),
            (TopRight, WinRect::new(506.0, 62.0, 582.0, 432.0)),
            (BottomLeft, WinRect::new(-88.0, 506.0, 582.0, 432.0)),
            (BottomRight, WinRect::new(506.0, 506.0, 582.0, 432.0)),
            (Maximize, WinRect::new(-88.0, 62.0, 1176.0, 876.0)),
            (Center, WinRect::new(350.0, 400.0, 300.0, 200.0)),
        ] {
            assert_eq!(
                rect_for_command(command, frame, current, 8.0, 1.5),
                expected,
                "{command:?}"
            );
        }
    }

    #[test]
    fn center_shrinks_oversized_axes_to_the_inset_frame() {
        let frame = WinRect::new(-100.0, 50.0, 1200.0, 900.0);
        let oversized = WinRect::new(0.0, 0.0, 1500.0, 1000.0);
        for (scale, expected) in [
            (1.0, WinRect::new(-92.0, 58.0, 1184.0, 884.0)),
            (1.5, WinRect::new(-88.0, 62.0, 1176.0, 876.0)),
        ] {
            assert_eq!(
                rect_for_command(RegionCommand::Center, frame, oversized, 8.0, scale),
                expected
            );
        }
    }

    #[test]
    fn only_window_placement_commands_yield_rectangles() {
        let frame = WinRect::new(0.0, 0.0, 1200.0, 750.0);
        let regions =
            [CustomRegion::new("abc".into(), "Reading".into(), 3, 1, 0, 1, 0, 0).unwrap()];
        for command in [
            CommandRef::BuiltIn(ShortcutCommand::ShowGrid),
            CommandRef::Custom("missing".into()),
        ] {
            assert_eq!(rect_for(&command, frame, frame, &regions, 0.0, 1.0), None);
        }
        assert_eq!(
            rect_for(
                &CommandRef::BuiltIn(ShortcutCommand::RightHalf),
                frame,
                frame,
                &regions,
                0.0,
                1.0
            ),
            Some(WinRect::new(600.0, 0.0, 600.0, 750.0))
        );
    }

    fn displays() -> [DisplayInfo; 2] {
        [
            DisplayInfo {
                id: DisplayId(1),
                frame: Rect {
                    x: -1000.0,
                    y: 0.0,
                    w: 1000.0,
                    h: 800.0,
                },
                visible: Rect {
                    x: -1000.0,
                    y: 80.0,
                    w: 1000.0,
                    h: 720.0,
                },
                scale: 1.0,
            },
            DisplayInfo {
                id: DisplayId(2),
                frame: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 1000.0,
                    h: 800.0,
                },
                visible: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 1000.0,
                    h: 800.0,
                },
                scale: 1.5,
            },
        ]
    }

    #[test]
    fn display_selection_uses_largest_visible_overlap_with_stable_fallbacks() {
        let displays = displays();
        for (window, chosen) in [
            // On the first display's menu bar, with a smaller piece on the second.
            (WinRect::new(-200.0, 0.0, 250.0, 40.0), displays[1]),
            (WinRect::new(-300.0, 200.0, 400.0, 70.0), displays[0]),
            (WinRect::new(-200.0, 200.0, 400.0, 70.0), displays[0]),
            (WinRect::new(1100.0, 300.0, 100.0, 70.0), displays[0]),
        ] {
            assert_eq!(display_containing(window, &displays), Some(chosen));
        }
    }

    #[test]
    fn direct_display_falls_back_to_cursor_only_for_positive_visible_overlap() {
        let displays = displays();
        let cursor = &displays[0];
        let overlapping = WinRect::new(-100.0, 90.0, 200.0, 20.0);
        let touches = WinRect::new(-100.0, 60.0, 200.0, 20.0);
        let visible = WinRect::new(-1000.0, 80.0, 1000.0, 720.0);
        assert!(overlaps(overlapping, visible));
        assert!(!overlaps(touches, visible));
        assert_eq!(display_containing(overlapping, &[]), None);
        assert_eq!(
            resolve_direct_display(overlapping, &[], Some(cursor)),
            Some(*cursor)
        );
        assert_eq!(resolve_direct_display(touches, &[], Some(cursor)), None);
        assert_eq!(resolve_direct_display(overlapping, &[], None), None);
        assert_eq!(
            resolve_direct_display(touches, &displays, Some(cursor)),
            Some(displays[1])
        );
    }
}

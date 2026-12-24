//! The settings window's frame in physical pixels and its client height in DIP.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedFrame {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub height_dip: i32,
}

impl SavedFrame {
    pub fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split(',');
        let frame = Self {
            left: fields.next()?.parse().ok()?,
            top: fields.next()?.parse().ok()?,
            right: fields.next()?.parse().ok()?,
            bottom: fields.next()?.parse().ok()?,
            height_dip: fields.next()?.parse().ok()?,
        };
        (fields.next().is_none()
            && frame.right > frame.left
            && frame.bottom > frame.top
            && (1..100_000).contains(&frame.height_dip))
        .then_some(frame)
    }

    pub fn text(&self) -> String {
        format!(
            "{},{},{},{},{}",
            self.left, self.top, self.right, self.bottom, self.height_dip
        )
    }

    fn overlap(self, [left, top, right, bottom]: [i32; 4]) -> i64 {
        let width = i64::from(self.right.min(right)) - i64::from(self.left.max(left));
        let height = i64::from(self.bottom.min(bottom)) - i64::from(self.top.max(top));
        width.max(0) * height.max(0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Screen {
    pub frame: [i32; 4],
    pub work: [i32; 4],
    pub dpi: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub screen: usize,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

const WIDTH: i32 = 560;
const OPENING_HEIGHT: i32 = 592;
const MIN_HEIGHT: i32 = 500;

// MulDiv rounds to the nearest pixel.
fn pixels(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi) + 48) / 96) as i32
}

/// As MonitorFromRect does, choose by area. The top left can be an
/// invisible border on the next screen. Requires at least one screen.
pub fn place(
    saved: Option<SavedFrame>,
    screens: &[Screen],
    cursor: (i32, i32),
    border: impl Fn(u32) -> (i32, i32),
) -> Placement {
    let previous = saved.and_then(|frame| {
        screens
            .iter()
            .enumerate()
            .map(|(i, s)| (i, frame.overlap(s.frame)))
            .max_by_key(|&(_, area)| area)
            .filter(|&(_, area)| area > 0)
            .map(|(i, _)| (i, frame))
    });
    let containing = |(x, y)| {
        screens.iter().position(|s| {
            let [left, top, right, bottom] = s.frame;
            (left..right).contains(&x) && (top..bottom).contains(&y)
        })
    };
    let screen = previous
        .map(|(i, _)| i)
        .or_else(|| containing(cursor))
        .or_else(|| containing((0, 0)))
        .unwrap_or(0);
    let Screen {
        work: [l, t, r, b],
        dpi,
        ..
    } = screens[screen];
    let border = border(dpi);
    let (width, minimum) = limits(dpi, b - t, border);
    let dip = previous.map_or(OPENING_HEIGHT, |(_, f)| f.height_dip);
    let height = (pixels(dip, dpi) + border.1).clamp(minimum, b - t);
    let (x, y) = match previous {
        Some((_, frame)) => (frame.left, frame.top),
        None => (l + (r - l - width) / 2, t + (b - t - height) / 2),
    };
    Placement {
        screen,
        left: x.min(r - width).max(l),
        top: y.clamp(t, b - height),
        width,
        height,
    }
}

/// Fixed outer width and least outer height, including the title bar.
pub fn limits(dpi: u32, work_height: i32, border: (i32, i32)) -> (i32, i32) {
    (
        pixels(WIDTH, dpi) + border.0,
        (pixels(MIN_HEIGHT, dpi) + border.1).min(work_height),
    )
}

/// WM_NCHITTEST (WinUser.h). Only offer a vertical resize at the corners.
pub fn hit(code: i32) -> i32 {
    match code {
        10 | 11 => 18, // HTLEFT, HTRIGHT -> HTBORDER
        13 | 14 => 12, // HTTOPLEFT, HTTOPRIGHT -> HTTOP
        16 | 17 => 15, // HTBOTTOMLEFT, HTBOTTOMRIGHT -> HTBOTTOM
        _ => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREENS: [Screen; 2] = [
        Screen {
            frame: [0, 0, 1920, 1080],
            work: [0, 0, 1920, 1040],
            dpi: 96,
        },
        Screen {
            frame: [-3840, 0, 0, 2160],
            work: [-3840, 0, 0, 2080],
            dpi: 192,
        },
    ];

    fn border(dpi: u32) -> (i32, i32) {
        match dpi {
            96 => (16, 39),
            192 => (32, 78),
            _ => unreachable!(),
        }
    }

    const SAVED: SavedFrame = SavedFrame {
        left: 100,
        top: 200,
        right: 660,
        bottom: 831,
        height_dip: 592,
    };

    #[test]
    fn a_saved_frame_round_trips() {
        let text = "100,200,660,831,592";
        assert_eq!(SavedFrame::parse(text), Some(SAVED));
        assert_eq!(SAVED.text(), text);
        for invalid in [
            "",
            "100,200,660,831",
            "100,200,660,831,592,1",
            "100,200,660,831,0",
            "100,200,660,831,100000",
            "100,200,99,831,592",
            "100,200,660,200,592",
            "100,200,660,831,592x",
        ] {
            assert_eq!(SavedFrame::parse(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn a_first_window_is_centred_on_the_cursors_screen() {
        assert_eq!(
            place(None, &SCREENS, (30, 1050), border),
            Placement {
                screen: 0,
                left: 672,
                top: 204,
                width: 576,
                height: 631
            }
        );
        assert_eq!(
            place(None, &SCREENS, (-10, 80), border),
            Placement {
                screen: 1,
                left: -2496,
                top: 409,
                width: 1152,
                height: 1262
            }
        );
        assert_eq!(limits(96, 1040, border(96)), (576, 539));
    }

    #[test]
    fn a_missing_monitor_is_replaced() {
        let saved = SavedFrame {
            left: 1920,
            right: 2496,
            height_dip: 700,
            ..SAVED
        };
        assert_eq!(
            place(Some(saved), &SCREENS, (-100, 50), border),
            Placement {
                screen: 1,
                left: -2496,
                top: 409,
                width: 1152,
                height: 1262
            }
        );
    }

    #[test]
    fn a_rescaled_monitor_keeps_the_size_in_points() {
        let saved = SavedFrame {
            left: -2000,
            right: -1424,
            top: 100,
            bottom: 839,
            height_dip: 700,
        };
        assert_eq!(
            place(Some(saved), &SCREENS, (100, 100), border),
            Placement {
                screen: 1,
                left: -2000,
                top: 100,
                width: 1152,
                height: 1478
            }
        );
    }

    #[test]
    fn a_frame_belongs_to_the_screen_with_most_of_it() {
        let saved = SavedFrame {
            left: -8,
            right: 568,
            top: 800,
            bottom: 1339,
            height_dip: 400,
        };
        assert_eq!(
            place(Some(saved), &SCREENS, (-50, 10), border),
            Placement {
                screen: 0,
                left: 0,
                top: 501,
                width: 576,
                height: 539
            }
        );
    }

    #[test]
    fn a_short_screen_caps_height_and_minimum() {
        let short = Screen {
            frame: [0, 0, 1366, 768],
            work: [0, 48, 1366, 768],
            dpi: 192,
        };
        assert_eq!(
            place(None, &[short], (0, 0), border),
            Placement {
                screen: 0,
                left: 107,
                top: 48,
                width: 1152,
                height: 720
            }
        );
        assert_eq!(limits(192, 720, border(192)), (1152, 720));
    }

    #[test]
    fn the_sides_do_not_resize() {
        assert_eq!([10, 11, 13, 14, 16, 17].map(hit), [18, 18, 12, 12, 15, 15]);
        assert_eq!(
            [-2, -1, 0, 1, 2, 12, 15].map(hit),
            [-2, -1, 0, 1, 2, 12, 15]
        );
    }
}

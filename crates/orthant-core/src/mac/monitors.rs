use crate::platform::Rect;

/// Convert AppKit's bottom-left space to top-left global points.
pub fn to_top_left(r: Rect, primary_height: f64) -> Rect {
    Rect {
        y: primary_height - r.y - r.h,
        ..r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_visible_frame_drops_by_the_menu_bar() {
        let primary = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1050.0,
        };
        assert_eq!(to_top_left(primary, 1080.0), Rect { y: 30.0, ..primary });
    }

    #[test]
    fn display_left_of_and_above_the_primary() {
        let left = Rect {
            x: -1147.0,
            y: 21.0,
            w: 1147.0,
            h: 719.0,
        };
        assert_eq!(
            to_top_left(left, 1080.0),
            Rect {
                x: -1147.0,
                y: 340.0,
                w: 1147.0,
                h: 719.0
            }
        );
    }

    #[test]
    fn frames_flip_against_the_primary_height() {
        for x in [335.0, 586.0] {
            let below = Rect {
                x,
                y: -720.0,
                w: 1280.0,
                h: 690.0,
            };
            assert_eq!(
                to_top_left(below, 1080.0),
                Rect {
                    x,
                    y: 1110.0,
                    w: 1280.0,
                    h: 690.0
                }
            );
        }
    }

    #[test]
    fn conversion_is_its_own_inverse() {
        let original = Rect {
            x: -1147.0,
            y: 21.0,
            w: 1147.0,
            h: 719.0,
        };
        assert_eq!(to_top_left(to_top_left(original, 1080.0), 1080.0), original);
    }
}

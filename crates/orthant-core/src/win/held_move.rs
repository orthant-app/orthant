//! The panel subclass's reference data, and its rule for `WM_MOVE`, as plain
//! data: compiled everywhere so its tests run on any machine. The subclass
//! (`subclass.rs`) applies it.
//!
//! A move across displays during panel creation can synchronously call
//! back into an already borrowed app. Hold moves until the panel is ready,
//! then replay one move at its current origin from the message loop.

/// The panel is placed: from now on a DPI change is a live one.
pub const PLACED: usize = 1;
/// A [`REPLAY`] is posted and not yet received.
pub const MOVE_PENDING: usize = 2;

/// The private message the subclass posts itself: `WM_APP + 0x319` (the
/// settings window's are `0x317` and `0x318`; GPUI's own are `WM_USER + n`).
pub const REPLAY: u32 = 0x8000 + 0x319;

/// What the subclass does with one `WM_MOVE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    /// Hand it to GPUI now.
    Pass,
    /// Keep it from GPUI; post [`REPLAY`] when `post`, which is false while
    /// one is already on its way.
    Hold { post: bool },
}

/// The rule for a `WM_MOVE` given the subclass's reference data: what to do,
/// and the data once a post (if any) succeeded.
pub fn on_move(data: usize) -> (Move, usize) {
    if data & PLACED != 0 {
        return (Move::Pass, data);
    }
    let post = data & MOVE_PENDING == 0;
    (Move::Hold { post }, data | MOVE_PENDING)
}

/// The data once [`REPLAY`] has been received.
pub fn on_replay(data: usize) -> usize {
    data & !MOVE_PENDING
}

/// The data once the panel is placed. A replay already posted stays pending.
pub fn mark_placed(data: usize) -> usize {
    data | PLACED
}

/// Whether the data says placed.
pub fn is_placed(data: usize) -> bool {
    data & PLACED != 0
}

/// `WM_MOVE`'s lParam for a client origin: x in the low word, y in the high,
/// each a signed 16-bit value, as GPUI reads them (`signed_loword`).
pub fn move_lparam(x: i32, y: i32) -> isize {
    (((y as i16 as u16 as u32) << 16) | (x as i16 as u16 as u32)) as i32 as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_while_placing_are_held_and_one_replay_is_posted() {
        let (first, data) = on_move(0);
        assert_eq!(first, Move::Hold { post: true });
        let (second, data) = on_move(data);
        assert_eq!(
            second,
            Move::Hold { post: false },
            "one replay on its way is enough"
        );
        let data = on_replay(data);
        assert_eq!(data, 0);
        assert_eq!(
            on_move(data).0,
            Move::Hold { post: true },
            "a later move while placing posts again"
        );
    }

    #[test]
    fn a_placed_panels_moves_pass() {
        let data = mark_placed(0);
        assert!(is_placed(data));
        assert_eq!(on_move(data), (Move::Pass, data));
    }

    #[test]
    fn the_mark_keeps_a_pending_replay_and_the_replay_keeps_the_mark() {
        let (_, data) = on_move(0);
        let data = mark_placed(data);
        assert!(is_placed(data));
        assert_eq!(on_move(data).0, Move::Pass);
        assert_eq!(
            data & MOVE_PENDING,
            MOVE_PENDING,
            "the posted replay is still owed"
        );
        let data = on_replay(data);
        assert!(is_placed(data));
        assert_eq!(data & MOVE_PENDING, 0);
        assert!(!is_placed(0));
    }

    #[test]
    fn the_replay_is_a_private_message() {
        // WM_APP is 0x8000; GPUI's own are WM_USER (0x0400) + n, below it.
        assert!((0x8000..0xC000).contains(&REPLAY));
        assert_ne!(REPLAY, 0x8000 + 0x317);
        assert_ne!(REPLAY, 0x8000 + 0x318);
    }

    #[test]
    fn move_lparam_packs_signed_words() {
        let unpack = |l: isize| {
            (
                (l & 0xFFFF) as u16 as i16 as i32,
                ((l >> 16) & 0xFFFF) as u16 as i16 as i32,
            )
        };
        assert_eq!(unpack(move_lparam(-2704, 0)), (-2704, 0));
        assert_eq!(unpack(move_lparam(3840, 1548)), (3840, 1548));
        assert_eq!(unpack(move_lparam(-1, -32768)), (-1, -32768));
    }
}

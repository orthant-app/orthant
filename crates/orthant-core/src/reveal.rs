//! Decide which picture or deadline can uncover the app window.
use crate::identity::PlatformKind;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Paint,
    Present,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    pub generation: u64,
    pub stage: Stage,
    pub limit: Duration,
}

enum State {
    Hidden,
    Waiting(Wait),
    Revealed,
}

pub struct Reveal {
    platform: PlatformKind,
    generation: u64,
    state: State,
}

impl Reveal {
    pub fn new(platform: PlatformKind) -> Self {
        Self {
            platform,
            generation: 0,
            state: State::Hidden,
        }
    }

    pub fn show(&mut self) -> Option<Wait> {
        if self.is_up() {
            return None;
        }
        self.generation += 1;
        let limit = match self.platform {
            PlatformKind::Mac => Duration::from_millis(750),
            PlatformKind::Windows => Duration::from_secs(2),
        };
        let wait = Wait {
            generation: self.generation,
            stage: Stage::Paint,
            limit,
        };
        self.state = State::Waiting(wait);
        Some(wait)
    }

    pub fn painted(&mut self, generation: u64) -> Option<Wait> {
        if self.platform != PlatformKind::Windows
            || generation != self.generation
            || !matches!(
                self.state,
                State::Waiting(Wait {
                    stage: Stage::Paint,
                    ..
                })
            )
        {
            return None;
        }
        let wait = Wait {
            generation,
            stage: Stage::Present,
            limit: Duration::from_millis(250),
        };
        self.state = State::Waiting(wait);
        Some(wait)
    }

    pub fn submitted(&mut self, generation: u64) -> bool {
        if generation != self.generation || !matches!(self.state, State::Waiting(_)) {
            return false;
        }
        self.state = State::Revealed;
        true
    }

    pub fn expired(&mut self, wait: Wait) -> bool {
        if !matches!(self.state, State::Waiting(current) if current == wait) {
            return false;
        }
        self.state = State::Revealed;
        true
    }

    pub fn hide(&mut self) {
        self.state = State::Hidden;
    }

    pub fn is_up(&self) -> bool {
        !matches!(self.state, State::Hidden)
    }

    pub fn is_revealed(&self) -> bool {
        matches!(self.state, State::Revealed)
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlatformKind::{Mac, Windows};

    fn wait(generation: u64, stage: Stage, ms: u64) -> Wait {
        Wait {
            generation,
            stage,
            limit: Duration::from_millis(ms),
        }
    }

    #[test]
    fn a_mac_show_waits_750_ms() {
        let mut reveal = Reveal::new(Mac);
        assert!(!reveal.is_up());
        assert_eq!(reveal.show(), Some(wait(1, Stage::Paint, 750)));
        assert!(reveal.is_up());
        assert!(!reveal.is_revealed());
        assert_eq!(reveal.painted(1), None);
        assert!(reveal.submitted(1));
        assert!(reveal.is_revealed());
        assert!(!reveal.submitted(1));
        assert!(!reveal.expired(wait(1, Stage::Paint, 750)));
    }

    #[test]
    fn a_windows_show_waits_2_s_then_250_ms() {
        let mut reveal = Reveal::new(Windows);
        let first = wait(1, Stage::Paint, 2000);
        let second = wait(1, Stage::Present, 250);
        assert_eq!(reveal.show(), Some(first));
        assert_eq!(reveal.painted(1), Some(second));
        assert_eq!(reveal.painted(1), None);
        assert!(!reveal.expired(first));
        assert!(!reveal.is_revealed());
        assert!(reveal.expired(second));
        assert!(!reveal.submitted(1));
    }

    #[test]
    fn an_old_picture_reveals_nothing() {
        let mut reveal = Reveal::new(Windows);
        reveal.show();
        reveal.painted(1);
        reveal.hide();
        assert!(!reveal.is_up());
        assert!(!reveal.submitted(1));
        assert_eq!(reveal.show(), Some(wait(2, Stage::Paint, 2000)));
        assert_eq!(reveal.painted(1), None);
        assert!(!reveal.submitted(1));
        assert!(!reveal.expired(wait(1, Stage::Paint, 2000)));
        assert_eq!(reveal.painted(2), Some(wait(2, Stage::Present, 250)));
        assert!(!reveal.expired(wait(1, Stage::Present, 250)));
        assert!(!reveal.is_revealed());
        assert!(reveal.submitted(2));
    }

    #[test]
    fn a_deadline_reveals_once() {
        for (platform, limit) in [(Mac, 750), (Windows, 2000)] {
            let mut reveal = Reveal::new(platform);
            reveal.show();
            let deadline = wait(1, Stage::Paint, limit);
            assert!(reveal.expired(deadline));
            assert!(reveal.is_revealed());
            assert!(!reveal.expired(deadline));
            assert_eq!(reveal.painted(1), None);
            assert!(!reveal.submitted(1));
            reveal.hide();
            assert!(!reveal.is_revealed());
        }
    }

    #[test]
    fn showing_twice_waits_once() {
        let mut reveal = Reveal::new(Mac);
        reveal.show();
        assert_eq!(reveal.show(), None);
        assert_eq!(reveal.generation(), 1);
        assert!(reveal.submitted(1));
        assert_eq!(reveal.show(), None);
        assert_eq!(reveal.generation(), 1);
        assert!(reveal.is_revealed());
    }
}

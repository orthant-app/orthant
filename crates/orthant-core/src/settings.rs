//! Preferences for the overlay grid and independent onboarding flags.

use crate::geometry::{DEFAULT_GRID_COLS, DEFAULT_GRID_ROWS};

pub const MIN_GRID_AXIS: u32 = 2;
pub const MAX_GRID_AXIS: u32 = 12;
pub const MAX_GAP_SIZE: u32 = 64;
pub const DEFAULT_GAP_SIZE: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub grid_cols: u32,
    pub grid_rows: u32,
    pub gaps: bool,
    pub gap_size: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            grid_cols: DEFAULT_GRID_COLS,
            grid_rows: DEFAULT_GRID_ROWS,
            gaps: false,
            gap_size: DEFAULT_GAP_SIZE,
        }
    }
}

impl Settings {
    pub fn clamped(&self) -> Self {
        Self {
            grid_cols: self.grid_cols.clamp(MIN_GRID_AXIS, MAX_GRID_AXIS),
            grid_rows: self.grid_rows.clamp(MIN_GRID_AXIS, MAX_GRID_AXIS),
            gaps: self.gaps,
            gap_size: self.gap_size.min(MAX_GAP_SIZE),
        }
    }

    /// The chosen gap stays in settings even while gaps are disabled.
    pub fn effective_gap(&self) -> f64 {
        if self.gaps {
            f64::from(self.gap_size)
        } else {
            0.0
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OnboardingState {
    pub onboarded: bool,
    pub onboarding_started: bool,
    pub accessibility_prompted: bool,
}
impl OnboardingState {
    /// Older preferences may record the prompt but lack the started flag.
    pub fn has_started_onboarding(&self) -> bool {
        self.onboarding_started || self.accessibility_prompted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_settings_keep_an_eight_point_gap_switched_off() {
        let settings = Settings::default();
        assert_eq!(
            settings,
            Settings {
                grid_cols: 6,
                grid_rows: 6,
                gaps: false,
                gap_size: 8,
            }
        );
        assert_eq!(settings.effective_gap(), 0.0);
    }

    #[test]
    fn clamps_grid_axes_and_gap_independently() {
        let settings = Settings {
            grid_cols: 1,
            grid_rows: 99,
            gaps: true,
            gap_size: 100,
        };
        let clamped = settings.clamped();
        assert_eq!(
            clamped,
            Settings {
                grid_cols: 2,
                grid_rows: 12,
                gaps: true,
                gap_size: 64,
            }
        );
        assert_eq!(clamped.effective_gap(), 64.0);
        assert_eq!(
            Settings {
                grid_cols: 8,
                grid_rows: 4,
                gaps: true,
                gap_size: 0,
            }
            .clamped()
            .effective_gap(),
            0.0
        );
    }

    #[test]
    fn onboarding_start_includes_the_legacy_prompt_flag() {
        for (onboarding_started, accessibility_prompted, expected) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            let state = OnboardingState {
                onboarded: false,
                onboarding_started,
                accessibility_prompted,
            };
            assert_eq!(state.has_started_onboarding(), expected, "{state:?}");
        }
        assert!(
            !OnboardingState {
                onboarded: true,
                ..OnboardingState::default()
            }
            .has_started_onboarding()
        );
    }
}

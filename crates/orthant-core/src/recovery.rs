//! The settings store problems and the choices the window offers.

use crate::engine::AppState;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reread {
    Saved(AppState),
    Imported(AppState),
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreProblem {
    CannotOpen,
    SaveFailed,
    Damaged,
    Newer,
    Changed,
    ImportFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeStep {
    Offer,
    AskKeep,
    AskUseSaved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice {
    pub problem: StoreProblem,
    pub step: NoticeStep,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAction {
    TryAgain,
    ImportAgain,
    AskKeep,
    Keep,
    UseSaved,
    Cancel,
}

impl StoreProblem {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::CannotOpen => "cannot-open",
            Self::SaveFailed => "save-failed",
            Self::Damaged => "damaged",
            Self::Newer => "newer",
            Self::Changed => "changed",
            Self::ImportFailed => "import-failed",
        }
    }

    pub(crate) fn offer(self, failed: bool) -> Notice {
        Notice {
            problem: self,
            step: NoticeStep::Offer,
            failed,
        }
    }
}

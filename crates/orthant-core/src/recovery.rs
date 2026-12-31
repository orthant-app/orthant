//! The settings store problems and the choices the window offers.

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

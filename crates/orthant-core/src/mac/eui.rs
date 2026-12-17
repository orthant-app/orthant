//! Enhanced UI decisions and ownership of deferred restores.
//! A debt says what an app wanted. Only a fresh read says what it has.

use super::Generation;
use super::ax::AxError;
use std::collections::HashMap;
use std::time::Duration;

/// Kernel process identity. A recycled pid must never inherit a restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AppIncarnation {
    pub pid: i32,
    pub started_at_us: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncarnationCheck {
    Same,
    Different,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxOutcome {
    Ok,
    Gone,
    Unavailable,
}

impl AxOutcome {
    /// AXError.h: only success proves a write landed. Invalid elements,
    /// unsupported attributes/actions/notifications and missing values are
    /// terminal. Even an unexplained failure may need a retry.
    pub fn from_code(code: i32) -> Self {
        match code {
            0 => Self::Ok,
            -25202 | -25203 | -25205 | -25206 | -25207 | -25208 | -25212 | -25213 => Self::Gone,
            _ => Self::Unavailable,
        }
    }
}

impl From<AxError> for AxOutcome {
    fn from(error: AxError) -> Self {
        match error {
            AxError::CannotComplete => Self::Unavailable,
            AxError::InvalidElement => Self::Gone,
            AxError::Other(code) => Self::from_code(code),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EuiPlan {
    PlaceOnly,
    DisableThenRestore,
    RestoreAfter,
    Abandon { re_defer: bool },
}

pub fn eui_plan(owed: bool, read: AxOutcome, is_on: bool, identified: bool) -> EuiPlan {
    match read {
        AxOutcome::Unavailable => EuiPlan::Abandon { re_defer: owed },
        AxOutcome::Gone => EuiPlan::PlaceOnly,
        // Never switch it off unless we can identify whom to pay back.
        AxOutcome::Ok if is_on && identified => EuiPlan::DisableThenRestore,
        AxOutcome::Ok if !is_on && owed => EuiPlan::RestoreAfter,
        AxOutcome::Ok => EuiPlan::PlaceOnly,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreVerdict {
    Settled,
    Retry,
}

pub fn restore_verdict(outcome: AxOutcome) -> RestoreVerdict {
    match outcome {
        AxOutcome::Ok | AxOutcome::Gone => RestoreVerdict::Settled,
        AxOutcome::Unavailable => RestoreVerdict::Retry,
    }
}

pub const EUI_RESTORE_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// A placement takes the previous debt (and releases its retained handle)
/// or defers a fresh one, retaining the application element until settlement.
pub trait EuiDebtStore<El> {
    fn claim(&mut self, app: AppIncarnation) -> bool;
    fn defer(&mut self, app: AppIncarnation, app_el: El) -> Generation;
}

#[derive(Default)]
pub struct EuiRestoreLedger {
    owed: HashMap<AppIncarnation, Generation>,
    // Survives claims, so a delayed callback cannot match a later debt.
    latest: HashMap<AppIncarnation, u64>,
}

impl EuiRestoreLedger {
    /// Transfer any debt to a new placement and invalidate the previous retry.
    pub fn claim(&mut self, app: AppIncarnation) -> bool {
        self.owed.remove(&app).is_some()
    }

    pub fn owe(&mut self, app: AppIncarnation) -> Generation {
        let latest = self.latest.entry(app).or_default();
        *latest += 1;
        let generation = Generation(*latest);
        self.owed.insert(app, generation);
        generation
    }

    pub fn owns(&self, app: AppIncarnation, generation: Generation) -> bool {
        self.owed.get(&app) == Some(&generation)
    }

    /// Current owners only, for the final attempt on orderly shutdown.
    pub fn pending(&self) -> impl ExactSizeIterator<Item = (AppIncarnation, Generation)> + '_ {
        self.owed
            .iter()
            .map(|(&app, &generation)| (app, generation))
    }

    /// Only the current owner can release the associated handle.
    pub fn settle(&mut self, app: AppIncarnation, generation: Generation) -> bool {
        self.owns(app, generation) && self.claim(app)
    }
}

#[cfg(test)]
impl<El> EuiDebtStore<El> for EuiRestoreLedger {
    fn claim(&mut self, app: AppIncarnation) -> bool {
        self.claim(app)
    }

    fn defer(&mut self, app: AppIncarnation, _: El) -> Generation {
        self.owe(app)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeAction {
    Probe,
    SettleWithoutWrite,
    RetryNext,
}

pub fn on_probe_incarnation(check: IncarnationCheck) -> ProbeAction {
    match check {
        IncarnationCheck::Same => ProbeAction::Probe,
        IncarnationCheck::Different => ProbeAction::SettleWithoutWrite,
        IncarnationCheck::Unavailable => ProbeAction::RetryNext,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainRetryAction {
    DiscardStale,
    SettleWithoutWrite,
    RetryNext,
    WriteRestore,
}

pub fn on_main_retry(owns: bool, check: IncarnationCheck) -> MainRetryAction {
    if !owns {
        return MainRetryAction::DiscardStale;
    }
    match check {
        IncarnationCheck::Same => MainRetryAction::WriteRestore,
        IncarnationCheck::Different => MainRetryAction::SettleWithoutWrite,
        IncarnationCheck::Unavailable => MainRetryAction::RetryNext,
    }
}

#[cfg(test)]
mod tests {
    use super::super::ax::{CANNOT_COMPLETE, FAILURE};
    use super::*;

    const CHROME: AppIncarnation = AppIncarnation {
        pid: 501,
        started_at_us: 1_000_000_000,
    };
    const ELECTRON: AppIncarnation = AppIncarnation { pid: 502, ..CHROME };
    const RELAUNCHED: AppIncarnation = AppIncarnation {
        started_at_us: 1_060_000_000,
        ..CHROME
    };

    #[test]
    fn nothing_is_owed_to_begin_with() {
        let mut ledger = EuiRestoreLedger::default();
        assert!(!ledger.claim(CHROME));
    }

    #[test]
    fn a_placement_that_gives_up_leaves_a_debt_its_successor_inherits() {
        let mut ledger = EuiRestoreLedger::default();
        ledger.claim(CHROME);
        ledger.owe(CHROME);
        assert!(
            ledger.claim(CHROME),
            "the next placement must learn the app's own setting was on"
        );
    }

    #[test]
    fn claiming_takes_the_retry_off_the_hook() {
        let mut ledger = EuiRestoreLedger::default();
        let scheduled = ledger.owe(CHROME);
        assert!(ledger.owns(CHROME, scheduled));
        assert!(ledger.claim(CHROME), "the placement takes the debt over");
        assert!(
            !ledger.owns(CHROME, scheduled),
            "the retry is no longer responsible"
        );
        assert!(!ledger.claim(CHROME));
    }

    #[test]
    fn each_debt_gets_a_distinct_generation() {
        let mut ledger = EuiRestoreLedger::default();
        let first = ledger.owe(CHROME);
        ledger.claim(CHROME);
        let second = ledger.owe(CHROME);
        assert_ne!(first, second);
        assert!(!ledger.owns(CHROME, first));
        assert!(ledger.owns(CHROME, second));
    }

    #[test]
    fn a_late_retry_cannot_clear_a_newer_owners_debt() {
        let mut ledger = EuiRestoreLedger::default();
        let first = ledger.owe(CHROME);
        ledger.claim(CHROME);
        let second = ledger.owe(CHROME);
        ledger.settle(CHROME, first);
        assert!(ledger.owns(CHROME, second));
    }

    #[test]
    fn settling_clears_the_debt() {
        let mut ledger = EuiRestoreLedger::default();
        let generation = ledger.owe(CHROME);
        ledger.settle(CHROME, generation);
        assert!(!ledger.owns(CHROME, generation));
        assert!(!ledger.claim(CHROME), "nothing left to inherit");
    }

    #[test]
    fn apps_are_tracked_independently() {
        let mut ledger = EuiRestoreLedger::default();
        let a = ledger.owe(CHROME);
        let b = ledger.owe(ELECTRON);
        ledger.settle(CHROME, a);
        assert!(!ledger.owns(CHROME, a));
        assert!(ledger.owns(ELECTRON, b));
        assert!(ledger.claim(ELECTRON));
    }

    #[test]
    fn a_recycled_pid_does_not_inherit_the_debt() {
        let mut ledger = EuiRestoreLedger::default();
        ledger.owe(CHROME);
        assert!(!ledger.claim(RELAUNCHED), "same pid, different process");
    }

    #[test]
    fn a_recycled_pid_does_not_settle_the_originals_debt() {
        let mut ledger = EuiRestoreLedger::default();
        let generation = ledger.owe(CHROME);
        ledger.settle(RELAUNCHED, generation);
        assert!(ledger.owns(CHROME, generation));
    }

    #[test]
    fn an_app_that_never_wanted_it_is_left_alone() {
        assert_eq!(
            eui_plan(false, AxOutcome::Ok, false, true),
            EuiPlan::PlaceOnly
        );
    }

    #[test]
    fn a_flag_that_is_on_gets_turned_off_and_put_back() {
        assert_eq!(
            eui_plan(false, AxOutcome::Ok, true, true),
            EuiPlan::DisableThenRestore
        );
    }

    #[test]
    fn a_debt_we_still_owe_is_restored_without_another_write() {
        assert_eq!(
            eui_plan(true, AxOutcome::Ok, false, true),
            EuiPlan::RestoreAfter
        );
    }

    #[test]
    fn a_debt_does_not_prove_the_flag_is_still_off() {
        assert_eq!(
            eui_plan(true, AxOutcome::Ok, true, true),
            EuiPlan::DisableThenRestore,
            "owed says what the app wants, only the read says what is true"
        );
    }

    #[test]
    fn an_app_that_is_not_answering_is_abandoned_with_the_debt_intact() {
        assert_eq!(
            eui_plan(true, AxOutcome::Unavailable, false, true),
            EuiPlan::Abandon { re_defer: true }
        );
        assert_eq!(
            eui_plan(false, AxOutcome::Unavailable, false, true),
            EuiPlan::Abandon { re_defer: false }
        );
    }

    #[test]
    fn a_missing_attribute_is_not_a_debt() {
        assert_eq!(
            eui_plan(true, AxOutcome::Gone, false, true),
            EuiPlan::PlaceOnly
        );
    }

    #[test]
    fn an_unidentifiable_app_is_never_disabled() {
        assert_eq!(
            eui_plan(false, AxOutcome::Ok, true, false),
            EuiPlan::PlaceOnly,
            "better a frame that lands wrong than an app left without accessibility"
        );
    }

    #[test]
    fn success_is_the_only_success() {
        assert_eq!(AxOutcome::from_code(0), AxOutcome::Ok);
    }

    #[test]
    fn an_app_that_stopped_answering_is_retryable() {
        assert_eq!(
            AxOutcome::from_code(CANNOT_COMPLETE),
            AxOutcome::Unavailable
        );
    }

    #[test]
    fn an_unexplained_failure_is_not_success() {
        for code in [FAILURE, -25211, -25201, -25209, -25210, -25214, -1] {
            assert_eq!(AxOutcome::from_code(code), AxOutcome::Unavailable, "{code}");
        }
    }

    #[test]
    fn a_thing_that_no_longer_exists_is_terminal() {
        for code in [
            -25202, -25203, -25205, -25206, -25207, -25208, -25212, -25213,
        ] {
            assert_eq!(AxOutcome::from_code(code), AxOutcome::Gone, "{code}");
        }
    }

    #[test]
    fn only_an_unavailable_restore_is_retried() {
        assert_eq!(restore_verdict(AxOutcome::Ok), RestoreVerdict::Settled);
        assert_eq!(restore_verdict(AxOutcome::Gone), RestoreVerdict::Settled);
        assert_eq!(
            restore_verdict(AxOutcome::Unavailable),
            RestoreVerdict::Retry
        );
    }

    #[test]
    fn same_incarnation_probes_and_writes() {
        assert_eq!(
            on_probe_incarnation(IncarnationCheck::Same),
            ProbeAction::Probe
        );
        assert_eq!(
            on_main_retry(true, IncarnationCheck::Same),
            MainRetryAction::WriteRestore
        );
    }

    #[test]
    fn different_incarnation_settles_without_writing() {
        assert_eq!(
            on_probe_incarnation(IncarnationCheck::Different),
            ProbeAction::SettleWithoutWrite
        );
        assert_eq!(
            on_main_retry(true, IncarnationCheck::Different),
            MainRetryAction::SettleWithoutWrite
        );
    }

    #[test]
    fn unavailable_lookup_retries_within_bounded_schedule() {
        assert_eq!(
            on_probe_incarnation(IncarnationCheck::Unavailable),
            ProbeAction::RetryNext
        );
        assert_eq!(
            on_main_retry(true, IncarnationCheck::Unavailable),
            MainRetryAction::RetryNext
        );
        assert_eq!(EUI_RESTORE_DELAYS, [1, 5, 15].map(Duration::from_secs));
    }

    #[test]
    fn stale_generation_discards_completion_without_disturbing_newer_owner() {
        let mut ledger = EuiRestoreLedger::default();
        let stale = ledger.owe(CHROME);
        ledger.claim(CHROME);
        let current = ledger.owe(CHROME);
        for check in [
            IncarnationCheck::Same,
            IncarnationCheck::Different,
            IncarnationCheck::Unavailable,
        ] {
            assert_eq!(
                on_main_retry(ledger.owns(CHROME, stale), check),
                MainRetryAction::DiscardStale
            );
            assert!(ledger.owns(CHROME, current));
        }
    }

    #[test]
    fn exhaustion_settles_only_matching_generation() {
        let mut ledger = EuiRestoreLedger::default();
        let old = ledger.owe(CHROME);
        ledger.claim(CHROME);
        let live = ledger.owe(CHROME);
        assert!(!ledger.settle(CHROME, old));
        assert!(ledger.owns(CHROME, live));
        assert!(ledger.settle(CHROME, live));
        assert!(!ledger.owns(CHROME, live));
        assert!(!ledger.settle(CHROME, live));
    }
}

//! Panels of an ended session still on screen while they fade out (macOS).
//! Each leaves exactly once, by whichever comes first: the fade's completion,
//! its deadline, or the next summon (`PanelHost::end_fades`).
//!
//! Each fade has its own [`FadeId`], never reused, so a completion or deadline
//! left over from an earlier fade can never remove a later panel that AppKit
//! happened to give the same address.
//!
//! [`after`] is what the host's completion wait and deadline timer run once
//! their wait is over, so what a deadline does is tested here with no window
//! and no executor; the host only hands it GPUI's timer.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

/// Why a fading panel left the screen: the `by=` of `overlay fade out: removed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// AppKit's completion: the ramp ended.
    Completion,
    /// The completion had not come by the deadline.
    Deadline,
    /// A new summon ended the fade at once.
    Summon,
    /// Settings opening ended the fade at once, before the app activates.
    Settings,
}

impl Removal {
    pub fn label(self) -> &'static str {
        match self {
            Removal::Completion => "completion",
            Removal::Deadline => "deadline",
            Removal::Summon => "summon",
            Removal::Settings => "settings",
        }
    }
}

/// One fade, from its start to its removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FadeId(u64);

/// Every panel still fading.
pub struct Fading<H> {
    next: u64,
    panels: Vec<(FadeId, H)>,
}

impl<H> Default for Fading<H> {
    fn default() -> Self {
        Fading {
            next: 0,
            panels: Vec::new(),
        }
    }
}

impl<H> Fading<H> {
    /// A panel started fading out: the id its completion and deadline name.
    pub fn start(&mut self, panel: H) -> FadeId {
        self.next += 1;
        let id = FadeId(self.next);
        self.panels.push((id, panel));
        id
    }

    /// The completion or the deadline came for `id`: its panel, to remove,
    /// the first time; None once it has gone by any way.
    pub fn finish(&mut self, id: FadeId) -> Option<H> {
        let i = self.panels.iter().position(|(k, _)| *k == id)?;
        Some(self.panels.remove(i).1)
    }

    /// A summon: every panel still fading, to remove now.
    pub fn take_all(&mut self) -> Vec<H> {
        std::mem::take(&mut self.panels)
            .into_iter()
            .map(|(_, h)| h)
            .collect()
    }

    pub fn len(&self) -> usize {
        self.panels.len()
    }

    pub fn is_empty(&self) -> bool {
        self.panels.is_empty()
    }
}

/// Waits for `wait` (AppKit's completion, or the deadline's timer), then
/// finishes fade `id`: the panel to remove, if this is the first of the ways
/// to come for it.
pub async fn after<H, F: Future<Output = ()>>(
    wait: F,
    fading: Rc<RefCell<Fading<H>>>,
    id: FadeId,
) -> Option<H> {
    wait.await;
    fading.borrow_mut().finish(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    /// One poll, with no executor: enough for futures that are ready or
    /// never will be.
    fn poll_once<F: Future>(f: std::pin::Pin<&mut F>) -> Poll<F::Output> {
        f.poll(&mut Context::from_waker(Waker::noop()))
    }

    #[test]
    fn a_fading_panel_leaves_once_by_its_completion() {
        let mut f = Fading::default();
        let a = f.start("a");
        let b = f.start("b");
        assert_ne!(a, b);
        assert_eq!(f.len(), 2);
        assert_eq!(f.finish(a), Some("a"));
        assert_eq!(f.finish(a), None, "the deadline after it does nothing");
        assert_eq!(f.len(), 1);
        assert_eq!(f.finish(b), Some("b"));
    }

    #[test]
    fn the_deadline_removes_a_panel_whose_completion_never_came() {
        // What the host's two tasks run: the completion's wait never ends,
        // the deadline's timer does.
        let fading = Rc::new(RefCell::new(Fading::default()));
        let id = fading.borrow_mut().start("a");
        let mut completion = pin!(after(std::future::pending::<()>(), fading.clone(), id));
        let mut deadline = pin!(after(std::future::ready(()), fading.clone(), id));
        assert_eq!(
            poll_once(completion.as_mut()),
            Poll::Pending,
            "AppKit's completion never comes"
        );
        assert_eq!(
            fading.borrow().len(),
            1,
            "still on screen until the deadline"
        );
        assert_eq!(
            poll_once(deadline.as_mut()),
            Poll::Ready(Some("a")),
            "the deadline removes it"
        );
        assert!(fading.borrow().is_empty());
    }

    #[test]
    fn a_completion_after_the_deadline_does_nothing() {
        let fading = Rc::new(RefCell::new(Fading::default()));
        let id = fading.borrow_mut().start("a");
        let mut deadline = pin!(after(std::future::ready(()), fading.clone(), id));
        assert_eq!(poll_once(deadline.as_mut()), Poll::Ready(Some("a")));
        let mut completion = pin!(after(std::future::ready(()), fading.clone(), id));
        assert_eq!(poll_once(completion.as_mut()), Poll::Ready(None));
    }

    #[test]
    fn a_stale_deadline_never_removes_a_later_panel_at_the_same_address() {
        // AppKit frees the first panel and gives the next one its address
        // within the 500 ms: keyed by the address, the first fade's deadline
        // would remove the second panel early and say `by=deadline`.
        let fading = Rc::new(RefCell::new(Fading::default()));
        let first = fading.borrow_mut().start((0x1000usize, 1u64));
        assert_eq!(
            fading.borrow_mut().finish(first),
            Some((0x1000, 1)),
            "removed by its completion"
        );
        let second = fading.borrow_mut().start((0x1000usize, 2u64));
        let mut stale = pin!(after(std::future::ready(()), fading.clone(), first));
        assert_eq!(
            poll_once(stale.as_mut()),
            Poll::Ready(None),
            "the first fade's deadline"
        );
        assert_eq!(fading.borrow().len(), 1, "the second panel is still fading");
        assert_eq!(fading.borrow_mut().finish(second), Some((0x1000, 2)));
    }

    #[test]
    fn a_summon_takes_every_fade_and_the_late_completions_do_nothing() {
        let mut f = Fading::default();
        let a = f.start("a");
        let b = f.start("b");
        assert_eq!(f.take_all(), ["a", "b"]);
        assert!(f.is_empty());
        assert_eq!(f.finish(a), None);
        assert_eq!(f.finish(b), None);
        assert!(f.take_all().is_empty());
        assert_ne!(f.start("c"), b, "ids are never reused");
    }

    #[test]
    fn after_finishes_the_fade_it_was_given_and_no_other() {
        // Two fades in flight: the second's wait ends first.
        let fading = Rc::new(RefCell::new(Fading::default()));
        let first = fading.borrow_mut().start("first");
        let second = fading.borrow_mut().start("second");
        let mut done = pin!(after(std::future::ready(()), fading.clone(), second));
        assert_eq!(
            poll_once(done.as_mut()),
            Poll::Ready(Some("second")),
            "the second fade's own panel"
        );
        assert_eq!(fading.borrow().len(), 1, "the first is still fading");
        assert_eq!(fading.borrow_mut().finish(first), Some("first"));
        // Three in flight, the middle one's wait ends: neither neighbour goes.
        let a = fading.borrow_mut().start("a");
        let b = fading.borrow_mut().start("b");
        let c = fading.borrow_mut().start("c");
        let mut done = pin!(after(std::future::ready(()), fading.clone(), b));
        assert_eq!(
            poll_once(done.as_mut()),
            Poll::Ready(Some("b")),
            "the middle fade's own panel"
        );
        assert_eq!(fading.borrow().len(), 2);
        assert_eq!(fading.borrow_mut().finish(a), Some("a"));
        assert_eq!(fading.borrow_mut().finish(c), Some("c"));
    }

    #[test]
    fn the_removals_are_named_as_the_log_says() {
        let names: Vec<&str> = [
            Removal::Completion,
            Removal::Deadline,
            Removal::Summon,
            Removal::Settings,
        ]
        .iter()
        .map(|r| r.label())
        .collect();
        assert_eq!(names, ["completion", "deadline", "summon", "settings"]);
    }
}

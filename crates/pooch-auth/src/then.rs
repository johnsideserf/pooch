//! What people knew at one point of the log after another.
//!
//! What is said now about an old point isn't always what was so then: a ban
//! that counted then can have been declared void since, or have fallen. Most
//! questions are about now. But whoever was out while something was written
//! wasn't meant to read it, whatever is said about their ban today.

use pooch_wire::EntryId;
use pooch_wire::dag::BitSet;

use crate::Verdict;
use crate::view::MembershipView;

/// [`MembershipView::as_of`] for many frontiers. Each view grows out of the
/// last one if that is a part of it, as it mostly is when somebody goes
/// through a channel from old to new.
pub struct Then<'a> {
    now: &'a MembershipView,
    last: Option<(BitSet, MembershipView)>,
}

impl<'a> Then<'a> {
    /// About the past of `now`.
    pub fn new(now: &'a MembershipView) -> Then<'a> {
        Then { now, last: None }
    }

    /// The log as whoever held only `heads` and what they build on resolves
    /// it, if that can be anything else than what is said about it now.
    ///
    /// `None` if every entry there counts today: each of them counted then
    /// too, because whatever could have been against one of them counts as
    /// well. ([`MembershipView::state_at`] has the answer then.) Also if
    /// there is no such view. Heads that aren't here are left out.
    pub fn otherwise(&mut self, heads: &[EntryId]) -> Option<&MembershipView> {
        let set = self.now.graph().closure_of_ids(heads);
        let fell = |n: usize| {
            let v = self.now.verdict_at(n);
            !matches!(v, Verdict::Valid | Verdict::Ignored)
        };
        if !set.iter().any(fell) {
            return None;
        }
        let entries = self.now.entries();
        let view = match self.last.take() {
            Some((had, view)) if had.is_subset(&set) => {
                let new = set.iter().filter(|n| !had.contains(*n));
                view.with(new.map(|n| entries[n].clone()))
            }
            _ => MembershipView::build(set.iter().map(|n| entries[n].clone()).collect()),
        };
        self.last = view.ok().map(|v| (set, v));
        self.last.as_ref().map(|(_, v)| v)
    }
}

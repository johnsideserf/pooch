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

/// How many entries are judged again in all, before [`Then`] gives up: about
/// a second. Along a line each is judged once, and a log of 1,000 can start
/// over 200 times.
pub const MOST_JUDGED: usize = 200_000;

/// [`MembershipView::as_of`] for many frontiers. Each view grows out of the
/// last one if that is a part of it. So whoever has many to ask about should
/// go from small to large: each one that doesn't fit starts from nothing.
pub struct Then<'a> {
    now: &'a MembershipView,
    last: Option<(BitSet, MembershipView)>,
    /// How many entries were judged.
    judged: usize,
    /// How many may be.
    most: usize,
}

/// What [`Then::otherwise`] says.
pub enum Past<'a> {
    /// Nothing else than what is said about that point now
    /// ([`MembershipView::state_at`]).
    AsNow,
    /// The log as whoever held only that resolves it.
    Other(&'a MembershipView),
    /// It may be something else, but too much was asked already. Points can
    /// be chosen so that each takes as long as the whole log, and anybody
    /// who can write a message can choose one.
    TooMuch,
}

impl<'a> Then<'a> {
    /// About the past of `now`. `most`: after how many entries it gives up,
    /// ordinarily [`MOST_JUDGED`].
    pub fn new(now: &'a MembershipView, most: usize) -> Then<'a> {
        Then {
            now,
            last: None,
            judged: 0,
            most,
        }
    }

    /// The log as whoever held only `heads` and what they build on resolves
    /// it, if that can be anything else than what is said about it now.
    ///
    /// It can't if every entry there counts today: each of them counted then
    /// too, because whatever could have been against one of them counts as
    /// well. Heads that aren't here are left out.
    pub fn otherwise(&mut self, heads: &[EntryId]) -> Past<'_> {
        let set = self.now.graph().closure_of_ids(heads);
        let fell = |n: usize| {
            let v = self.now.verdict_at(n);
            !matches!(v, Verdict::Valid | Verdict::Ignored)
        };
        if !set.iter().any(fell) {
            return Past::AsNow;
        }
        if self.judged >= self.most {
            return Past::TooMuch;
        }
        let entries = self.now.entries();
        let view = match self.last.take() {
            Some((had, view)) if had.is_subset(&set) => {
                let new = set.iter().filter(|n| !had.contains(*n));
                let new: Vec<_> = new.map(|n| entries[n].clone()).collect();
                self.judged += new.len();
                view.with(new)
            }
            _ => {
                let all: Vec<_> = set.iter().map(|n| entries[n].clone()).collect();
                self.judged += all.len();
                MembershipView::build(all)
            }
        };
        self.last = view.ok().map(|v| (set, v));
        // (There always is one: the past of something is whole.)
        self.last
            .as_ref()
            .map_or(Past::TooMuch, |(_, v)| Past::Other(v))
    }
}

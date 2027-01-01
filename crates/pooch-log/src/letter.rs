//! Whether a letter counts that is in no log.
//!
//! Private letters go through the server's mailbox and never into a log, so
//! no statement covers them, and what [`crate::anchor`] does for messages in
//! channels can't be done for them. The question is the same: had the
//! author's device been removed, or the author been banned, when the letter
//! was written? Whoever has a stolen device can sign one at any time, and
//! say that it is from before.
//!
//! 1. **The letter's own heads come first.** It names the heads of the
//!    membership log that its author had. The device has to be the author's
//!    there, the author a member, and neither an agent nor a server.
//! 2. **Then what came since.** If nothing that is known here has changed
//!    where the author stands ([`pooch_auth::MembershipView::cut_offs`]),
//!    the letter counts. That is nearly every one, and the server's word
//!    isn't asked for.
//! 3. **Otherwise each such change needs an answer:** was the letter there
//!    before it? It was if this device had the letter before it knew of the
//!    change (nobody else has to say so), or if the server is tied to it: it
//!    put the envelope into the tree whose root is in the statement that
//!    covers the change first, or in an earlier one of the same chain
//!    ([`pooch_wire::posted`]). What wasn't there before is judged as if
//!    written after the change.
//!
//! **Why a statement from before the change can't be made later.** The one
//! that covers the change first is the one that decides in channels too, and
//! nothing can be put before it any more ([`crate::anchor`]). It names the
//! last earlier one that covered such a change first (`step`), that one the
//! next, and so on, all by their hashes. A statement that isn't on that line
//! counts for nothing. And a server that signs a second line has two
//! statements with one number: the proof that it can't be believed, for
//! whoever gets both. Apps connect only to the server, so one that shows
//! different people different lines can go unnoticed. A letter names the
//! last such statement that its author has, and an app that was told
//! something else says so ([`CommunityStore::told_otherwise`]). That is no
//! proof, because the author can lie as well, so it decides nothing.
//!
//! What stays possible is what is possible in channels. A server can hide a
//! removal from somebody, and until it signs the statement that covers it,
//! it can take letters.

use pooch_crypto::PublicKey;
use pooch_wire::dag::BitSet;
use pooch_wire::statement::HeadsStatement;
use pooch_wire::{EntryId, Hash, IdentityId};

use crate::anchor::{Kept, Side, Word};
use crate::store::CommunityStore;

/// What there is to know about a letter, besides what it says.
#[derive(Clone, Copy, Debug)]
pub struct Letter<'a> {
    /// Who it says it is from.
    pub author: &'a IdentityId,
    /// The device that signed it.
    pub device: &'a PublicKey,
    /// The heads of the membership log that it names.
    pub heads: &'a [EntryId],
    /// The heads that this device had when the letter came.
    pub had: &'a [EntryId],
    /// Where the way that came with its envelope leads to, if one did.
    pub root: Option<&'a Hash>,
}

/// Whether a letter counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It does.
    Counts,
    /// It doesn't, as far as the membership log is known here.
    Refused,
    /// Nothing before it says that its device is its author's. Unlike a
    /// refusal, that stays so whatever else comes: a ban that is taken back
    /// can make an entry count again, but not put one there.
    Never,
    /// An agent wrote it. That doesn't mean anything yet, but isn't forged
    /// either: a newer version may know what to do with it.
    Agent,
    /// That can't be told yet: entries or statements are missing here.
    Waits,
}

impl CommunityStore {
    /// Whether `l` counts. Whoever holds the same entries and statements,
    /// and knows the same about `l`, comes to the same.
    pub fn letter_standing(&self, l: &Letter<'_>) -> Standing {
        let view = self.membership();
        let graph = view.graph();
        if l.heads.is_empty() || !l.heads.iter().all(|h| graph.contains(h)) {
            return Standing::Waits;
        }
        let mut seen = graph.closure_of_ids(l.heads);
        let stands = |set: &BitSet| {
            let state = view.state_in(set);
            !state.servers.contains(l.author) && view.standing_in(l.author, l.device, set).is_none()
        };
        if !view.identities().names(l.author, l.device, &seen) {
            return Standing::Never;
        }
        if !stands(&seen) {
            return Standing::Refused;
        }
        if view.identities().agent_of(graph, l.author).is_some() {
            return Standing::Agent;
        }
        let mut changed = false;
        let had = graph.closure_of_ids(l.had);
        let all_had = l.had.iter().all(|h| graph.contains(h));
        for &y in view.cut_offs_at(l.author, l.device, l.heads).iter() {
            let side = match l.root {
                // (Some of what was here then isn't any more.)
                _ if !had.contains(y) && !all_had => Side::Undecided,
                _ if !had.contains(y) => Side::Before,
                Some(root) => self.waited(y, root),
                None => Side::After,
            };
            match side {
                Side::Before => {}
                Side::Undecided => return Standing::Waits,
                Side::After => {
                    changed = true;
                    seen.union_with(&graph.closure(&[y]));
                }
            }
        }
        if !changed || stands(&seen) {
            Standing::Counts
        } else {
            Standing::Refused
        }
    }

    /// The newest statement of a server here at which somebody or some
    /// device was put out: what a letter names.
    pub fn last_removal_stated(&self) -> Option<&HeadsStatement> {
        let state = self.membership().state();
        let nobody = PublicKey([0; 32]);
        state.servers.iter().find_map(|s| {
            let last = self.statement_before(s, &nobody)?;
            self.statement(&self.step_after(last)?)
        })
    }

    /// Whether a statement here contradicts that `device` signed `id` with
    /// the number `n`: another one has that number.
    pub fn told_otherwise(&self, device: &PublicKey, n: u64, id: &Hash) -> bool {
        self.book().numbered(device, n).any(|s| s != id)
    }

    /// Whether an envelope of the tree with `root` waited at the server
    /// before it had the membership entry at node `y`. Of the servers at
    /// `y`, the first one decides that has a statement for it.
    fn waited(&self, y: usize, root: &Hash) -> Side {
        let view = self.membership();
        let state = view.state_in(&view.graph().closure(&[y]));
        // (Of those that are asked, the servers come first.)
        let servers = state.servers.iter().filter(|s| state.is_member(s)).count();
        let of = self.boundaries(y);
        let asked = |of: &Kept| match of {
            Kept::Silent => Word::Nothing,
            Kept::Unknown => Word::Is(Side::Undecided),
            Kept::Pair(_, a) => Word::Is(self.on_the_line(a, root)),
        };
        let mut each = of
            .chunk_by(|x, y| x.0 == y.0)
            .filter(|of| of[0].0 < servers);
        each.find_map(|of| {
            match of
                .iter()
                .map(|(_, k)| asked(k))
                .fold(Word::Nothing, Word::and)
            {
                Word::Is(side) => Some(side),
                Word::Nothing | Word::Tie => None,
            }
        })
        .unwrap_or(Side::Undecided)
    }

    /// Whether the statement `id`, or one of those that it leads back to,
    /// carries `root`. One that isn't here, that had to go, or that is set
    /// aside leaves it undecided.
    fn on_the_line(&self, id: &Hash, root: &Hash) -> Side {
        let book = self.book();
        let (mut id, mut signer) = (*id, None);
        loop {
            let Some(s) = book.placed(&id) else {
                return Side::Undecided;
            };
            // Also one of an earlier device. No loop: each names the next by
            // its hash.
            if *signer.get_or_insert(s.signer) != s.signer {
                return Side::After;
            }
            if s.mail == *root {
                return Side::Before;
            }
            let Some(step) = s.step else {
                return Side::After;
            };
            id = step;
        }
    }
}

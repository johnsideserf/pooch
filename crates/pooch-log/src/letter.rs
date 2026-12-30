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
//! that covers the change first is the one that decides in channels too. It
//! names the last earlier one in which the membership log changed (`step`),
//! that one the next, and so on, all by their hashes. A statement that isn't
//! on that line counts for nothing, whatever number it has. And a server
//! that signs a second line has two statements with one number: the proof
//! that it can't be believed.
//!
//! What stays possible is what is possible in channels. A server can hide a
//! removal from somebody, and until it signs the statement that covers it,
//! it can take letters.

use pooch_crypto::PublicKey;
use pooch_wire::dag::BitSet;
use pooch_wire::statement::HeadsStatement;
use pooch_wire::{EntryId, Hash, IdentityId};

use crate::anchor::{Boundary, Chain, Side};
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
            view.identities().agent_of(graph, l.author).is_none()
                && !state.servers.contains(l.author)
                && view.standing_in(l.author, l.device, set).is_none()
        };
        if !stands(&seen) {
            return Standing::Refused;
        }
        let had = graph.closure_of_ids(l.had);
        for &y in view.cut_offs_at(l.author, l.device, l.heads).iter() {
            let side = match l.root {
                _ if !had.contains(y) => Side::Before,
                Some(root) => self.waited(y, root),
                None => Side::After,
            };
            match side {
                Side::Before => {}
                Side::Undecided => return Standing::Waits,
                Side::After => {
                    seen.union_with(graph.past(y));
                    seen.insert(y);
                }
            }
        }
        if stands(&seen) {
            Standing::Counts
        } else {
            Standing::Refused
        }
    }

    /// Whether an envelope of the tree with `root` waited at the server
    /// before it had the membership entry at node `y`. Of the servers at
    /// `y`, the first one decides that has a statement for it.
    fn waited(&self, y: usize, root: &Hash) -> Side {
        let view = self.membership();
        let graph = view.graph();
        let community = self.community();
        let mut at_y = graph.past(y).clone();
        at_y.insert(y);
        let state = view.state_in(&at_y);
        for signer in state.servers.iter().filter(|s| state.is_member(s)) {
            for chain in self.book().open_chains(signer) {
                let a = match self.boundary(&chain, y) {
                    Boundary::None => continue,
                    Boundary::Unknown => return Side::Undecided,
                    Boundary::Pair(_, a) => a,
                };
                let signed_at = graph.closure_of_ids(a.heads_of(&community));
                let ids = view.identities();
                if ids.device_valid_in(&chain.0, &chain.1, &signed_at) {
                    return self.on_the_line(&chain, a, root);
                }
            }
        }
        Side::Undecided
    }

    /// Whether `a`, or one of the statements that it leads back to, carries
    /// `root`.
    fn on_the_line(&self, chain: &Chain, a: &HeadsStatement, root: &Hash) -> Side {
        let mut s = a;
        loop {
            if s.mail == *root {
                return Side::Before;
            }
            let Some(step) = s.step else {
                return Side::After;
            };
            match self.statement(&step) {
                Some(b) if b.chain() == *chain && b.seq < s.seq => s = b,
                // The signer broke its own chain.
                Some(_) => return Side::After,
                None => return Side::Undecided,
            }
        }
    }
}

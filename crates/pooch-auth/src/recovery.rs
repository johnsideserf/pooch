//! What a server and a person need to know for a recovery (spike 17), and
//! what a server asks about the removal of a device before it takes it. The
//! rules themselves are in `pooch-identity`: nothing here says what counts.

use pooch_crypto::PublicKey;
use pooch_wire::body::{Body, Role};
use pooch_wire::label::Label;
use pooch_wire::{EntryId, IdentityId, Kind, SignedEntry};

use crate::rules::{Reason, TargetKey, about_a_server, structural_removal, structural_target};
use crate::state::Effective;
use crate::view::MembershipView;

/// Whether `body` puts `who` out or gives them a role below admin, also if
/// that changes nothing where it is written.
pub fn puts_out_or_demotes(body: &Body, who: &IdentityId) -> bool {
    let raises = matches!(body, Body::RoleSet(r) if r.role >= Role::Admin);
    !raises && structural_removal(body) == Some(*who)
}

impl MembershipView {
    /// Whether `body` by `author` says if the server `me` is in, or as what,
    /// and `author` isn't the community's owner. An honest server takes that
    /// from nobody else. It lets everybody in, so whoever makes something
    /// about it count or fall decides about all of them. What anybody else
    /// says can fall later with a ban of who said it, and count again with
    /// a ban of who banned them. Nobody can ban the owner.
    pub fn only_the_owner_may(&self, author: &IdentityId, body: &Body, me: &IdentityId) -> bool {
        *author != self.owner() && structural_target(body) == Some(TargetKey::Member(*me))
    }

    /// Everything `identity`'s devices (and codes) signed that counts, as
    /// node indices, with how they came into the community. Also what is
    /// void for a reason other than its device: it counts again if what
    /// voided it falls, and a recovery that left it out would prevent that.
    fn own(&self, identity: &IdentityId) -> Vec<usize> {
        let theirs = |e: &SignedEntry| e.entry().author == *identity || e.id() == *identity;
        let all = self.entries().iter().enumerate();
        all.filter(|(n, e)| theirs(e) && self.can_count(*n))
            .map(|(n, _)| n)
            .collect()
    }

    /// Whether the entry at `n` counts, or can count again: it is void for a
    /// reason other than its device, and that reason can fall.
    pub(crate) fn can_count(&self, n: usize) -> bool {
        let for_now = match self.resolution().labels.get(n) {
            Some(Some(Label::Out(why))) => !matches!(
                why,
                Reason::BadBody
                    | Reason::DeviceNotValid
                    | Reason::DeviceRevokedConcurrently
                    | Reason::Overruled
            ),
            _ => false,
        };
        for_now || self.verdict_at(n).is_effective()
    }

    /// Of `nodes`, those that no other one of them builds on. One pass over
    /// the log, however little they are tied together.
    fn tips(&self, nodes: &[usize]) -> Vec<usize> {
        let graph = self.graph();
        let (mut wanted, mut below) = (vec![false; graph.len()], vec![false; graph.len()]);
        for &n in nodes {
            wanted[n] = true;
        }
        let mut out = Vec::new();
        // Parents have lower indices.
        for n in (0..graph.len()).rev() {
            if wanted[n] && !below[n] {
                out.push(n);
            }
            if wanted[n] || below[n] {
                graph.parents(n).for_each(|p| below[p] = true);
            }
        }
        out
    }

    /// What of the person's the recovery `e` hasn't seen. Everybody would
    /// take these for slipped in later, so that they fall: whoever decides
    /// if a recovery is taken in (the server) takes only one that leaves
    /// out nothing. Empty for a recovery that only replaces the code, and
    /// for anything else.
    pub fn left_out_by(&self, e: &SignedEntry) -> Vec<EntryId> {
        let f = e.entry();
        let anew = f.kind == Kind::IDENTITY_RECOVER
            && matches!(Body::decode(f.kind, &f.body),
                Ok(Body::IdentityRecover(b)) if b.devices.is_some());
        if !anew {
            return Vec::new();
        }
        let past = self.closure(&f.parents);
        let own = self.own(&f.author).into_iter();
        own.filter(|&n| !past.contains(n))
            .map(|n| self.graph().id(n))
            .collect()
    }

    /// What the device that `e` removes had signed that counts here, or can
    /// count again, and that `e` hasn't seen. Everybody would void it, as if
    /// signed after the removal, and a thief can write a removal as if it
    /// were years old. (What is void only for now matters too: the thief
    /// can see to that first, by demoting the person as if long ago, and
    /// nothing would bring it back.) Empty for anything but a
    /// `device_remove`.
    pub fn voided_by_removal(&self, e: &SignedEntry) -> Vec<EntryId> {
        let f = e.entry();
        let gone = match Body::decode(f.kind, &f.body) {
            Ok(Body::DeviceRemove(b)) => b.device,
            _ => return Vec::new(),
        };
        let past = self.closure(&f.parents);
        let by_it = |x: &SignedEntry| x.entry().author == f.author && x.entry().device == gone;
        let all = self.entries().iter().enumerate();
        all.filter(|(n, x)| by_it(x) && !past.contains(*n) && self.can_count(*n))
            .map(|(n, _)| self.graph().id(n))
            .collect()
    }

    /// What the server `me` had signed with its `device` that `e` hasn't
    /// seen, if `e` puts that server out or demotes it. Everybody would void
    /// that, as if signed after the ban, and with it everybody whom the
    /// server let in since. Empty for anything else.
    ///
    /// This is for a stolen device of the owner's: it can sign a ban as if it
    /// were months old, and nobody has a higher rank to undo that. One that
    /// has seen everything puts out the server and nobody else, and the owner
    /// can let it back in. (Anybody else's is refused before
    /// ([`Self::only_the_owner_may`]) or counts for nothing, unless the owner
    /// has taken the server off the list.)
    pub fn voided_by_ban_of_server(
        &self,
        e: &SignedEntry,
        me: &IdentityId,
        device: &PublicKey,
    ) -> Vec<EntryId> {
        let f = e.entry();
        if !Body::decode(f.kind, &f.body).is_ok_and(|b| puts_out_or_demotes(&b, me)) {
            return Vec::new();
        }
        let past = self.closure(&f.parents);
        let mine = |x: &SignedEntry| x.entry().device == *device && x.author_identity() == *me;
        let all = self.entries().iter().enumerate();
        all.filter(|(n, x)| mine(x) && !past.contains(*n))
            .map(|(_, x)| x.id())
            .collect()
    }

    /// What the owner's list of servers `e` would make void that counts here,
    /// or can count again, and that `e` hasn't seen: what was said about
    /// somebody on it, as if they had been a server then. A thief with a
    /// device of the owner's can date a list back to before somebody was
    /// made an admin, and no later list gives them back what they did. Empty
    /// for anything but a `server_list`.
    pub fn voided_by_list(&self, e: &SignedEntry) -> Vec<EntryId> {
        let f = e.entry();
        let listed = match Body::decode(f.kind, &f.body) {
            Ok(Body::ServerList(b)) => b.servers,
            _ => return Vec::new(),
        };
        let past = self.closure(&f.parents);
        let falls = |(n, x): &(usize, &SignedEntry)| {
            let by_owner = x.author_identity() == self.owner();
            let about = self
                .checked_body(*n)
                .and_then(|b| about_a_server(b, by_owner));
            about.is_some_and(|(who, _)| {
                listed.contains(&who)
                    && !past.contains(*n)
                    && self.can_count(*n)
                    && !self
                        .resolution()
                        .conflicts
                        .is_server_to(self.graph(), &who, *n)
            })
        };
        let all = self.entries().iter().enumerate();
        all.filter(falls).map(|(_, x)| x.id()).collect()
    }

    /// Whether the owner's list of servers `e` could become void later, and
    /// with it all that rests on it. It is void as a whole if anybody on it
    /// was no member or had a rank. If that rests on an admin's word, it
    /// turns with a ban of that admin as if from before, or a ban of whoever
    /// banned them. So whoever becomes a server beside this one (`me`) has to
    /// be in by the owner's word or a server's, and nobody else may have said
    /// anything about them. (About `me` a server takes nobody else's.)
    /// `false` for anything but a `server_list`.
    pub fn list_can_fall(&self, e: &SignedEntry, me: Option<&IdentityId>) -> bool {
        let f = e.entry();
        let Ok(Body::ServerList(list)) = Body::decode(f.kind, &f.body) else {
            return false;
        };
        let past = self.closure(&f.parents);
        let facts = &self.resolution().facts;
        let by_a_server = |n: usize| facts[n].as_ref().is_some_and(|f| f.let_in);
        self.entries().iter().enumerate().any(|(n, x)| {
            let about = self.checked_body(n).and_then(structural_target);
            matches!(about, Some(TargetKey::Member(who))
                if Some(&who) != me && list.servers.contains(&who))
                && x.author_identity() != self.owner()
                && !by_a_server(n)
                && past.contains(n)
                && self.can_count(n)
        })
    }

    /// What a recovery of `identity` has to cite: the last of everything of
    /// theirs, but for what `beside` has seen already. Nobody else's
    /// entries are among it.
    pub fn recovery_must_see(&self, identity: &IdentityId, beside: &[EntryId]) -> Vec<EntryId> {
        let seen = self.closure(beside);
        let tips = self.tips(&self.own(identity)).into_iter();
        tips.filter(|&n| !seen.contains(n))
            .map(|n| self.graph().id(n))
            .collect()
    }

    /// Whether `key` was used up by a recovery that made `device` one of
    /// `identity`'s: whoever asks again with both already has what they
    /// want.
    pub fn recovered_to(&self, identity: &IdentityId, key: &PublicKey, device: &PublicKey) -> bool {
        self.entries().iter().any(|e| {
            let f = e.entry();
            f.kind == Kind::IDENTITY_RECOVER
                && f.author == *identity
                && f.device == *key
                && matches!(Body::decode(f.kind, &f.body),
                    Ok(Body::IdentityRecover(b))
                        if b.devices.as_ref().is_some_and(|d| d.contains(device)))
                && self.is_effective(&e.id())
        })
    }

    /// What it should cite besides, at most `max`: what was decided about
    /// the person first, then what else is new.
    pub fn recovery_may_see(&self, identity: &IdentityId, max: usize) -> Vec<EntryId> {
        let counts = |n: &usize| self.verdict_at(*n).is_effective();
        let all: Vec<usize> = (0..self.graph().len()).filter(counts).collect();
        let about = |n: &usize| {
            let facts = self.resolution().effective(*n);
            facts.is_some_and(|(f, _)| f.target == Some(TargetKey::Member(*identity)))
        };
        let about: Vec<usize> = all.iter().copied().filter(about).collect();
        let mut out: Vec<usize> = Vec::new();
        for n in self.tips(&about).into_iter().chain(self.tips(&all)) {
            if out.len() >= max {
                break;
            }
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out.into_iter().map(|n| self.graph().id(n)).collect()
    }
}

//! Who could be mistaken for whom (spike 14).
//!
//! Two questions, kept apart on purpose:
//!
//! - **Whose names look alike?** ([`Faces`]) From names everybody sees, so
//!   the answer is the same for everyone. It decides whether an ID goes
//!   behind a name ([`MemberCore::label`]), also in what agents read.
//! - **Whom should you be careful about?** ([`MemberCore::caution`]) From
//!   where you stand: whom you compared numbers with ([`crate::checks`]),
//!   your nicknames, who you are. For your own screen only.
//!
//! **Not crying wolf.** Two ordinary members called Ana get their IDs
//! beside their names and nothing else. There is only a caution where being
//! wrong matters: a name like that of somebody you checked, of you, of the
//! owner or of an admin. It ends when you compare numbers with that person
//! too, or give them a nickname: then you know who they are. Someone with
//! the same or a higher role isn't told apart from an admin or the owner.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, PoisonError};

use pooch_auth::CommunityState;
use pooch_auth::names;
use pooch_wire::IdentityId;
use pooch_wire::body::Role;

use crate::member::MemberCore;
use crate::people::{agent_name, chosen_name};

/// How many hex digits of an ID go beside a name that looks like another
/// one: 64 bits. The 24 bits of an ordinary short ID can be copied in
/// minutes on one computer (docs/poc/spike-14.md).
pub const LONG_ID: usize = 16;

/// What everybody's names look like, for one state of the community.
#[derive(Debug, Default)]
pub struct Faces {
    looks: HashMap<IdentityId, Vec<String>>,
    /// Who is here now, by what their name looks like.
    here: HashMap<String, BTreeSet<IdentityId>>,
}

impl Faces {
    /// From the names people chose, and those agents were given.
    pub fn of(state: &CommunityState) -> Faces {
        let mut f = Faces::default();
        // People who left too: their old messages are still on screen.
        let everyone: BTreeSet<&IdentityId> = state
            .members
            .keys()
            .chain(state.profiles.keys())
            .chain(state.agents.keys())
            .collect();
        for id in everyone {
            let Some(name) = chosen_name(state, id).or_else(|| agent_name(state, id)) else {
                continue;
            };
            let looks = names::looks(&name);
            if state.is_member(id) {
                for l in &looks {
                    f.here.entry(l.clone()).or_default().insert(*id);
                }
            }
            f.looks.insert(*id, looks);
        }
        f
    }

    /// Somebody else who is here has a name like that of `id`.
    pub fn has_twin(&self, id: &IdentityId) -> bool {
        self.looks
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|l| self.here.get(l))
            .any(|who| who.iter().any(|o| o != id))
    }

    fn share(&self, id: &IdentityId, looks: &[String]) -> bool {
        self.looks
            .get(id)
            .is_some_and(|mine| mine.iter().any(|l| looks.contains(l)))
    }
}

/// Why to be careful about somebody.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caution {
    /// You compared numbers with them and they weren't the same.
    Differs,
    /// Their name looks like that of this person, whom you checked.
    LikeChecked(IdentityId),
    /// Their name looks like yours.
    LikeYou,
    /// Their name looks like the owner's.
    LikeOwner(IdentityId),
    /// Their name looks like this admin's.
    LikeAdmin(IdentityId),
    /// Their name claims something only Pooch can say
    /// ([`names::misleading`]).
    Misleading,
}

impl MemberCore {
    /// [`Faces`] of the community now, cached until it changes.
    pub fn faces(&self) -> Arc<Faces> {
        let state = self.state();
        let mut cache = self
            .faces_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((at, f)) = cache.as_ref()
            && Arc::ptr_eq(at, &state)
        {
            return f.clone();
        }
        let f = Arc::new(Faces::of(&state));
        *cache = Some((state, f.clone()));
        f
    }

    /// The short ID with enough digits to tell somebody from a person who
    /// made theirs look the same: `member-3fa2c19b04d7e6a1`.
    pub fn long_id(&self, id: &IdentityId) -> String {
        let key = self.key_name(id);
        match key.split_once('-') {
            Some((kind, _)) => format!("{kind}-{}", &id.to_hex()[..LONG_ID]),
            None => key,
        }
    }

    /// Somebody else here goes by a name like this person's, the way you
    /// see them: your nicknames count too. An agent is marked as one and
    /// isn't a lookalike.
    pub fn looks_like_another(&self, id: &IdentityId) -> bool {
        let state = self.state();
        if state.agents.contains_key(id) {
            return false;
        }
        let faces = self.faces();
        if faces.has_twin(id) {
            return true;
        }
        let others = |o: &IdentityId| o != id && state.is_member(o);
        // My nickname for them, and somebody's name.
        let mine = self.nicknames().looks(id);
        if mine
            .iter()
            .filter_map(|l| faces.here.get(l))
            .flatten()
            .any(others)
        {
            return true;
        }
        // Their name (or nickname), and my nickname for somebody else.
        self.nicknames()
            .all()
            .keys()
            .filter(|o| others(o))
            .map(|o| self.nicknames().looks(o))
            .any(|theirs| faces.share(id, theirs) || mine.iter().any(|l| theirs.contains(l)))
    }

    /// Whether you should be careful about `id`, and why. See the module
    /// docs. For your own screen only: it says whom you checked.
    pub fn caution(&self, id: &IdentityId) -> Option<Caution> {
        let me = self.identity();
        if *id == me {
            return None;
        }
        match self.checks().get(id) {
            Some(c) if !c.matched => return Some(Caution::Differs),
            Some(_) => return None,
            None => {}
        }
        // You named them yourself: you know who they are, and it's your
        // name for them that is shown.
        if self.nicknames().get(id).is_some() {
            return None;
        }
        let state = self.state();
        let faces = self.faces();
        // An agent may be called after whoever runs it: that person signed
        // for it, and it says "run by" them.
        let runs = state.agents.get(id).map(|a| a.owner);
        let like = |o: &IdentityId| {
            runs != Some(*o)
                && (faces.looks.get(o).is_some_and(|l| faces.share(id, l))
                    || faces.share(id, self.nicknames().looks(o)))
        };
        // Whether or not they are still here: somebody could be posing as a
        // person who left, or who used their recovery code since.
        let checked = |o: &IdentityId| self.checks().matched(o) || self.checks().changed(o);
        if let Some(o) = self
            .checks()
            .people()
            .find(|o| *o != id && checked(o) && like(o))
        {
            return Some(Caution::LikeChecked(*o));
        }
        let rank = state.role(id);
        if like(&me) && rank <= state.role(&me) {
            return Some(Caution::LikeYou);
        }
        if rank < Some(Role::Owner) && state.owner != *id && like(&state.owner) {
            return Some(Caution::LikeOwner(state.owner));
        }
        let twins: BTreeSet<&IdentityId> = faces
            .looks
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|l| faces.here.get(l))
            .flatten()
            .collect();
        if rank < Some(Role::Admin)
            && let Some(o) = twins
                .into_iter()
                .find(|o| *o != id && runs != Some(**o) && state.role(o) == Some(Role::Admin))
        {
            return Some(Caution::LikeAdmin(*o));
        }
        let name = chosen_name(&state, id).or_else(|| agent_name(&state, id));
        name.is_some_and(|n| names::misleading(&n))
            .then_some(Caution::Misleading)
    }

    /// What is to be said about everybody there is something to say about:
    /// to find out what a change did.
    pub fn told_about(&self) -> BTreeMap<IdentityId, Told> {
        let state = self.state();
        let everyone: BTreeSet<&IdentityId> = state
            .members
            .keys()
            .chain(state.profiles.keys())
            .chain(self.checks().people())
            .collect();
        everyone
            .into_iter()
            .map(|id| {
                let told = Told {
                    lookalike: self.looks_like_another(id),
                    long: self.faces().has_twin(id),
                    caution: self.caution(id),
                    check: self.checks().get(id),
                };
                (*id, told)
            })
            .filter(|(_, t)| *t != Told::default())
            .collect()
    }
}

/// See [`MemberCore::told_about`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    lookalike: bool,
    /// Their ID is part of their name for everyone.
    long: bool,
    caution: Option<Caution>,
    check: Option<crate::checks::Check>,
}

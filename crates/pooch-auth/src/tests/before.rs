//! How the membership log was worked out up to commit 51ee012, before its
//! cost was brought down: for every entry, all that came before it was looked
//! at again. Slow, and kept as it was: every answer that counts must stay
//! what it was then ([`super::same`]).
//!
//! **One rule is another one since:** what is void from the start (because
//! of its device, or because the owner said so) isn't there for anybody else
//! (protocol-outline §5.4, rule 10). Before, others waited for it, so it
//! could still tie them into a knot. Here such entries are taken out before
//! the old rules are asked, which are the same word for word.
//!
//! **And servers have rules of their own since** (§5.4, rules 11 and 12):
//! what others say about one is void from the start, and what one signs to
//! let somebody in weighs as much as an admin's word, but takes no role from
//! anybody.
//!
//! **And letting somebody in, or back in, voids nothing since** (rule 13):
//! a `member_add` attacks nobody, an `unban` only bans and removals, and an
//! `unban` puts nobody out who came back without its signer's knowing.

use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;

use pooch_wire::body::{Body, Role};
use pooch_wire::dag::{BitSet, LogGraph};
use pooch_wire::label::Label;
use pooch_wire::{EntryId, Kind, LogClass, SignedEntry};

use crate::resolver::Parsed;
use crate::rules::{Facts, Reason};
use crate::{CommunityState, Verdict};
use pooch_identity::IdReason;

pub(crate) mod identity;
pub(crate) mod permissions;

use identity::Identities;
use permissions::{Labelling, Policy, ResolverInput, at_most, check_device, fold, run};

/// The graph of the membership log, with a whole set for each entry.
#[derive(Clone, Debug, Default)]
pub struct CausalGraph {
    log: LogGraph,
    ancestors: Vec<BitSet>,
}

impl Deref for CausalGraph {
    type Target = LogGraph;

    fn deref(&self) -> &LogGraph {
        &self.log
    }
}

impl CausalGraph {
    fn insert(&mut self, id: EntryId, parents: &[EntryId]) {
        let mut past = BitSet::default();
        for p in parents {
            let p = self.log.idx(p).expect("parents come first");
            past.insert(p);
            past.union_with(&self.ancestors[p]);
        }
        self.log.insert(id, parents).expect("parents come first");
        self.ancestors.push(past);
    }

    pub fn past(&self, i: usize) -> &BitSet {
        &self.ancestors[i]
    }

    pub fn closure_of_ids(&self, frontier: &[EntryId]) -> BitSet {
        let mut set = BitSet::default();
        for f in frontier.iter().filter_map(|id| self.idx(id)) {
            set.insert(f);
            set.union_with(&self.ancestors[f]);
        }
        set
    }

    pub fn before(&self, a: usize, b: usize) -> bool {
        self.ancestors[b].contains(a)
    }

    pub fn concurrent(&self, a: usize, b: usize) -> bool {
        a != b && !self.before(a, b) && !self.before(b, a)
    }
}

/// A resolved membership log.
pub(crate) struct Before {
    pub graph: CausalGraph,
    pub identities: Identities,
    parsed: Vec<Parsed>,
    labels: Labelling<Facts, Reason>,
    owner: EntryId,
    void: HashMap<usize, Reason>,
}

/// What is void before anybody asks who may do what: whatever wasn't signed
/// by a device of its author, what the owner declared void, and the voids
/// that don't count. It is worked out here as the rule is written down
/// (protocol-outline §5.4, rules 9 and 10), one after the other, whatever it
/// costs.
fn void_from_the_start(input: &ResolverInput<'_>) -> HashMap<usize, Reason> {
    let g = input.graph;
    let body = |n: usize| match &input.parsed[n] {
        Parsed::Checked(b) => Some(b.as_ref()),
        _ => None,
    };
    let mut void: Vec<Option<Reason>> = (0..g.len())
        .map(|n| body(n).and_then(|_| check_device(input, n).err()))
        .collect();
    // What only the owner decides: whether somebody is in, and as what, whom
    // the owner puts on the server list, unless it was there before the list.
    // And a server has no rank.
    for (n, out) in void.iter_mut().enumerate() {
        let (to, rank) = match body(n) {
            Some(Body::MemberAdd(b)) => (b.identity, None),
            Some(Body::MemberRemove(b)) => (b.target, None),
            Some(Body::Ban(b)) => (b.target, None),
            Some(Body::Unban(b)) => (b.target, None),
            Some(Body::RoleSet(b)) => (b.target, Some(b.role)),
            _ => continue,
        };
        let by_owner = |n: usize| input.entries[n].author_identity() == input.owner;
        // ("The protection ends with a list without them": one that came
        // after the other, and that this entry has seen.)
        let lists = |l: usize| {
            let theirs = by_owner(l) && check_device(input, l).is_ok();
            match body(l) {
                Some(Body::ServerList(b)) if theirs => Some(b.servers.contains(&to)),
                _ => None,
            }
        };
        let listed = (0..g.len()).any(|l| {
            lists(l) == Some(true)
                && !g.before(n, l)
                && !(0..g.len())
                    .any(|m| lists(m) == Some(false) && g.before(l, m) && g.before(m, n))
        });
        if out.is_some() || !listed {
            continue;
        }
        if !by_owner(n) {
            *out = Some(Reason::OnlyTheOwner);
        } else if rank.is_some_and(|r| r > Role::Member) {
            *out = Some(Reason::ServerRank);
        }
    }
    // By each entry, the voids that list it.
    let mut listed: BTreeMap<usize, Vec<EntryId>> = BTreeMap::new();
    for n in 0..g.len() {
        let Some(Body::Void(b)) = body(n) else {
            continue;
        };
        if void[n].is_some() {
            continue;
        }
        if input.entries[n].author_identity() != input.owner {
            void[n] = Some(Reason::InsufficientRank);
            continue;
        }
        let fits = |id: &&EntryId| {
            let there = g.idx(id).filter(|&i| g.before(i, n));
            there.and_then(body).is_some_and(|b| match b {
                Body::Ban(_) | Body::MemberRemove(_) => true,
                Body::RoleSet(r) => r.role == Role::Member || r.role == Role::Mod,
                _ => false,
            })
        };
        if let Some(bad) = b.entries.iter().find(|id| !fits(id)) {
            void[n] = Some(Reason::NotVoidable(*bad));
            continue;
        }
        for i in b.entries.iter().filter_map(|id| g.idx(id)) {
            listed.entry(i).or_default().push(g.id(n));
        }
    }
    // Whether it takes anything from anybody depends only on what was
    // written before it.
    for (n, by) in listed {
        if void[n].is_none() && at_most(input, &void).1[n].is_some() {
            let first = by.into_iter().min().expect("one at least");
            void[n] = Some(Reason::DeclaredVoid(first));
        }
    }
    let all = void.into_iter().enumerate();
    all.filter_map(|(n, why)| Some((n, why?))).collect()
}

fn parse(e: &SignedEntry) -> Parsed {
    let kind = e.entry().kind;
    match kind.info() {
        None => Parsed::Unknown,
        Some(info) if info.log != LogClass::Membership => Parsed::Bad,
        Some(_) if kind == Kind::COMMUNITY_GENESIS => Parsed::Genesis,
        Some(_)
            if kind == Kind::IDENTITY_GENESIS
                || kind == Kind::DEVICE_ADD
                || kind == Kind::DEVICE_REMOVE
                || kind == Kind::IDENTITY_RECOVER =>
        {
            Parsed::Identity
        }
        Some(_) => match Body::decode(kind, &e.entry().body) {
            Ok(b) => Parsed::Checked(std::sync::Arc::new(b)),
            Err(_) => Parsed::Bad,
        },
    }
}

impl Before {
    pub fn build(entries: &[SignedEntry]) -> Before {
        let mut graph = CausalGraph::default();
        for e in entries {
            graph.insert(e.id(), &e.entry().parents);
        }
        let parsed: Vec<Parsed> = entries.iter().map(parse).collect();
        let identities = Identities::resolve(&graph, entries);
        let nothing: Labelling<Facts, Reason> = Labelling::default();
        let mut out = Before {
            graph,
            identities,
            parsed,
            labels: nothing,
            owner: entries[0].id(),
            void: HashMap::new(),
        };
        out.void = void_from_the_start(&out.input(entries));
        // "Everything else is judged as if they had never been written." So
        // the rules, which are the old ones, don't get to see them: only an
        // entry of an unknown kind stands there, that says what came before
        // what.
        for n in out.void.keys() {
            out.parsed[*n] = Parsed::Unknown;
        }
        let input = out.input(entries);
        out.labels = run(&out.graph, &Policy::new(&input));
        out
    }

    /// What the resolver is given.
    pub fn input<'a>(&'a self, entries: &'a [SignedEntry]) -> ResolverInput<'a> {
        ResolverInput {
            graph: &self.graph,
            entries,
            parsed: &self.parsed,
            identities: &self.identities,
            owner: self.owner,
        }
    }

    pub fn verdict_at(&self, n: usize) -> Verdict {
        if let Some(why) = self.void.get(&n) {
            return Verdict::Invalid(why.clone());
        }
        match &self.parsed[n] {
            Parsed::Unknown => Verdict::Ignored,
            Parsed::Genesis | Parsed::Identity => match self.identities.label(n) {
                Some(Label::In) => Verdict::Valid,
                Some(Label::Contested) => Verdict::Contested,
                Some(Label::Out(r)) => Verdict::IdentityInvalid(r.clone()),
                None => Verdict::IdentityInvalid(IdReason::BadBody),
            },
            Parsed::Checked(_) | Parsed::Bad => match self.labels.label(n) {
                Some(Label::In) => Verdict::Valid,
                Some(Label::Contested) => Verdict::Contested,
                Some(Label::Out(r)) => Verdict::Invalid(r.clone()),
                None => Verdict::Invalid(Reason::BadBody),
            },
        }
    }

    pub fn facts(&self, n: usize) -> Option<&Facts> {
        self.labels.facts(n)
    }

    pub fn state_in(&self, set: &BitSet) -> CommunityState {
        fold(&self.graph, self.owner, &self.labels, set)
    }

    /// `MembershipView::counted_when_signed`: the log as the entry's author
    /// knew it, built anew.
    pub fn counted_when_signed(&self, entries: &[SignedEntry], e: &SignedEntry) -> bool {
        let f = e.entry();
        let set = self.graph.closure_of_ids(&f.parents);
        let mut past: Vec<SignedEntry> = set.iter().map(|n| entries[n].clone()).collect();
        past.push(e.clone());
        let v = Before::build(&past);
        let last = past.len() - 1;
        let all: BitSet = (0..past.len()).collect();
        let level = v.state_in(&all).level;
        if level > pooch_wire::LEVEL && f.kind != Kind::PROTOCOL_LEVEL {
            return true;
        }
        if f.kind.is_known() {
            return v.verdict_at(last).is_effective();
        }
        let at = v.graph.closure_of_ids(&f.parents);
        !f.kind.is_critical()
            && v.identities.device_valid_in(&f.author, &f.device, &at)
            && v.state_in(&at).is_member(&f.author)
    }
}

/// How often each answer came up, to see that the hard cases do.
#[derive(Default)]
pub(crate) struct Tally(pub HashMap<String, usize>);

impl Tally {
    pub fn note(&mut self, n: usize, b: &Before) {
        let v = format!("{:?}", b.verdict_at(n));
        let v = v.split_once("(#").map_or(v.clone(), |(v, _)| v.into());
        *self.0.entry(v).or_default() += 1;
    }

    pub fn often(&self, what: &str) -> usize {
        let all = self.0.iter().filter(|(k, _)| k.contains(what));
        all.map(|(_, n)| n).sum()
    }
}

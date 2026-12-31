//! How the membership log was worked out up to commit 51ee012, before its
//! cost was brought down: for every entry, all that came before it was looked
//! at again. Slow, and kept as it was: every answer that counts must stay
//! what it was then ([`super::same`]).

use std::collections::HashMap;
use std::ops::Deref;

use pooch_wire::body::Body;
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
use permissions::{Labelling, Policy, ResolverInput, fold, run};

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
        };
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

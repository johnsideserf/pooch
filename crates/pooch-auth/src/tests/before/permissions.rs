//! The permission rules as they were worked out before: the labelling engine
//! (`pooch_wire::label`), the resolver's policy and the fold, word for word
//! but for the comments. The permission table itself (`rules::check`) is
//! today's: it is asked with the whole state folded, as it was then.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pooch_wire::body::{Body, Role};
use pooch_wire::dag::BitSet;
use pooch_wire::label::Label;
use pooch_wire::{ChannelId, EntryId, IdentityId, SignedEntry};

use super::CausalGraph;
use super::identity::Identities;
use crate::resolver::Parsed;
use crate::rules::{
    self, Effect, Facts, MemberValue, Reason, RuleInput, TargetKey, structural_target,
};
use crate::state::{AgentInfo, ChannelInfo, CommunityState, MemberStatus, PendingBan, Profile};

// ----- the labelling engine -----

pub(crate) trait LabelPolicy {
    type Facts;
    type Reason: Clone;

    fn relevant(&self, node: usize) -> bool;
    fn depends(&self, _node: usize, _earlier: usize) -> bool {
        true
    }
    fn check(
        &self,
        node: usize,
        state: &Labelling<Self::Facts, Self::Reason>,
    ) -> Result<Self::Facts, Self::Reason>;
    fn candidates(&self, node: usize) -> Vec<usize>;
    fn attacks(
        &self,
        attacker: usize,
        attacker_facts: &Self::Facts,
        target: usize,
        target_facts: &Self::Facts,
    ) -> Option<Self::Reason>;
    fn might_attack(&self, _attacker: usize, _target: usize, _target_facts: &Self::Facts) -> bool {
        true
    }
    fn seniority(&self, _node: usize, _facts: Option<&Self::Facts>) -> u8 {
        0
    }
    fn people(
        &self,
        _node: usize,
        _facts: Option<&Self::Facts>,
    ) -> Option<(IdentityId, Option<IdentityId>)> {
        None
    }
    fn cycle_reason(&self) -> Self::Reason;
    /// Whether `node`, part of `circle`, is void however that comes out.
    fn void_either_way(
        &self,
        _node: usize,
        _circle: &BTreeSet<usize>,
        _st: &Labelling<Self::Facts, Self::Reason>,
    ) -> bool {
        false
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Labelling<F, R> {
    labels: Vec<Option<Label<R>>>,
    facts: Vec<Option<F>>,
}

impl<F, R> Default for Labelling<F, R> {
    fn default() -> Self {
        Labelling {
            labels: Vec::new(),
            facts: Vec::new(),
        }
    }
}

impl<F, R> Labelling<F, R> {
    pub(crate) fn label(&self, node: usize) -> Option<&Label<R>> {
        self.labels.get(node).and_then(Option::as_ref)
    }

    pub(crate) fn facts(&self, node: usize) -> Option<&F> {
        self.facts.get(node).and_then(Option::as_ref)
    }
}

pub(crate) fn run<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
) -> Labelling<P::Facts, P::Reason> {
    let n = graph.len();
    let mut st = Labelling {
        labels: (0..n).map(|_| None).collect(),
        facts: (0..n).map(|_| None).collect(),
    };
    let order: Vec<usize> = graph
        .canonical_order()
        .into_iter()
        .filter(|&i| policy.relevant(i))
        .collect();

    loop {
        let mut progress = false;
        for &e in &order {
            if st.labels[e].is_none() && step(graph, policy, &mut st, e) {
                progress = true;
            }
        }
        let open: Vec<usize> = order
            .iter()
            .copied()
            .filter(|&e| st.labels[e].is_none())
            .collect();
        if open.is_empty() {
            canonical_reasons(graph, policy, &mut st, &order);
            return st;
        }
        if !progress {
            break_cycles(graph, policy, &mut st, &open);
        }
    }
}

fn past_ready<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    e: usize,
) -> bool {
    graph
        .past(e)
        .iter()
        .all(|p| st.labels[p].is_some() || !policy.relevant(p) || !policy.depends(e, p))
}

fn step<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    e: usize,
) -> bool {
    if !past_ready(graph, policy, st, e) {
        return false;
    }
    let mut changed = false;
    if st.facts[e].is_none() {
        match policy.check(e, st) {
            Ok(f) => {
                st.facts[e] = Some(f);
                changed = true;
            }
            Err(r) => {
                st.labels[e] = Some(Label::Out(r));
                return true;
            }
        }
    }
    let Some(fe) = st.facts[e].as_ref() else {
        return changed;
    };

    let mut waiting = false;
    for a in policy.candidates(e) {
        match (&st.labels[a], &st.facts[a]) {
            (Some(l), Some(fa)) if l.is_effective() => {
                if let Some(r) = policy.attacks(a, fa, e, fe) {
                    st.labels[e] = Some(Label::Out(r));
                    return true;
                }
            }
            (Some(_), _) => {}
            (None, Some(fa)) => {
                if policy.attacks(a, fa, e, fe).is_some() {
                    waiting = true;
                }
            }
            (None, None) => {
                if policy.might_attack(a, e, fe) {
                    waiting = true;
                }
            }
        }
    }
    if !waiting {
        st.labels[e] = Some(Label::In);
        changed = true;
    }
    changed
}

fn waits_on<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    e: usize,
) -> Vec<usize> {
    if !past_ready(graph, policy, st, e) {
        return graph
            .past(e)
            .iter()
            .filter(|&p| st.labels[p].is_none() && policy.relevant(p) && policy.depends(e, p))
            .collect();
    }
    let Some(fe) = st.facts[e].as_ref() else {
        return Vec::new();
    };
    policy
        .candidates(e)
        .into_iter()
        .filter(|&a| {
            st.labels[a].is_none()
                && match &st.facts[a] {
                    Some(fa) => policy.attacks(a, fa, e, fe).is_some(),
                    None => policy.might_attack(a, e, fe),
                }
        })
        .collect()
}

fn canonical_reasons<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    order: &[usize],
) {
    for &e in order {
        if !matches!(st.labels[e], Some(Label::Out(_))) {
            continue;
        }
        let Some(fe) = st.facts[e].as_ref() else {
            continue;
        };
        let best = policy
            .candidates(e)
            .into_iter()
            .filter_map(|a| {
                let fa = st.facts[a].as_ref()?;
                if !st.labels[a].as_ref().is_some_and(Label::is_effective) {
                    return None;
                }
                policy.attacks(a, fa, e, fe).map(|r| (graph.id(a), r))
            })
            .min_by(|x, y| x.0.cmp(&y.0));
        if let Some((_, reason)) = best {
            st.labels[e] = Some(Label::Out(reason));
        }
    }
}

fn break_cycles<P: LabelPolicy>(
    graph: &CausalGraph,
    policy: &P,
    st: &mut Labelling<P::Facts, P::Reason>,
    open: &[usize],
) {
    let edges = open.iter().map(|&e| (e, waits_on(graph, policy, st, e)));
    let edges: BTreeMap<usize, Vec<usize>> = edges.collect();
    let mut decided: Vec<(usize, Label<P::Reason>)> = Vec::new();
    for circle in bottoms(&edges) {
        let sure = |y: &&usize| policy.void_either_way(**y, &circle, st);
        let sure: Vec<usize> = circle.iter().filter(sure).copied().collect();
        if !sure.is_empty() {
            let out = |e| (e, Label::Out(policy.cycle_reason()));
            decided.extend(sure.into_iter().map(out));
        } else if circle.iter().all(|&y| st.facts[y].is_some()) {
            decided.extend(circle.into_iter().map(|e| (e, Label::Contested)));
        } else {
            decided.extend(untie(policy, st, &edges, &circle));
        }
    }
    if decided.is_empty() {
        for &e in open {
            decided.push((e, Label::Out(policy.cycle_reason())));
        }
    }
    for (e, label) in decided {
        st.labels[e] = Some(label);
    }
}

fn reach<K: Ord + Copy>(edges: &BTreeMap<K, Vec<K>>, from: K) -> BTreeSet<K> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![from];
    while let Some(x) = stack.pop() {
        for &y in edges.get(&x).into_iter().flatten() {
            if seen.insert(y) {
                stack.push(y);
            }
        }
    }
    seen
}

fn bottoms(edges: &BTreeMap<usize, Vec<usize>>) -> Vec<BTreeSet<usize>> {
    let next = |e: usize| edges.get(&e).map_or(&[][..], Vec::as_slice);
    let mut seen: BTreeMap<usize, usize> = BTreeMap::new();
    let mut low: BTreeMap<usize, usize> = BTreeMap::new();
    let mut open: Vec<usize> = Vec::new();
    let mut out: Vec<BTreeSet<usize>> = Vec::new();
    for &start in edges.keys() {
        if seen.contains_key(&start) {
            continue;
        }
        let mut path = vec![(start, 0)];
        while let Some((e, at)) = path.pop() {
            if at == 0 {
                let n = seen.len();
                seen.insert(e, n);
                low.insert(e, n);
                open.push(e);
            }
            if let Some(&y) = next(e).get(at) {
                path.push((e, at + 1));
                if !seen.contains_key(&y) {
                    path.push((y, 0));
                } else {
                    let least = low[&e].min(seen[&y]);
                    low.insert(e, least);
                }
                continue;
            }
            if let Some(&(before, _)) = path.last() {
                let least = low[&before].min(low[&e]);
                low.insert(before, least);
            }
            if low[&e] != seen[&e] {
                continue;
            }
            let from = open.iter().rposition(|x| *x == e).unwrap_or(0);
            let circle: BTreeSet<usize> = open.drain(from..).collect();
            let mut ways = circle.iter().flat_map(|x| next(*x)).peekable();
            if ways.peek().is_some() && ways.all(|y| circle.contains(y)) {
                out.push(circle);
            }
        }
    }
    out.sort();
    out
}

fn untie<P: LabelPolicy>(
    policy: &P,
    st: &Labelling<P::Facts, P::Reason>,
    edges: &BTreeMap<usize, Vec<usize>>,
    circle: &BTreeSet<usize>,
) -> Vec<(usize, Label<P::Reason>)> {
    let fall = |who: Vec<usize>| -> Vec<(usize, Label<P::Reason>)> {
        let out = |e| (e, Label::Out(policy.cycle_reason()));
        who.into_iter().map(out).collect()
    };
    let lowest = circle.iter().map(|&y| seniority(policy, st, y)).min();
    let is_low = |y: &usize| Some(seniority(policy, st, *y)) == lowest;
    let low: Vec<usize> = circle.iter().copied().filter(is_low).collect();
    let is_known = |y: &usize| st.facts[*y].is_some();

    let overruled = |y: &usize| {
        let mut by = edges.get(y).into_iter().flatten();
        is_known(y) && by.any(|a| !is_low(a))
    };
    let outranked: Vec<usize> = low.iter().copied().filter(overruled).collect();
    if !outranked.is_empty() {
        return fall(outranked);
    }

    let people = |y: usize| policy.people(y, st.facts[y].as_ref());
    let mut puts_out: BTreeMap<IdentityId, Vec<IdentityId>> = BTreeMap::new();
    for (who, whom) in low.iter().filter_map(|&y| people(y)) {
        puts_out.entry(who).or_default().extend(whom);
    }
    let below = |who: &IdentityId| reach(&puts_out, *who);
    let on_top = |who: &IdentityId| {
        let by = puts_out.keys().filter(|by| below(by).contains(who));
        below(who).iter().next().is_some() && by.into_iter().all(|by| below(who).contains(by))
    };
    let top: BTreeSet<IdentityId> = puts_out.keys().copied().filter(on_top).collect();
    let put_out_by_top = |who: &IdentityId| {
        let by = |t: &IdentityId| puts_out.get(t).is_some_and(|w| w.contains(who));
        top.iter().any(by)
    };
    let loses = |y: &usize| {
        people(*y).is_some_and(|(who, whom)| {
            let quarrel = top.contains(&who) && whom.is_some_and(|w| below(&w).contains(&who));
            put_out_by_top(&who) && !quarrel
        })
    };
    let losing: Vec<usize> = low.iter().copied().filter(loses).collect();
    if !losing.is_empty() {
        return fall(losing);
    }

    let (known, unknown): (Vec<usize>, Vec<usize>) = low.iter().partition(|y| is_known(y));
    fall(if unknown.is_empty() { known } else { unknown })
}

fn seniority<P: LabelPolicy>(policy: &P, st: &Labelling<P::Facts, P::Reason>, y: usize) -> u8 {
    policy.seniority(y, st.facts[y].as_ref())
}

// ----- the resolver -----

pub(crate) struct ResolverInput<'a> {
    pub graph: &'a CausalGraph,
    pub entries: &'a [SignedEntry],
    pub parsed: &'a [Parsed],
    pub identities: &'a Identities,
    pub owner: IdentityId,
}

pub(crate) struct Policy<'a> {
    input: &'a ResolverInput<'a>,
    void: Vec<Option<Reason>>,
    removals_of: HashMap<IdentityId, Vec<usize>>,
    writers_of: HashMap<TargetKey, Vec<usize>>,
    max_rank: Vec<Role>,
    may_put_out: Vec<Option<IdentityId>>,
}

type AtMost = (Vec<Role>, Vec<Option<IdentityId>>);

pub(super) fn at_most(input: &ResolverInput<'_>, void: &[Option<Reason>]) -> AtMost {
    let mut ranks = vec![Role::Member; input.graph.len()];
    let mut puts_out = vec![None; input.graph.len()];
    let mut grants: HashMap<IdentityId, Vec<(usize, Role)>> = HashMap::new();
    for (n, p) in input.parsed.iter().enumerate() {
        let rank_of = |who: &IdentityId| {
            if *who == input.owner {
                return Role::Owner;
            }
            let to = grants.get(who).into_iter().flatten();
            to.filter(|(g, _)| input.graph.before(*g, n))
                .map(|(_, r)| *r)
                .max()
                .unwrap_or(Role::Member)
        };
        let author = input.entries[n].author_identity();
        let rank = rank_of(&author);
        ranks[n] = rank;
        let Parsed::Checked(body) = p else {
            continue;
        };
        if matches!(body.as_ref(), Body::MemberAdd(_)) && on_a_list(input, void, &author, n) {
            ranks[n] = rank.max(Role::Admin);
        }
        puts_out[n] = match body.as_ref() {
            Body::RoleSet(b) if rank_of(&b.target) <= b.role => None,
            body => rules::structural_removal(body).filter(|t| *t != input.owner),
        };
        if let Body::RoleSet(b) = body.as_ref()
            && rank >= Role::Admin
            && rank >= b.role
            && void[n].is_none()
        {
            grants.entry(b.target).or_default().push((n, b.role));
        }
    }
    (ranks, puts_out)
}

/// Whether the owner had put `who` on the server list, in any entry before
/// the one at `n`, whether it counts or not.
fn on_a_list(
    input: &ResolverInput<'_>,
    void: &[Option<Reason>],
    who: &IdentityId,
    n: usize,
) -> bool {
    input.parsed.iter().enumerate().any(|(l, p)| {
        let lists = matches!(p, Parsed::Checked(b)
            if matches!(b.as_ref(), Body::ServerList(b) if b.servers.contains(who)));
        lists
            && void[l].is_none()
            && input.entries[l].author_identity() == input.owner
            && input.graph.before(l, n)
    })
}

pub(super) fn check_device(input: &ResolverInput<'_>, n: usize) -> Result<(), Reason> {
    let signed = &input.entries[n];
    let author = signed.author_identity();
    let device = signed.entry().device;
    let ids = input.identities;
    if !ids.device_valid_in(&author, &device, input.graph.past(n)) {
        return Err(Reason::DeviceNotValid);
    }
    let removals = ids.removals(&author, &device);
    if removals.iter().any(|&r| input.graph.concurrent(r, n)) {
        return Err(Reason::DeviceRevokedConcurrently);
    }
    if !ids.stands(input.graph, &author, n) {
        return Err(Reason::Overruled);
    }
    Ok(())
}

impl<'a> Policy<'a> {
    pub(crate) fn new(input: &'a ResolverInput<'a>) -> Policy<'a> {
        let mut removals_of: HashMap<IdentityId, Vec<usize>> = HashMap::new();
        let mut writers_of: HashMap<TargetKey, Vec<usize>> = HashMap::new();
        let mut void = vec![None; input.graph.len()];
        for (n, p) in input.parsed.iter().enumerate() {
            if matches!(p, Parsed::Checked(_)) {
                void[n] = check_device(input, n).err();
            }
        }
        let (max_rank, may_put_out) = at_most(input, &void);
        for (n, p) in input.parsed.iter().enumerate() {
            if let Parsed::Checked(body) = p
                && void[n].is_none()
            {
                if let Some(t) = may_put_out[n] {
                    removals_of.entry(t).or_default().push(n);
                }
                if let Some(k) = rules::structural_target(body) {
                    writers_of.entry(k).or_default().push(n);
                }
            }
        }
        Policy {
            input,
            removals_of,
            writers_of,
            max_rank,
            may_put_out,
            void,
        }
    }

    fn body(&self, node: usize) -> Option<&Body> {
        match &self.input.parsed[node] {
            Parsed::Checked(b) => Some(b.as_ref()),
            _ => None,
        }
    }

    /// Whether rank decides between the one at `attacker` and an entry with
    /// the facts `fe` that is about the same person: not if the one lets
    /// them in, nor between two that put them out, and the word that lifts a
    /// ban is only against bans and removals.
    fn rank_decides(&self, attacker: usize, fe: &Facts) -> bool {
        let puts_out = fe.removal_of.is_some()
            && matches!(
                fe.effect,
                Effect::Member {
                    value: MemberValue::Banned | MemberValue::NotMember,
                    ..
                }
            );
        match self.body(attacker) {
            Some(Body::MemberAdd(_)) => false,
            Some(Body::Unban(_)) => puts_out,
            Some(Body::Ban(_) | Body::MemberRemove(_)) => !puts_out,
            _ => true,
        }
    }
}

impl LabelPolicy for Policy<'_> {
    type Facts = Facts;
    type Reason = Reason;

    fn relevant(&self, node: usize) -> bool {
        matches!(self.input.parsed[node], Parsed::Checked(_) | Parsed::Bad)
    }

    fn check(&self, node: usize, st: &Labelling<Facts, Reason>) -> Result<Facts, Reason> {
        let Some(body) = self.body(node) else {
            return Err(Reason::BadBody);
        };
        if let Some(e) = &self.void[node] {
            return Err(e.clone());
        }
        let inp = self.input;
        let signed = &inp.entries[node];
        let author = signed.author_identity();
        let device = signed.entry().device;
        let past = inp.graph.past(node);

        let state = fold(inp.graph, inp.owner, st, past);
        let exists = |id: &IdentityId| inp.identities.exists_in(inp.graph, id, past);
        let agent_of = |id: &IdentityId| {
            if inp.identities.exists_in(inp.graph, id, past) {
                inp.identities.agent_of(inp.graph, id)
            } else {
                None
            }
        };
        rules::check(&RuleInput {
            id: signed.id(),
            author,
            device,
            body,
            state: &state,
            identity_exists: &exists,
            agent_of: &agent_of,
        })
    }

    fn candidates(&self, node: usize) -> Vec<usize> {
        let Some(body) = self.body(node) else {
            return Vec::new();
        };
        if !rules::is_authority_kind(body) {
            return Vec::new();
        }
        let graph = self.input.graph;
        let author = self.input.entries[node].author_identity();
        let removals = self.removals_of.get(&author).into_iter().flatten();
        let writers = rules::structural_target(body)
            .and_then(|k| self.writers_of.get(&k))
            .into_iter()
            .flatten();
        let all: BTreeSet<usize> = removals.chain(writers).copied().collect();
        let mut out: Vec<usize> = all.into_iter().collect();
        out.retain(|&a| graph.concurrent(a, node));
        out
    }

    fn attacks(&self, attacker: usize, fa: &Facts, _target: usize, fe: &Facts) -> Option<Reason> {
        let id = self.input.graph.id(attacker);
        if fe.authority && fa.removal_of == Some(fe.author) && fa.rank >= fe.rank {
            return Some(Reason::ConcurrentRemoval(id));
        }
        if fa.target.is_some()
            && fa.target == fe.target
            && fa.rank > fe.rank
            && fa.effect != fe.effect
            && self.rank_decides(attacker, fe)
        {
            return Some(Reason::Outranked(id));
        }
        None
    }

    fn might_attack(&self, attacker: usize, _target: usize, fe: &Facts) -> bool {
        let Some(body) = self.body(attacker) else {
            return false;
        };
        let rank = self.max_rank[attacker];
        let removes = self.may_put_out[attacker] == Some(fe.author);
        let same = fe.target.is_some() && rules::structural_target(body) == fe.target;
        (fe.authority && removes && rank >= fe.rank)
            || (same && rank > fe.rank && self.rank_decides(attacker, fe))
    }

    fn seniority(&self, node: usize, facts: Option<&Facts>) -> u8 {
        facts.map_or(self.max_rank[node], |f| f.rank) as u8
    }

    fn depends(&self, node: usize, earlier: usize) -> bool {
        let (Some(body), Some(before)) = (self.body(node), self.body(earlier)) else {
            return false;
        };
        let e = &self.input.entries[node];
        if matches!(body, Body::MemberAdd(_))
            && matches!(before, Body::ServerList(_))
            && on_a_list(self.input, &self.void, &e.author_identity(), node)
        {
            return true;
        }
        depends(
            body,
            &e.author_identity(),
            before,
            &self.input.graph.id(earlier),
        )
    }

    fn people(
        &self,
        node: usize,
        facts: Option<&Facts>,
    ) -> Option<(IdentityId, Option<IdentityId>)> {
        let whom = match facts {
            Some(f) => f.removal_of,
            None => self.may_put_out[node],
        };
        Some((self.input.entries[node].author_identity(), whom))
    }

    fn cycle_reason(&self) -> Reason {
        Reason::AuthorityCycle
    }

    /// Protocol-outline §5.4, rule 4, word for word.
    fn void_either_way(
        &self,
        e: usize,
        circle: &BTreeSet<usize>,
        st: &Labelling<Facts, Reason>,
    ) -> bool {
        let graph = self.input.graph;
        let by = |n: usize| self.input.entries[n].author_identity();
        if !self.body(e).is_some_and(rules::is_authority_kind) {
            return false;
        }
        // Its author gave up their own rank, and whoever in the circle can
        // void that puts them out. Each of those voids this too.
        let rank = |n: usize| st.facts[n].as_ref().map_or(self.max_rank[n], |f| f.rank);
        let who = by(e);
        let gives_up = |x: &usize| {
            by(*x) == who
                && st.facts[*x]
                    .as_ref()
                    .is_some_and(|f| f.removal_of == Some(who))
        };
        let Some(had) = circle.iter().copied().filter(gives_up).map(rank).max() else {
            return false;
        };
        circle.iter().all(|&a| {
            let body = self.body(a).expect("it waits");
            let puts_out = match &st.facts[a] {
                Some(f) => f.removal_of == Some(who),
                None => self.may_put_out[a] == Some(who),
            } && rank(a) >= had;
            let above = rank(a) > had
                && !matches!(body, Body::MemberAdd(_) | Body::Unban(_))
                && rules::structural_target(body) == Some(TargetKey::Member(who));
            // (A role from above may turn out to be a higher one.)
            let open = st.facts[a].is_none() && matches!(body, Body::RoleSet(_));
            let sure = puts_out && (!open || rank(a) == had);
            !(puts_out || above) || (sure && graph.concurrent(a, e))
        })
    }
}

fn depends(body: &Body, author: &IdentityId, before: &Body, id: &EntryId) -> bool {
    let about = match before {
        Body::AgentPause(b) | Body::AgentMute(b) => Some(b.agent),
        _ => match structural_target(before) {
            Some(TargetKey::Member(t)) => Some(t),
            _ => None,
        },
    };
    let reads = |who: &IdentityId| about.as_ref() == Some(who);
    if reads(author) {
        return true;
    }
    match body {
        Body::MemberAdd(_)
        | Body::RoleSet(_)
        | Body::Ban(_)
        | Body::Unban(_)
        | Body::MemberRemove(_) => {
            matches!(structural_target(body), Some(TargetKey::Member(t)) if reads(&t))
        }
        Body::ServerList(b) => b.servers.iter().any(reads),
        Body::DmOpen(b) => b.members.iter().any(reads),
        Body::ChannelSet(b) => b.channel == *id,
        Body::ChannelMembers(b) => b.channel == *id,
        Body::ProtocolLevel(_) => matches!(before, Body::ProtocolLevel(_)),
        Body::ChannelCreate(_)
        | Body::AgentCert(_)
        | Body::AgentCap(_)
        | Body::AgentPause(_)
        | Body::AgentMute(_)
        | Body::ProfileSet(_) => false,
        _ => true,
    }
}

// ----- the fold -----

impl Labelling<Facts, Reason> {
    fn effective(&self, node: usize) -> Option<(&Facts, bool)> {
        match self.label(node)? {
            Label::In => self.facts(node).map(|f| (f, false)),
            Label::Contested => self.facts(node).map(|f| (f, true)),
            Label::Out(_) => None,
        }
    }
}

fn latest(graph: &CausalGraph, writes: &[usize]) -> Vec<usize> {
    let mut seen = BitSet::default();
    let mut out = Vec::new();
    for &w in writes.iter().rev() {
        if !seen.contains(w) {
            seen.union_with(graph.past(w));
            out.push(w);
        }
    }
    out.reverse();
    out
}

pub(crate) fn fold(
    graph: &CausalGraph,
    owner: IdentityId,
    src: &Labelling<Facts, Reason>,
    set: &BitSet,
) -> CommunityState {
    let mut member_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut name_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut topic_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut cert_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut cap_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut created: BTreeMap<ChannelId, ()> = BTreeMap::new();
    let mut servers_w: Vec<usize> = Vec::new();
    let mut readers_w: BTreeMap<ChannelId, Vec<usize>> = BTreeMap::new();
    let mut dms: BTreeMap<ChannelId, Vec<IdentityId>> = BTreeMap::new();
    let mut profile_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut pause_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut mute_w: BTreeMap<IdentityId, Vec<usize>> = BTreeMap::new();
    let mut level = pooch_wire::FIRST_LEVEL;

    for n in set.iter() {
        let Some((facts, _)) = src.effective(n) else {
            continue;
        };
        match &facts.effect {
            Effect::Member { target, .. } => member_w.entry(*target).or_default().push(n),
            Effect::ChannelCreate { channel, .. } => {
                created.insert(*channel, ());
                name_w.entry(*channel).or_default().push(n);
                topic_w.entry(*channel).or_default().push(n);
            }
            Effect::ChannelSet {
                channel,
                name,
                topic,
            } => {
                if name.is_some() {
                    name_w.entry(*channel).or_default().push(n);
                }
                if topic.is_some() {
                    topic_w.entry(*channel).or_default().push(n);
                }
            }
            Effect::AgentCert { agent, .. } => cert_w.entry(*agent).or_default().push(n),
            Effect::AgentCap { agent, .. } => cap_w.entry(*agent).or_default().push(n),
            Effect::ServerList { .. } => servers_w.push(n),
            Effect::ChannelMembers { channel, .. } => {
                readers_w.entry(*channel).or_default().push(n);
            }
            Effect::DmOpen { dm, members } => {
                dms.insert(*dm, members.clone());
            }
            Effect::Level { level: l } => level = level.max(*l),
            Effect::Void => {}
            Effect::Profile { who, .. } => profile_w.entry(*who).or_default().push(n),
            Effect::AgentFlag { agent, mute, .. } => {
                let w = if *mute { &mut mute_w } else { &mut pause_w };
                w.entry(*agent).or_default().push(n);
            }
        }
    }

    let value_of = |n: usize| -> Option<MemberValue> {
        let (facts, contested) = src.effective(n)?;
        match facts.effect {
            Effect::Member { value, .. } => Some(match value {
                MemberValue::Banned if contested => MemberValue::PendingBan,
                MemberValue::NotMember if contested && facts.removal_of.is_some() => {
                    MemberValue::PendingRemove
                }
                v => v,
            }),
            _ => None,
        }
    };

    let mut state = CommunityState {
        owner,
        members: BTreeMap::new(),
        channels: BTreeMap::new(),
        agents: BTreeMap::new(),
        agent_caps: BTreeMap::new(),
        pending: Vec::new(),
        servers: Vec::new(),
        dms,
        profiles: BTreeMap::new(),
        paused: BTreeSet::new(),
        muted: BTreeSet::new(),
        level,
    };

    for (target, writes) in &member_w {
        let all_top = latest(graph, writes);
        // Lifting a ban puts nobody out: if they were let in after every ban
        // and removal that whoever lifted one had seen, and none of those
        // has seen that, then those words say nothing.
        let lifts = |n: &usize| {
            src.effective(*n).is_some_and(|(f, _)| {
                f.removal_of.is_none()
                    && matches!(&f.effect, Effect::Member { value, .. }
                        if *value == MemberValue::NotMember)
            })
        };
        // (Every one that counts, not only the latest.)
        let lifted: Vec<usize> = writes.iter().copied().filter(lifts).collect();
        let known = |n: usize| lifted.iter().any(|&u| graph.before(n, u));
        let puts_out = |n: usize| {
            src.effective(n).is_some_and(|(f, _)| {
                f.removal_of.is_some()
                    && matches!(&f.effect, Effect::Member { value, .. }
                        if !matches!(value, MemberValue::Member(_)))
            })
        };
        let back = writes.iter().any(|&a| {
            let enters = src.effective(a).is_some_and(|(f, _)| f.enters);
            let mut before = writes.iter().filter(|&&o| puts_out(o) && known(o));
            enters && !known(a) && before.all(|&o| graph.before(o, a))
        });
        let top: Vec<usize> = all_top.into_iter().filter(|n| !back || !lifts(n)).collect();
        let winner = top
            .iter()
            .copied()
            .filter_map(|n| value_of(n).map(|v| (n, v)))
            .max_by(|(na, va), (nb, vb)| {
                // What a server signed says the least.
                let ranked = |n: usize| src.effective(n).is_some_and(|(f, _)| !f.let_in);
                ranked(*na)
                    .cmp(&ranked(*nb))
                    .then(va.restrictiveness().cmp(&vb.restrictiveness()))
                    .then_with(|| graph.id(*nb).cmp(&graph.id(*na)))
            });
        match winner.map(|(_, v)| v) {
            Some(MemberValue::Member(r)) => {
                state.members.insert(*target, MemberStatus::Member(r));
            }
            Some(MemberValue::PendingBan | MemberValue::PendingRemove) => {
                let was_in = |n: &usize| src.effective(*n).is_some_and(|(f, _)| !f.was_out);
                if top.iter().any(was_in) {
                    state
                        .members
                        .insert(*target, MemberStatus::Member(Role::Member));
                }
            }
            Some(MemberValue::Banned) => {
                state.members.insert(*target, MemberStatus::Banned);
            }
            Some(MemberValue::NotMember) | None => {}
        }
        let mut by: BTreeMap<IdentityId, (bool, EntryId)> = BTreeMap::new();
        for &n in &top {
            let remove = match value_of(n) {
                Some(MemberValue::PendingBan) => false,
                Some(MemberValue::PendingRemove) => true,
                _ => continue,
            };
            if let Some((facts, _)) = src.effective(n) {
                let this = (remove, graph.id(n));
                let first = by.entry(facts.author).or_insert(this);
                *first = this.min(*first);
            }
        }
        let held = by.into_iter().map(|(by, (remove, ban))| PendingBan {
            ban,
            by,
            target: *target,
            remove,
        });
        state.pending.extend(held);
    }
    state
        .members
        .insert(owner, MemberStatus::Member(Role::Owner));
    state.pending.sort_by_key(|p| p.ban);

    let lww = |writes: &[usize]| -> Option<usize> {
        latest(graph, writes)
            .into_iter()
            .max_by_key(|&n| graph.id(n))
    };
    for channel in created.keys() {
        let pick = |writes: Option<&Vec<usize>>, field: fn(&Effect) -> Option<&String>| {
            writes
                .and_then(|w| lww(w))
                .and_then(|n| src.effective(n))
                .and_then(|(f, _)| field(&f.effect).cloned())
                .unwrap_or_default()
        };
        let name = pick(name_w.get(channel), |e| match e {
            Effect::ChannelCreate { name, .. } => Some(name),
            Effect::ChannelSet { name, .. } => name.as_ref(),
            _ => None,
        });
        let topic = pick(topic_w.get(channel), |e| match e {
            Effect::ChannelCreate { topic, .. } => Some(topic),
            Effect::ChannelSet { topic, .. } => topic.as_ref(),
            _ => None,
        });
        let members = readers_w
            .get(channel)
            .and_then(|w| lww(w))
            .and_then(|n| src.effective(n))
            .and_then(|(f, _)| match &f.effect {
                Effect::ChannelMembers { members, .. } => members.clone(),
                _ => None,
            });
        state.channels.insert(
            *channel,
            ChannelInfo {
                name,
                topic,
                members,
            },
        );
    }
    if let Some(n) = lww(&servers_w)
        && let Some((
            Facts {
                effect: Effect::ServerList { servers },
                ..
            },
            _,
        )) = src.effective(n)
    {
        state.servers = servers.clone();
    }

    for (agent, writes) in &cert_w {
        if let Some(n) = lww(writes)
            && let Some((
                Facts {
                    effect: Effect::AgentCert { owner, cert, .. },
                    ..
                },
                _,
            )) = src.effective(n)
        {
            state.agents.insert(
                *agent,
                AgentInfo {
                    owner: *owner,
                    cert: (**cert).clone(),
                    cert_entry: graph.id(n),
                },
            );
        }
    }

    for (agent, writes) in &cap_w {
        let caps = latest(graph, writes)
            .into_iter()
            .filter_map(|n| match src.effective(n) {
                Some((
                    Facts {
                        effect: Effect::AgentCap { caps, .. },
                        ..
                    },
                    _,
                )) => Some(caps.clone()),
                _ => None,
            })
            .reduce(|a, b| a.intersect(&b));
        if let Some(caps) = caps {
            state.agent_caps.insert(*agent, caps);
        }
    }

    for (who, writes) in &profile_w {
        if let Some(n) = lww(writes)
            && let Some((
                Facts {
                    effect: Effect::Profile { name, avatar, .. },
                    ..
                },
                _,
            )) = src.effective(n)
            && !name.is_empty()
        {
            state.profiles.insert(
                *who,
                Profile {
                    name: name.clone(),
                    avatar: avatar.clone(),
                    entry: graph.id(n),
                },
            );
        }
    }

    let flag_on = |writes: &[usize]| {
        latest(graph, writes).into_iter().any(|n| {
            matches!(
                src.effective(n),
                Some((
                    Facts {
                        effect: Effect::AgentFlag { on: true, .. },
                        ..
                    },
                    _
                ))
            )
        })
    };
    for (agent, writes) in &pause_w {
        if flag_on(writes) {
            state.paused.insert(*agent);
        }
    }
    for (agent, writes) in &mute_w {
        if flag_on(writes) {
            state.muted.insert(*agent);
        }
    }

    state
}

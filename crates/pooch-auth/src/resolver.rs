//! The permission-conflict resolver (protocol-outline §5.4). It implements
//! six rules:
//!
//! 1. **Rank first.** Owner > admin > mod > member, taken from the state in
//!    the entry's own causal past. A conflicting concurrent write to the
//!    same member (or agent cap) by a strictly higher rank *attacks* the
//!    lower one, which becomes invalid ([`Reason::Outranked`]). Two
//!    exceptions, where the more restrictive write wins whatever the rank
//!    (spike 10): a ban against a removal, and a `member_add` against a ban
//!    (also a ban of someone who was out already) or a removal.
//! 2. **Strong removal.** A ban, a `member_remove`, or a `role_set` that
//!    lowers someone's rank, *attacks* every authority entry by its target that is concurrent with
//!    it, provided the remover's rank is at least the target's
//!    ([`Reason::ConcurrentRemoval`]). A backdated entry cites old parents,
//!    so it is concurrent with the removal and dies. Its `ts` is never read.
//! 3. **Mutual removal at equal rank.** Two removals that attack each other
//!    (A removes B while B removes A) form a cycle; the engine marks both
//!    `Contested`. Both still apply as demotions; a contested ban or
//!    `member_remove` becomes a *pending owner review* instead. Their authors' other
//!    concurrent authority entries are attacked by the contested removals
//!    and become invalid. The owner resolves a pending ban with a later
//!    `ban` (uphold), `unban` (dismiss) or `role_set` (dismiss and restore).
//! 4. **Transitive invalidation.** Permission checks fold only effective
//!    entries, so anything that relied on an invalid entry (a promotion, a
//!    `member_add`, a `channel_create`) fails its own check.
//! 5. **Non-authority settings** (channel name and topic) are
//!    last-writer-wins registers in the state fold, not attacks.
//! 6. **The owner role always exists.** The owner cannot be banned or
//!    demoted, so no removal can ever target it.
//!
//! **Knots** (spike 10). Someone being removed can sign entries that depend
//! on each other and on their removal, as if they hadn't heard of it: a
//! cycle that is not a mutual removal. Rank decides there too: the entries
//! whose authors can have had the lowest rank fall ([`Conflicts`]), and the
//! rest is judged without them. **Among equals** who put each other out, the
//! entries that aren't about that fall first: what is left then is
//! a mutual removal by rule 3, and waits for the owner. The same
//! ranks keep honest work apart: two admins who ban the same two people in
//! opposite order can't harm each other's entries, so neither waits.
//!
//! **Void from the start.** An entry that wasn't signed by a device of its
//! author, what anybody but the owner says about a server on the owner's list
//! ([`crate::rules`]), and what the owner lists in a `void`, counts for
//! nothing. That is
//! settled before all of the above, from the bodies, the graph and the
//! identity chains, and everything else is judged as if these had never been
//! written: they attack nothing, nobody waits for them, and so they are no
//! part of any knot (protocol-outline §5.4, rules 9 to 11).
//!
//! This module says who attacks whom; [`crate::engine`] goes from there to
//! a verdict for each entry.
//!
//! ## One more entry
//!
//! A new entry has nothing after it. So if it can't attack anything that is
//! there already, no verdict but its own can change, and only that is worked
//! out ([`Resolution::extend`]). Otherwise all of them are worked out anew.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use pooch_identity::Identities;
use pooch_wire::body::{Body, Role};
use pooch_wire::dag::{BitSet, CausalGraph, NodeList, Nodes};
use pooch_wire::label::Label;
use pooch_wire::{EntryId, IdentityId, SignedEntry};

use crate::engine;
use crate::rules::{self, Effect, Facts, MemberValue, Reason, RuleInput, TargetKey};
use crate::state::{Effective, Kept, MANY, Registers, Seen, Written};

/// How the resolver sees each membership entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Parsed {
    /// The community genesis.
    Genesis,
    /// An identity-chain entry (resolved by `pooch-identity`).
    Identity,
    /// A permission-checked entry with its decoded body (shared: a view is
    /// copied to try something out).
    Checked(Arc<Body>),
    /// A known kind whose body did not decode.
    Bad,
    /// A kind this build does not know.
    Unknown,
}

/// Everything the resolver gets.
pub(crate) struct Input<'a> {
    /// The membership log's causal graph.
    pub(crate) graph: &'a CausalGraph,
    /// Entries, aligned with graph indices.
    pub(crate) entries: &'a [SignedEntry],
    /// Parsed bodies, aligned with graph indices.
    pub(crate) parsed: &'a [Parsed],
    /// Resolved identity chains.
    pub(crate) identities: &'a Identities,
    /// The owner identity.
    pub(crate) owner: IdentityId,
}

impl Input<'_> {
    pub(crate) fn body(&self, node: usize) -> Option<&Body> {
        match &self.parsed[node] {
            Parsed::Checked(b) => Some(b.as_ref()),
            _ => None,
        }
    }

    pub(crate) fn author(&self, node: usize) -> IdentityId {
        self.entries[node].author_identity()
    }

    /// Whether the entry gets a label here at all.
    fn relevant(&self, node: usize) -> bool {
        matches!(self.parsed[node], Parsed::Checked(_) | Parsed::Bad)
    }
}

/// The resolver's output: a label and (if the past checks passed) facts for
/// every permission-checked entry; `None` for the other nodes. And what it
/// takes to go on from there.
#[derive(Clone, Debug, Default)]
pub(crate) struct Resolution {
    /// Labels per node.
    pub(crate) labels: Vec<Option<Label<Reason>>>,
    /// Facts per node.
    pub(crate) facts: Vec<Option<Facts>>,
    /// The nodes that take effect.
    pub(crate) counts: BitSet,
    pub(crate) written: Written,
    pub(crate) registers: Registers,
    pub(crate) conflicts: Conflicts,
    /// Every `void` with what it lists.
    voids: Vec<(usize, Listed)>,
}

/// The entries that a `void` lists, or the first one that can't be void.
/// Whether it counts is another matter.
type Listed = Result<Arc<Vec<usize>>, EntryId>;

impl Effective for Resolution {
    fn effective(&self, node: usize) -> Option<(&Facts, bool)> {
        let facts = self.facts.get(node)?.as_ref()?;
        match self.labels.get(node)?.as_ref()? {
            Label::In => Some((facts, false)),
            Label::Contested => Some((facts, true)),
            Label::Out(_) => None,
        }
    }

    fn counts(&self) -> &BitSet {
        &self.counts
    }

    fn written(&self) -> &Written {
        &self.written
    }
}

impl Resolution {
    /// Labels what came in since the last time. `anew` says that the
    /// identity chains may say something else about the entries before.
    /// Gives the same as starting from nothing.
    pub(crate) fn extend(&mut self, input: &Input<'_>, anew: bool) {
        let before = self.labels.len();
        let len = input.graph.len();
        let voids = self.voids.len();
        self.read(input);
        let mut all = anew || before == 0;
        if !all {
            for n in before..len {
                let listed = self.conflicts.note_list(input, n);
                all |= listed && self.list_reaches_back(input, n, before);
            }
            for n in before..len {
                self.conflicts.push(input, n, self.unfit(n));
                all |= self.conflicts.reaches_back(input, n);
            }
            all |= self.voids_more(input, voids);
        }
        if all {
            self.judge_all(input, &(0..len).collect());
            return;
        }
        let new: Vec<usize> = (before..len).filter(|&n| input.relevant(n)).collect();
        engine::run(input, self, &new);
    }

    /// The verdicts of somebody who holds only `set`, a causal closure. The
    /// identities must be what they are for them, too. (Not to be extended.)
    pub(crate) fn within(&self, input: &Input<'_>, set: &BitSet) -> Resolution {
        let len = self.labels.len();
        let mut out = Resolution {
            labels: vec![None; len],
            facts: vec![None; len],
            registers: self.registers.clone(),
            voids: self.voids.clone(),
            ..Resolution::default()
        };
        out.read(input);
        out.judge_all(input, set);
        out
    }

    /// Whether the owner's list of servers at `n` makes something void that
    /// wasn't, of the first `known` entries: what somebody else wrote about
    /// one of the servers, and the list hasn't seen. If the owner had
    /// declared it void, it has another reason now.
    fn list_reaches_back(&self, input: &Input<'_>, n: usize, known: usize) -> bool {
        let Some(Body::ServerList(b)) = input.body(n) else {
            return false;
        };
        let falls = |m: &usize| {
            let by_owner = input.author(*m) == input.owner;
            let about = input.body(*m);
            let void = || self.conflicts.void[*m].as_ref();
            *m < known
                && void().is_none_or(|why| matches!(why, Reason::DeclaredVoid(_)))
                && about.is_some_and(|b| rules::about_a_server(b, by_owner).is_some())
                && !input.graph.before(*m, n)
        };
        let about = b.servers.iter().filter_map(|s| self.registers.about(s));
        about.flat_map(NodeList::nodes).any(falls)
    }

    /// If the entry at `n` is a `void`: what it lists that can't be void.
    fn unfit(&self, n: usize) -> Option<EntryId> {
        let at = self.voids.binary_search_by_key(&n, |(m, _)| *m).ok()?;
        self.voids[at].1.as_ref().err().copied()
    }

    /// Whether the voids that came in since there were `known` of them make
    /// something void that wasn't. If not, only the reason can change that
    /// is given for what was void already.
    fn voids_more(&mut self, input: &Input<'_>, known: usize) -> bool {
        for (n, listed) in &self.voids[known..] {
            let Some(listed) = counting(input, *n, listed) else {
                continue;
            };
            let id = input.graph.id(*n);
            for &i in listed.iter() {
                match &mut self.conflicts.void[i] {
                    Some(Reason::DeclaredVoid(first)) if id < *first => {
                        *first = id;
                        if let Some(label) = &mut self.labels[i] {
                            *label = Label::Out(Reason::DeclaredVoid(id));
                        }
                    }
                    Some(_) => {}
                    None if self.conflicts.may_put_out[i].is_some() => return true,
                    None => {}
                }
            }
        }
        false
    }

    /// Notes what the entries that came in since can write.
    fn read(&mut self, input: &Input<'_>) {
        for n in self.labels.len()..input.graph.len() {
            if let Some(body) = input.body(n) {
                let (id, author) = (input.graph.id(n), input.author(n));
                self.registers.push(n, id, author, body);
                if let Body::Void(b) = body {
                    self.voids.push((n, listed(input, n, &b.entries)));
                }
            }
            self.labels.push(None);
            self.facts.push(None);
        }
    }

    /// Labels everything in `set`, and nothing else.
    fn judge_all(&mut self, input: &Input<'_>, set: &BitSet) {
        let len = input.graph.len();
        *self = Resolution {
            labels: vec![None; len],
            facts: vec![None; len],
            registers: std::mem::take(&mut self.registers),
            voids: std::mem::take(&mut self.voids),
            ..Resolution::default()
        };
        // What is declared void, by the first of those that do, by their IDs.
        let mut declared: Vec<Option<EntryId>> = vec![None; len];
        for (n, listed) in self.voids.iter().filter(|(n, _)| set.contains(*n)) {
            let id = input.graph.id(*n);
            for &i in counting(input, *n, listed).into_iter().flatten() {
                let first = declared[i].get_or_insert(id);
                *first = id.min(*first);
            }
        }
        for &n in self.registers.servers().nodes() {
            if set.contains(n) {
                self.conflicts.note_list(input, n);
            }
        }
        for (n, declared) in declared.into_iter().enumerate() {
            if set.contains(n) {
                let about = self.unfit(n).or(declared);
                self.conflicts.push(input, n, about);
            } else {
                self.conflicts.skip();
            }
        }
        let new: Vec<usize> = set.iter().filter(|&n| input.relevant(n)).collect();
        engine::run(input, self, &new);
    }

    /// Past-only checks (step 4). Asked once everything that it goes by
    /// ([`Resolution::waits_for_past`]) is labelled, and not about what is
    /// void from the start.
    pub(crate) fn check(
        &self,
        input: &Input<'_>,
        node: usize,
        kept: &Kept,
    ) -> Result<Facts, Reason> {
        let Some(body) = input.body(node) else {
            return Err(Reason::BadBody);
        };
        let signed = &input.entries[node];
        let past = input.graph.past(node);
        let state = Seen {
            graph: input.graph,
            owner: input.owner,
            registers: &self.registers,
            src: self,
            past: &past,
            kept: Some(kept),
        };
        let ids = input.identities;
        let exists = |id: &IdentityId| ids.exists_in(input.graph, id, &past);
        let agent_of = |id: &IdentityId| {
            let there = ids.exists_in(input.graph, id, &past);
            there.then(|| ids.agent_of(input.graph, id)).flatten()
        };
        rules::check(&RuleInput {
            id: signed.id(),
            author: signed.author_identity(),
            device: signed.entry().device,
            body,
            state: &state,
            identity_exists: &exists,
            agent_of: &agent_of,
        })
    }

    /// One of `among` in the past of `node` that what [`Resolution::check`]
    /// says about `node` can depend on. That has to be everything it reads
    /// from the state: the author's standing, that of whoever the entry is
    /// about, the channel, and the level. If in doubt, yes. Saying no when
    /// it can't keeps entries from waiting for nothing: somebody who is
    /// being removed could otherwise tie the removal into a cycle with any
    /// two entries of their own.
    pub(crate) fn waits_for_past(
        &self,
        input: &Input<'_>,
        node: usize,
        among: &BitSet,
    ) -> Option<usize> {
        let body = input.body(node)?;
        let past = input.graph.past(node);
        let list = |l: Option<&NodeList>| l.and_then(|l| l.last_in(&past, among));
        let about = |who: &IdentityId| list(self.registers.about(who));
        let one = |id: &EntryId| {
            let n = input.graph.idx(id)?;
            let there = among.contains(n) && past.contains(n) && input.body(n).is_some();
            there.then_some(n)
        };
        about(&input.author(node)).or_else(|| match body {
            Body::MemberAdd(b) => about(&b.identity).or_else(|| {
                // Only whoever was listed may do it for being a server.
                let was = self.conflicts.was_listed(&input.author(node), &past);
                was.then(|| list(Some(self.registers.servers()))).flatten()
            }),
            Body::RoleSet(_) | Body::Ban(_) | Body::Unban(_) | Body::MemberRemove(_) => {
                match rules::structural_target(body) {
                    Some(TargetKey::Member(t)) => about(&t),
                    _ => None,
                }
            }
            Body::ServerList(b) => b.servers.iter().find_map(about),
            Body::DmOpen(b) => b.members.iter().find_map(about),
            Body::ChannelSet(b) => one(&b.channel),
            Body::ChannelMembers(b) => one(&b.channel),
            Body::ProtocolLevel(_) => list(Some(self.registers.levels())),
            // Who an agent belongs to is in the identity chains, not here.
            // What a `void` lists is settled before.
            Body::Void(_)
            | Body::ChannelCreate(_)
            | Body::AgentCert(_)
            | Body::AgentCap(_)
            | Body::AgentPause(_)
            | Body::AgentMute(_)
            | Body::ProfileSet(_) => None,
            _ => past.last_of(&[among], usize::MAX, true),
        })
    }

    /// One of `among` that attacks the entry at `node`, of which `fe` is
    /// known: they have to be labelled as effective or not at all. Of those
    /// whose own facts aren't known yet: one that could still turn out to.
    pub(crate) fn attacker(
        &self,
        input: &Input<'_>,
        node: usize,
        fe: &Facts,
        among: &BitSet,
    ) -> Option<usize> {
        let mut found = None;
        self.attackers(input, node, fe, among, |a| {
            found = Some(a);
            true
        });
        found
    }

    /// The effective attacker with the lowest entry ID: its reason is the
    /// one that is given.
    pub(crate) fn first_attacker(
        &self,
        input: &Input<'_>,
        node: usize,
        fe: &Facts,
        sorted: &mut Sorted,
    ) -> Option<Reason> {
        let graph = input.graph;
        let mut best: Option<usize> = None;
        let mut take = |a: usize| {
            if best.is_none_or(|b| graph.id(a) < graph.id(b)) {
                best = Some(a);
            }
        };
        for (rule, list) in self.conflicts.against(fe) {
            if list.bits().is_none() {
                let here = |a: &usize| {
                    self.counts.contains(*a)
                        && graph.concurrent(*a, node)
                        && self.hits(rule, *a, fe)
                };
                list.nodes()
                    .iter()
                    .copied()
                    .filter(here)
                    .for_each(&mut take);
                continue;
            }
            let first = (list as *const NodeList, Question::of(rule, fe));
            let all = sorted.0.entry(first).or_insert_with(|| {
                let counts = |a: &usize| self.counts.contains(*a) && self.hits(rule, *a, fe);
                let mut all: Vec<usize> = list.nodes().iter().copied().filter(counts).collect();
                all.sort_unstable_by_key(|&a| graph.id(a));
                all
            });
            let first = all.iter().copied().find(|&a| graph.concurrent(a, node));
            first.into_iter().for_each(&mut take);
        }
        let a = best?;
        let id = graph.id(a);
        let removes = fe.authority && self.hits(Rule::StrongRemoval, a, fe);
        Some(if removes {
            Reason::ConcurrentRemoval(id)
        } else {
            Reason::Outranked(id)
        })
    }

    /// Whether `a`, one of the list that [`Conflicts::against`] gives for
    /// this rule, attacks an entry with the facts `fe`. If its own aren't
    /// known: whether it could, with the most its author can have been.
    fn hits(&self, rule: Rule, a: usize, fe: &Facts) -> bool {
        let Some(fa) = &self.facts[a] else {
            let rank = self.conflicts.max_rank[a];
            return match rule {
                Rule::StrongRemoval => rank >= fe.rank,
                Rule::RankFirst => {
                    rank > fe.rank
                        && self.conflicts.sets.decides[usize::from(puts_out(fe))].contains(a)
                }
            };
        };
        match rule {
            Rule::StrongRemoval => fa.removal_of == Some(fe.author) && fa.rank >= fe.rank,
            Rule::RankFirst => {
                fa.target == fe.target
                    && fa.rank > fe.rank
                    && fa.effect != fe.effect
                    && self.conflicts.sets.decides[usize::from(puts_out(fe))].contains(a)
            }
        }
    }

    /// Calls `see` with attackers as [`Resolution::attacker`] has them until
    /// it says that is enough.
    fn attackers(
        &self,
        input: &Input<'_>,
        node: usize,
        fe: &Facts,
        among: &BitSet,
        mut see: impl FnMut(usize) -> bool,
    ) {
        let (graph, sets) = (input.graph, &self.conflicts.sets);
        for (rule, list) in self.conflicts.against(fe) {
            let long = |of: &[&BitSet]| {
                let bits = list.bits()?;
                let mut all = vec![bits, among];
                all.extend(of);
                list.apart_in(graph, node, &all)
            };
            let rank = fe.rank as usize;
            let found = match (rule, list.bits(), class_of(fe)) {
                (Rule::StrongRemoval, Some(_), _) => long(&[&sets.at_least[rank], &sets.removing]),
                (Rule::RankFirst, Some(_), Some(class)) => {
                    let above = &sets.at_least[rank + 1];
                    let differs = &sets.differs[class];
                    let decides = &sets.decides[usize::from(puts_out(fe))];
                    let known = long(&[above, differs, decides]);
                    known.or_else(|| long(&[above, &sets.unknown, decides]))
                }
                _ => {
                    let mut all = list.nodes().iter().rev().copied();
                    all.find(|&a| {
                        among.contains(a) && self.hits(rule, a, fe) && graph.concurrent(a, node)
                    })
                }
            };
            if found.is_some_and(&mut see) {
                return;
            }
        }
    }

    /// Notes what is known of `node` now.
    pub(crate) fn learn(&mut self, node: usize, facts: Facts) {
        debug_assert!(facts.rank <= self.conflicts.max_rank[node]);
        self.conflicts.sets.learn(node, &facts);
        self.facts[node] = Some(facts);
    }

    /// The rank of whoever signed `node`, or the most it can have been.
    /// Whoever is being put out can't take a higher rank's decision down by
    /// tying it into a cycle.
    pub(crate) fn seniority(&self, node: usize) -> Role {
        let facts = self.facts[node].as_ref();
        facts.map_or(self.conflicts.max_rank[node], |f| f.rank)
    }

    /// Who signed `node`, and whom it puts out, if it does that. Read from
    /// the facts once they are known, and from the body alone before.
    pub(crate) fn people(
        &self,
        input: &Input<'_>,
        node: usize,
    ) -> (IdentityId, Option<IdentityId>) {
        let whom = match &self.facts[node] {
            Some(f) => f.removal_of,
            None => self.conflicts.may_put_out[node],
        };
        (input.author(node), whom)
    }

    /// Those of a circle that are void however it comes out. Somebody gave up
    /// their own rank, and signed this beside it. Whoever in the circle can
    /// void that puts them out, and none of them has seen this, nor this any
    /// of them. So either the one counts or one of the others does, and each
    /// of them voids this.
    ///
    /// This looks at nothing outside the circle. Another circle may not be
    /// loosened yet, and which one comes first is different from device to
    /// device. (Whatever can void an entry of the circle whose facts are
    /// known is in it as well: that one waits for it. So is the word of
    /// whoever gave the person a higher rank beside all this, or that is
    /// settled.)
    pub(crate) fn void_either_way(&self, input: &Input<'_>, circle: &[usize]) -> Vec<usize> {
        let graph = input.graph;
        // Who gave up their own rank, with the highest that it was, and
        // everything in the circle that can void that: what puts them out,
        // their own word too, and what a higher rank says about them.
        let mut gave_up: BTreeMap<IdentityId, (Role, Vec<usize>, bool)> = BTreeMap::new();
        for f in circle.iter().filter_map(|&x| self.facts[x].as_ref()) {
            if f.removal_of == Some(f.author) {
                let (rank, ..) = gave_up
                    .entry(f.author)
                    .or_insert((f.rank, Vec::new(), true));
                *rank = f.rank.max(*rank);
            }
        }
        if gave_up.is_empty() {
            return Vec::new();
        }
        for &a in circle {
            let Some(TargetKey::Member(who)) = input.body(a).and_then(rules::structural_target)
            else {
                continue;
            };
            let Some((rank, against, sure)) = gave_up.get_mut(&who) else {
                continue;
            };
            let by = self.seniority(a);
            let puts_out = self.people(input, a).1 == Some(who) && by >= *rank;
            let above = by > *rank && self.conflicts.sets.decides[0].contains(a);
            if puts_out || above {
                against.push(a);
                // (A role from somebody above may turn out to be a higher
                // one than they had.)
                let role = matches!(input.body(a), Some(Body::RoleSet(_)));
                *sure &= puts_out && (self.facts[a].is_some() || !role || by == *rank);
            }
        }
        let mut theirs: HashMap<IdentityId, Vec<usize>> = HashMap::new();
        for &e in circle {
            theirs.entry(input.author(e)).or_default().push(e);
        }
        let mut out = Vec::new();
        for (who, (_, against, sure)) in gave_up {
            if !sure {
                continue;
            }
            let seen_by_them = graph.closure(&against);
            let them: BitSet = against.into_iter().collect();
            let beside = |e: &usize| {
                input.body(*e).is_some_and(rules::is_authority_kind)
                    && !seen_by_them.contains(*e)
                    && graph.past(*e).last_of(&[&them], usize::MAX, true).is_none()
            };
            let theirs = theirs.remove(&who).unwrap_or_default();
            out.extend(theirs.into_iter().filter(beside));
        }
        out
    }
}

/// A ban or a removal, not a lower role.
fn puts_out(f: &Facts) -> bool {
    let out = MemberValue::Banned;
    f.removal_of.is_some()
        && matches!(f.effect, Effect::Member { value, .. }
            if value == out || value == MemberValue::NotMember)
}

/// Member registers can only be written in six ways.
const CLASSES: usize = 6;

/// Which of them it is; `None` if it writes something else.
fn class_of(f: &Facts) -> Option<usize> {
    match f.effect {
        Effect::Member { value, .. } => match value {
            MemberValue::Member(r) => Some(r as usize),
            MemberValue::Banned => Some(4),
            MemberValue::NotMember => Some(5),
            MemberValue::PendingBan | MemberValue::PendingRemove => None,
        },
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Rule {
    /// Rule 2 (and 3).
    StrongRemoval,
    /// Rule 1, for conflicting writes to the same register.
    RankFirst,
}

/// Entries of which the same ones are attackers, but for what they have
/// seen.
#[derive(PartialEq, Eq, Hash)]
struct Question {
    rule: Rule,
    who: TargetKey,
    rank: Role,
    class: Option<usize>,
    puts_out: bool,
    /// Caps can be anything.
    caps: Option<Vec<u8>>,
}

impl Question {
    fn of(rule: Rule, fe: &Facts) -> Question {
        let whole = rule == Rule::RankFirst;
        let author = TargetKey::Member(fe.author);
        let caps = match &fe.effect {
            Effect::AgentCap { agent, caps } if whole => {
                let body = pooch_wire::body::AgentCap {
                    agent: *agent,
                    caps: caps.clone(),
                };
                Some(Body::AgentCap(body).encode())
            }
            _ => None,
        };
        Question {
            rule,
            who: fe.target.filter(|_| whole).unwrap_or(author),
            rank: fe.rank,
            class: class_of(fe).filter(|_| whole),
            puts_out: whole && puts_out(fe),
            caps,
        }
    }
}

/// Attackers by their IDs, for [`Resolution::first_attacker`].
#[derive(Default)]
pub(crate) struct Sorted(HashMap<(*const NodeList, Question), Vec<usize>>);

/// What of the entries is known, as sets, to ask long lists with.
#[derive(Clone, Debug, Default)]
struct Sets {
    /// By rank: whose author had that rank or a higher one, or could have.
    at_least: [BitSet; 4],
    /// What puts somebody out or demotes them, or could.
    removing: BitSet,
    /// Those of which that isn't known.
    unknown: BitSet,
    /// By [`class_of`]: what is known to write something else.
    differs: [BitSet; CLASSES],
    /// What a higher rank may decide with about the same person or thing,
    /// read from the bodies: first against what doesn't put anybody out,
    /// then against what does ([`Conflicts::push`]).
    decides: [BitSet; 2],
}

impl Sets {
    fn learn(&mut self, node: usize, f: &Facts) {
        for (rank, set) in self.at_least.iter_mut().enumerate() {
            if rank <= f.rank as usize {
                set.insert(node);
            } else {
                set.remove(node);
            }
        }
        if f.removal_of.is_some() {
            self.removing.insert(node);
        } else {
            self.removing.remove(node);
        }
        self.unknown.remove(node);
        for (class, set) in self.differs.iter_mut().enumerate() {
            if class_of(f) != Some(class) {
                set.insert(node);
            }
        }
    }
}

/// Who may get in whose way, read from the bodies and the identity chains
/// alone, before anything is known about permissions.
#[derive(Clone, Debug, Default)]
pub(crate) struct Conflicts {
    /// Entries that weren't signed by a device of their author
    /// ([`check_device`]), those about a server that weren't the signer's to
    /// say ([`rules::about_a_server`]), those that the owner declared void,
    /// and each `void` that can't count.
    void: Vec<Option<Reason>>,
    /// Possible removals (bans, role changes) per target identity.
    removals_of: HashMap<IdentityId, ByRank>,
    /// Possible writers per register.
    writers_of: HashMap<TargetKey, ByRank>,
    /// What a removal of its author would void.
    acts_of: HashMap<IdentityId, NodeList>,
    /// The highest rank each entry's author can have had where it was
    /// written, read from the bodies alone: valid or not, only role changes
    /// by someone who can have been allowed them count.
    max_rank: Vec<Role>,
    /// Whom each entry can put out or demote, by the same reckoning.
    may_put_out: Vec<Option<IdentityId>>,
    /// The role changes that count for that, by the role they give.
    grants: HashMap<IdentityId, [NodeList; 4]>,
    /// By each server, the owner's lists that it is on.
    lists: HashMap<IdentityId, NodeList>,
    /// All of them.
    every_list: NodeList,
    all: BitSet,
    sets: Sets,
}

impl Conflicts {
    /// Adds the next entry. `about` is the `void` that lists it, or if it is
    /// one itself, what it lists that can't be void.
    fn push(&mut self, input: &Input<'_>, n: usize, about: Option<EntryId>) {
        let body = input.body(n);
        let mut void = body.and_then(|_| check_device(input, n).err());
        let is_void = matches!(body, Some(Body::Void(_)));
        if is_void && void.is_none() {
            void = if input.author(n) == input.owner {
                about.map(Reason::NotVoidable)
            } else {
                Some(Reason::InsufficientRank)
            };
        }
        // What only the owner says about a server. The list can come later in
        // the log too, as long as it hasn't seen this.
        if let Some(body) = body.filter(|_| void.is_none())
            && let Some((who, why)) = rules::about_a_server(body, input.author(n) == input.owner)
            && self.is_server_to(input.graph, &who, n)
        {
            void = Some(why);
        }
        let past = input.graph.past(n);
        let rank_of = |who: &IdentityId| {
            if *who == input.owner {
                return Role::Owner;
            }
            let Some(to) = self.grants.get(who) else {
                return Role::Member;
            };
            let given = |r: &Role| to[*r as usize].last_in(&past, &self.all).is_some();
            let ranks = [Role::Owner, Role::Admin, Role::Mod];
            ranks.into_iter().find(given).unwrap_or(Role::Member)
        };
        let author = input.author(n);
        let mut rank = rank_of(&author);
        if matches!(body, Some(Body::MemberAdd(_))) && self.was_listed(&author, &past) {
            // What a server signs to let somebody in weighs as much as an
            // admin's word (see [`rules::check`]).
            rank = rank.max(Role::Admin);
        }
        let puts_out = body.and_then(|body| match body {
            // Whoever can't have been more than that isn't demoted.
            Body::RoleSet(b) if rank_of(&b.target) <= b.role => None,
            // Nothing removes the owner (rule 6), so nothing the owner
            // writes has to wait to find that out.
            body => rules::structural_removal(body).filter(|t| *t != input.owner),
        });
        if void.is_none() && puts_out.is_some() {
            void = about.map(Reason::DeclaredVoid);
        }
        self.all.insert(n);
        self.max_rank.push(rank);
        self.may_put_out.push(puts_out);
        // What is void from the start can't attack anything, and nothing
        // waits for it either (it has its label before the engine starts).
        // Otherwise anybody could tie valid entries into a cycle with one
        // that isn't even signed by its author, and take them down with it:
        // an old device after a recovery, too.
        if let Some(body) = body.filter(|_| void.is_none()) {
            if let Body::RoleSet(b) = body
                && rank >= Role::Admin
                && rank >= b.role
            {
                self.grants.entry(b.target).or_default()[b.role as usize].push(n, MANY);
            }
            if let Some(t) = puts_out {
                self.removals_of.entry(t).or_default()[rank as usize].push(n, MANY);
                self.sets.removing.insert(n);
            }
            // Where two write about the same, and neither has seen the other,
            // the higher rank decides, but not always (spike 10):
            //
            // - Letting somebody in voids nothing. The server signs that for
            //   anyone with a working link, with the weight of an admin's
            //   word, and could otherwise undo a moderator's ban or unban.
            // - Lifting a ban voids bans and removals, and nothing else.
            // - Of a ban and a removal both stand. Both want the person out,
            //   so an admin's removal never undoes a moderator's ban.
            //
            // The kind alone says that, so nobody waits for one of these to
            // find out, and nobody can tie a circle with it.
            if let Some(k) = rules::structural_target(body) {
                self.writers_of.entry(k).or_default()[rank as usize].push(n, MANY);
                let out = matches!(body, Body::Ban(_) | Body::MemberRemove(_));
                let enters = matches!(body, Body::MemberAdd(_));
                if !enters && !matches!(body, Body::Unban(_)) {
                    self.sets.decides[0].insert(n);
                }
                if !enters && !out {
                    self.sets.decides[1].insert(n);
                }
            }
            if rules::is_authority_kind(body) {
                self.acts_of.entry(author).or_default().push(n, MANY);
            }
            self.sets.unknown.insert(n);
            for set in &mut self.sets.at_least[..=rank as usize] {
                set.insert(n);
            }
        }
        self.void.push(void);
    }

    /// Notes the entry at `n` if it is a list of servers that the owner
    /// signed, and says if it is. All of them have to be noted before
    /// anything that came in with them or after them is pushed.
    fn note_list(&mut self, input: &Input<'_>, n: usize) -> bool {
        let Some(Body::ServerList(b)) = input.body(n) else {
            return false;
        };
        if input.author(n) != input.owner || check_device(input, n).is_err() {
            return false;
        }
        self.every_list.push(n, MANY);
        for s in b.servers.iter().collect::<BTreeSet<_>>() {
            self.lists.entry(*s).or_default().push(n, MANY);
        }
        true
    }

    /// Whether the owner had put `who` on a list of servers, as somebody
    /// knows it who has seen `past`. Whether that list counts is another
    /// matter.
    fn was_listed(&self, who: &IdentityId, past: &impl Nodes) -> bool {
        let lists = self.lists.get(who);
        lists.is_some_and(|l| l.last_in(past, &self.all).is_some())
    }

    /// Whether `who` is a server to somebody who has seen `past`: on one of
    /// the owner's latest lists there. Once all of those leave them out,
    /// they are a person like any other again. Whether a list took effect
    /// doesn't matter: that isn't known yet. (So one that is void, or becomes
    /// it later, ends this as well, also for a server on the list before it,
    /// which is in force then. An admin could ban that server or give it a
    /// role. An honest server takes neither about itself, and no list but the
    /// one with itself alone on it.)
    pub(crate) fn is_listed(
        &self,
        graph: &CausalGraph,
        who: &IdentityId,
        past: &impl Nodes,
    ) -> bool {
        let Some(lists) = self.lists.get(who) else {
            return false;
        };
        let latest = self.every_list.latest(graph, past, &self.all);
        let with_them = |l: &usize| lists.nodes().binary_search(l).is_ok();
        latest.iter().any(with_them)
    }

    /// The same for the entry at `n`, which hasn't been seen by every list.
    /// One with them on it that it hasn't seen either is enough: it comes
    /// from the same time, and the owner's word is the higher one.
    pub(crate) fn is_server_to(&self, graph: &CausalGraph, who: &IdentityId, n: usize) -> bool {
        self.lists_beside(graph, who, n).next().is_some()
            || self.is_listed(graph, who, &graph.past(n))
    }

    /// The owner's lists with `who` on them from the same time as the entry
    /// at `n`: neither has seen the other.
    pub(crate) fn lists_beside(
        &self,
        graph: &CausalGraph,
        who: &IdentityId,
        n: usize,
    ) -> impl Iterator<Item = usize> {
        let lists = self.lists.get(who).map_or(&[][..], NodeList::nodes);
        lists
            .iter()
            .copied()
            .filter(move |&l| graph.concurrent(l, n))
    }

    /// Leaves the next entry out.
    fn skip(&mut self) {
        self.void.push(None);
        self.max_rank.push(Role::Member);
        self.may_put_out.push(None);
    }

    /// Why the entry at `n` is void whatever its author may do: that is
    /// settled before anybody's permission is looked at.
    pub(crate) fn void_from_the_start(&self, n: usize) -> Option<&Reason> {
        self.void[n].as_ref()
    }

    /// Whether the entry at `n`, the last one, can attack another one here.
    fn reaches_back(&self, input: &Input<'_>, n: usize) -> bool {
        let graph = input.graph;
        let Some(body) = input.body(n) else {
            return false;
        };
        if self.void[n].is_some() || graph.past(n).full() == n {
            return false;
        }
        let apart = |l: &NodeList| l.apart(graph, n, &self.all).is_some();
        // (Letting somebody in attacks nobody.)
        let target = rules::structural_target(body).filter(|_| !matches!(body, Body::MemberAdd(_)));
        let acts = self.may_put_out[n].and_then(|t| self.acts_of.get(&t));
        let writers = target.and_then(|k| self.writers_of.get(&k));
        acts.is_some_and(apart) || writers.is_some_and(|w| w.iter().any(apart))
    }

    /// The lists in which those are that can attack an entry with these
    /// facts, each by one of the rules. Nobody ranks higher than they can
    /// have, so the lists of those who can't have been enough are left out.
    fn against(&self, fe: &Facts) -> impl Iterator<Item = (Rule, &NodeList)> + use<'_> {
        let removals = fe.authority.then(|| self.removals_of.get(&fe.author));
        let writers = fe.target.and_then(|k| self.writers_of.get(&k));
        let rank = fe.rank as usize;
        fn from(lists: Option<&ByRank>, rank: usize) -> std::slice::Iter<'_, NodeList> {
            lists.map_or(&[][..], |l| &l[rank..]).iter()
        }
        let removals = from(removals.flatten(), rank).map(|l| (Rule::StrongRemoval, l));
        removals.chain(from(writers, rank + 1).map(|l| (Rule::RankFirst, l)))
    }
}

/// Entries by the most that their authors can have been.
type ByRank = [NodeList; 4];

/// Finds what the `void` at `n` lists: bans, removals and demotions before
/// it. That never changes, whatever comes in later.
fn listed(input: &Input<'_>, n: usize, entries: &[EntryId]) -> Listed {
    let past = input.graph.past(n);
    let find = |id: &EntryId| {
        let i = input.graph.idx(id).filter(|&i| past.contains(i));
        i.filter(|&i| input.body(i).is_some_and(rules::can_be_void))
            .ok_or(*id)
    };
    let all: Result<Vec<usize>, EntryId> = entries.iter().map(find).collect();
    all.map(Arc::new)
}

/// The same if the `void` at `n` counts: the owner signed it, and all that
/// it lists can be void.
fn counting<'a>(input: &Input<'_>, n: usize, listed: &'a Listed) -> Option<&'a Vec<usize>> {
    let owners = input.author(n) == input.owner && check_device(input, n).is_ok();
    listed.as_deref().ok().filter(|_| owners)
}

/// Steps 2 and 3: was the entry at `n` signed by a device of its author?
/// Says nothing about permission, and needs nothing but the identity
/// chains, so it is settled before any permission is looked at.
fn check_device(input: &Input<'_>, n: usize) -> Result<(), Reason> {
    let signed = &input.entries[n];
    let author = signed.author_identity();
    let device = signed.entry().device;
    let (graph, ids) = (input.graph, input.identities);
    // The device was valid in the author's chain at the parents.
    if !ids.device_valid_in(graph, &author, &device, &graph.past(n)) {
        return Err(Reason::DeviceNotValid);
    }
    // Device-level strong removal: signed concurrently with the device's
    // removal (a stolen key backdating).
    if ids.removed_meanwhile(graph, &author, &device, n) {
        return Err(Reason::DeviceRevokedConcurrently);
    }
    // Spike 17: the author used their recovery code, and this wasn't known
    // then: it was slipped in later.
    if !ids.stands(graph, &author, n) {
        return Err(Reason::Overruled);
    }
    Ok(())
}

//! The permission-conflict resolver (protocol-outline §5.4), behind a
//! [`Resolver`] trait so it can be swapped (like p2panda's `Resolver`).
//!
//! The default, [`StrongRemovalResolver`], implements the six rules:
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
//! whose authors can have had the lowest rank fall (`at_most`), and the
//! rest is judged without them. **Among equals** who put each other out, the
//! entries that aren't about that fall first: what is left then is
//! a mutual removal by rule 3, and waits for the owner. The same
//! ranks keep honest work apart: two admins who ban the same two people in
//! opposite order can't harm each other's entries, so neither waits.
//!
//! The attack graph is labelled by [`pooch_wire::label::run`], which is
//! deterministic and independent of delivery order.

use std::collections::{BTreeSet, HashMap};

use pooch_identity::Identities;
use pooch_wire::body::{Body, Role};
use pooch_wire::dag::CausalGraph;
use pooch_wire::label::{self, Label, LabelPolicy, Labelling};
use pooch_wire::{IdentityId, SignedEntry};

use crate::rules::{self, Effect, Facts, MemberValue, Reason, RuleInput, TargetKey};
use crate::state::{Effective, fold};

/// How the resolver sees each membership entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    /// The community genesis.
    Genesis,
    /// An identity-chain entry (resolved by `pooch-identity`).
    Identity,
    /// A permission-checked entry with its decoded body (boxed: bodies are
    /// much larger than the other variants).
    Checked(Box<Body>),
    /// A known kind whose body did not decode.
    Bad,
    /// A kind this build does not know.
    Unknown,
}

/// Everything a resolver gets.
pub struct ResolverInput<'a> {
    /// The membership log's causal graph.
    pub graph: &'a CausalGraph,
    /// Entries, aligned with graph indices.
    pub entries: &'a [SignedEntry],
    /// Parsed bodies, aligned with graph indices.
    pub parsed: &'a [Parsed],
    /// Resolved identity chains.
    pub identities: &'a Identities,
    /// The owner identity.
    pub owner: IdentityId,
}

/// A resolver's output: a label and (if the past checks passed) facts for
/// every permission-checked entry; `None` for the other nodes.
#[derive(Clone, Debug, Default)]
pub struct Resolution {
    /// Labels per node.
    pub labels: Vec<Option<Label<Reason>>>,
    /// Facts per node.
    pub facts: Vec<Option<Facts>>,
}

impl Effective for Resolution {
    fn effective(&self, node: usize) -> Option<(&Facts, bool)> {
        let facts = self.facts.get(node)?.as_ref()?;
        match self.labels.get(node)?.as_ref()? {
            Label::In => Some((facts, false)),
            Label::Contested => Some((facts, true)),
            Label::Out(_) => None,
        }
    }
}

/// A pluggable permission-conflict resolver.
pub trait Resolver {
    /// Labels every permission-checked entry.
    fn resolve(&self, input: &ResolverInput<'_>) -> Resolution;
}

/// The default resolver: rank first, strong removal, mutual removal held
/// for the owner (§5.4).
#[derive(Clone, Copy, Debug, Default)]
pub struct StrongRemovalResolver;

impl Resolver for StrongRemovalResolver {
    fn resolve(&self, input: &ResolverInput<'_>) -> Resolution {
        let policy = Policy::new(input);
        let labelling = label::run(input.graph, &policy);
        let n = input.graph.len();
        Resolution {
            labels: (0..n).map(|i| labelling.label(i).cloned()).collect(),
            facts: (0..n).map(|i| labelling.facts(i).cloned()).collect(),
        }
    }
}

pub(crate) struct Policy<'a> {
    input: &'a ResolverInput<'a>,
    /// Entries that weren't signed by a device of their author
    /// ([`check_device`]).
    void: Vec<Option<Reason>>,
    /// Possible removals (bans, role changes) per target identity.
    removals_of: HashMap<IdentityId, Vec<usize>>,
    /// Possible writers per register.
    writers_of: HashMap<TargetKey, Vec<usize>>,
    /// The highest rank each entry's author can have had where it was
    /// written, read from the bodies alone: valid or not, only role changes
    /// by someone who can have been allowed them count.
    max_rank: Vec<Role>,
    /// Whom each entry can put out or demote, by the same reckoning.
    may_put_out: Vec<Option<IdentityId>>,
}

/// For each entry: the highest rank its author can have had there, and whom
/// it can have put out or demoted.
type AtMost = (Vec<Role>, Vec<Option<IdentityId>>);

fn at_most(input: &ResolverInput<'_>, void: &[Option<Reason>]) -> AtMost {
    let mut ranks = vec![Role::Member; input.graph.len()];
    let mut puts_out = vec![None; input.graph.len()];
    let mut grants: HashMap<IdentityId, Vec<(usize, Role)>> = HashMap::new();
    // Parents come before children.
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
        let rank = rank_of(&input.entries[n].author_identity());
        ranks[n] = rank;
        let Parsed::Checked(body) = p else {
            continue;
        };
        puts_out[n] = match body.as_ref() {
            // Whoever can't have been more than that isn't demoted.
            Body::RoleSet(b) if rank_of(&b.target) <= b.role => None,
            // Nothing removes the owner (rule 6), so nothing the owner
            // writes has to wait to find that out.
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

/// Steps 2 and 3: was the entry at `n` signed by a device of its author?
/// Says nothing about permission, and needs nothing but the identity
/// chains, so it is settled before any permission is looked at.
fn check_device(input: &ResolverInput<'_>, n: usize) -> Result<(), Reason> {
    let signed = &input.entries[n];
    let author = signed.author_identity();
    let device = signed.entry().device;
    let ids = input.identities;
    // The device was valid in the author's chain at the parents.
    if !ids.device_valid_in(&author, &device, input.graph.past(n)) {
        return Err(Reason::DeviceNotValid);
    }
    // Device-level strong removal: signed concurrently with the device's
    // removal (a stolen key backdating).
    let removals = ids.removals(&author, &device);
    if removals.iter().any(|&r| input.graph.concurrent(r, n)) {
        return Err(Reason::DeviceRevokedConcurrently);
    }
    // Spike 17: the author used their recovery code, and this wasn't known
    // then: it was slipped in later.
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
            // What is void can't attack anything, so nothing waits for it
            // either. Otherwise anybody could tie valid entries into a cycle
            // with one that isn't even signed by its author, and take them
            // down with it: an old device after a recovery, too.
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

    /// Spike 10: conflicting writes that rank does **not** decide, because
    /// the more restrictive one must win (the state fold picks it):
    ///
    /// - a ban against a removal: both want the person out, so an admin's
    ///   removal never undoes a moderator's ban;
    /// - a `member_add` against a ban or removal: the server signs adds at
    ///   its own (admin) rank for anyone with a working link, so a re-join
    ///   must not undo a moderator's concurrent ban or removal.
    fn rank_yields(&self, attacker: usize, fa: &Facts, fe: &Facts) -> bool {
        let puts_out = |f: &Facts| {
            f.removal_of.is_some()
                && matches!(
                    f.effect,
                    Effect::Member {
                        value: MemberValue::Banned | MemberValue::NotMember,
                        ..
                    }
                )
        };
        puts_out(fe) && (puts_out(fa) || matches!(self.body(attacker), Some(Body::MemberAdd(_))))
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
        // Step 3.
        if let Some(e) = &self.void[node] {
            return Err(e.clone());
        }
        let inp = self.input;
        let signed = &inp.entries[node];
        let author = signed.author_identity();
        let device = signed.entry().device;
        let past = inp.graph.past(node);

        // Step 4: permission in the state at the entry's own heads.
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
        // Rule 2 (and 3): strong removal.
        if fe.authority && fa.removal_of == Some(fe.author) && fa.rank >= fe.rank {
            return Some(Reason::ConcurrentRemoval(id));
        }
        // Rule 1: rank first, for conflicting writes to the same register.
        if fa.target.is_some()
            && fa.target == fe.target
            && fa.rank > fe.rank
            && fa.effect != fe.effect
            && !self.rank_yields(attacker, fa, fe)
        {
            return Some(Reason::Outranked(id));
        }
        None
    }

    /// The same two rules, with the most the attacker's author can have been.
    fn might_attack(&self, attacker: usize, _target: usize, fe: &Facts) -> bool {
        let Some(body) = self.body(attacker) else {
            return false;
        };
        let rank = self.max_rank[attacker];
        let removes = self.may_put_out[attacker] == Some(fe.author);
        let same = fe.target.is_some() && rules::structural_target(body) == fe.target;
        (fe.authority && removes && rank >= fe.rank) || (same && rank > fe.rank)
    }

    /// Rank first here too: whoever is being put out can't take a higher
    /// rank's decision down by tying it into a cycle.
    fn seniority(&self, node: usize, facts: Option<&Facts>) -> u8 {
        facts.map_or(self.max_rank[node], |f| f.rank) as u8
    }

    fn depends(&self, node: usize, earlier: usize) -> bool {
        let (Some(body), Some(before)) = (self.body(node), self.body(earlier)) else {
            return false;
        };
        let e = &self.input.entries[node];
        rules::depends(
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
}

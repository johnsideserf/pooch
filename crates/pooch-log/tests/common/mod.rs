//! Test harness: build signed entries for a community and deliver them to a
//! store.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;

use pooch_crypto::{PublicKey, SigningKey};
use pooch_log::{CommunityStore, EntryStatus, InsertError, StatementAdded};
use pooch_wire::body::*;
use pooch_wire::statement::{HeadsStatement, LogHeads};
use pooch_wire::{Entry, EntryId, Hash, IdentityId, Kind, LogId, SignedEntry};

pub fn key(n: u8) -> SigningKey {
    SigningKey::from_seed([n; 32])
}

/// A device acting for an identity.
pub struct Person {
    pub key: SigningKey,
    pub id: IdentityId,
}

impl Person {
    /// Another device of the same identity (must be enrolled separately).
    pub fn device(&self, seed: u8) -> Person {
        Person {
            key: key(seed),
            id: self.id,
        }
    }
}

/// A community being written, with a store that receives every entry.
pub struct World {
    pub community: Hash,
    /// Every entry created, in creation order.
    pub entries: Vec<SignedEntry>,
    pub store: CommunityStore,
    seq: HashMap<PublicKey, u64>,
    clock: u64,
    /// When non-empty, entries signed without an explicit `ts` take their
    /// timestamps from here in turn (for "ts never matters" properties).
    pub ts_plan: Vec<u64>,
    ts_used: usize,
    /// Spike 8: each statement signer's latest statement.
    statements: HashMap<PublicKey, HeadsStatement>,
    /// Spike 8: every statement signed, in order.
    pub all_statements: Vec<HeadsStatement>,
}

pub const T0: u64 = 1_766_000_000_000;

impl World {
    /// A community founded by device `key(1)`.
    pub fn new() -> (World, Person) {
        let k = key(1);
        let g = Entry {
            kind: Kind::COMMUNITY_GENESIS,
            ts: T0,
            body: Body::CommunityGenesis(CommunityGenesis {
                name: "pack".into(),
                community_kind: CommunityKind::Standard,
                expires_at: None,
                recovery: key(255).public(),
            })
            .encode(),
            ..Entry::default()
        }
        .sign(&k);
        let store = CommunityStore::new(g.bytes()).unwrap();
        let id = g.id();
        let world = World {
            community: id,
            entries: vec![g],
            store,
            seq: HashMap::new(),
            clock: T0,
            ts_plan: Vec::new(),
            ts_used: 0,
            statements: HashMap::new(),
            all_statements: Vec::new(),
        };
        (world, Person { key: k, id })
    }

    pub fn genesis(&self) -> EntryId {
        self.community
    }

    fn next_seq(&mut self, k: &PublicKey) -> u64 {
        let s = self.seq.entry(*k).or_insert(0);
        *s += 1;
        *s
    }

    /// Signs an entry without delivering it.
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        &mut self,
        signer: &SigningKey,
        author: IdentityId,
        log: LogId,
        body: &Body,
        parents: &[EntryId],
        auth_heads: &[EntryId],
        ts: Option<u64>,
        seq: Option<u64>,
    ) -> SignedEntry {
        self.clock += 1_000;
        let ts = ts.or_else(|| {
            let planned = self
                .ts_plan
                .get(self.ts_used % self.ts_plan.len().max(1))
                .copied();
            self.ts_used += 1;
            planned
        });
        let seq = seq.unwrap_or_else(|| self.next_seq(&signer.public()));
        let e = Entry {
            community: self.community,
            log,
            kind: body.kind(),
            author,
            seq,
            parents: parents.to_vec(),
            auth_heads: auth_heads.to_vec(),
            ts: ts.unwrap_or(self.clock),
            body: body.encode(),
            ..Entry::default()
        }
        .sign(signer);
        self.entries.push(e.clone());
        e
    }

    /// Delivers an entry to the store; panics on a structural error.
    pub fn deliver(&mut self, e: &SignedEntry) -> EntryId {
        self.store.insert(e.bytes()).expect("structurally valid");
        e.id()
    }

    /// Membership entry by `p`, delivered.
    pub fn mem(&mut self, p: &Person, body: Body, parents: &[EntryId]) -> EntryId {
        let community = self.community;
        let e = self.sign(&p.key, p.id, community, &body, parents, &[], None, None);
        self.deliver(&e)
    }

    /// Membership entry with a chosen timestamp, delivered.
    pub fn mem_ts(&mut self, p: &Person, body: Body, parents: &[EntryId], ts: u64) -> EntryId {
        let community = self.community;
        let e = self.sign(&p.key, p.id, community, &body, parents, &[], Some(ts), None);
        self.deliver(&e)
    }

    /// Content entry by `p` in `log`, delivered.
    pub fn post(
        &mut self,
        p: &Person,
        log: LogId,
        body: Body,
        parents: &[EntryId],
        auth_heads: &[EntryId],
    ) -> EntryId {
        let e = self.sign(&p.key, p.id, log, &body, parents, auth_heads, None, None);
        self.deliver(&e)
    }

    pub fn say(
        &mut self,
        p: &Person,
        log: LogId,
        text: &str,
        parents: &[EntryId],
        auth: &[EntryId],
    ) -> EntryId {
        self.post(
            p,
            log,
            Body::Message(Message {
                text: text.into(),
                ..Message::default()
            }),
            parents,
            auth,
        )
    }

    pub fn identity(&mut self, seed: u8, parents: &[EntryId]) -> Person {
        self.identity_with(seed, None, parents)
    }

    pub fn identity_with(
        &mut self,
        seed: u8,
        agent_of: Option<IdentityId>,
        parents: &[EntryId],
    ) -> Person {
        let k = key(seed);
        let community = self.community;
        let e = self.sign(
            &k,
            Hash::ZERO,
            community,
            &Body::IdentityGenesis(match agent_of {
                Some(of) => IdentityGenesis::Agent { of },
                None => IdentityGenesis::Person {
                    recovery: key(254).public(),
                },
            }),
            parents,
            &[],
            None,
            None,
        );
        let id = self.deliver(&e);
        Person { key: k, id }
    }

    pub fn add(&mut self, by: &Person, who: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(by, Body::MemberAdd(MemberAdd { identity: who.id }), parents)
    }

    pub fn role(&mut self, by: &Person, who: &Person, role: Role, parents: &[EntryId]) -> EntryId {
        self.mem(
            by,
            Body::RoleSet(RoleSet {
                target: who.id,
                role,
            }),
            parents,
        )
    }

    pub fn ban_body(who: &Person) -> Body {
        Body::Ban(Ban {
            target: who.id,
            reason: None,
        })
    }

    pub fn ban(&mut self, by: &Person, who: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(by, Self::ban_body(who), parents)
    }

    pub fn unban(&mut self, by: &Person, who: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(by, Body::Unban(Unban { target: who.id }), parents)
    }

    pub fn remove(&mut self, by: &Person, who: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(
            by,
            Body::MemberRemove(MemberRemove { target: who.id }),
            parents,
        )
    }

    pub fn delete(
        &mut self,
        by: &Person,
        log: LogId,
        target: EntryId,
        parents: &[EntryId],
        auth: &[EntryId],
    ) -> EntryId {
        self.post(by, log, Body::Delete(Delete { target }), parents, auth)
    }

    pub fn channel(&mut self, by: &Person, name: &str, parents: &[EntryId]) -> EntryId {
        self.mem(
            by,
            Body::ChannelCreate(ChannelCreate {
                name: name.into(),
                topic: String::new(),
            }),
            parents,
        )
    }

    pub fn rename(
        &mut self,
        by: &Person,
        channel: EntryId,
        name: &str,
        parents: &[EntryId],
    ) -> EntryId {
        self.mem(
            by,
            Body::ChannelSet(ChannelSet {
                channel,
                name: Some(name.into()),
                topic: None,
            }),
            parents,
        )
    }

    pub fn add_device(&mut self, by: &Person, new: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(
            by,
            Body::DeviceAdd(DeviceChange {
                device: new.key.public(),
            }),
            parents,
        )
    }

    pub fn remove_device(&mut self, by: &Person, gone: &Person, parents: &[EntryId]) -> EntryId {
        self.mem(
            by,
            Body::DeviceRemove(DeviceChange {
                device: gone.key.public(),
            }),
            parents,
        )
    }

    pub fn status(&self, id: &EntryId) -> EntryStatus {
        self.store.status(id).expect("stored")
    }

    /// Spike 8: `by` signs the next heads statement of its chain, listing
    /// `logs` (log, heads), and the store receives it.
    pub fn statement(&mut self, by: &Person, logs: &[(LogId, &[EntryId])]) -> HeadsStatement {
        let chain = by.key.public();
        let prev = self.statements.get(&chain).cloned();
        let s = HeadsStatement::sign(
            &by.key,
            self.community,
            by.id,
            prev.as_ref().map_or(1, |p| p.seq + 1),
            prev.as_ref().map(HeadsStatement::id),
            logs.iter()
                .map(|(log, heads)| LogHeads {
                    log: *log,
                    heads: heads.to_vec(),
                })
                .collect(),
        );
        self.statements.insert(chain, s.clone());
        self.all_statements.push(s.clone());
        let added = self.store.add_statement(s.clone());
        assert!(
            matches!(added, StatementAdded::Kept | StatementAdded::Held),
            "statement refused: {added:?}"
        );
        s
    }

    /// Spike 8: the owner states the membership heads `before`, then
    /// `after` (a boundary pair for whatever `after` adds), each together
    /// with the content heads given.
    pub fn anchor(
        &mut self,
        by: &Person,
        before: (&[EntryId], &[(LogId, &[EntryId])]),
        after: (&[EntryId], &[(LogId, &[EntryId])]),
    ) {
        let community = self.community;
        for (mem, content) in [before, after] {
            let mut logs: Vec<(LogId, &[EntryId])> = vec![(community, mem)];
            logs.extend_from_slice(content);
            self.statement(by, &logs);
        }
    }
}

/// Owner plus admins alice and bob, and member carol, set up in a line,
/// with a channel. Returns the world, the people, and the channel ID, which
/// is also the membership head after setup.
pub fn community() -> (World, Person, Person, Person, Person, EntryId) {
    let (mut w, owner) = World::new();
    let g = w.genesis();
    let alice = w.identity(10, &[g]);
    let bob = w.identity(20, &[alice.id]);
    let carol = w.identity(30, &[bob.id]);
    let a1 = w.add(&owner, &alice, &[carol.id]);
    let a2 = w.add(&owner, &bob, &[a1]);
    let a3 = w.add(&owner, &carol, &[a2]);
    let r1 = w.role(&owner, &alice, Role::Admin, &[a3]);
    let r2 = w.role(&owner, &bob, Role::Admin, &[r1]);
    let ch = w.channel(&owner, "general", &[r2]);
    (w, owner, alice, bob, carol, ch)
}

/// Delivers `entries` to a fresh store in the given order. An entry whose
/// dependencies are missing is parked until the first missing one arrives,
/// then retried (as a sync layer would fetch it), so any order works.
pub fn deliver_in_order(genesis: &SignedEntry, entries: &[SignedEntry]) -> CommunityStore {
    let mut store = CommunityStore::new(genesis.bytes()).unwrap();
    let mut parked: HashMap<EntryId, Vec<&SignedEntry>> = HashMap::new();
    let mut queue: std::collections::VecDeque<&SignedEntry> =
        entries.iter().filter(|e| e.id() != genesis.id()).collect();
    while let Some(e) = queue.pop_front() {
        match store.insert(e.bytes()) {
            Ok(ins) => {
                for woken in parked.remove(&ins.id).unwrap_or_default() {
                    queue.push_front(woken);
                }
            }
            Err(InsertError::MissingDependencies(missing)) => {
                parked.entry(missing[0]).or_default().push(e);
            }
            Err(other) => panic!("unexpected insert error {other:?}"),
        }
    }
    let stuck: usize = parked.values().map(Vec::len).sum();
    assert_eq!(stuck, 0, "entries never became insertable");
    store
}

/// Spike 8: delivers `entries` and `statements` to a fresh store, mixed,
/// in the order `prio` gives (cycled), with entries parked until their
/// dependencies arrive as in [`deliver_in_order`].
pub fn deliver_mixed(
    genesis: &SignedEntry,
    entries: &[SignedEntry],
    statements: &[HeadsStatement],
    prio: &[u32],
) -> CommunityStore {
    enum Item<'a> {
        E(&'a SignedEntry),
        S(&'a HeadsStatement),
    }
    let mut items: Vec<(u32, usize, Item)> = entries
        .iter()
        .filter(|e| e.id() != genesis.id())
        .map(Item::E)
        .chain(statements.iter().map(Item::S))
        .enumerate()
        .map(|(i, item)| (prio[i % prio.len()], i, item))
        .collect();
    items.sort_by_key(|(p, i, _)| (*p, *i));
    let mut store = CommunityStore::new(genesis.bytes()).unwrap();
    let mut parked: HashMap<EntryId, Vec<&SignedEntry>> = HashMap::new();
    for (n, (_, _, item)) in items.into_iter().enumerate() {
        // What was worked out before mustn't stand in the way of what comes:
        // a copy starts without any of that.
        if n % 4 == 0 {
            let of = |s: &CommunityStore| -> Vec<Option<EntryStatus>> {
                entries.iter().map(|e| s.status(&e.id())).collect()
            };
            assert_eq!(of(&store), of(&store.clone()), "an old answer");
        }
        let e = match item {
            Item::S(s) => {
                store.add_statement(s.clone());
                continue;
            }
            Item::E(e) => e,
        };
        let mut queue = std::collections::VecDeque::from([e]);
        while let Some(e) = queue.pop_front() {
            match store.insert(e.bytes()) {
                Ok(ins) => {
                    for woken in parked.remove(&ins.id).unwrap_or_default() {
                        queue.push_front(woken);
                    }
                }
                Err(InsertError::MissingDependencies(missing)) => {
                    parked.entry(missing[0]).or_default().push(e);
                }
                Err(other) => panic!("unexpected insert error {other:?}"),
            }
        }
    }
    let stuck: usize = parked.values().map(Vec::len).sum();
    assert_eq!(stuck, 0, "entries never became insertable");
    store
}

/// Every entry's status, sorted by ID.
pub fn all_statuses(
    store: &CommunityStore,
    entries: &[SignedEntry],
) -> Vec<(EntryId, EntryStatus)> {
    let mut v: Vec<_> = entries
        .iter()
        .map(|e| (e.id(), store.status(&e.id()).expect("stored")))
        .collect();
    v.sort_by_key(|(id, _)| *id);
    v
}

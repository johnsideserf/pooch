//! Saving and loading an [`Engine`] as key-value records (spike 5).
//!
//! The caller keeps the records in a `pooch-store`
//! [`KvStore`](pooch_store::KvStore), one per device per community, next
//! to the device key and as private (it holds MLS private keys, epoch
//! secrets and period keys). [`Engine::take_changes`] returns only what
//! changed since the last save, as one list of operations the caller
//! commits as a single transaction; see [`crate::storage`] for why that
//! keeps a crash from ever splitting a step.
//!
//! ```text
//! m                         ["pooch group state v4", community, identity, device]
//! p                         [[kp_bytes, init_private, kp_ref, out]...]
//! k/<openmls key>           the key-package store (openmls value)
//! g/<group:32>/m            [kind, [applied...], joined_at, pending / null]
//! g/<group:32>/s/<key>      the group's openmls storage (openmls value)
//! g/<group:32>/n/<i:u64be>  rollback snapshot: [taken_at, pending / null]
//! g/<group:32>/c/<i:u64be><key>  its openmls storage (openmls value)
//! a/<group:32><hash:32>     the state for an own Commit that was left or given up, by the
//!                           Commit's BLAKE3 hash: [taken_at, pending]; for 72 hours
//! b/<group:32><hash:32><key>     its openmls storage (openmls value)
//! x/<group:32><epoch:u64be><branch:32>   [secret, created_at, orphaned_at / null]
//! h/<key id:16>             a history (period) key from a grant
//! i/<entry:32>              a Commit found invalid (empty)
//! l/<entry:32>              a Commit that this device can't check: 1 if it looks right, or 0
//! d/<entry:32>              a history grant already opened (empty)
//! t                         how much time has passed (see the `clock` module):
//!                           [count, last, [[last, count]...], leap / null],
//!                           leap = [since, the same from before it]
//!
//! taken_at, created_at and orphaned_at are in the time of `t`.
//! pending = [epoch, prev / null, commit, welcome / null]
//! kind    = [1, channel] / [2, dm]
//! ```
//!
//! [`Engine::encode`] and [`Engine::decode`] pack all records into one
//! CBOR blob (the simulator's "copy of the disk").
//!
//! Session state (timers, what was emitted this run) starts fresh.

use std::collections::{BTreeMap, BTreeSet};

use openmls::prelude::{GroupId, MlsGroup};
use pooch_store::{KvOp, Value};
use pooch_wire::body::GroupRef;
use pooch_wire::codec::{Dec, Enc};
use pooch_wire::{EntryId, Hash, WireError};

use crate::GroupError;
use crate::clock::Clock;
use crate::engine::{Config, Engine, Local, MyKp, Pending, SecretRec, Snap};
use crate::ids::GroupKind;
use crate::pack::pack;
use crate::storage::{Changes, MlsStorage, StoreMap};

const CONTEXT: &str = "pooch group state v4";
/// Still read; the next save writes all of it anew.
const CONTEXT_V3: &str = "pooch group state v3";

/// Records as they are on disk.
pub type Records = BTreeMap<Vec<u8>, Value>;

/// What the last save put on disk, so the next one writes only changes.
#[derive(Debug)]
pub(crate) struct DiskState {
    /// The small records (everything but openmls storage, snapshots and what
    /// is set aside).
    small: Records,
    groups: BTreeSet<GroupRef>,
    snaps: BTreeSet<(GroupRef, usize)>,
    aside: BTreeSet<(GroupRef, Hash)>,
    /// Nothing reliable is on disk: rewrite everything.
    full: bool,
}

impl Default for DiskState {
    fn default() -> Self {
        DiskState {
            small: Records::new(),
            groups: BTreeSet::new(),
            snaps: BTreeSet::new(),
            aside: BTreeSet::new(),
            full: true,
        }
    }
}

fn group_prefix(g: &GroupRef) -> Vec<u8> {
    let mut k = b"g/".to_vec();
    k.extend_from_slice(&g.0);
    k.push(b'/');
    k
}

fn group_key(g: &GroupRef, part: &[u8]) -> Vec<u8> {
    let mut k = group_prefix(g);
    k.extend_from_slice(part);
    k
}

/// The names of a snapshot's records: its own, and how those of its openmls
/// storage begin.
fn snap_keys(g: &GroupRef, i: usize) -> [Vec<u8>; 2] {
    [b"n/", b"c/"].map(|part| {
        let mut k = group_key(g, part);
        k.extend_from_slice(&(i as u64).to_be_bytes());
        k
    })
}

/// The same for what is set aside.
fn aside_keys((g, commit): &(GroupRef, Hash)) -> [Vec<u8>; 2] {
    [b"a/", b"b/"].map(|part| {
        let mut k = part.to_vec();
        k.extend_from_slice(&g.0);
        k.extend_from_slice(&commit.0);
        k
    })
}

fn prefixed(prefix: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut k = prefix.to_vec();
    k.extend_from_slice(rest);
    k
}

fn enc_pending(e: &mut Enc, p: &Pending) {
    e.array(4).u64(p.epoch);
    e.opt(&p.prev, |e, x| {
        e.hash(x);
    });
    e.bytes(&p.commit);
    e.opt(&p.welcome, |e, w| {
        e.bytes(w);
    });
}

fn dec_pending(d: &mut Dec<'_>) -> Result<Pending, WireError> {
    d.array_of(4)?;
    Ok(Pending {
        epoch: d.u64()?,
        prev: d.opt(|d| d.hash())?,
        commit: d.bytes()?.to_vec(),
        welcome: d.opt(|d| Ok(d.bytes()?.to_vec()))?,
    })
}

fn enc_kind(e: &mut Enc, k: &GroupKind) {
    let (tag, id) = match k {
        GroupKind::Channel(c) => (1, *c),
        GroupKind::Dm(d) => (2, *d),
    };
    e.array(2).u64(tag).hash(&id);
}

fn dec_kind(d: &mut Dec<'_>) -> Result<GroupKind, WireError> {
    d.array_of(2)?;
    let tag = d.u64()?;
    let id = d.hash()?;
    match tag {
        1 => Ok(GroupKind::Channel(id)),
        2 => Ok(GroupKind::Dm(id)),
        _ => Err(WireError::Shape("unknown group kind".into())),
    }
}

fn bytes32(b: &[u8]) -> Result<[u8; 32], WireError> {
    <[u8; 32]>::try_from(b).map_err(|_| WireError::Shape("expected 32 bytes".into()))
}

fn hash_of(b: &[u8]) -> Result<EntryId, WireError> {
    Ok(pooch_wire::Hash(bytes32(b)?))
}

/// The records of a copy of a group.
fn snap_records([own, rest]: [Vec<u8>; 2], s: &Snap) -> impl Iterator<Item = (Vec<u8>, Value)> {
    let mut e = Enc::new();
    e.array(2).u64(s.taken_at);
    e.opt(&s.pending, enc_pending);
    let own = (own, e.into_bytes().into());
    let map = s.map.iter();
    let map = map.map(move |(k, v)| (prefixed(&rest, k), v.clone()));
    std::iter::once(own).chain(map)
}

/// A copy of a group from its own record `b` and the others in `records`.
fn dec_snap(records: &Records, rest: &[u8], b: &[u8]) -> Result<Snap, WireError> {
    let mut d = Dec::new(b);
    d.array_of(2)?;
    let taken_at = d.u64()?;
    let pending = d.opt(dec_pending)?;
    d.finish()?;
    Ok(Snap {
        map: under(records, rest),
        taken_at,
        pending,
        saved: true,
    })
}

/// Writes a copy of a group. There may have been another with this name: what
/// only that one had goes. (Each was one record once, and it can hold keys.)
fn put_snap(ops: &mut Vec<KvOp>, keys: [Vec<u8>; 2], s: &mut Snap) {
    if !std::mem::replace(&mut s.saved, true) {
        ops.push(KvOp::DeletePrefix(keys[1].clone()));
        ops.extend(snap_records(keys, s).map(|(k, v)| KvOp::Put(k, v)));
    }
}

/// Deletes a copy of a group.
fn delete_snap(ops: &mut Vec<KvOp>, [own, rest]: [Vec<u8>; 2]) {
    ops.extend([KvOp::Delete(own), KvOp::DeletePrefix(rest)]);
}

fn push_changes(ops: &mut Vec<KvOp>, prefix: &[u8], c: Changes) {
    if c.reset {
        ops.push(KvOp::DeletePrefix(prefix.to_vec()));
    }
    for k in c.deletes {
        ops.push(KvOp::Delete(prefixed(prefix, &k)));
    }
    for (k, v) in c.puts {
        ops.push(KvOp::Put(prefixed(prefix, &k), v));
    }
}

/// Splits records under `prefix` off, with the prefix removed.
fn under(records: &Records, prefix: &[u8]) -> StoreMap {
    records
        .range(prefix.to_vec()..)
        .take_while(|(k, _)| k.starts_with(prefix))
        .map(|(k, v)| (k[prefix.len()..].to_vec(), v.clone()))
        .collect()
}

/// Records of version 3 as those of today. openmls's values were plain text
/// there, and a copy of a group was one record with all its values in it.
fn from_v3(old: &Records) -> Result<Records, WireError> {
    let copy = |b: &[u8]| {
        let mut d = Dec::new(b);
        d.array_of(3)?;
        let map = d.list(|d| {
            d.array_of(2)?;
            Ok((d.bytes()?.to_vec(), pack(d.bytes()?).into()))
        })?;
        let s = Snap {
            map: map.into_iter().collect(),
            taken_at: d.u64()?,
            pending: d.opt(dec_pending)?,
            saved: false,
        };
        d.finish()?;
        Ok::<Snap, WireError>(s)
    };
    let mut new = Records::new();
    for (k, v) in old {
        let in_group = k.get(34..37).filter(|_| k.starts_with(b"g/"));
        if in_group == Some(b"/s/") || k.starts_with(b"k/") {
            new.insert(k.clone(), pack(v).into());
        } else if in_group == Some(b"/n/") {
            let rest = [&k[..34], b"/c/", &k[37..]].concat();
            new.extend(snap_records([k.clone(), rest], &copy(v)?));
        } else if let Some(name) = k.strip_prefix(b"a/") {
            // (A bad one stays as it is, and is deleted like any bad one.)
            match copy(v) {
                Ok(s) => new.extend(snap_records([k.clone(), [b"b/", name].concat()], &s)),
                Err(_) => drop(new.insert(k.clone(), v.clone())),
            }
        } else {
            new.insert(k.clone(), v.clone());
        }
    }
    Ok(new)
}

impl Engine {
    /// The small records: everything but openmls storage, snapshots and what
    /// is set aside.
    fn small_records(&self) -> Records {
        let mut r = Records::new();
        let mut put = |k: Vec<u8>, v: Vec<u8>| drop(r.insert(k, v.into()));
        let mut e = Enc::new();
        e.array(4)
            .str(CONTEXT)
            .hash(&self.community)
            .hash(&self.me)
            .key(&self.device);
        put(b"m".to_vec(), e.into_bytes());
        let mut e = Enc::new();
        e.array(self.kps.len() as u64);
        for k in &self.kps {
            e.array(4)
                .bytes(&k.bytes)
                .bytes(&k.private)
                .bytes(&k.kp_ref)
                .u64(k.out);
        }
        put(b"p".to_vec(), e.into_bytes());
        if self.clock_saved != Clock::default() {
            let mut e = Enc::new();
            self.clock_saved.encode(&mut e);
            put(b"t".to_vec(), e.into_bytes());
        }
        for (g, l) in &self.groups {
            let mut e = Enc::new();
            e.array(4);
            enc_kind(&mut e, &l.kind);
            e.list(&l.applied, |e, a| {
                e.hash(a);
            });
            e.u64(l.joined_at as u64);
            e.opt(&l.pending, enc_pending);
            put(group_key(g, b"m"), e.into_bytes());
        }
        for s in &self.secrets {
            let mut k = b"x/".to_vec();
            k.extend_from_slice(&s.group.0);
            k.extend_from_slice(&s.epoch.to_be_bytes());
            k.extend_from_slice(&s.branch.0);
            let mut e = Enc::new();
            e.array(3).bytes(&s.secret).u64(s.created_at);
            e.opt(&s.orphaned_at, |e, t| {
                e.u64(*t);
            });
            put(k, e.into_bytes());
        }
        for (id, key) in &self.history {
            put(prefixed(b"h/", id), key.to_vec());
        }
        for i in &self.invalid {
            put(prefixed(b"i/", &i.0), Vec::new());
        }
        for (i, right) in &self.looks {
            put(prefixed(b"l/", &i.0), vec![u8::from(*right)]);
        }
        for i in &self.done_grants {
            put(prefixed(b"d/", &i.0), Vec::new());
        }
        r
    }

    /// Every record, as a full save would write them.
    pub fn records(&self) -> Records {
        let mut r = self.small_records();
        for (k, v) in self.kp_store.snapshot() {
            r.insert(prefixed(b"k/", &k), v);
        }
        for (g, l) in &self.groups {
            let p = group_key(g, b"s/");
            for (k, v) in l.storage.snapshot() {
                r.insert(prefixed(&p, &k), v);
            }
            for (i, s) in &l.snapshots {
                r.extend(snap_records(snap_keys(g, *i), s));
            }
        }
        for (k, s) in &self.aside {
            r.extend(snap_records(aside_keys(k), s));
        }
        r
    }

    /// What changed since the last call, as one transaction for the
    /// caller to commit before anything this engine produced is sent. If
    /// the commit fails, call [`Engine::save_failed`].
    pub fn take_changes(&mut self) -> Vec<KvOp> {
        if std::mem::take(&mut self.disk.full) {
            // Clear every tracker, then write the lot.
            let _ = self.kp_store.take_changes();
            for l in self.groups.values_mut() {
                let _ = l.storage.take_changes();
                for s in l.snapshots.values_mut() {
                    s.saved = true;
                }
            }
            for s in self.aside.values_mut() {
                s.saved = true;
            }
            self.dirty = false;
            self.disk.small = self.small_records();
            self.disk.groups = self.groups.keys().copied().collect();
            self.disk.snaps = self.snap_ids();
            self.disk.aside = self.aside.keys().copied().collect();
            let mut ops = vec![KvOp::DeletePrefix(Vec::new())];
            ops.extend(self.records().into_iter().map(|(k, v)| KvOp::Put(k, v)));
            return ops;
        }
        let mut ops = Vec::new();
        // Groups dropped (removed from, or rolled back past the start).
        let now: BTreeSet<GroupRef> = self.groups.keys().copied().collect();
        for g in self.disk.groups.difference(&now) {
            ops.push(KvOp::DeletePrefix(group_prefix(g)));
        }
        let gone: Vec<GroupRef> = self.disk.groups.difference(&now).copied().collect();
        self.disk.snaps.retain(|(g, _)| !gone.contains(g));
        self.disk
            .small
            .retain(|k, _| !gone.iter().any(|g| k.starts_with(&group_prefix(g))));
        self.disk.groups = now;
        push_changes(&mut ops, b"k/", self.kp_store.take_changes());
        for (g, l) in &mut self.groups {
            push_changes(&mut ops, &group_key(g, b"s/"), l.storage.take_changes());
            for (i, s) in &mut l.snapshots {
                put_snap(&mut ops, snap_keys(g, *i), s);
            }
        }
        let snaps = self.snap_ids();
        for (g, i) in self.disk.snaps.difference(&snaps) {
            delete_snap(&mut ops, snap_keys(g, *i));
        }
        self.disk.snaps = snaps;
        for (k, s) in &mut self.aside {
            put_snap(&mut ops, aside_keys(k), s);
        }
        let aside: BTreeSet<_> = self.aside.keys().copied().collect();
        for k in self.disk.aside.difference(&aside) {
            delete_snap(&mut ops, aside_keys(k));
        }
        self.disk.aside = aside;
        // The small records (group metadata, history keys, markers) are
        // diffed on every save rather than trusting a dirty flag: they are
        // a few hundred bytes per group, and a missed change would come
        // back after a restart as an epoch this device thinks it never
        // applied.
        self.dirty = false;
        {
            let small = self.small_records();
            for k in self.disk.small.keys() {
                if !small.contains_key(k) {
                    ops.push(KvOp::Delete(k.clone()));
                }
            }
            for (k, v) in &small {
                if self.disk.small.get(k) != Some(v) {
                    ops.push(KvOp::Put(k.clone(), v.clone()));
                }
            }
            self.disk.small = small;
        }
        ops
    }

    /// The last [`Engine::take_changes`] did not reach the disk: the next
    /// one rewrites everything.
    pub fn save_failed(&mut self) {
        // (With a step that is left out, the next try would be too.)
        self.resting = None;
        self.disk.full = true;
        self.kp_store.mark_reset();
        for l in self.groups.values() {
            l.storage.mark_reset();
        }
    }

    fn snap_ids(&self) -> BTreeSet<(GroupRef, usize)> {
        self.groups
            .iter()
            .flat_map(|(g, l)| l.snapshots.keys().map(move |i| (*g, *i)))
            .collect()
    }

    /// Loads an engine from its records. `Ok(None)` if there are none.
    pub fn from_records(records: &Records, cfg: Config) -> Result<Option<Engine>, GroupError> {
        if records.is_empty() {
            return Ok(None);
        }
        let bad = |e: WireError| GroupError::Decode(e.to_string());
        let meta = records
            .get(&b"m"[..])
            .ok_or_else(|| GroupError::Decode("no engine record".into()))?;
        let mut d = Dec::new(meta);
        d.array_of(4).map_err(bad)?;
        let version = d.str().map_err(bad)?;
        let upgraded;
        let before = version == CONTEXT_V3;
        let records = if before {
            upgraded = from_v3(records).map_err(bad)?;
            &upgraded
        } else if version == CONTEXT {
            records
        } else {
            return Err(GroupError::Decode("not pooch group state".into()));
        };
        let community = d.hash().map_err(bad)?;
        let me = d.hash().map_err(bad)?;
        let device = d.key().map_err(bad)?;
        d.finish().map_err(bad)?;
        let mut e = Engine::new_empty(community, me, device, cfg)?;

        if let Some(b) = records.get(&b"p"[..]) {
            let mut d = Dec::new(b);
            e.kps = d
                .list(|d| {
                    d.array_of(4)?;
                    let bytes = d.bytes()?.to_vec();
                    Ok(MyKp {
                        made: crate::mls::made_at(&e.crypto, &bytes).unwrap_or(0),
                        bytes,
                        private: d.bytes()?.to_vec(),
                        kp_ref: d.bytes()?.to_vec(),
                        out: d.u64()?,
                    })
                })
                .map_err(bad)?;
            d.finish().map_err(bad)?;
        }
        e.kp_store = MlsStorage::loaded(under(records, b"k/"));
        if let Some(b) = records.get(&b"t"[..]) {
            let mut d = Dec::new(b);
            e.clock_saved = Clock::decode(&mut d).map_err(bad)?;
            d.finish().map_err(bad)?;
            e.clock = e.clock_saved.clone();
        }

        for (k, v) in records.range(b"g/".to_vec()..) {
            if !k.starts_with(b"g/") {
                break;
            }
            // g/<32>/m
            if k.len() != 2 + 32 + 2 || !k.ends_with(b"/m") {
                continue;
            }
            let g = hash_of(&k[2..34]).map_err(bad)?;
            let mut d = Dec::new(v);
            d.array_of(4).map_err(bad)?;
            let kind = dec_kind(&mut d).map_err(bad)?;
            let applied = d.list(|d| d.hash()).map_err(bad)?;
            let joined_at = d.u64().map_err(bad)? as usize;
            let pending = d.opt(dec_pending).map_err(bad)?;
            d.finish().map_err(bad)?;
            let storage = MlsStorage::loaded(under(records, &group_key(&g, b"s/")));
            let group = MlsGroup::load(&storage, &GroupId::from_slice(&g.0))
                .map_err(|_| GroupError::Storage)?
                .ok_or_else(|| GroupError::Decode("group missing from its storage".into()))?;
            let mut snapshots = BTreeMap::new();
            let sp = group_key(&g, b"n/");
            for (sk, sv) in records.range(sp.clone()..) {
                if !sk.starts_with(&sp) {
                    break;
                }
                let idx = <[u8; 8]>::try_from(&sk[sp.len()..])
                    .map_err(|_| GroupError::Decode("snapshot key".into()))?;
                let i = u64::from_be_bytes(idx) as usize;
                let [_, rest] = snap_keys(&g, i);
                snapshots.insert(i, dec_snap(records, &rest, sv).map_err(bad)?);
            }
            e.groups.insert(
                g,
                Local {
                    kind,
                    storage,
                    group,
                    applied,
                    joined_at,
                    snapshots,
                    pending,
                },
            );
        }

        let mut aside = BTreeSet::new();
        for (k, v) in under(records, b"a/") {
            if k.len() != 2 * 32 {
                return Err(GroupError::Decode("set-aside key".into()));
            }
            let (g, commit) = k.split_at(32);
            let key = (hash_of(g).map_err(bad)?, hash_of(commit).map_err(bad)?);
            aside.insert(key);
            // Only for a rare case: without it the app still works. The next
            // save deletes a bad one.
            let [_, rest] = aside_keys(&key);
            match dec_snap(records, &rest, &v) {
                Ok(s) => drop(e.aside.insert(key, s)),
                Err(_) => e.forgot_key = true,
            }
        }

        for (k, v) in records.range(b"x/".to_vec()..) {
            if !k.starts_with(b"x/") {
                break;
            }
            if k.len() != 2 + 32 + 8 + 32 {
                return Err(GroupError::Decode("secret key".into()));
            }
            let mut epoch = [0u8; 8];
            epoch.copy_from_slice(&k[34..42]);
            let mut d = Dec::new(v);
            d.array_of(3).map_err(bad)?;
            let secret = bytes32(d.bytes().map_err(bad)?).map_err(bad)?;
            let created_at = d.u64().map_err(bad)?;
            let orphaned_at = d.opt(|d| d.u64()).map_err(bad)?;
            d.finish().map_err(bad)?;
            e.secrets.push(SecretRec {
                group: hash_of(&k[2..34]).map_err(bad)?,
                epoch: u64::from_be_bytes(epoch),
                branch: hash_of(&k[42..74]).map_err(bad)?,
                secret,
                created_at,
                orphaned_at,
            });
        }
        // Secrets were stored in creation order; keep it.
        e.secrets.sort_by_key(|s| (s.created_at, s.epoch));
        for (k, v) in under(records, b"h/") {
            let id = <[u8; 16]>::try_from(k.as_slice())
                .map_err(|_| GroupError::Decode("history key id".into()))?;
            e.history.insert(id, bytes32(&v).map_err(bad)?);
        }
        for k in under(records, b"i/").keys() {
            e.invalid.insert(hash_of(k).map_err(bad)?);
        }
        // (One that can't be read is asked again, and the next save deletes
        // it.)
        let mut bad_looks = Records::new();
        for (k, v) in under(records, b"l/") {
            match (hash_of(&k), &v[..]) {
                (Ok(id), [right @ (0 | 1)]) => drop(e.looks.insert(id, *right == 1)),
                _ => drop(bad_looks.insert(prefixed(b"l/", &k), v)),
            }
        }
        for k in under(records, b"d/").keys() {
            e.done_grants.insert(hash_of(k).map_err(bad)?);
        }
        // `kp_emitted` stays false: if the store lost our key package before
        // it reached anyone, `step` publishes the same one again. Without
        // it nobody could ever add this device (spike 10).
        e.dirty = false;
        let mut small = e.small_records();
        small.extend(bad_looks);
        e.disk = DiskState {
            small,
            groups: e.groups.keys().copied().collect(),
            snaps: e.snap_ids(),
            aside,
            full: before,
        };
        // (The same keys are in the file in the old form.)
        e.forgot_key |= before;
        Ok(Some(e))
    }

    /// Takes over from `all`, the records of a damaged file, every key that
    /// stands for itself and that this engine lacks: those for reading, one
    /// per epoch, and those from grants. They may be from a branch that
    /// lost, and the record that said so may be gone. So they count as that
    /// until the log shows the opposite, and go after the usual time.
    pub fn rescue(&mut self, all: &Records) {
        let now = self.clock.count();
        let secret = |k: &[u8], v: &[u8]| {
            let mut d = Dec::new(v);
            d.array_of(3)?;
            let s = SecretRec {
                group: hash_of(k.get(..32).unwrap_or_default())?,
                epoch: k
                    .get(32..40)
                    .and_then(|b| b.try_into().ok())
                    .map_or(0, u64::from_be_bytes),
                branch: hash_of(k.get(40..).unwrap_or_default())?,
                secret: bytes32(d.bytes()?)?,
                created_at: d.u64()?.min(now),
                orphaned_at: Some(now),
            };
            Ok::<_, WireError>(s)
        };
        for (k, v) in under(all, b"x/") {
            let Ok(s) = secret(&k, &v) else { continue };
            let id = |s: &SecretRec| (s.group, s.epoch, s.branch);
            if !self.secrets.iter().any(|o| id(o) == id(&s)) {
                self.secrets.push(s);
            }
        }
        self.secrets.sort_by_key(|s| (s.created_at, s.epoch));
        for (k, v) in under(all, b"h/") {
            if let (Ok(id), Ok(key)) = (<[u8; 16]>::try_from(k), bytes32(&v)) {
                self.history.entry(id).or_insert(key);
            }
        }
        self.dirty = true;
    }

    /// Every record in one CBOR blob (what a copy of the disk holds).
    pub fn encode(&self) -> Result<Vec<u8>, GroupError> {
        let r = self.records();
        let mut e = Enc::new();
        e.array(r.len() as u64);
        for (k, v) in &r {
            e.array(2).bytes(k).bytes(v);
        }
        Ok(e.into_bytes())
    }

    /// Loads an engine saved with [`Engine::encode`].
    pub fn decode(bytes: &[u8], cfg: Config) -> Result<Engine, GroupError> {
        let bad = |e: WireError| GroupError::Decode(e.to_string());
        let mut d = Dec::new(bytes);
        let items = d
            .list(|d| {
                d.array_of(2)?;
                Ok((d.bytes()?.to_vec(), Value::from(d.bytes()?)))
            })
            .map_err(bad)?;
        d.finish().map_err(bad)?;
        let records: Records = items.into_iter().collect();
        let mut e = Engine::from_records(&records, cfg)?
            .ok_or_else(|| GroupError::Decode("empty engine state".into()))?;
        // Whoever holds the blob decides where it goes: save it whole.
        e.disk.full = true;
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::unpack;

    #[test]
    fn keys_are_laid_out_as_documented() {
        let g = pooch_wire::Hash([7; 32]);
        assert_eq!(group_key(&g, b"m").len(), 2 + 32 + 2);
        assert!(
            snap_keys(&g, 3)
                .iter()
                .all(|k| k.starts_with(&group_prefix(&g)))
        );
        assert_eq!(&snap_keys(&g, 3)[0][35..37], b"n/");
    }

    /// What is saved from a damaged file for reading may be from a branch
    /// that lost: it goes after the usual time if the log doesn't say
    /// otherwise. What can't be read stops nothing, and what is there stays.
    #[test]
    fn keys_from_a_damaged_file_dont_stay_for_ever() {
        let id = |n: u8| Hash([n; 32]);
        let key = pooch_crypto::SigningKey::from_seed([1; 32]);
        let mut old = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        for n in 3..6 {
            old.secrets.push(SecretRec {
                group: id(7),
                epoch: 1,
                branch: id(n),
                secret: [n; 32],
                created_at: 1 << 40,
                orphaned_at: None,
            });
        }
        old.history.insert([8; 16], [9; 32]);
        let mut all = old.records();
        all.insert(b"x/short".to_vec(), vec![1].into());
        all.insert(b"h/short".to_vec(), vec![1].into());
        let mut e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        e.secrets.push(old.secrets[0].clone());
        e.rescue(&all);
        assert_eq!(e.history, old.history);
        assert_eq!(e.secrets.len(), 3);
        for s in &e.secrets {
            let was_there = s.branch == id(3);
            assert_eq!(s.orphaned_at.is_none(), was_there);
            assert!(was_there || s.created_at <= e.clock.count());
        }
    }

    /// A group with a copy to go back to and one that is set aside.
    fn with_copies() -> Engine {
        let id = |n: u8| Hash([n; 32]);
        let key = pooch_crypto::SigningKey::from_seed([1; 32]);
        let mut e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        let prov = crate::provider::Prov {
            crypto: &e.crypto,
            storage: &MlsStorage::new(),
        };
        let group = crate::mls::create_group(&prov, &key, &id(1), &id(2), &id(3)).unwrap();
        let map = prov.storage.snapshot();
        let copy = || Snap {
            map: map.clone(),
            taken_at: 7,
            pending: None,
            saved: false,
        };
        let local = Local {
            kind: GroupKind::Channel(id(4)),
            storage: MlsStorage::restored(map.clone()),
            group,
            applied: vec![id(5)],
            joined_at: 0,
            snapshots: BTreeMap::from([(0, copy())]),
            pending: None,
        };
        e.groups.insert(id(3), local);
        e.aside.insert((id(3), id(6)), copy());
        e
    }

    /// `records` as version 3 wrote them.
    fn as_v3(records: &Records) -> Records {
        let mut old = Records::new();
        for (k, v) in records {
            let text = || unpack(v).unwrap();
            let in_group = k.get(34..37).filter(|_| k.starts_with(b"g/"));
            let (rest, own) = match in_group {
                Some(b"/n/") => ([&k[..34], b"/c/", &k[37..]].concat(), true),
                _ if k.starts_with(b"a/") => ([b"b/", &k[2..]].concat(), true),
                _ => (Vec::new(), false),
            };
            if own {
                let mut items: Vec<_> = under(records, &rest).into_iter().collect();
                items.sort();
                let mut e = Enc::new();
                e.array(3).array(items.len() as u64);
                for (k, v) in items {
                    e.array(2).bytes(&k).bytes(&unpack(&v).unwrap());
                }
                // (What follows the head of a list of two.)
                let all = [&e.into_bytes(), &v[1..]].concat();
                old.insert(k.clone(), all.into());
            } else if in_group == Some(b"/s/") || k.starts_with(b"k/") {
                old.insert(k.clone(), text().into());
            } else if in_group != Some(b"/c/") && !k.starts_with(b"b/") {
                old.insert(k.clone(), v.clone());
            }
        }
        let m = old[&b"m"[..]].to_vec();
        let at = m.windows(2).position(|w| w == b"v4").unwrap();
        let m = [&m[..at], b"v3", &m[at + 2..]].concat();
        old.insert(b"m".to_vec(), m.into());
        old
    }

    /// What an app saved before the values were packed is read, and the
    /// next save writes all of it anew: nothing stays in the old form, in
    /// which the file has the same keys once more.
    #[test]
    fn the_state_from_before_is_read_and_written_anew() {
        let now = with_copies().records();
        let mut disk = as_v3(&now);
        assert!(disk.len() < now.len());
        let mut e = Engine::from_records(&disk, Config::default())
            .unwrap()
            .unwrap();
        assert!(e.records() == now);
        assert!(e.take_forgot_key(), "the file has to be written anew");
        pooch_store::apply_ops(&mut disk, e.take_changes());
        assert!(disk == now);
        // Once: after that it is like any other.
        let mut e = Engine::from_records(&disk, Config::default())
            .unwrap()
            .unwrap();
        assert!(!e.take_forgot_key());
        assert!(e.take_changes().is_empty());
    }

    /// A copy that takes the place of another for the same slot before
    /// anything is saved: nothing of the first stays on the disk. The same
    /// for what is set aside, and for both when they go.
    #[test]
    fn a_copy_that_was_replaced_leaves_nothing_on_the_disk() {
        let id = |n: u8| Hash([n; 32]);
        let key = pooch_crypto::SigningKey::from_seed([1; 32]);
        let mut e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        let prov = crate::provider::Prov {
            crypto: &e.crypto,
            storage: &MlsStorage::new(),
        };
        let group = crate::mls::create_group(&prov, &key, &id(1), &id(2), &id(3)).unwrap();
        let storage = MlsStorage::restored(prov.storage.snapshot());
        let copy = |name: &str| Snap {
            map: StoreMap::from([(name.as_bytes().to_vec(), name.as_bytes().into())]),
            taken_at: 1,
            pending: None,
            saved: false,
        };
        let local = Local {
            kind: GroupKind::Channel(id(4)),
            storage,
            group,
            applied: vec![id(5)],
            joined_at: 0,
            snapshots: BTreeMap::new(),
            pending: None,
        };
        e.groups.insert(id(3), local);
        let mut disk = Records::new();
        for name in ["first", "second", "none"] {
            let l = e.groups.get_mut(&id(3)).unwrap();
            l.snapshots.clear();
            e.aside.clear();
            if name != "none" {
                l.snapshots.insert(0, copy(name));
                e.aside.insert((id(3), id(6)), copy(name));
            }
            pooch_store::apply_ops(&mut disk, e.take_changes());
            assert!(disk == e.records(), "{name}");
            let there = disk.values().filter(|v| v[..] == *name.as_bytes()).count();
            assert_eq!(there, if name == "none" { 0 } else { 2 });
            let again = Engine::from_records(&disk, Config::default());
            assert!(again.unwrap().unwrap().records() == disk, "{name}");
        }
    }

    /// What a device remembers of a Commit is asked again if the record can't
    /// be read. Then the bad one goes.
    #[test]
    fn a_bad_record_of_an_answer_is_asked_again() {
        let id = |n: u8| Hash([n; 32]);
        let key = pooch_crypto::SigningKey::from_seed([1; 32]);
        let e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        let mut records = e.records();
        records.insert(prefixed(b"l/", &id(3).0), vec![1].into());
        records.insert(prefixed(b"l/", &id(4).0), vec![0].into());
        let bad: [(Vec<u8>, Value); 3] = [
            (prefixed(b"l/", &[5; 7]), vec![1].into()),
            (prefixed(b"l/", &id(6).0), vec![7].into()),
            (prefixed(b"l/", &id(7).0), vec![].into()),
        ];
        records.extend(bad.clone());
        let mut e = Engine::from_records(&records, Config::default())
            .unwrap()
            .unwrap();
        assert_eq!(e.looks, BTreeMap::from([(id(3), true), (id(4), false)]));
        let gone = bad.map(|(k, _)| KvOp::Delete(k));
        assert_eq!(e.take_changes(), gone);
    }

    /// What is set aside is only for a rare case. If it can't be read, the
    /// app starts without it, and it goes from the disk.
    #[test]
    fn a_bad_record_of_what_is_set_aside_stops_nothing() {
        let id = |n: u8| Hash([n; 32]);
        let key = pooch_crypto::SigningKey::from_seed([1; 32]);
        let e = Engine::new(id(1), id(2), &key, Config::default()).unwrap();
        let mut records = e.records();
        let [bad, rest] = aside_keys(&(id(3), id(4)));
        records.insert(bad.clone(), vec![7; 40].into());
        records.insert(prefixed(&rest, b"GroupState"), vec![7; 40].into());
        let mut e = Engine::from_records(&records, Config::default())
            .unwrap()
            .unwrap();
        assert!(e.aside.is_empty());
        let gone = [KvOp::Delete(bad), KvOp::DeletePrefix(rest)];
        assert_eq!(e.take_changes(), gone);
        assert!(e.take_forgot_key(), "the file still has it");
    }
}

//! Heads statements: a sequencer's signed list of its heads for every log.
//!
//! Spike 2 introduced them as the stand-in for checkpoints that fork
//! detection compares. Spike 8 makes them the community's **anchor**: the
//! order in which the community first saw entries (see
//! `docs/poc/spike-8.md`). For that a statement now says who signed it
//! (`signer`, `device`) and which statement came before it in the
//! signer's own chain (`prev`), so a replica can check that two
//! statements are consecutive without holding every statement in
//! between.
//!
//! The signature covers a hash of the list of heads, not the list, so that
//! a statement can be checked, named and asked for before its list is
//! known, and the list can be sent and stored as what differs from an
//! earlier statement ([`StatementDelta`]).
//!
//! Encoding (deterministic CBOR, like entries):
//!
//! ```text
//! logs   = [[log, [head…]]…]
//! list   = BLAKE3(["pooch/heads-list/v1", logs])
//! signed = ["pooch/heads-statement/v4", community, signer, device, seq,
//!           prev / null, step / null, mail, list]
//! head   = [community, signer, device, seq, prev / null, step / null, mail,
//!           list, sig]
//! id     = BLAKE3(head)
//! delta  = [head, base / null, logs that differ from those of base]
//! ```
//!
//! `mail` ties a server to the letters that waited in its mailbox when
//! somebody or some device was put out, without saying how many there were:
//! it is random if there was none ([`crate::posted`]). `step` names the last
//! statement before this one that was the first to cover a cut-off: that
//! somebody or some device was put out, an agent was stopped, or that this
//! was undone. Those are the ones that everybody keeps longest, so whoever
//! holds a statement can follow `step` back and be sure that what they find
//! was signed earlier.
//!
//! `seq` starts at 1 for every device and has no gaps. `prev` is the
//! statement right before; for the first one of a device, the last that it
//! knows of another device of the same signer, if there is one
//! ([`HeadsStatement::follows`]).
//! Logs are strictly ascending by ID and each log's heads are a sorted
//! set. The signature is Ed25519 by `device` over `signed`. Entries sign
//! a CBOR map, statements an array that starts with a context string, so
//! one device key can sign both without a signature for one ever passing
//! as the other.
//!
//! An honest signer never loses entries, so for two statements of one
//! chain with `seq` a < b, every head in a is in b's causal past (or is a
//! head of b) within its log; and it never signs two different statements
//! with one `seq`. Breaking either is a fork (`SameSeq`, `Rollback`).

use std::borrow::Borrow;
use std::sync::Arc;

use pooch_crypto::{Hash, PublicKey, SigAlg, Signature, SigningKey, hash_blake3};

use crate::codec::{Dec, Enc, decode_canonical};
use crate::{CommunityId, EntryId, IdentityId, LogId, WireError};

/// Domain separation for heads statements (version 2: signer, device and
/// `prev` are signed; version 3: a hash of the list instead of the list;
/// version 4: `step` and `mail`).
pub const STATEMENT_CONTEXT: &str = "pooch/heads-statement/v4";
/// Domain separation for the hash of the list of heads.
pub const HEADS_LIST_CONTEXT: &str = "pooch/heads-list/v1";

/// The heads of one log.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LogHeads {
    /// The log.
    pub log: LogId,
    /// Its heads, sorted.
    pub heads: Vec<EntryId>,
}

/// A sequencer's signed summary of its heads for every log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadsStatement {
    /// The community.
    pub community: CommunityId,
    /// The signing identity (a server, or an admin acting as sequencer).
    pub signer: IdentityId,
    /// The signing device: a device of `signer`. The signature is by this
    /// key.
    pub device: PublicKey,
    /// Counts the statements of this chain, from 1.
    pub seq: u64,
    /// The ID of the statement right before this one ([`Self::follows`]).
    /// `None` only for the first one of a signer.
    pub prev: Option<Hash>,
    /// The ID of the last statement of this chain before this one that has
    /// another state of the membership log than its own `prev`, or starts
    /// the chain.
    pub step: Option<Hash>,
    /// What waited in the server's mailbox ([`crate::posted`]), or
    /// something random. Zero from anybody who has no mailbox.
    pub mail: Hash,
    /// The hash of `logs`, which the signature covers.
    pub list: Hash,
    /// The signature by `device`.
    pub sig: Signature,
    /// Heads per log, logs strictly ascending. Shared between statements
    /// that list the same: a community can have thousands of statements,
    /// each naming every log.
    pub logs: Vec<Arc<LogHeads>>,
}

/// Writes `[[log, [heads…]]…]`.
pub fn write_logs<L: Borrow<LogHeads>>(e: &mut Enc, logs: &[L]) {
    e.list(logs, |e, l| {
        let l: &LogHeads = l.borrow();
        e.array(2).hash(&l.log).hash_set(&l.heads);
    });
}

/// Reads `[[log, [heads…]]…]`, insisting on ascending logs and sorted heads.
pub fn read_logs(d: &mut Dec<'_>) -> Result<Vec<LogHeads>, WireError> {
    let logs = d.list(|d| {
        d.array_of(2)?;
        let log = d.hash()?;
        let mut heads = d.hash_set()?;
        heads.shrink_to_fit();
        Ok(LogHeads { log, heads })
    })?;
    if logs.windows(2).all(|w| w[0].log < w[1].log) {
        Ok(logs)
    } else {
        Err(WireError::UnsortedSet)
    }
}

/// Sorts and deduplicates heads and logs (one entry per log).
fn normalise(mut logs: Vec<LogHeads>) -> Vec<Arc<LogHeads>> {
    for l in &mut logs {
        l.heads.sort();
        l.heads.dedup();
    }
    logs.sort();
    logs.dedup_by(|a, b| a.log == b.log);
    logs.into_iter().map(Arc::new).collect()
}

/// The hash that a statement's signature covers for its list of heads.
fn list_hash(logs: &[Arc<LogHeads>]) -> Hash {
    let mut e = Enc::new();
    e.array(2).str(HEADS_LIST_CONTEXT);
    write_logs(&mut e, logs);
    hash_blake3(&e.into_bytes())
}

/// About how many bytes `logs` takes in an encoding.
fn written(logs: &[Arc<LogHeads>]) -> usize {
    logs.iter().map(|l| 40 + 34 * l.heads.len()).sum()
}

/// The heads that `logs` names for `log`.
fn find<'a>(logs: &'a [Arc<LogHeads>], log: &LogId) -> Option<&'a Arc<LogHeads>> {
    let at = logs.binary_search_by(|l| l.log.cmp(log)).ok()?;
    logs.get(at)
}

impl HeadsStatement {
    fn signing_bytes(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(9).str(STATEMENT_CONTEXT);
        self.write_signed(&mut e);
        e.into_bytes()
    }

    fn write_signed(&self, e: &mut Enc) {
        e.hash(&self.community)
            .hash(&self.signer)
            .key(&self.device)
            .u64(self.seq)
            .opt(&self.prev, |e, p| {
                e.hash(p);
            })
            .opt(&self.step, |e, s| {
                e.hash(s);
            })
            .hash(&self.mail)
            .hash(&self.list);
    }

    /// Whether it lists just these heads, in whatever order.
    pub fn lists(&self, logs: Vec<LogHeads>) -> bool {
        self.logs == normalise(logs)
    }

    /// [`HeadsStatement::sign_with_mail`] of a chain that has no mailbox
    /// and names no `step`.
    pub fn sign(
        key: &SigningKey,
        community: CommunityId,
        signer: IdentityId,
        seq: u64,
        prev: Option<Hash>,
        logs: Vec<LogHeads>,
    ) -> HeadsStatement {
        let at = (seq, prev, None);
        Self::sign_with_mail(key, community, signer, at, Hash::ZERO, logs)
    }

    /// Signs a statement with `key` as a device of `signer`. `at` is its
    /// place in the chain: `seq`, `prev` and `step`. `logs` is sorted and
    /// deduplicated first.
    pub fn sign_with_mail(
        key: &SigningKey,
        community: CommunityId,
        signer: IdentityId,
        (seq, prev, step): (u64, Option<Hash>, Option<Hash>),
        mail: Hash,
        logs: Vec<LogHeads>,
    ) -> HeadsStatement {
        let logs = normalise(logs);
        let mut s = HeadsStatement {
            community,
            signer,
            device: key.public(),
            seq,
            prev,
            step,
            mail,
            list: list_hash(&logs),
            sig: Signature([0; 64]),
            logs,
        };
        s.sig = key.sign(&s.signing_bytes());
        s
    }

    /// True if the signature verifies against `device`, and the list is the
    /// one that was signed.
    pub fn verify(&self) -> bool {
        self.signature_ok() && list_hash(&self.logs) == self.list
    }

    fn signature_ok(&self) -> bool {
        self.device
            .verify(SigAlg::Ed25519, &self.signing_bytes(), &self.sig)
            .is_ok()
    }

    /// Whether this one comes right after `before`, which is its `prev`: the
    /// next number of the same device, or number 1 of another device of the
    /// same signer.
    pub fn follows(&self, before: &HeadsStatement) -> bool {
        self.signer == before.signer
            && if self.device == before.device {
                before.seq.checked_add(1) == Some(self.seq)
            } else {
                self.seq == 1
            }
    }

    /// The chain this statement belongs to: `(signer, device)`.
    pub fn chain(&self) -> (IdentityId, PublicKey) {
        (self.signer, self.device)
    }

    /// The heads listed for `log` (empty if the log is not listed).
    pub fn heads_of(&self, log: &LogId) -> &[EntryId] {
        find(&self.logs, log).map_or(&[], |l| l.heads.as_slice())
    }

    /// About how many bytes its list takes, sent whole.
    pub fn list_bytes(&self) -> usize {
        written(&self.logs)
    }

    /// A content hash identifying this statement: BLAKE3 of everything but
    /// the list, of which it holds the hash.
    pub fn id(&self) -> Hash {
        let mut e = Enc::new();
        self.write_head(&mut e);
        hash_blake3(&e.into_bytes())
    }

    fn write_head(&self, e: &mut Enc) {
        e.array(9);
        self.write_signed(e);
        e.bytes(&self.sig.0);
    }

    /// Everything but the list.
    fn read_head(d: &mut Dec<'_>) -> Result<HeadsStatement, WireError> {
        d.array_of(9)?;
        Ok(HeadsStatement {
            community: d.hash()?,
            signer: d.hash()?,
            device: d.key()?,
            seq: d.u64()?,
            prev: d.opt(|d| d.hash())?,
            step: d.opt(|d| d.hash())?,
            mail: d.hash()?,
            list: d.hash()?,
            sig: <[u8; 64]>::try_from(d.bytes()?)
                .map(Signature)
                .map_err(|_| WireError::Shape("signature must be 64 bytes".into()))?,
            logs: Vec::new(),
        })
    }

    /// Uses the lists of `other` where they are the same, so that they are
    /// in memory once.
    pub fn share_with(&mut self, other: &HeadsStatement) {
        for l in &mut self.logs {
            if let Some(same) = find(&other.logs, &l.log).filter(|o| *o == l) {
                *l = same.clone();
            }
        }
    }

    /// The canonical encoding, with the whole list.
    pub fn encode(&self) -> Vec<u8> {
        StatementDelta::new(self, None).encode()
    }

    /// Decodes a statement with its whole list; only the canonical encoding
    /// is accepted. Nothing is **checked**: call [`HeadsStatement::verify`].
    pub fn decode(bytes: &[u8]) -> Result<HeadsStatement, WireError> {
        let d = StatementDelta::decode(bytes)?;
        match d.base {
            None => Ok(d.statement),
            Some(_) => Err(WireError::Shape("not a whole statement".into())),
        }
    }
}

/// A statement as it is sent and stored: its list names only the logs whose
/// heads differ from those in `base`, an earlier statement that whoever
/// reads it holds. Consecutive statements differ in one or two logs, however
/// many there are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementDelta {
    base: Option<Hash>,
    /// `logs` holds only what differs.
    statement: HeadsStatement,
}

impl StatementDelta {
    /// `s` as what differs from `base`. Without one, and when `base` lists
    /// a log that `s` doesn't (no honest signer does that), the whole list.
    pub fn new(s: &HeadsStatement, base: Option<&HeadsStatement>) -> StatementDelta {
        let mut statement = s.clone();
        let base = base.filter(|b| b.logs.iter().all(|l| find(&s.logs, &l.log).is_some()));
        if let Some(b) = base {
            statement
                .logs
                .retain(|l| find(&b.logs, &l.log).is_none_or(|old| old != l));
        }
        StatementDelta {
            base: base.map(HeadsStatement::id),
            statement,
        }
    }

    /// The ID of the statement.
    pub fn id(&self) -> Hash {
        self.statement.id()
    }

    /// The statement that has to be known to read this one.
    pub fn base(&self) -> Option<Hash> {
        self.base
    }

    /// Who signed it.
    pub fn signer(&self) -> IdentityId {
        self.statement.signer
    }

    /// About how many bytes the list takes that it is sent and stored with.
    pub fn list_bytes(&self) -> usize {
        written(&self.statement.logs)
    }

    /// Its place in its chain.
    pub fn seq(&self) -> u64 {
        self.statement.seq
    }

    /// Whether it was signed by its device, for `community`. That says
    /// nothing about the list: [`StatementDelta::on`] does.
    pub fn signed_for(&self, community: &CommunityId) -> bool {
        self.statement.community == *community && self.statement.signature_ok()
    }

    /// The whole statement, given the one it builds on. `None` unless the
    /// list that comes out is the one that was signed.
    pub fn on(self, base: Option<&HeadsStatement>) -> Option<HeadsStatement> {
        let mut s = self.statement;
        if self.base != base.map(HeadsStatement::id) {
            return None;
        }
        if let Some(b) = base {
            let new = std::mem::take(&mut s.logs);
            let same = |l: &&Arc<LogHeads>| find(&new, &l.log).is_none();
            s.logs = b.logs.iter().filter(same).cloned().collect();
            s.logs.extend(new);
            s.logs.sort_by_key(|l| l.log);
            s.logs.shrink_to_fit();
        }
        (list_hash(&s.logs) == s.list).then_some(s)
    }

    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        self.write(&mut e);
        e.into_bytes()
    }

    /// Decodes; only the canonical encoding is accepted. Nothing is
    /// checked.
    pub fn decode(bytes: &[u8]) -> Result<StatementDelta, WireError> {
        decode_canonical(bytes, StatementDelta::read, StatementDelta::encode)
    }

    /// Writes it into a larger message.
    pub fn write(&self, e: &mut Enc) {
        e.array(3);
        self.statement.write_head(e);
        e.opt(&self.base, |e, b| {
            e.hash(b);
        });
        write_logs(e, &self.statement.logs);
    }

    /// Reads it from a larger message.
    pub fn read(d: &mut Dec<'_>) -> Result<StatementDelta, WireError> {
        d.array_of(3)?;
        let mut statement = HeadsStatement::read_head(d)?;
        let base = d.opt(|d| d.hash())?;
        statement.logs = read_logs(d)?.into_iter().map(Arc::new).collect();
        Ok(StatementDelta { base, statement })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    fn heads(log: u8, heads: &[u8]) -> LogHeads {
        LogHeads {
            log: h(log),
            heads: heads.iter().map(|n| h(*n)).collect(),
        }
    }

    fn of(seq: u64, prev: Option<Hash>, logs: Vec<LogHeads>) -> HeadsStatement {
        let key = SigningKey::from_seed([9; 32]);
        HeadsStatement::sign(&key, h(1), h(8), seq, prev, logs)
    }

    fn statement(seq: u64, prev: Option<Hash>) -> HeadsStatement {
        of(seq, prev, vec![heads(5, &[7, 6, 7]), heads(2, &[3])])
    }

    #[test]
    fn signs_verifies_and_round_trips() {
        let s = statement(3, Some(h(4)));
        assert!(s.verify());
        assert_eq!(s.device, SigningKey::from_seed([9; 32]).public());
        assert_eq!(s.chain(), (h(8), s.device));
        assert_eq!(HeadsStatement::decode(&s.encode()), Ok(s.clone()));
        assert_eq!(s.logs[0].log, h(2));
        assert_eq!(s.heads_of(&h(5)), &[h(6), h(7)]);
        assert!(s.heads_of(&h(99)).is_empty());
        let first = statement(1, None);
        assert!(first.verify());
        assert_eq!(HeadsStatement::decode(&first.encode()), Ok(first));
    }

    #[test]
    fn every_signed_field_is_covered() {
        let s = statement(3, Some(h(4)));
        let changes: [fn(&mut HeadsStatement); 10] = [
            |t| t.community = h(9),
            |t| t.step = Some(h(9)),
            |t| t.mail = h(9),
            |t| t.seq = 4,
            |t| t.prev = None,
            |t| t.signer = h(9),
            |t| t.device = SigningKey::from_seed([8; 32]).public(),
            |t| t.list = h(9),
            |t| drop(t.logs.pop()),
            |t| t.logs[0] = Arc::new(heads(2, &[4])),
        ];
        for (n, change) in changes.iter().enumerate() {
            let mut t = s.clone();
            change(&mut t);
            assert!(!t.verify(), "{n}");
        }
        // A list with a hash that fits it isn't enough.
        let mut t = s.clone();
        t.logs.pop();
        t.list = list_hash(&t.logs);
        assert!(!t.verify());
        assert_ne!(t.id(), s.id());
    }

    #[test]
    fn non_canonical_is_refused() {
        let s = statement(3, None);
        let mut bytes = s.encode();
        bytes.push(0);
        assert!(HeadsStatement::decode(&bytes).is_err());
        // Unsorted logs.
        let mut bad = s.clone();
        bad.logs.reverse();
        assert_eq!(
            HeadsStatement::decode(&bad.encode()),
            Err(WireError::UnsortedSet)
        );
    }

    #[test]
    fn a_delta_holds_what_differs_and_gives_the_statement_back() {
        let logs = || (10..200).map(|n| heads(n, &[n])).collect::<Vec<_>>();
        let a = of(1, None, logs());
        let mut next = logs();
        next[7].heads = vec![h(1), h(2)];
        next.push(heads(3, &[4]));
        let b = of(2, Some(a.id()), next);
        let bytes = StatementDelta::new(&b, Some(&a)).encode();
        assert!(bytes.len() < 600, "{} bytes", bytes.len());
        assert!(b.encode().len() > 12_000);
        let d = StatementDelta::decode(&bytes).unwrap();
        assert_eq!((d.id(), d.base(), d.seq()), (b.id(), Some(a.id()), 2));
        assert!(d.signed_for(&h(1)) && !d.signed_for(&h(2)));
        let again = d.clone().on(Some(&a)).unwrap();
        assert_eq!(again, b);
        // What is the same is kept once.
        assert!(Arc::ptr_eq(&again.logs[1], &a.logs[0]));
        // Without the base, or on another one, there is no statement.
        assert_eq!(d.clone().on(None), None);
        assert_eq!(d.on(Some(&b)), None);
        assert!(HeadsStatement::decode(&bytes).is_err());
    }

    /// A delta can't say that a log is gone. No honest signer needs that.
    #[test]
    fn a_statement_that_drops_a_log_is_sent_whole() {
        let a = of(1, None, vec![heads(2, &[3]), heads(5, &[6])]);
        let b = of(2, Some(a.id()), vec![heads(2, &[4])]);
        let d = StatementDelta::new(&b, Some(&a));
        assert_eq!(d.base(), None);
        assert_eq!(d.on(None), Some(b));
    }

    /// Whoever passes it on can't change what it lists.
    #[test]
    fn a_changed_list_is_noticed() {
        let a = statement(1, None);
        let b = of(2, Some(a.id()), vec![heads(5, &[7]), heads(2, &[3])]);
        let mut d = StatementDelta::new(&b, Some(&a));
        d.statement.logs[0] = Arc::new(heads(5, &[6]));
        assert!(d.signed_for(&h(1)));
        assert_eq!(d.on(Some(&a)), None);
    }
}

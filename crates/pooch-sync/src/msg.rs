//! Sync messages and their deterministic CBOR encoding.
//!
//! Every message is a CBOR array that starts with the sync protocol version
//! and a message tag, then fixed-order fields, following the `pooch-wire`
//! conventions (definite lengths, shortest integers, sorted hash sets). The
//! decoder re-encodes and compares, so only the canonical encoding of a
//! message is accepted.
//!
//! | tag | message      | fields after `[v, tag`                                   |
//! |-----|--------------|-----------------------------------------------------------|
//! | 0   | `Hello`      | `community, role, direct`                                 |
//! | 1   | `Heads`      | `[[log, [head…]]…]` (logs strictly ascending)             |
//! | 2   | `Want`       | `req, [id…], [have…], max_entries`                        |
//! | 3   | `Entries`    | `req, [entry bytes…]`                                     |
//! | 4   | `Done`       | `req, sent, [not_found…]`                                 |
//! | 5   | `Statement`  | `delta` (see [`StatementDelta`])                          |
//! | 6   | `ForkProof`  | `kind, earlier, later, log / null, head / null`           |
//! | 7   | `StatementIds` | `[id…]`: statements the sender keeps (spike 8)          |
//! | 8   | `WantStatements` | `[id…]`: statements asked for (spike 8)               |
//! | 9   | `Part`       | `of, at, count, bytes`: part of a 5 or 6 (`crate::parts`) |
//! | 10  | `Summary`    | `heads, statements`: a hash over all of the sender's 1, and one over its 7 |
//!
//! A message always fits one frame: senders split long lists across several
//! messages, and the decoder refuses lists longer than the limits below even
//! if they would fit. Statements and proofs can't be split like that, so
//! they come in parts if they are too long.
//!
//! Spike 8 moved [`HeadsStatement`] to `pooch-wire` (the store keeps them
//! for anchoring) and added its signer and chain link (version 2). Since
//! version 3 a statement says only what differs from an earlier one, and
//! `Summary` stands for the lists in the regular rounds.

use core::fmt;

use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::statement::{read_logs, write_logs};
use pooch_wire::{CommunityId, EntryId, Hash, LogId, WireError};

pub use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};

/// The sync protocol version this build speaks.
pub const SYNC_VERSION: u64 = 3;

/// Most IDs in one `Want`, `Done`, `StatementIds` or `WantStatements`, or
/// in a `Want`'s `have` list.
pub const MAX_IDS: usize = 512;

/// A node's role, as claimed in `Hello`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// A human member's device.
    Member,
    /// The community server.
    Server,
    /// An agent's daemon.
    Agent,
}

impl Role {
    fn code(self) -> u64 {
        match self {
            Role::Member => 0,
            Role::Server => 1,
            Role::Agent => 2,
        }
    }

    fn from_code(c: u64) -> Result<Role, MsgError> {
        match c {
            0 => Ok(Role::Member),
            1 => Ok(Role::Server),
            2 => Ok(Role::Agent),
            other => Err(MsgError::Shape(format!("unknown role {other}"))),
        }
    }
}

/// What kind of inconsistency a [`ForkProof`] shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForkKind {
    /// Two different statements with the same `seq`.
    SameSeq,
    /// `head` was in `log` at the earlier statement but is not in the
    /// causal past of that log's heads in the later one: the server showed
    /// a view that dropped something it had already shown.
    Rollback {
        /// The log.
        log: LogId,
        /// The head that disappeared.
        head: EntryId,
    },
}

/// Evidence that the server showed inconsistent views. Both statements
/// carry the server's signature, so no one has to trust the reporter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkProof {
    /// The statement with the lower `seq` (for `SameSeq`, the lower ID).
    pub earlier: HeadsStatement,
    /// The other statement.
    pub later: HeadsStatement,
    /// What is wrong.
    pub kind: ForkKind,
}

/// A sync message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// First message on every connection.
    Hello {
        /// The community this node syncs.
        community: CommunityId,
        /// The sender's role.
        role: Role,
        /// The sender chose Direct mode (may sync peer to peer).
        direct: bool,
    },
    /// Some or all of the sender's log heads.
    Heads(Vec<LogHeads>),
    /// Request for entries by ID.
    Want {
        /// Request ID, echoed in the answer.
        req: u64,
        /// The entries wanted.
        ids: Vec<EntryId>,
        /// Heads the requester already has; the responder may send
        /// ancestors of `ids` that are not in their causal past.
        have: Vec<EntryId>,
        /// Most entries to send back.
        max_entries: u32,
    },
    /// Entries answering a `Want`, dependencies first.
    Entries {
        /// The request.
        req: u64,
        /// Encoded entries.
        entries: Vec<Vec<u8>>,
    },
    /// End of the answer to a `Want`.
    Done {
        /// The request.
        req: u64,
        /// How many entries were sent.
        sent: u32,
        /// Requested IDs the responder does not have.
        not_found: Vec<EntryId>,
    },
    /// A heads statement (from its signer or gossiped), as what differs
    /// from one that the other side has or whole.
    Statement(Box<StatementDelta>),
    /// A fork proof, gossiped to everyone.
    ForkProof(Box<ForkProof>),
    /// Spike 8: IDs of statements the sender keeps durably (anchoring).
    StatementIds(Vec<Hash>),
    /// Spike 8: statements asked for by ID; answered with `Statement`s.
    WantStatements(Vec<Hash>),
    /// Part of a statement or a fork proof that doesn't fit one frame.
    Part {
        /// The hash of the whole message's encoding.
        of: Hash,
        /// Which part it is, from 0.
        at: u32,
        /// How many there are.
        count: u32,
        /// Its bytes.
        bytes: Vec<u8>,
    },
    /// What the sender has, in short ([`summary`]). Whoever has something
    /// else answers with its lists.
    Summary {
        /// Over the heads of all its logs.
        heads: Hash,
        /// Over the IDs of the statements it keeps.
        statements: Hash,
    },
}

/// The two hashes of a [`Message::Summary`]. `logs` and `ids` are sorted.
pub fn summary(logs: &[LogHeads], ids: &[Hash]) -> [Hash; 2] {
    let mut e = Enc::new();
    e.str("pooch summary heads").array(logs.len() as u64);
    for l in logs {
        e.hash(&l.log).hash_set(&l.heads);
    }
    let heads = pooch_crypto::hash_blake3(&e.into_bytes());
    let mut e = Enc::new();
    e.str("pooch summary statements").hash_set(ids);
    [heads, pooch_crypto::hash_blake3(&e.into_bytes())]
}

/// Why a frame did not decode as a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MsgError {
    /// A sync version this build does not speak.
    Version(u64),
    /// Malformed or non-canonical CBOR.
    Wire(WireError),
    /// Well-formed but wrong structure or over a limit.
    Shape(String),
}

impl fmt::Display for MsgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MsgError::Version(v) => write!(f, "unsupported sync version {v}"),
            MsgError::Wire(e) => write!(f, "{e}"),
            MsgError::Shape(m) => write!(f, "bad message: {m}"),
        }
    }
}

impl std::error::Error for MsgError {}

impl From<WireError> for MsgError {
    fn from(e: WireError) -> Self {
        MsgError::Wire(e)
    }
}

/// Carries a [`MsgError`] through the `WireError`-typed codec closures.
fn shape(m: impl Into<String>) -> WireError {
    WireError::Shape(m.into())
}

fn read_ids(d: &mut Dec<'_>, what: &str) -> Result<Vec<EntryId>, WireError> {
    let ids = d.hash_set()?;
    if ids.len() > MAX_IDS {
        return Err(shape(format!("{what}: {} IDs, limit {MAX_IDS}", ids.len())));
    }
    Ok(ids)
}

/// True if `s` is signed by the device `key` and verifies (the spike 2
/// check for the server's statements).
pub fn signed_by(s: &HeadsStatement, key: &pooch_crypto::PublicKey) -> bool {
    s.device == *key && s.verify()
}

impl Message {
    /// What kind of message it is, for a log line.
    pub fn name(&self) -> &'static str {
        match self {
            Message::Hello { .. } => "sync Hello",
            Message::Heads(_) => "sync Heads",
            Message::Want { .. } => "sync Want",
            Message::Entries { .. } => "sync Entries",
            Message::Done { .. } => "sync Done",
            Message::Statement(_) => "sync Statement",
            Message::ForkProof(_) => "sync ForkProof",
            Message::StatementIds(_) => "sync StatementIds",
            Message::WantStatements(_) => "sync WantStatements",
            Message::Part { .. } => "sync Part",
            Message::Summary { .. } => "sync Summary",
        }
    }

    /// The canonical encoding.
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        match self {
            Message::Hello {
                community,
                role,
                direct,
            } => {
                e.array(5).u64(SYNC_VERSION).u64(0);
                e.hash(community).u64(role.code()).bool(*direct);
            }
            Message::Heads(logs) => {
                e.array(3).u64(SYNC_VERSION).u64(1);
                write_logs(&mut e, logs);
            }
            Message::Want {
                req,
                ids,
                have,
                max_entries,
            } => {
                e.array(6).u64(SYNC_VERSION).u64(2).u64(*req);
                e.hash_set(ids).hash_set(have).u64(u64::from(*max_entries));
            }
            Message::Entries { req, entries } => {
                e.array(4).u64(SYNC_VERSION).u64(3).u64(*req);
                e.list(entries, |e, b| {
                    e.bytes(b);
                });
            }
            Message::Done {
                req,
                sent,
                not_found,
            } => {
                e.array(5).u64(SYNC_VERSION).u64(4).u64(*req);
                e.u64(u64::from(*sent)).hash_set(not_found);
            }
            Message::Statement(d) => {
                e.array(3).u64(SYNC_VERSION).u64(5);
                d.write(&mut e);
            }
            Message::ForkProof(p) => {
                e.array(7).u64(SYNC_VERSION).u64(6);
                let kind = u64::from(matches!(p.kind, ForkKind::Rollback { .. }));
                e.u64(kind);
                StatementDelta::new(&p.earlier, None).write(&mut e);
                StatementDelta::new(&p.later, None).write(&mut e);
                match &p.kind {
                    ForkKind::SameSeq => e.null().null(),
                    ForkKind::Rollback { log, head } => e.hash(log).hash(head),
                };
            }
            Message::Part {
                of,
                at,
                count,
                bytes,
            } => {
                e.array(6).u64(SYNC_VERSION).u64(9).hash(of);
                e.u64(u64::from(*at)).u64(u64::from(*count)).bytes(bytes);
            }
            Message::StatementIds(ids) => {
                e.array(3).u64(SYNC_VERSION).u64(7).hash_set(ids);
            }
            Message::WantStatements(ids) => {
                e.array(3).u64(SYNC_VERSION).u64(8).hash_set(ids);
            }
            Message::Summary { heads, statements } => {
                e.array(4).u64(SYNC_VERSION).u64(10);
                e.hash(heads).hash(statements);
            }
        }
        e.into_bytes()
    }

    /// Decodes a frame. Only the canonical encoding is accepted.
    pub fn decode(bytes: &[u8]) -> Result<Message, MsgError> {
        // Look at the version first, so a newer peer gets a clear error.
        let mut peek = Dec::new(bytes);
        peek.array_any()?;
        let v = peek.u64()?;
        if v != SYNC_VERSION {
            return Err(MsgError::Version(v));
        }
        Ok(decode_canonical(bytes, Self::read, Message::encode)?)
    }

    fn read(d: &mut Dec<'_>) -> Result<Message, WireError> {
        let len = d.array_any()?;
        let _v = d.u64()?;
        let tag = d.u64()?;
        let want_len = match tag {
            0 => 5,
            1 => 3,
            2 => 6,
            3 => 4,
            4 => 5,
            5 => 3,
            6 => 7,
            7 | 8 => 3,
            9 => 6,
            10 => 4,
            other => return Err(shape(format!("unknown message tag {other}"))),
        };
        if len != want_len {
            return Err(shape(format!("message {tag} must have {want_len} items")));
        }
        Ok(match tag {
            0 => {
                let community = d.hash()?;
                let role = Role::from_code(d.u64()?).map_err(|e| shape(e.to_string()))?;
                let direct = d.bool()?;
                Message::Hello {
                    community,
                    role,
                    direct,
                }
            }
            1 => Message::Heads(read_logs(d)?),
            2 => {
                let req = d.u64()?;
                let ids = read_ids(d, "want")?;
                let have = read_ids(d, "have")?;
                let max_entries = d.u32()?;
                Message::Want {
                    req,
                    ids,
                    have,
                    max_entries,
                }
            }
            3 => {
                let req = d.u64()?;
                let entries = d.list(|d| Ok(d.bytes()?.to_vec()))?;
                Message::Entries { req, entries }
            }
            4 => {
                let req = d.u64()?;
                let sent = d.u32()?;
                let not_found = read_ids(d, "not_found")?;
                Message::Done {
                    req,
                    sent,
                    not_found,
                }
            }
            5 => Message::Statement(Box::new(StatementDelta::read(d)?)),
            7 => Message::StatementIds(read_ids(d, "statement ids")?),
            8 => Message::WantStatements(read_ids(d, "wanted statements")?),
            9 => Message::Part {
                of: d.hash()?,
                at: d.u32()?,
                count: d.u32()?,
                bytes: d.bytes()?.to_vec(),
            },
            10 => Message::Summary {
                heads: d.hash()?,
                statements: d.hash()?,
            },
            _ => {
                let whole = |d: &mut Dec<'_>| {
                    let s = StatementDelta::read(d)?.on(None);
                    s.ok_or_else(|| shape("a proof needs whole statements"))
                };
                let kind = d.u64()?;
                let earlier = whole(d)?;
                let later = whole(d)?;
                let kind = match kind {
                    0 => {
                        d.opt(|d| d.hash())?
                            .map_or(Ok(()), |_| Err(shape("same-seq proof has a log")))?;
                        d.opt(|d| d.hash())?
                            .map_or(Ok(()), |_| Err(shape("same-seq proof has a head")))?;
                        ForkKind::SameSeq
                    }
                    1 => ForkKind::Rollback {
                        log: d.hash()?,
                        head: d.hash()?,
                    },
                    other => return Err(shape(format!("unknown fork kind {other}"))),
                };
                Message::ForkProof(Box::new(ForkProof {
                    earlier,
                    later,
                    kind,
                }))
            }
        })
    }
}

/// Bytes an `Entries` message adds around its entries: array header,
/// version, tag, request ID and list header, rounded up.
pub const ENTRIES_OVERHEAD: usize = 24;

/// Bytes each entry adds to an `Entries` message on top of its length (the
/// byte-string header).
pub const PER_ENTRY_OVERHEAD: usize = 5;

/// The largest entry that can be synced in a frame of `max_frame` bytes.
pub fn max_entry_bytes(max_frame: usize) -> usize {
    max_frame.saturating_sub(ENTRIES_OVERHEAD + PER_ENTRY_OVERHEAD)
}

/// Bytes a `Heads` message adds around its logs, rounded up.
pub const HEADS_OVERHEAD: usize = 16;

/// Encoded size of one `[log, [heads…]]` item with `n` heads, rounded up.
pub fn log_heads_size(n: usize) -> usize {
    // array(2) header + log hash (34) + array header (≤ 5) + 34 per head.
    1 + 34 + 5 + 34 * n
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_crypto::SigningKey;

    fn h(n: u8) -> Hash {
        Hash([n; 32])
    }

    fn statement(seq: u64) -> HeadsStatement {
        HeadsStatement::sign(
            &SigningKey::from_seed([9; 32]),
            h(1),
            h(10),
            seq,
            (seq > 1).then(|| h(11)),
            vec![
                LogHeads {
                    log: h(5),
                    heads: vec![h(7), h(6)],
                },
                LogHeads {
                    log: h(2),
                    heads: vec![h(3)],
                },
            ],
        )
    }

    fn all_messages() -> Vec<Message> {
        vec![
            Message::Hello {
                community: h(1),
                role: Role::Agent,
                direct: true,
            },
            Message::Heads(vec![
                LogHeads {
                    log: h(1),
                    heads: vec![h(2), h(3)],
                },
                LogHeads {
                    log: h(4),
                    heads: vec![],
                },
            ]),
            Message::Want {
                req: 300,
                ids: vec![h(1), h(9)],
                have: vec![h(4)],
                max_entries: 256,
            },
            Message::Entries {
                req: 7,
                entries: vec![vec![1, 2, 3], vec![]],
            },
            Message::Done {
                req: 7,
                sent: 2,
                not_found: vec![h(8)],
            },
            Message::Statement(Box::new(StatementDelta::new(&statement(3), None))),
            Message::Statement(Box::new(StatementDelta::new(
                &statement(4),
                Some(&statement(3)),
            ))),
            Message::Part {
                of: h(3),
                at: 1,
                count: 3,
                bytes: vec![1, 2],
            },
            Message::ForkProof(Box::new(ForkProof {
                earlier: statement(3),
                later: statement(4),
                kind: ForkKind::SameSeq,
            })),
            Message::ForkProof(Box::new(ForkProof {
                earlier: statement(3),
                later: statement(4),
                kind: ForkKind::Rollback {
                    log: h(5),
                    head: h(6),
                },
            })),
            Message::StatementIds(vec![h(2), h(3)]),
            Message::WantStatements(vec![h(4)]),
        ]
    }

    /// Spike 8: the new messages' bytes, pinned (`[3, 7, [h(2)]]` and
    /// `[3, 8, []]`).
    #[test]
    fn statement_id_messages_are_pinned() {
        let mut want = vec![0x83, 0x03, 0x07, 0x81, 0x58, 0x20];
        want.extend([2u8; 32]);
        assert_eq!(Message::StatementIds(vec![h(2)]).encode(), want);
        assert_eq!(
            Message::WantStatements(vec![]).encode(),
            vec![0x83, 0x03, 0x08, 0x80]
        );
    }

    #[test]
    fn every_message_round_trips() {
        for m in all_messages() {
            let bytes = m.encode();
            assert_eq!(Message::decode(&bytes), Ok(m.clone()), "{m:?}");
        }
    }

    #[test]
    fn statements_sign_and_verify() {
        let s = statement(1);
        let key = SigningKey::from_seed([9; 32]).public();
        assert!(signed_by(&s, &key));
        assert!(!signed_by(&s, &SigningKey::from_seed([8; 32]).public()));
        let mut forged = s.clone();
        forged.seq = 2;
        assert!(!signed_by(&forged, &key));
        // Logs are sorted on signing.
        assert_eq!(s.logs[0].log, h(2));
        assert_eq!(s.heads_of(&h(5)), &[h(6), h(7)]);
        assert!(s.heads_of(&h(99)).is_empty());
    }

    #[test]
    fn version_is_checked_first() {
        let mut bytes = Message::Heads(vec![]).encode();
        bytes[1] = 1; // version 2 -> 1 (spike 2's)
        assert_eq!(Message::decode(&bytes), Err(MsgError::Version(1)));
    }

    #[test]
    fn non_canonical_and_garbage_are_rejected() {
        // Unsorted heads.
        let mut e = Enc::new();
        e.array(3)
            .u64(SYNC_VERSION)
            .u64(1)
            .array(1)
            .array(2)
            .hash(&h(1));
        e.array(2).hash(&h(3)).hash(&h(2));
        assert!(Message::decode(&e.into_bytes()).is_err());
        // Trailing bytes.
        let mut bytes = Message::Heads(vec![]).encode();
        bytes.push(0);
        assert!(Message::decode(&bytes).is_err());
        // Random junk never panics.
        for seed in 0..500u32 {
            let junk: Vec<u8> = (0..(seed % 64))
                .map(|i| (seed.wrapping_mul(31).wrapping_add(i * 7) % 256) as u8)
                .collect();
            let _ = Message::decode(&junk);
        }
    }

    #[test]
    fn over_limit_id_lists_are_rejected() {
        let ids: Vec<Hash> = (0..=MAX_IDS as u32)
            .map(|i| {
                let mut b = [0u8; 32];
                b[..4].copy_from_slice(&i.to_be_bytes());
                Hash(b)
            })
            .collect();
        let m = Message::Want {
            req: 1,
            ids,
            have: vec![],
            max_entries: 1,
        };
        assert!(matches!(
            Message::decode(&m.encode()),
            Err(MsgError::Wire(WireError::Shape(_)))
        ));
    }

    #[test]
    fn size_estimates_are_upper_bounds() {
        let entries: Vec<Vec<u8>> = vec![vec![0; 20_000], vec![0; 100], vec![0; 23]];
        let m = Message::Entries {
            req: u64::MAX,
            entries: entries.clone(),
        };
        let est = ENTRIES_OVERHEAD
            + entries
                .iter()
                .map(|e| e.len() + PER_ENTRY_OVERHEAD)
                .sum::<usize>();
        assert!(m.encode().len() <= est);

        let logs: Vec<LogHeads> = (0..10u8)
            .map(|i| LogHeads {
                log: h(i),
                heads: (0..i).map(|j| h(100 + j)).collect(),
            })
            .collect();
        let est = HEADS_OVERHEAD
            + logs
                .iter()
                .map(|l| log_heads_size(l.heads.len()))
                .sum::<usize>();
        assert!(Message::Heads(logs).encode().len() <= est);
    }
}

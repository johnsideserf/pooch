//! The host's side of invites: which ones exist, how often each was used,
//! and the plain-language refusals (protocol-outline §2: "expired, used
//! and forged invites are refused in plain language").
//!
//! Invites are **server-local** in spike 3: the host keeps an
//! [`InviteBook`] next to its store and no `invite_create` entry is
//! signed. The book stores each invite's *proof key*, never the secret,
//! so a stolen book does not let anyone hand out working links (it still
//! lets the thief answer join challenges for open invites, so the file is
//! owner-only).
//!
//! A forged link (an invite ID the host never issued) and a wrong proof
//! get the **same** refusal, so the host does not reveal which invite IDs
//! exist.

use core::fmt;

use pooch_crypto::Mac;
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{EntryId, Hash, IdentityId, WireError};

use crate::{InviteId, InviteSecret, JoinTranscript, describe_past, verify_join_proof};

/// One invite the host issued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteRecord {
    /// The invite ID (derived from the secret).
    pub id: InviteId,
    /// The proof key (derived from the secret).
    pub proof_key: [u8; 32],
    /// When it was made, Unix seconds.
    pub created_at: u64,
    /// When it stops working, Unix seconds.
    pub expires_at: u64,
    /// Uses allowed; `None` = unlimited until expiry.
    pub max_uses: Option<u32>,
    /// Identities that joined with it, in order (a rejoin by the same
    /// identity does not count twice).
    pub used_by: Vec<IdentityId>,
    /// Withdrawn by the host.
    pub revoked: bool,
    /// Spike 10: the membership heads the host knew when it made the
    /// invite. Someone whose removal is not among them (or their past) was
    /// removed after the invite was made, and it no longer lets them in.
    /// Empty for an invite from before spike 10: it counts as made before
    /// any removal.
    pub made_at: Vec<EntryId>,
}

/// Why the host refused a join. [`fmt::Display`] is what the joiner sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Not an invite this community issued, or the proof was wrong.
    NotValid,
    /// Past its expiry.
    Expired {
        /// When it expired, Unix seconds.
        at: u64,
    },
    /// Every use is taken.
    UsedUp {
        /// How many uses it had.
        uses: u32,
    },
    /// The host withdrew it.
    Withdrawn,
    /// Spike 10: the joiner was removed after it was made.
    BeforeRemoval,
}

impl Refusal {
    /// A stable code (sent on the wire with the message).
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotValid => "invite.not_valid",
            Refusal::Expired { .. } => "invite.expired",
            Refusal::UsedUp { .. } => "invite.used_up",
            Refusal::Withdrawn => "invite.withdrawn",
            Refusal::BeforeRemoval => "invite.before_removal",
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NotValid => f.write_str(
                "The community didn't accept this invite: it isn't one they made, or it was changed. Ask for a new link.",
            ),
            Refusal::Expired { at } => write!(
                f,
                "This invite link expired {}. Ask whoever sent it for a new one.",
                describe_past(*at)
            ),
            Refusal::UsedUp { uses: 1 } => f.write_str(
                "This invite link was already used. Each link works once; ask for a new one.",
            ),
            Refusal::UsedUp { uses } => write!(
                f,
                "This invite link has been used all {uses} times it allows. Ask for a new one."
            ),
            Refusal::Withdrawn => f.write_str(
                "The community withdrew this invite link. Ask them for a new one.",
            ),
            Refusal::BeforeRemoval => f.write_str(
                "You were removed from this community after this invite link was made, so it no longer works for you. Ask for a new one.",
            ),
        }
    }
}

impl std::error::Error for Refusal {}

/// All invites a host issued.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InviteBook {
    /// The records, oldest first.
    pub records: Vec<InviteRecord>,
}

impl InviteBook {
    /// Files a new invite. `made_at`: the membership heads now.
    pub fn issue(
        &mut self,
        secret: &InviteSecret,
        now: u64,
        expires_at: u64,
        max_uses: Option<u32>,
        made_at: Vec<EntryId>,
    ) {
        self.records.push(InviteRecord {
            id: secret.id(),
            proof_key: secret.proof_key(),
            created_at: now,
            expires_at,
            max_uses,
            used_by: Vec::new(),
            revoked: false,
            made_at,
        });
    }

    /// Checks a join attempt without using up the invite. `identity` is
    /// the joiner's identity and `member` whether it is a member now, so a
    /// retry by someone who already joined with this invite is accepted
    /// even if it is now used up. Someone who joined with it and is **not**
    /// a member any more gets no such pass (spike 10).
    ///
    /// Returns the record: the caller still has to compare
    /// [`InviteRecord::made_at`] with the joiner's removals.
    pub fn check(
        &self,
        id: &InviteId,
        transcript: &JoinTranscript<'_>,
        proof: &Mac,
        identity: &IdentityId,
        member: bool,
        now: u64,
    ) -> Result<&InviteRecord, Refusal> {
        let r = self
            .records
            .iter()
            .find(|r| &r.id == id)
            .ok_or(Refusal::NotValid)?;
        if !verify_join_proof(&r.proof_key, transcript, proof) {
            return Err(Refusal::NotValid);
        }
        if member && r.used_by.contains(identity) {
            return Ok(r);
        }
        self.still_open(id, now)
    }

    /// The rest of [`InviteBook::check`], for somebody whose proof was good
    /// a moment ago: does the invite still let somebody in?
    pub fn still_open(&self, id: &InviteId, now: u64) -> Result<&InviteRecord, Refusal> {
        let r = self.records.iter().find(|r| &r.id == id);
        let r = r.ok_or(Refusal::NotValid)?;
        if r.revoked {
            return Err(Refusal::Withdrawn);
        }
        if now >= r.expires_at {
            return Err(Refusal::Expired { at: r.expires_at });
        }
        if let Some(max) = r.max_uses
            && r.used_by.len() >= max as usize
        {
            return Err(Refusal::UsedUp { uses: max });
        }
        Ok(r)
    }

    /// What was known when invite `id` was made.
    pub fn made_at(&self, id: &InviteId) -> Option<&[pooch_wire::EntryId]> {
        let r = self.records.iter().find(|r| &r.id == id)?;
        Some(&r.made_at)
    }

    /// Records that `identity` joined with invite `id` (after
    /// [`InviteBook::check`] passed). Returns whether the book changed.
    pub fn record_use(&mut self, id: &InviteId, identity: IdentityId) -> bool {
        match self.records.iter_mut().find(|r| &r.id == id) {
            Some(r) if !r.used_by.contains(&identity) => {
                r.used_by.push(identity);
                true
            }
            _ => false,
        }
    }

    /// Withdraws every invite that still works. Returns how many.
    pub fn revoke_all(&mut self, now: u64) -> usize {
        let mut n = 0;
        for r in &mut self.records {
            let open = !r.revoked
                && now < r.expires_at
                && r.max_uses.is_none_or(|m| r.used_by.len() < m as usize);
            if open {
                r.revoked = true;
                n += 1;
            }
        }
        n
    }

    /// Invites that still work at `now`.
    pub fn open(&self, now: u64) -> impl Iterator<Item = &InviteRecord> {
        self.records.iter().filter(move |r| {
            !r.revoked
                && now < r.expires_at
                && r.max_uses.is_none_or(|m| r.used_by.len() < m as usize)
        })
    }

    /// Canonical bytes, for the owner-only file.
    pub fn encode(&self) -> Vec<u8> {
        self.encode_as(2)
    }

    /// Version 2 (spike 10) adds `made_at`.
    fn encode_as(&self, version: u64) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(2).u64(version);
        e.list(&self.records, |e, r| {
            e.array(if version == 1 { 7 } else { 8 })
                .bytes(&r.id)
                .bytes(&r.proof_key)
                .u64(r.created_at)
                .u64(r.expires_at);
            e.opt(&r.max_uses, |e, m| {
                e.u64(u64::from(*m));
            });
            e.list(&r.used_by, |e, h| {
                e.hash(h);
            });
            e.bool(r.revoked);
            if version > 1 {
                e.list(&r.made_at, |e, h| {
                    e.hash(h);
                });
            }
        });
        e.into_bytes()
    }

    /// Reads what [`InviteBook::encode`] wrote, now or before spike 10.
    pub fn decode(bytes: &[u8]) -> Result<InviteBook, WireError> {
        let version = std::cell::Cell::new(2);
        decode_canonical(
            bytes,
            |d| {
                d.array_of(2)?;
                let v = d.u64()?;
                version.set(v);
                if !(1..=2).contains(&v) {
                    return Err(WireError::UnsupportedVersion(
                        u32::try_from(v).unwrap_or(u32::MAX),
                    ));
                }
                let records = d.list(|d: &mut Dec<'_>| {
                    d.array_of(if v == 1 { 7 } else { 8 })?;
                    let id = <[u8; 16]>::try_from(d.bytes()?)
                        .map_err(|_| WireError::Shape("invite id".into()))?;
                    let proof_key = <[u8; 32]>::try_from(d.bytes()?)
                        .map_err(|_| WireError::Shape("proof key".into()))?;
                    Ok(InviteRecord {
                        id,
                        proof_key,
                        created_at: d.u64()?,
                        expires_at: d.u64()?,
                        max_uses: d.opt(|d| d.u32())?,
                        used_by: d.list(|d| d.hash())?,
                        revoked: d.bool()?,
                        made_at: if v == 1 {
                            Vec::new()
                        } else {
                            d.list(|d| d.hash())?
                        },
                    })
                })?;
                Ok(InviteBook { records })
            },
            |b| b.encode_as(version.get()),
        )
    }
}

/// Convenience for tests and callers holding identities as hashes.
pub fn identity(h: [u8; 32]) -> IdentityId {
    Hash(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::join_proof;

    const NOW: u64 = 1_766_188_800;

    fn transcript<'a>() -> JoinTranscript<'a> {
        JoinTranscript {
            community: Hash([1; 32]),
            host_peer: [2; 32],
            joiner_peer: [3; 32],
            challenge: [4; 32],
            identity_genesis: b"g",
            key_package: b"kp",
        }
    }

    #[test]
    fn single_use_invite_works_once_and_retries_are_idempotent() {
        let s = InviteSecret([1; 16]);
        let mut book = InviteBook::default();
        book.issue(&s, NOW, NOW + 100, Some(1), Vec::new());
        let t = transcript();
        let p = join_proof(&s, &t);
        let alice = identity([0xA; 32]);
        let bob = identity([0xB; 32]);
        assert!(book.check(&s.id(), &t, &p, &alice, false, NOW).is_ok());
        assert!(book.record_use(&s.id(), alice));
        // Alice retrying (say the welcome was lost) is fine.
        assert!(book.check(&s.id(), &t, &p, &alice, true, NOW).is_ok());
        assert!(!book.record_use(&s.id(), alice));
        let e = book
            .check(&s.id(), &t, &p, &bob, false, NOW)
            .cloned()
            .unwrap_err();
        assert_eq!(e, Refusal::UsedUp { uses: 1 });
        // Once Alice is no longer a member, having used it is no pass.
        assert_eq!(
            book.check(&s.id(), &t, &p, &alice, false, NOW).cloned(),
            Err(Refusal::UsedUp { uses: 1 })
        );
        assert_eq!(
            e.to_string(),
            "This invite link was already used. Each link works once; ask for a new one."
        );
    }

    #[test]
    fn expired_forged_and_withdrawn_are_refused() {
        let s = InviteSecret([1; 16]);
        let mut book = InviteBook::default();
        book.issue(&s, NOW, NOW + 100, None, Vec::new());
        let t = transcript();
        let p = join_proof(&s, &t);
        let who = identity([0xC; 32]);
        assert_eq!(
            book.check(&s.id(), &t, &p, &who, false, NOW + 100).cloned(),
            Err(Refusal::Expired { at: NOW + 100 })
        );
        // A secret the host never issued.
        let forged = InviteSecret([2; 16]);
        let fp = join_proof(&forged, &t);
        assert_eq!(
            book.check(&forged.id(), &t, &fp, &who, false, NOW).cloned(),
            Err(Refusal::NotValid)
        );
        // The right ID with a proof made without the secret.
        assert_eq!(
            book.check(&s.id(), &t, &fp, &who, false, NOW).cloned(),
            Err(Refusal::NotValid)
        );
        assert_eq!(book.open(NOW).count(), 1);
        assert_eq!(book.revoke_all(NOW), 1);
        assert_eq!(book.open(NOW).count(), 0);
        assert_eq!(
            book.check(&s.id(), &t, &p, &who, false, NOW).cloned(),
            Err(Refusal::Withdrawn)
        );
    }

    #[test]
    fn a_book_from_before_spike_10_still_opens() {
        let mut book = InviteBook::default();
        book.issue(&InviteSecret([1; 16]), NOW, NOW + 5, Some(3), Vec::new());
        assert_eq!(InviteBook::decode(&book.encode_as(1)).unwrap(), book);
    }

    #[test]
    fn book_round_trips() {
        let mut book = InviteBook::default();
        let heads = vec![Hash([8; 32]), Hash([9; 32])];
        book.issue(&InviteSecret([1; 16]), NOW, NOW + 5, Some(3), heads);
        book.issue(&InviteSecret([2; 16]), NOW, NOW + 9, None, Vec::new());
        book.record_use(&InviteSecret([1; 16]).id(), identity([7; 32]));
        let bytes = book.encode();
        assert_eq!(InviteBook::decode(&bytes).unwrap(), book);
        // The secret itself is never stored.
        let needle = [1u8; 16];
        assert!(!bytes.windows(16).any(|w| w == needle));
    }
}

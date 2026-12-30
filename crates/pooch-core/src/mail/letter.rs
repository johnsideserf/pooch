//! What is inside an envelope, and how it is packed.

use pooch_crypto::{PublicKey, SigAlg, Signature, SigningKey, derive_key, hash_blake3};
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, Hash, IdentityId, WireError};

use super::SIZES;

/// The first thing in the signed bytes. No other signature of a device
/// begins like that, and an entry in a log is a map and not a list: nobody
/// can take a letter for something else, or put one into a log.
const CONTEXT: &str = "pooch private letter v1";
/// HPKE `info`.
const ENVELOPE: &str = "pooch private envelope v1";

/// What X-Wing puts in front of the ciphertext, and the tag behind it.
const KEM: usize = 1120;
const TAG: usize = 16;

/// Letters that one letter names as the last it has seen.
pub(crate) const MAX_PARENTS: usize = 8;

/// A letter's ID: the hash of its signed bytes (without the signature).
pub type LetterId = Hash;

/// The ID of the conversation of these people: the same on every device,
/// without anybody opening it. Whoever knows the members can work it out,
/// so it must never be anywhere but on the devices of the two.
pub fn conversation(community: &CommunityId, people: &[IdentityId; 2]) -> Hash {
    let mut m = community.0.to_vec();
    for p in sorted(*people) {
        m.extend_from_slice(&p.0);
    }
    Hash(derive_key("pooch private conversation v1", &m))
}

fn sorted(mut people: [IdentityId; 2]) -> [IdentityId; 2] {
    people.sort();
    people
}

/// A message to one person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    /// The community.
    pub community: CommunityId,
    /// Both people, sorted. The signature covers this, so nobody can pass a
    /// letter on as if it had been written to somebody else.
    pub people: [IdentityId; 2],
    /// Who wrote it.
    pub author: IdentityId,
    /// With which device.
    pub device: PublicKey,
    /// Counts this device's letters in this conversation, from 1. It isn't
    /// the counter of the logs: a gap in that one would tell everybody how
    /// many letters somebody wrote.
    pub n: u64,
    /// The last letters its author had seen here.
    pub parents: Vec<LetterId>,
    /// The author's clock (ms), only for display.
    pub ts: u64,
    /// The text.
    pub text: String,
}

/// A letter with a signature that is right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    letter: Letter,
    id: LetterId,
    bytes: Vec<u8>,
}

impl Letter {
    /// Signs it with `key`, which becomes its device.
    pub fn sign(mut self, key: &SigningKey) -> Signed {
        self.device = key.public();
        self.people = sorted(self.people);
        self.parents.sort();
        self.parents.dedup();
        let fields = self.fields();
        let sig = key.sign(&fields);
        let mut e = Enc::new();
        e.array(2).bytes(&fields).bytes(&sig.0);
        Signed {
            id: hash_blake3(&fields),
            letter: self,
            bytes: e.into_bytes(),
        }
    }

    fn fields(&self) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(10)
            .str(CONTEXT)
            .hash(&self.community)
            .hash(&self.people[0])
            .hash(&self.people[1])
            .hash(&self.author)
            .key(&self.device)
            .u64(self.n)
            .hash_set(&self.parents)
            .u64(self.ts)
            .str(&self.text);
        e.into_bytes()
    }

    fn read(d: &mut Dec<'_>) -> Result<Letter, WireError> {
        d.array_of(10)?;
        if d.str()? != CONTEXT {
            return Err(WireError::Shape("not a letter".into()));
        }
        let l = Letter {
            community: d.hash()?,
            people: [d.hash()?, d.hash()?],
            author: d.hash()?,
            device: d.key()?,
            n: d.u64()?,
            parents: d.hash_set()?,
            ts: d.u64()?,
            text: d.str()?,
        };
        if l.people[0] >= l.people[1] || !l.people.contains(&l.author) {
            return Err(WireError::Shape("whose letter is it?".into()));
        }
        if l.parents.len() > MAX_PARENTS {
            return Err(WireError::Shape("too many parents".into()));
        }
        Ok(l)
    }

    /// The conversation it belongs to.
    pub fn conversation(&self) -> Hash {
        conversation(&self.community, &self.people)
    }

    /// The other one of the two.
    pub fn other(&self, than: &IdentityId) -> IdentityId {
        let [a, b] = self.people;
        if a == *than { b } else { a }
    }
}

impl Signed {
    /// Decodes strictly and checks the signature. Says nothing about whose
    /// device that is.
    pub fn decode(bytes: &[u8]) -> Result<Signed, WireError> {
        let (fields, sig) = decode_canonical(
            bytes,
            |d| {
                d.array_of(2)?;
                let fields = d.bytes()?.to_vec();
                let sig = <[u8; 64]>::try_from(d.bytes()?)
                    .map_err(|_| WireError::Shape("signature must be 64 bytes".into()))?;
                Ok((fields, sig))
            },
            |(fields, sig)| {
                let mut e = Enc::new();
                e.array(2).bytes(fields).bytes(sig);
                e.into_bytes()
            },
        )?;
        let letter = decode_canonical(&fields, Letter::read, Letter::fields)?;
        letter
            .device
            .verify(SigAlg::Ed25519, &fields, &Signature(sig))
            .map_err(WireError::Signature)?;
        Ok(Signed {
            letter,
            id: hash_blake3(&fields),
            bytes: bytes.to_vec(),
        })
    }

    /// The letter.
    pub fn letter(&self) -> &Letter {
        &self.letter
    }

    /// Its ID.
    pub fn id(&self) -> LetterId {
        self.id
    }

    /// The bytes, signature included.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// HPKE `info` for an envelope to `device`: one that is handed to another
/// device, or in another community, doesn't open.
pub(crate) fn envelope_info(community: &CommunityId, device: &PublicKey) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(3).str(ENVELOPE).hash(community).key(device);
    e.into_bytes()
}

/// Fills up to the next of the [`SIZES`]. `None` if it is too long.
pub(crate) fn pad(letter: &[u8]) -> Option<Vec<u8>> {
    let need = letter.len() + 4;
    let room = SIZES
        .iter()
        .map(|s| s - KEM - TAG)
        .find(|room| *room >= need)?;
    let mut out = u32::try_from(letter.len()).ok()?.to_be_bytes().to_vec();
    out.extend_from_slice(letter);
    out.resize(room, 0);
    Some(out)
}

/// Undoes [`pad`].
pub(crate) fn unpad(plain: &[u8]) -> Option<&[u8]> {
    let (len, rest) = plain.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
    let (letter, padding) = rest.split_at_checked(len)?;
    padding.iter().all(|b| *b == 0).then_some(letter)
}

/// An envelope from its two parts.
pub(crate) fn join((mut kem, ciphertext): (Vec<u8>, Vec<u8>)) -> Vec<u8> {
    kem.extend_from_slice(&ciphertext);
    kem
}

/// The two parts of an envelope.
pub(crate) fn split(envelope: &[u8]) -> Option<(&[u8], &[u8])> {
    envelope.split_at_checked(KEM)
}

/// The most runs that a server remembers.
pub const MAX_RUNS: usize = 400;

/// Every run of the server (from one start to the next) in the last months,
/// oldest first, with the number of envelopes it had written down by the
/// end. The last one is now.
///
/// A server that was put back from a backup knows less than it said: the
/// run is missing, or its number is lower. That is how apps find out, each
/// from its own notes, which envelopes were lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runs(pub Vec<([u8; 16], u64)>);

impl Runs {
    /// Whether envelope `n` of `run` is known to it.
    pub fn know(&self, run: &[u8; 16], n: u64) -> bool {
        self.0.iter().any(|(r, last)| r == run && n <= *last)
    }

    /// The run it is in.
    pub fn now(&self) -> Option<[u8; 16]> {
        self.0.last().map(|(r, _)| *r)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn letter(text: &str) -> Letter {
        Letter {
            community: Hash([1; 32]),
            people: [Hash([3; 32]), Hash([2; 32])],
            author: Hash([2; 32]),
            device: PublicKey([0; 32]),
            n: 1,
            parents: vec![Hash([9; 32]), Hash([8; 32])],
            ts: 1_800_000_000_000,
            text: text.into(),
        }
    }

    #[test]
    fn a_letter_comes_back_as_it_was() {
        let key = SigningKey::from_seed([7; 32]);
        let s = letter("hi").sign(&key);
        let back = Signed::decode(s.bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.letter().device, key.public());
        // Nothing in it can be changed.
        for i in 0..s.bytes().len() {
            let mut b = s.bytes().to_vec();
            b[i] ^= 1;
            assert!(Signed::decode(&b).is_err(), "byte {i}");
        }
        assert!(pooch_wire::SignedEntry::decode(s.bytes()).is_err());
    }

    #[test]
    fn padding_leaves_five_sizes() {
        let mut sizes = std::collections::BTreeSet::new();
        for len in [0, 1, 500, 908, 909, 3000, 9000, 20_000, 27_532] {
            let p = pad(&vec![7; len]).unwrap();
            assert_eq!(unpad(&p).unwrap(), vec![7; len]);
            sizes.insert(p.len() + KEM + TAG);
        }
        assert_eq!(sizes.into_iter().collect::<Vec<_>>(), SIZES);
        assert!(pad(&vec![7; 27_533]).is_none());
        // The longest text an app takes fits.
        let key = SigningKey::from_seed([7; 32]);
        let mut l = letter(&"x".repeat(crate::send::MAX_BODY_BYTES));
        l.parents = (0..MAX_PARENTS as u8).map(|n| Hash([n; 32])).collect();
        assert!(pad(l.sign(&key).bytes()).is_some());
    }
}

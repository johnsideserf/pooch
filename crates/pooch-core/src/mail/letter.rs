//! What is inside an envelope, and how it is packed.
//!
//! ```text
//! letter = [fields, signature]                      fields as a byte string
//! fields = ["pooch private letter", version, community, conversation,
//!           start / null, [person…], author, device, n, {parent…}, {head…},
//!           devices, ts, kind, body]
//! id     = BLAKE3(fields)
//! ```
//!
//! Everything up to `kind` means the same whatever the kind is. So an app
//! that doesn't know a kind can still tell who wrote the letter and where it
//! belongs, keeps it, and says that it needs a newer Pooch.

use pooch_crypto::{PublicKey, SigAlg, Signature, SigningKey, derive_key, hash_blake3};
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, EntryId, Hash, IdentityId, WireError};

use super::SIZES;

/// The first thing in the signed bytes. No other signature of a device
/// begins like that, and an entry in a log is a map and not a list: nobody
/// can take a letter for something else, or put one into a log.
const CONTEXT: &str = "pooch private letter";
/// Changes only if `fields` itself does.
const VERSION: u64 = 1;
/// HPKE `info`.
const ENVELOPE: &str = "pooch private envelope v1";

/// What X-Wing puts in front of the ciphertext, and the tag behind it.
const KEM: usize = 1120;
const TAG: usize = 16;

/// The most people in one conversation.
pub const MAX_PEOPLE: usize = 10;
/// Letters that one letter names as the last it has seen.
pub(crate) const MAX_PARENTS: usize = 16;
/// Heads of the membership log that one letter names. The server ties loose
/// ends together before there are more.
pub(crate) const MAX_HEADS: usize = 32;
/// The longest text, in bytes. With everything that can be around it, it
/// fits into the largest envelope.
pub const MAX_TEXT: usize = 24 * 1024;

const MESSAGE: u64 = 1;

/// A letter's ID: the hash of its signed bytes (without the signature).
pub type LetterId = Hash;

/// The random start of a conversation between three people or more: the same
/// ones can have several.
pub type Start = [u8; 16];

/// The ID of the conversation of these people. For two it is the same on
/// every device, without anybody opening it. Whoever knows the members can
/// work that one out, so it must never be anywhere but on the devices of
/// the two.
pub fn conversation(community: &CommunityId, people: &[IdentityId], start: Option<&Start>) -> Hash {
    let mut m = community.0.to_vec();
    m.extend(start.into_iter().flatten());
    for p in sorted(people.to_vec()) {
        m.extend_from_slice(&p.0);
    }
    Hash(derive_key("pooch private conversation v1", &m))
}

/// One hash for a set of devices.
pub(crate) fn devices_hash(devices: &[PublicKey]) -> Hash {
    let mut all: Vec<[u8; 32]> = devices.iter().map(|d| d.0).collect();
    all.sort_unstable();
    all.dedup();
    Hash(derive_key("pooch private devices v1", &all.concat()))
}

fn sorted<T: Ord>(mut all: Vec<T>) -> Vec<T> {
    all.sort_unstable();
    all.dedup();
    all
}

/// What a letter says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// A message.
    Message {
        /// The text.
        text: String,
    },
    /// Something that this version doesn't understand.
    Unknown {
        /// What kind it is.
        kind: u64,
        /// What came.
        body: Vec<u8>,
    },
}

impl Content {
    fn encode(&self) -> (u64, Vec<u8>) {
        let mut e = Enc::new();
        let kind = match self {
            Content::Message { text } => {
                e.array(1).str(text);
                MESSAGE
            }
            Content::Unknown { kind, body } => return (*kind, body.clone()),
        };
        (kind, e.into_bytes())
    }

    /// What isn't as this version writes it is kept as it came.
    fn decode(kind: u64, body: &[u8]) -> Content {
        let read = |d: &mut Dec<'_>| match kind {
            MESSAGE => {
                d.array_of(1)?;
                Ok(Content::Message { text: d.str()? })
            }
            _ => Err(WireError::Shape("another kind".into())),
        };
        decode_canonical(body, read, |c| c.encode().1).unwrap_or_else(|_| Content::Unknown {
            kind,
            body: body.to_vec(),
        })
    }
}

/// A letter to everybody in a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    /// The community.
    pub community: CommunityId,
    /// The conversation ([`conversation`]).
    pub talk: Hash,
    /// How the conversation started, if it is between more than two.
    pub start: Option<Start>,
    /// Everybody in it, sorted. The signature covers this, so nobody can
    /// pass a letter on as if it had been written to somebody else.
    pub people: Vec<IdentityId>,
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
    /// The heads of the membership log that its author had.
    pub heads: Vec<EntryId>,
    /// Which devices it was written to ([`devices_hash`]), the author's
    /// own included.
    pub devices: Hash,
    /// The author's clock (ms), only for display.
    pub ts: u64,
    /// What it says.
    pub content: Content,
}

/// A letter with a signature that is right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    letter: Letter,
    id: LetterId,
    bytes: Vec<u8>,
}

/// Why something isn't a letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// It may be one, from a later version of Pooch.
    Newer,
    /// It makes no sense, or the signature is wrong.
    Junk,
}

fn wrap(fields: &[u8], sig: &[u8; 64]) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(2).bytes(fields).bytes(sig);
    e.into_bytes()
}

fn unwrap(bytes: &[u8]) -> Result<(Vec<u8>, [u8; 64]), WireError> {
    let read = |d: &mut Dec<'_>| {
        d.array_of(2)?;
        let fields = d.bytes()?.to_vec();
        let sig = <[u8; 64]>::try_from(d.bytes()?)
            .map_err(|_| WireError::Shape("signature must be 64 bytes".into()))?;
        Ok((fields, sig))
    };
    decode_canonical(bytes, read, |(fields, sig)| wrap(fields, sig))
}

/// The version that `fields` begins with, if it is a letter at all.
fn version(fields: &[u8]) -> Option<u64> {
    let mut d = Dec::new(fields);
    d.array_any().ok()?;
    (d.str().ok()? == CONTEXT).then(|| d.u64().ok())?
}

impl Letter {
    /// Signs it with `key`, which becomes its device.
    pub fn sign(mut self, key: &SigningKey) -> Signed {
        self.device = key.public();
        self.people = sorted(self.people);
        self.talk = conversation(&self.community, &self.people, self.start.as_ref());
        self.parents = sorted(self.parents);
        self.heads = sorted(self.heads);
        let fields = self.fields();
        let sig = key.sign(&fields);
        Signed {
            id: hash_blake3(&fields),
            letter: self,
            bytes: wrap(&fields, &sig.0),
        }
    }

    /// The bytes that are signed.
    pub(crate) fn fields(&self) -> Vec<u8> {
        let (kind, body) = self.content.encode();
        let mut e = Enc::new();
        e.array(15)
            .str(CONTEXT)
            .u64(VERSION)
            .hash(&self.community)
            .hash(&self.talk)
            .opt(&self.start, |e, s| {
                e.bytes(s);
            })
            .hash_set(&self.people)
            .hash(&self.author)
            .key(&self.device)
            .u64(self.n)
            .hash_set(&self.parents)
            .hash_set(&self.heads)
            .hash(&self.devices)
            .u64(self.ts)
            .u64(kind)
            .bytes(&body);
        e.into_bytes()
    }

    pub(crate) fn read(fields: &[u8]) -> Result<Letter, WireError> {
        let shape = |what: &str| WireError::Shape(what.into());
        let read = |d: &mut Dec<'_>| {
            d.array_of(15)?;
            if d.str()? != CONTEXT || d.u64()? != VERSION {
                return Err(shape("not a letter"));
            }
            Ok(Letter {
                community: d.hash()?,
                talk: d.hash()?,
                start: d.opt(|d| {
                    let s = Start::try_from(d.bytes()?);
                    s.map_err(|_| WireError::Shape("a start has 16 bytes".into()))
                })?,
                people: d.hash_set()?,
                author: d.hash()?,
                device: d.key()?,
                n: d.u64()?,
                parents: d.hash_set()?,
                heads: d.hash_set()?,
                devices: d.hash()?,
                ts: d.u64()?,
                content: {
                    let kind = d.u64()?;
                    Content::decode(kind, d.bytes()?)
                },
            })
        };
        let l = decode_canonical(fields, read, Letter::fields)?;
        let many = l.people.len();
        if !(2..=MAX_PEOPLE).contains(&many) || !l.people.contains(&l.author) {
            return Err(shape("whose letter is it?"));
        }
        if l.start.is_some() != (many > 2)
            || l.talk != conversation(&l.community, &l.people, l.start.as_ref())
        {
            return Err(shape("another conversation"));
        }
        if l.n == 0 || l.parents.len() > MAX_PARENTS {
            return Err(shape("too many parents, or no number"));
        }
        if l.heads.is_empty() || l.heads.len() > MAX_HEADS {
            return Err(shape("no heads, or too many"));
        }
        Ok(l)
    }
}

impl Signed {
    /// Decodes strictly and checks the signature. Says nothing about whose
    /// device that is.
    pub fn decode(bytes: &[u8]) -> Result<Signed, Unread> {
        let s = Signed::restore(bytes)?;
        let (fields, sig) = unwrap(bytes).map_err(|_| Unread::Junk)?;
        let by = s.letter.device;
        by.verify(SigAlg::Ed25519, &fields, &Signature(sig))
            .map_err(|_| Unread::Junk)?;
        Ok(s)
    }

    /// One that was checked before and kept on this device.
    pub(crate) fn restore(bytes: &[u8]) -> Result<Signed, Unread> {
        let (fields, _) = unwrap(bytes).map_err(|_| Unread::Junk)?;
        match version(&fields) {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(Unread::Newer),
            _ => return Err(Unread::Junk),
        }
        Ok(Signed {
            letter: Letter::read(&fields).map_err(|_| Unread::Junk)?,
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

    pub(crate) fn into_parts(self) -> (LetterId, Letter, Vec<u8>) {
        (self.id, self.letter, self.bytes)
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
            talk: Hash::ZERO,
            start: None,
            people: vec![Hash([3; 32]), Hash([2; 32])],
            author: Hash([2; 32]),
            device: PublicKey([0; 32]),
            n: 1,
            parents: vec![Hash([9; 32]), Hash([8; 32])],
            heads: vec![Hash([7; 32])],
            devices: Hash([6; 32]),
            ts: 1_800_000_000_000,
            content: Content::Message { text: text.into() },
        }
    }

    fn key() -> SigningKey {
        SigningKey::from_seed([7; 32])
    }

    #[test]
    fn a_letter_comes_back_as_it_was() {
        let s = letter("hi").sign(&key());
        let back = Signed::decode(s.bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.letter().device, key().public());
        // Nothing in it can be changed.
        for i in 0..s.bytes().len() {
            let mut b = s.bytes().to_vec();
            b[i] ^= 1;
            assert!(Signed::decode(&b).is_err(), "byte {i}");
        }
        assert!(pooch_wire::SignedEntry::decode(s.bytes()).is_err());
    }

    /// Signs `l` as it is, also if it makes no sense.
    fn as_it_is(l: &Letter) -> Result<Signed, Unread> {
        let fields = l.fields();
        Signed::decode(&wrap(&fields, &key().sign(&fields).0))
    }

    #[test]
    fn what_makes_no_sense_isnt_a_letter() {
        let good = letter("hi").sign(&key()).letter().clone();
        assert!(as_it_is(&good).is_ok());
        let changes: [fn(&mut Letter); 11] = [
            |l| l.n = 0,
            |l| l.author = Hash([4; 32]),
            |l| l.people.truncate(1),
            |l| l.people.push(Hash([4; 32])), // three without a start
            |l| l.start = Some([1; 16]),      // two with one
            |l| l.talk = Hash([5; 32]),
            |l| l.community = Hash([5; 32]), // the conversation is of another
            |l| l.heads.clear(),
            |l| l.heads = (0..33).map(|n| Hash([n; 32])).collect(),
            |l| l.parents = (0..17).map(|n| Hash([n; 32])).collect(),
            |l| {
                l.people = (0..11).map(|n| Hash([n; 32])).collect();
                l.start = Some([1; 16]);
                l.talk = conversation(&l.community, &l.people, l.start.as_ref());
            },
        ];
        for (n, change) in changes.iter().enumerate() {
            let mut l = good.clone();
            change(&mut l);
            assert_eq!(as_it_is(&l), Err(Unread::Junk), "{n}");
        }
    }

    /// The first app that writes something new must not make older ones
    /// throw it away.
    #[test]
    fn a_later_kind_and_a_later_version_are_told_apart_from_junk() {
        let mut l = letter("hi");
        let body = vec![1, 2, 3];
        l.content = Content::Unknown { kind: 99, body };
        let s = l.clone().sign(&key());
        let back = Signed::decode(s.bytes()).unwrap();
        assert_eq!(back.letter().content, l.content);
        assert_eq!(back.letter().author, Hash([2; 32]));
        // A message with something more in it is one too.
        let mut e = Enc::new();
        e.array(2).str("hi").u64(5);
        let body = e.into_bytes();
        l.content = Content::Unknown { kind: 1, body };
        let back = Signed::decode(l.clone().sign(&key()).bytes()).unwrap();
        assert_eq!(back.letter().content, l.content);
        // And one whose every other field may have changed.
        let mut e = Enc::new();
        e.array(3).str(CONTEXT).u64(2).str("who knows");
        let fields = e.into_bytes();
        let later = wrap(&fields, &key().sign(&fields).0);
        assert_eq!(Signed::decode(&later), Err(Unread::Newer));
    }

    #[test]
    fn a_conversation_is_its_people_and_its_start() {
        let c = Hash([1; 32]);
        let of = |people: &[u8], start: Option<Start>| {
            let people: Vec<IdentityId> = people.iter().map(|n| Hash([*n; 32])).collect();
            conversation(&c, &people, start.as_ref())
        };
        assert_eq!(of(&[2, 3], None), of(&[3, 2], None));
        let (a, b) = (Some([1; 16]), Some([2; 16]));
        assert_eq!(of(&[2, 3, 4], a), of(&[4, 2, 3], a));
        assert_ne!(of(&[2, 3, 4], a), of(&[2, 3, 4], b));
        assert_ne!(of(&[2, 3, 4], a), of(&[2, 3, 5], a));
        assert_ne!(of(&[2, 3], None), of(&[2, 4], None));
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
        // A short message takes the smallest one, and the longest text with
        // the most of everything around it still fits.
        let short = letter(&"x".repeat(200)).sign(&key());
        assert_eq!(pad(short.bytes()).unwrap().len() + KEM + TAG, SIZES[0]);
        let mut l = letter(&"x".repeat(MAX_TEXT));
        l.people = (1..=MAX_PEOPLE as u8).map(|n| Hash([n; 32])).collect();
        l.start = Some([1; 16]);
        l.parents = (0..MAX_PARENTS as u8).map(|n| Hash([n; 32])).collect();
        l.heads = (0..MAX_HEADS as u8).map(|n| Hash([n; 32])).collect();
        let s = l.sign(&key());
        assert!(pad(s.bytes()).is_some());
        assert_eq!(Signed::decode(s.bytes()), Ok(s));
    }
}

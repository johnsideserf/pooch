//! What is inside an envelope, and how it is packed.
//!
//! ```text
//! letter = [fields, signature, body / null]         fields as a byte string
//! fields = ["pooch private letter", version, community, conversation,
//!           start / null, [person…], author, device, n, {parent…}, {head…},
//!           devices, ts, kind, about / null, BLAKE3(body)]
//! body   = salt:16  what it says
//! id     = BLAKE3(fields)
//! ```
//!
//! Everything in `fields` means the same whatever the kind is. So an app
//! that doesn't know a kind can still tell who wrote the letter and where it
//! belongs, keeps it, and says that it needs a newer Pooch.
//!
//! The signature covers only a hash of the body. So what a letter said can
//! go, and the rest still shows whose it was and that none is missing: one
//! that was taken back is handed over **bare**. The salt keeps anybody from
//! guessing a short text from its hash.

use pooch_crypto::{PublicKey, SigAlg, Signature, SigningKey, derive_key, hash_blake3};
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{CommunityId, EntryId, Hash, IdentityId, WireError};

use super::{SIZES, sized};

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
const EDIT: u64 = 2;
const DELETE: u64 = 3;
const REACTION: u64 = 4;

/// The longest reaction, in bytes: one emoji, however it is put together.
pub const MAX_EMOJI: usize = 64;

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

/// What a letter says. Who may do what is the same as in a channel; it is
/// decided by whoever reads it (`bag.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// A message.
    Message {
        /// The text.
        text: String,
        /// Which message it answers.
        reply_to: Option<LetterId>,
    },
    /// A new text for one of the author's own messages.
    Edit {
        /// Which.
        target: LetterId,
        /// The text.
        text: String,
    },
    /// Takes one of the author's own messages back.
    Delete {
        /// Which.
        target: LetterId,
    },
    /// Puts a reaction on a message, or takes it away.
    React {
        /// Which message.
        target: LetterId,
        /// The emoji.
        emoji: String,
        /// Put on, or taken away.
        on: bool,
    },
    /// Something that this version doesn't understand.
    Unknown {
        /// What kind it is.
        kind: u64,
        /// The letter that it is about, if any.
        about: Option<LetterId>,
        /// What came.
        body: Vec<u8>,
    },
}

impl Content {
    /// The letter that this one is about.
    pub(crate) fn target(&self) -> Option<&LetterId> {
        match self {
            Content::Message { reply_to, .. } => reply_to.as_ref(),
            Content::Edit { target, .. }
            | Content::Delete { target }
            | Content::React { target, .. } => Some(target),
            Content::Unknown { about, .. } => about.as_ref(),
        }
    }

    pub(crate) fn kind(&self) -> u64 {
        match self {
            Content::Message { .. } => MESSAGE,
            Content::Edit { .. } => EDIT,
            Content::Delete { .. } => DELETE,
            Content::React { .. } => REACTION,
            Content::Unknown { kind, .. } => *kind,
        }
    }

    /// What it says, besides its kind and what it is about.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut e = Enc::new();
        match self {
            Content::Message { text, .. } | Content::Edit { text, .. } => e.array(1).str(text),
            Content::Delete { .. } => e.array(0),
            Content::React { emoji, on, .. } => e.array(2).str(emoji).bool(*on),
            Content::Unknown { body, .. } => return body.clone(),
        };
        e.into_bytes()
    }

    /// What isn't as this version writes it is kept as it came.
    pub(crate) fn decode(kind: u64, about: Option<LetterId>, body: &[u8]) -> Content {
        let target = || about.ok_or(WireError::Shape("about what?".into()));
        let read = |d: &mut Dec<'_>| match kind {
            MESSAGE => {
                d.array_of(1)?;
                Ok(Content::Message {
                    text: d.str()?,
                    reply_to: about,
                })
            }
            EDIT => {
                d.array_of(1)?;
                Ok(Content::Edit {
                    target: target()?,
                    text: d.str()?,
                })
            }
            DELETE => {
                d.array_of(0)?;
                Ok(Content::Delete { target: target()? })
            }
            REACTION => {
                d.array_of(2)?;
                let (target, emoji, on) = (target()?, d.str()?, d.bool()?);
                if emoji.is_empty() || emoji.len() > MAX_EMOJI {
                    return Err(WireError::Shape("not one emoji".into()));
                }
                Ok(Content::React { target, emoji, on })
            }
            _ => Err(WireError::Shape("another kind".into())),
        };
        decode_canonical(body, read, Content::encode).unwrap_or_else(|_| Content::Unknown {
            kind,
            about,
            body: body.to_vec(),
        })
    }

    /// A bare letter. `None` for what can't be taken back.
    fn bare(kind: u64, about: Option<LetterId>) -> Option<Content> {
        let text = String::new();
        match (kind, about) {
            (MESSAGE, reply_to) => Some(Content::Message { text, reply_to }),
            (EDIT, Some(target)) => Some(Content::Edit { target, text }),
            (EDIT | DELETE | REACTION, _) => None,
            _ => Some(Content::Unknown {
                kind,
                about,
                body: Vec::new(),
            }),
        }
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
    /// Which devices it was written to: a hash of the sorted list, the
    /// author's own included.
    pub devices: Hash,
    /// The author's clock (ms), only for display.
    pub ts: u64,
    /// What it says. Of a bare one: nothing, but what it was about.
    pub content: Content,
}

/// 16 random bytes in front of what a letter says.
pub type Salt = [u8; 16];

/// A letter with a signature that is right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    letter: Letter,
    id: LetterId,
    fields: Vec<u8>,
    sig: [u8; 64],
    /// `None`: it is bare.
    body: Option<Vec<u8>>,
}

/// Why something isn't a letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// It may be one, from a later version of Pooch.
    Newer,
    /// It makes no sense, or the signature is wrong.
    Junk,
}

type Parts = (Vec<u8>, [u8; 64], Option<Vec<u8>>);

fn wrap((fields, sig, body): &Parts) -> Vec<u8> {
    let mut e = Enc::new();
    e.array(3).bytes(fields).bytes(sig).opt(body, |e, b| {
        e.bytes(b);
    });
    e.into_bytes()
}

fn unwrap(bytes: &[u8]) -> Result<Parts, WireError> {
    let read = |d: &mut Dec<'_>| {
        d.array_of(3)?;
        let fields = d.bytes()?.to_vec();
        let sig = sized(d)?;
        Ok((fields, sig, d.opt(|d| Ok(d.bytes()?.to_vec()))?))
    };
    decode_canonical(bytes, read, wrap)
}

/// The version that `fields` begins with, if it is a letter at all.
fn version(fields: &[u8]) -> Option<u64> {
    let mut d = Dec::new(fields);
    d.array_any().ok()?;
    (d.str().ok()? == CONTEXT).then(|| d.u64().ok())?
}

impl Letter {
    /// Signs it with `key`, which becomes its device. The salt has to be new
    /// and random for each letter.
    pub fn sign(mut self, key: &SigningKey, salt: &Salt) -> Signed {
        self.device = key.public();
        self.people = sorted(self.people);
        self.talk = conversation(&self.community, &self.people, self.start.as_ref());
        self.parents = sorted(self.parents);
        self.heads = sorted(self.heads);
        self.sign_as_it_is(key, salt)
    }

    fn sign_as_it_is(self, key: &SigningKey, salt: &Salt) -> Signed {
        let body = [&salt[..], &self.content.encode()].concat();
        let fields = self.fields(&hash_blake3(&body));
        Signed {
            id: hash_blake3(&fields),
            letter: self,
            sig: key.sign(&fields).0,
            fields,
            body: Some(body),
        }
    }

    /// The bytes that are signed. `said` is the hash of the body.
    fn fields(&self, said: &Hash) -> Vec<u8> {
        let mut e = Enc::new();
        e.array(16)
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
            .u64(self.content.kind())
            .opt(&self.content.target().copied(), |e, t| {
                e.hash(t);
            })
            .hash(said);
        e.into_bytes()
    }

    fn read(fields: &[u8], body: Option<&[u8]>) -> Result<Letter, WireError> {
        let shape = |what: &str| WireError::Shape(what.into());
        let read = |d: &mut Dec<'_>| {
            d.array_of(16)?;
            if d.str()? != CONTEXT || d.u64()? != VERSION {
                return Err(shape("not a letter"));
            }
            let l = Letter {
                community: d.hash()?,
                talk: d.hash()?,
                start: d.opt(sized)?,
                people: d.hash_set()?,
                author: d.hash()?,
                device: d.key()?,
                n: d.u64()?,
                parents: d.hash_set()?,
                heads: d.hash_set()?,
                devices: d.hash()?,
                ts: d.u64()?,
                content: {
                    let (kind, about) = (d.u64()?, d.opt(|d| d.hash())?);
                    let content = match body {
                        Some(b) => b
                            .get(size_of::<Salt>()..)
                            .map(|b| Content::decode(kind, about, b)),
                        None => Content::bare(kind, about),
                    };
                    content.ok_or(shape("nothing in it"))?
                },
            };
            Ok((l, d.hash()?))
        };
        let (l, said) = decode_canonical(fields, read, |(l, said)| l.fields(said))?;
        if body.is_some_and(|b| hash_blake3(b) != said) {
            return Err(shape("another body"));
        }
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
        let by = s.letter.device;
        by.verify(SigAlg::Ed25519, &s.fields, &Signature(s.sig))
            .map_err(|_| Unread::Junk)?;
        Ok(s)
    }

    /// One that was checked before and kept on this device.
    pub(crate) fn restore(bytes: &[u8]) -> Result<Signed, Unread> {
        let (fields, sig, body) = unwrap(bytes).map_err(|_| Unread::Junk)?;
        match version(&fields) {
            Some(VERSION) => {}
            Some(v) if v > VERSION => return Err(Unread::Newer),
            _ => return Err(Unread::Junk),
        }
        Ok(Signed {
            letter: Letter::read(&fields, body.as_deref()).map_err(|_| Unread::Junk)?,
            id: hash_blake3(&fields),
            fields,
            sig,
            body,
        })
    }

    /// Whether what it said is gone.
    pub fn is_bare(&self) -> bool {
        self.body.is_none()
    }

    /// Lets go of what it said. True if there was something, and it is of a
    /// kind that can be taken back.
    pub(crate) fn strip(&mut self) -> bool {
        let c = &self.letter.content;
        let Some(content) = Content::bare(c.kind(), c.target().copied()) else {
            return false;
        };
        self.letter.content = content;
        self.body.take().is_some()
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
    pub fn bytes(&self) -> Vec<u8> {
        wrap(&(self.fields.clone(), self.sig, self.body.clone()))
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
            content: Content::Message {
                text: text.into(),
                reply_to: None,
            },
        }
    }

    const SALT: Salt = [5; 16];

    fn key() -> SigningKey {
        SigningKey::from_seed([7; 32])
    }

    #[test]
    fn a_letter_comes_back_as_it_was() {
        let s = letter("hi").sign(&key(), &SALT);
        let back = Signed::decode(&s.bytes()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.letter().device, key().public());
        // Nothing in it can be changed.
        for i in 0..s.bytes().len() {
            let mut b = s.bytes();
            b[i] ^= 1;
            assert!(Signed::decode(&b).is_err(), "byte {i}");
        }
        assert!(pooch_wire::SignedEntry::decode(&s.bytes()).is_err());
    }

    /// Without what it said it is still the same letter.
    #[test]
    fn a_bare_letter_is_still_signed() {
        let target = Hash([4; 32]);
        let text = || "secret".to_string();
        let edit = Content::Edit {
            target,
            text: text(),
        };
        let unknown = Content::Unknown {
            kind: 99,
            about: Some(target),
            body: text().into_bytes(),
        };
        for content in [letter("secret").content, edit, unknown] {
            let mut l = letter("");
            l.content = content.clone();
            let mut s = l.sign(&key(), &SALT);
            let id = s.id();
            assert!(!s.is_bare() && s.strip() && !s.strip());
            let b = s.bytes();
            assert!(!b.windows(6).any(|w| w == b"secret"));
            let back = Signed::decode(&b).unwrap();
            assert_eq!((back.id(), back.is_bare(), &back), (id, true, &s));
            assert_eq!(back.letter().content.target(), content.target());
        }
        // Nothing else can be.
        let delete = Content::Delete { target };
        let react = Content::React {
            target,
            emoji: "x".into(),
            on: true,
        };
        for content in [delete, react] {
            let mut l = letter("");
            l.content = content.clone();
            let mut s = l.sign(&key(), &SALT);
            assert!(!s.strip() && !s.is_bare());
            assert_eq!(s.letter().content, content);
            s.body = None;
            assert_eq!(Signed::decode(&s.bytes()), Err(Unread::Junk));
        }
        // The hash of a short text says nothing.
        let other = letter("hi").sign(&key(), &[6; 16]);
        assert_ne!(other.id(), letter("hi").sign(&key(), &SALT).id());
    }

    /// Signs `l` as it is, also if it makes no sense.
    fn as_it_is(l: &Letter) -> Result<Signed, Unread> {
        Signed::decode(&l.clone().sign_as_it_is(&key(), &SALT).bytes())
    }

    #[test]
    fn what_makes_no_sense_isnt_a_letter() {
        let good = letter("hi").sign(&key(), &SALT).letter().clone();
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
        let unknown = |kind, body| Content::Unknown {
            kind,
            about: None,
            body,
        };
        l.content = unknown(99, vec![1, 2, 3]);
        let s = l.clone().sign(&key(), &SALT);
        let back = Signed::decode(&s.bytes()).unwrap();
        assert_eq!(back.letter().content, l.content);
        assert_eq!(back.letter().author, Hash([2; 32]));
        // A message with something more in it is one too.
        let mut e = Enc::new();
        e.array(2).str("hi").u64(5);
        l.content = unknown(1, e.into_bytes());
        let back = Signed::decode(&l.clone().sign(&key(), &SALT).bytes()).unwrap();
        assert_eq!(back.letter().content, l.content);
        // And one whose every other field may have changed.
        let mut e = Enc::new();
        e.array(3).str(CONTEXT).u64(2).str("who knows");
        let fields = e.into_bytes();
        let sig = key().sign(&fields).0;
        let later = wrap(&(fields, sig, None));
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
        let short = letter(&"x".repeat(200)).sign(&key(), &SALT);
        assert_eq!(pad(&short.bytes()).unwrap().len() + KEM + TAG, SIZES[0]);
        let mut l = letter(&"x".repeat(MAX_TEXT));
        l.people = (1..=MAX_PEOPLE as u8).map(|n| Hash([n; 32])).collect();
        l.start = Some([1; 16]);
        l.parents = (0..MAX_PARENTS as u8).map(|n| Hash([n; 32])).collect();
        l.heads = (0..MAX_HEADS as u8).map(|n| Hash([n; 32])).collect();
        let s = l.sign(&key(), &SALT);
        assert!(pad(&s.bytes()).is_some());
        assert_eq!(Signed::decode(&s.bytes()), Ok(s));
    }
}

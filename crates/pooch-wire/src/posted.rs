//! What ties a server to the letters that wait in its mailbox.
//!
//! A server says of a letter "that came before this device was removed".
//! Whoever reads it must not have to believe that: a server that works
//! together with a thief would say so of whatever the thief writes later. So
//! the server commits itself. At a change of the membership log it puts the
//! envelopes that wait into a tree of hashes, and its next heads statement
//! carries the root ([`crate::statement::HeadsStatement::mail`]). With an
//! envelope goes the way from it up to that root. For one that came later
//! there is none.
//!
//! **Nothing in it says how many wait.** The tree always has [`LEVELS`] levels,
//! an envelope has a random place in it, and where there is nothing stands a
//! hash made from a secret key, which looks like any other. So every way is
//! equally long, and a tree of one envelope looks like one of a million. If
//! none waits, the root is random.
//!
//! ```text
//! leaf   = H(0, salt, envelope)
//! branch = H(1, left, right)
//! empty  = H(2, key, level, place)
//! H      = BLAKE3 keyed for "pooch mailbox tree v1"
//! way    = [place, salt, sibling of the leaf, …, sibling below the root]
//! ```

use std::collections::BTreeMap;

use pooch_crypto::{Hash, derive_key};

use crate::WireError;
use crate::codec::{Dec, Enc};

/// Levels of the tree below its root.
pub const LEVELS: usize = 24;
/// The most envelopes for one tree. (Beyond that, free places would be hard
/// to find.)
pub const MOST: usize = 1 << (LEVELS - 2);

const LEAF: u8 = 0;
const BRANCH: u8 = 1;
const EMPTY: u8 = 2;

/// The way from an envelope to the root of its tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Way {
    place: u32,
    salt: [u8; 32],
    siblings: Vec<Hash>,
}

fn h(kind: u8, parts: &[&[u8]]) -> Hash {
    let mut b = vec![kind];
    parts.iter().for_each(|p| b.extend_from_slice(p));
    Hash(derive_key("pooch mailbox tree v1", &b))
}

fn leaf(salt: &[u8; 32], envelope: &Hash) -> Hash {
    h(LEAF, &[salt, &envelope.0])
}

fn branch(left: &Hash, right: &Hash) -> Hash {
    h(BRANCH, &[&left.0, &right.0])
}

fn empty(key: &[u8; 32], level: usize, place: u32) -> Hash {
    h(EMPTY, &[key, &[level as u8], &place.to_be_bytes()])
}

/// A tree over some envelopes. It is made at once; the ways can be taken
/// from it one by one.
#[derive(Clone)]
pub struct Tree {
    key: [u8; 32],
    places: BTreeMap<Hash, u32>,
    /// What isn't empty in each level, by place.
    rows: Vec<Vec<(u32, Hash)>>,
}

/// Says nothing about what is in it.
impl std::fmt::Debug for Tree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tree").finish_non_exhaustive()
    }
}

fn at(key: &[u8; 32], row: &[(u32, Hash)], level: usize, place: u32) -> Hash {
    match row.binary_search_by_key(&place, |(p, _)| *p) {
        Ok(n) => row[n].1,
        Err(_) => empty(key, level, place),
    }
}

impl Tree {
    /// `key` is random, secret and used for this tree only. What is beyond
    /// [`MOST`] is left out.
    pub fn new(key: &[u8; 32], envelopes: &[Hash]) -> Tree {
        let mut places: BTreeMap<Hash, u32> = BTreeMap::new();
        let mut row: BTreeMap<u32, Hash> = BTreeMap::new();
        for e in envelopes.iter().take(MOST) {
            if places.contains_key(e) {
                continue;
            }
            let mut n = 0u32;
            let place = loop {
                let r = h(EMPTY, &[key, b"place", &e.0, &n.to_be_bytes()]).0;
                let place = u32::from_be_bytes([r[0], r[1], r[2], r[3]]) >> (32 - LEVELS);
                if !row.contains_key(&place) {
                    break place;
                }
                n += 1;
            };
            row.insert(place, leaf(&salt(key, e), e));
            places.insert(*e, place);
        }
        let mut rows: Vec<Vec<(u32, Hash)>> = vec![row.into_iter().collect()];
        for level in 0..LEVELS {
            let below = &rows[level];
            let mut above: Vec<(u32, Hash)> = Vec::with_capacity(below.len());
            let mut n = 0;
            while let Some((place, hash)) = below.get(n) {
                let pair = below.get(n + 1).filter(|(p, _)| *p == place | 1);
                let b = match pair {
                    Some((_, right)) if place & 1 == 0 => {
                        n += 1;
                        branch(hash, right)
                    }
                    _ if place & 1 == 0 => branch(hash, &empty(key, level, place ^ 1)),
                    _ => branch(&empty(key, level, place ^ 1), hash),
                };
                above.push((place >> 1, b));
                n += 1;
            }
            rows.push(above);
        }
        let key = *key;
        Tree { key, places, rows }
    }

    /// Its root.
    pub fn root(&self) -> Hash {
        at(&self.key, &self.rows[LEVELS], LEVELS, 0)
    }

    /// The way from `envelope`, if that is in it.
    pub fn way(&self, envelope: &Hash) -> Option<Way> {
        let place = *self.places.get(envelope)?;
        let levels = self.rows.iter().take(LEVELS).enumerate();
        let other =
            |(level, row): (usize, &Vec<_>)| at(&self.key, row, level, (place >> level) ^ 1);
        Some(Way {
            place,
            salt: salt(&self.key, envelope),
            siblings: levels.map(other).collect(),
        })
    }
}

/// It comes from the key, so only the server can tell.
fn salt(key: &[u8; 32], envelope: &Hash) -> [u8; 32] {
    h(EMPTY, &[key, b"salt", &envelope.0]).0
}

/// A [`Tree`] as its root and all ways.
pub fn tree(key: &[u8; 32], envelopes: &[Hash]) -> (Hash, BTreeMap<Hash, Way>) {
    let t = Tree::new(key, envelopes);
    let ways = t.places.keys().filter_map(|e| Some((*e, t.way(e)?)));
    (t.root(), ways.collect())
}

impl Way {
    /// The root that this way leads to from `envelope`.
    pub fn root(&self, envelope: &Hash) -> Hash {
        let mut at = leaf(&self.salt, envelope);
        for (level, other) in self.siblings.iter().enumerate() {
            at = if (self.place >> level) & 1 == 0 {
                branch(&at, other)
            } else {
                branch(other, &at)
            };
        }
        at
    }

    /// Writes it into a larger message.
    pub fn write(&self, e: &mut Enc) {
        // As bytes: a number would be shorter for some places.
        e.array(3)
            .bytes(&self.place.to_be_bytes())
            .bytes(&self.salt)
            .list(&self.siblings, |e, h| {
                e.hash(h);
            });
    }

    /// Reads it from a larger message.
    pub fn read(d: &mut Dec<'_>) -> Result<Way, WireError> {
        let shape = || WireError::Shape("not a way through the tree".into());
        d.array_of(3)?;
        let place = <[u8; 4]>::try_from(d.bytes()?).map_err(|_| shape())?;
        let salt = <[u8; 32]>::try_from(d.bytes()?).map_err(|_| shape())?;
        let siblings = d.list(|d| d.hash())?;
        let place = u32::from_be_bytes(place);
        if siblings.len() != LEVELS || place >> LEVELS != 0 {
            return Err(shape());
        }
        Ok(Way {
            place,
            salt,
            siblings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelopes(n: u32) -> Vec<Hash> {
        (0..n)
            .map(|i| pooch_crypto::hash_blake3(&i.to_be_bytes()))
            .collect()
    }

    fn bytes(w: &Way) -> Vec<u8> {
        let mut e = Enc::new();
        w.write(&mut e);
        e.into_bytes()
    }

    #[test]
    fn every_way_leads_to_the_root_and_from_its_envelope_only() {
        for many in [1, 2, 3, 1000] {
            let all = envelopes(many);
            let (root, ways) = tree(&[7; 32], &all);
            assert_eq!(ways.len(), all.len());
            for e in &all {
                assert_eq!(ways[e].root(e), root);
            }
            let other = envelopes(many + 1)[many as usize];
            assert_ne!(ways[&all[0]].root(&other), root);
            for (n, w) in ways.values().enumerate().take(3) {
                let mut w = w.clone();
                w.siblings[n].0[0] ^= 1;
                assert!(all.iter().all(|e| w.root(e) != root));
            }
        }
    }

    /// Places and lengths say nothing about how many there are.
    #[test]
    fn a_way_is_as_long_whatever_waits() {
        let few = tree(&[7; 32], &envelopes(1)).1;
        let many = tree(&[8; 32], &envelopes(1000)).1;
        let len = bytes(&few[&envelopes(1)[0]]).len();
        assert!(many.values().all(|w| bytes(w).len() == len));
        assert!((800..900).contains(&len), "{len}");
        // All over the tree, not one beside the other.
        let half = many.values().filter(|w| w.place >> (LEVELS - 1) == 1);
        assert!((400..600).contains(&half.count()));
        // Another key: other places, other salts.
        let e = envelopes(1)[0];
        let again = &tree(&[9; 32], &envelopes(1)).1[&e];
        assert_ne!((again.place, again.salt), (few[&e].place, few[&e].salt));
    }

    #[test]
    fn a_way_comes_back_as_it_was() {
        let all = envelopes(5);
        let (_, ways) = tree(&[7; 32], &all);
        for w in ways.values() {
            let b = bytes(w);
            assert_eq!(Way::read(&mut Dec::new(&b)), Ok(w.clone()));
        }
        let mut short = ways[&all[0]].clone();
        short.siblings.pop();
        assert!(Way::read(&mut Dec::new(&bytes(&short))).is_err());
        let mut out = ways[&all[0]].clone();
        out.place |= 1 << LEVELS;
        assert!(Way::read(&mut Dec::new(&bytes(&out))).is_err());
        assert_ne!(tree(&[7; 32], &[]).0, tree(&[8; 32], &[]).0);
    }
}

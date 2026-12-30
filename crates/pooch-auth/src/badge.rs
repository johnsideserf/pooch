//! The badge beside every name: two emoji and a colour, worked out from the
//! person's identity ID, so that two people called "Ana" look different
//! without anybody comparing anything.
//!
//! ## How many there are, and what that is worth (spike 14)
//!
//! 64 x 64 emoji and [`BADGE_HUES`] colours: **40,960** badges (320 before).
//! Someone who can't tell the colours apart still sees 4,096.
//!
//! **A badge can be copied on purpose.** An identity costs nothing to make,
//! so an impostor makes new ones until the badge is right: about 41,000
//! tries, which takes a computer seconds. For a copy that differs only in
//! the colour or in the order of the emoji, far fewer. It stops accidents
//! and lazy copies, no more. Comparing numbers
//! ([`crate::names::safety_number`]) is what settles who somebody is.
//!
//! The badge is taken from a hash made for this purpose alone, not from
//! the first bytes of the ID as before: those are also the short ID people
//! see (`member-3fa2c1`), so the two weren't independent.

/// How many colours there are (`hue-0` … `hue-9` in the app).
pub const BADGE_HUES: u8 = 10;

/// What goes before the identity ID in the hash.
const DOMAIN: &[u8] = b"pooch-badge-v2:";

/// See the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Badge {
    /// Colour, `0..BADGE_HUES`.
    pub hue: u8,
    /// The emoji, in order.
    pub emoji: [&'static str; 2],
}

/// Chosen to differ in shape, not only in colour, also when they're small.
/// None looks like a tick, a lock, a warning or a crown, and each is drawn
/// as a picture without an extra character. The order is part of how a badge
/// is worked out: changing anything here changes everybody's.
#[rustfmt::skip]
pub const BADGE_EMOJI: [&str; 64] = [
    "🦊", "🐢", "🦉", "🐙", "🦋", "🐝", "🐳", "🦔", "🐸", "🦀", "🐌", "🦒", "🐧", "🦜", "🦓", "🐘",
    "🦁", "🐼", "🐔", "🐫", "🐴", "🦇", "🐍", "🐞", "🌵", "🍄", "🌻", "🍀", "🍋", "🍇", "🥕", "🍉",
    "🍓", "🍍", "🥑", "🍌", "🍒", "🍕", "🧀", "🍩", "🌙", "⭐", "🔥", "💧", "🌈", "⚡", "🎈", "⚓",
    "🧭", "🎁", "🎸", "🥁", "🚲", "🚀", "⛵", "🎲", "⏰", "💡", "🎩", "🔨", "🎯", "🏀", "⛄", "🧩",
];

/// The badge for an identity ID (any 32 bytes).
pub fn badge(id: &[u8; 32]) -> Badge {
    let mut input = Vec::with_capacity(DOMAIN.len() + id.len());
    input.extend_from_slice(DOMAIN);
    input.extend_from_slice(id);
    let h = pooch_crypto::hash_blake3(&input).0;
    let emoji = |b: u8| BADGE_EMOJI[usize::from(b) % BADGE_EMOJI.len()];
    // Ten colours don't divide 2^32 evenly; the difference is one part in
    // hundreds of millions.
    let n = u32::from_le_bytes([h[2], h[3], h[4], h[5]]) % u32::from(BADGE_HUES);
    Badge {
        hue: u8::try_from(n).unwrap_or(0),
        emoji: [emoji(h[0]), emoji(h[1])],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    fn numbered(n: u32) -> [u8; 32] {
        let mut id = [0; 32];
        id[..4].copy_from_slice(&n.to_le_bytes());
        id
    }

    /// The pretend backend's badges are tested against the same file
    /// (apps/desktop/tests/badge.test.ts).
    #[test]
    fn badges_are_as_in_the_shared_examples() {
        let lines: Vec<&str> = include_str!("../tests/vectors/badges.txt")
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        assert!(lines.len() >= 8);
        let ours: Vec<String> = lines
            .iter()
            .map(|line| {
                let hex = line.split(' ').next().unwrap_or("");
                assert_eq!(hex.len(), 64, "{line}");
                let mut id = [0u8; 32];
                for (i, b) in id.iter_mut().enumerate() {
                    *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap_or(0);
                }
                let b = badge(&id);
                format!("{hex} {} {}", b.hue, b.emoji.concat())
            })
            .collect();
        assert_eq!(ours, lines);
    }

    #[test]
    fn all_emoji_are_different_single_characters() {
        let all: BTreeSet<&str> = BADGE_EMOJI.into_iter().collect();
        assert_eq!(all.len(), BADGE_EMOJI.len());
        assert!(BADGE_EMOJI.iter().all(|e| e.chars().count() == 1));
    }

    #[test]
    fn badges_spread_evenly() {
        const N: u32 = 40_960;
        let mut whole = BTreeSet::new();
        let (mut hue, mut first, mut second) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for n in 0..N {
            let b = badge(&numbered(n));
            whole.insert((b.hue, b.emoji));
            *hue.entry(b.hue).or_insert(0u32) += 1;
            *first.entry(b.emoji[0]).or_insert(0u32) += 1;
            *second.entry(b.emoji[1]).or_insert(0u32) += 1;
        }
        // As many draws as there are badges find 1 - 1/e of them.
        assert!((25_000..26_800).contains(&whole.len()), "{}", whole.len());
        assert_eq!((hue.len(), first.len(), second.len()), (10, 64, 64));
        assert!(hue.values().all(|n| (3_800..4_400).contains(n)), "{hue:?}");
        for counts in [first, second] {
            assert!(
                counts.values().all(|n| (500..790).contains(n)),
                "{counts:?}"
            );
        }
    }

    /// Two IDs that begin alike, which is what an impostor who copied the
    /// short ID has, still have badges of their own.
    #[test]
    fn a_copied_short_id_does_not_bring_the_badge_with_it() {
        let mut a = [7u8; 32];
        let mut same = 0;
        let want = badge(&a);
        for n in 0..=255 {
            a[31] = n;
            same += u32::from(n != 7 && badge(&a) == want);
        }
        assert_eq!(same, 0);
    }
}

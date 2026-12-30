//! The emoji both screens show (a short authentication string).
//!
//! Six emoji from a fixed table of 64, so 36 bits. Each comes with a word,
//! because some terminals cannot draw emoji and because people compare
//! more reliably when they can read them out ("dog, apple, key...").
//! All are single code points with no variation selector, so they take two
//! columns in every terminal we know of.

/// One emoji and its word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Emoji {
    /// The emoji.
    pub symbol: &'static str,
    /// A plain word for it.
    pub name: &'static str,
}

/// How many emoji are shown.
pub const SAS_LEN: usize = 6;

/// The table. Its order is part of the protocol.
pub const TABLE: [Emoji; 64] = {
    const fn e(symbol: &'static str, name: &'static str) -> Emoji {
        Emoji { symbol, name }
    }
    [
        e("🐶", "dog"),
        e("🐱", "cat"),
        e("🦁", "lion"),
        e("🐴", "horse"),
        e("🦄", "unicorn"),
        e("🐷", "pig"),
        e("🐘", "elephant"),
        e("🐰", "rabbit"),
        e("🐼", "panda"),
        e("🐓", "rooster"),
        e("🐧", "penguin"),
        e("🐢", "turtle"),
        e("🐟", "fish"),
        e("🐙", "octopus"),
        e("🦋", "butterfly"),
        e("🌷", "tulip"),
        e("🌳", "tree"),
        e("🌵", "cactus"),
        e("🍄", "mushroom"),
        e("🌏", "globe"),
        e("🌙", "moon"),
        e("🌞", "sun"),
        e("🔥", "fire"),
        e("🌊", "wave"),
        e("🍎", "apple"),
        e("🍌", "banana"),
        e("🍇", "grapes"),
        e("🍓", "strawberry"),
        e("🍕", "pizza"),
        e("🍩", "doughnut"),
        e("🎂", "cake"),
        e("🍪", "cookie"),
        e("🥕", "carrot"),
        e("🌽", "corn"),
        e("🍋", "lemon"),
        e("🍒", "cherries"),
        e("🎈", "balloon"),
        e("🎁", "gift"),
        e("🎸", "guitar"),
        e("🎺", "trumpet"),
        e("🔔", "bell"),
        e("🔑", "key"),
        e("🔨", "hammer"),
        e("📌", "pin"),
        e("📎", "paperclip"),
        e("📚", "books"),
        e("🎩", "hat"),
        e("👓", "glasses"),
        e("👑", "crown"),
        e("💡", "bulb"),
        e("🚀", "rocket"),
        e("🚲", "bicycle"),
        e("🚗", "car"),
        e("🚂", "train"),
        e("⚓", "anchor"),
        e("⏰", "clock"),
        e("⚽", "ball"),
        e("🏆", "trophy"),
        e("🎲", "dice"),
        e("🧩", "puzzle"),
        e("🧲", "magnet"),
        e("🔒", "lock"),
        e("🌈", "rainbow"),
        e("⛄", "snowman"),
    ]
};

/// The emoji for a 32-byte SAS key.
pub fn emoji(key: &[u8; 32]) -> [Emoji; SAS_LEN] {
    let mut bits: u64 = 0;
    for b in &key[..8] {
        bits = (bits << 8) | u64::from(*b);
    }
    core::array::from_fn(|i| TABLE[((bits >> (58 - 6 * i)) & 63) as usize])
}

/// One line for a terminal: `🐶 dog  🍎 apple  ...`.
pub fn render(e: &[Emoji; SAS_LEN]) -> String {
    e.iter()
        .map(|x| format!("{} {}", x.symbol, x.name))
        .collect::<Vec<_>>()
        .join("   ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_64_distinct_entries() {
        let mut names: Vec<_> = TABLE.iter().map(|e| e.name).collect();
        let mut syms: Vec<_> = TABLE.iter().map(|e| e.symbol).collect();
        names.sort();
        names.dedup();
        syms.sort();
        syms.dedup();
        assert_eq!(names.len(), 64);
        assert_eq!(syms.len(), 64);
        for e in TABLE {
            assert_eq!(e.symbol.chars().count(), 1, "{}", e.name);
        }
    }

    #[test]
    fn mapping_is_stable() {
        let k = [0u8; 32];
        assert!(emoji(&k).iter().all(|e| e.name == "dog"));
        let mut k = [0u8; 32];
        k[1] = 0b0001_0000; // the second 6-bit group is bits 6..12
        let e = emoji(&k);
        assert_eq!(e[0].name, "dog");
        assert_eq!(e[1].name, "cat");
        assert!(render(&e).starts_with("🐶 dog   🐱 cat"));
    }
}

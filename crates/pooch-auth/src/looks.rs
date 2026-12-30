//! What a name looks like (spike 14): which names could be mistaken for
//! each other, and which pretend to be something Pooch itself says.
//!
//! All of this only decides what an app **says about** a name. It never
//! refuses one: which names are allowed is a rule every device has to agree
//! on, and lives in [`crate::names`] with its own table that doesn't change.
//!
//! ## Comparing ([`looks`], [`alike`])
//!
//! A name is taken apart (NFKD, so that fullwidth, circled and mathematical
//! letters become plain ones), accents are dropped, and letters that look
//! like another one are replaced (`lookalikes.txt`). What isn't a letter or
//! digit is left out if anything else remains: "Ana ✅" and "~Ana~" look
//! like "Ana".
//!
//! That is done twice, because capitals matter: a capital I looks like a
//! small l, but "IVAN" is also just "ivan" in capitals. Two names are alike
//! if either way gives the same.
//!
//! **In one honest alphabet nothing happens** unless somebody else's name
//! gives the same result. Vowel signs and voicing marks of Indic, Thai,
//! Japanese and other scripts are part of the letter and are kept.
//!
//! The table was written by hand and has the common cases of Latin,
//! Cyrillic, Greek, Armenian, Cherokee, Coptic and Lisu. It isn't Unicode's
//! list of confusables (UTS #39).

use std::collections::HashMap;
use std::sync::OnceLock;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

const TABLE: &str = include_str!("lookalikes.txt");

/// The lines of the table: what the code points look like, and them.
fn lines(table: &str) -> impl Iterator<Item = (&str, impl Iterator<Item = Option<char>> + '_)> {
    table
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(':'))
        .map(|(to, from)| {
            let code = |h: &str| u32::from_str_radix(h, 16).ok().and_then(char::from_u32);
            (to.trim(), from.split_whitespace().map(code))
        })
}

fn table() -> &'static HashMap<char, String> {
    static MAP: OnceLock<HashMap<char, String>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for (to, from) in lines(TABLE) {
            for c in from.flatten() {
                match to {
                    "drop" => {
                        map.insert(c, String::new());
                    }
                    "A-Z" => {
                        let run = (u32::from(c)..).filter_map(char::from_u32);
                        map.extend(run.zip('a'..='z').map(|(c, to)| (c, to.to_string())));
                    }
                    _ => {
                        map.insert(c, to.to_string());
                    }
                }
            }
        }
        map
    })
}

/// Accents: marks a letter can do without and still be read as the same
/// one. Other marks (Indic vowel signs, Japanese voicing) make another
/// letter of it.
fn is_accent(c: char) -> bool {
    matches!(u32::from(c),
        0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05C7 | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06ED | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
        | 0xFE20..=0xFE2F)
}

fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

/// The name with every letter as the one it looks like.
fn plain(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match table().get(&c) {
            Some(s) => out.push_str(s),
            None => out.push(c),
        }
    }
    let out = out.to_lowercase();
    let letters: String = out.chars().filter(|c| is_letter(*c)).collect();
    let kept = if letters.is_empty() {
        out.chars().filter(|c| !c.is_whitespace()).collect()
    } else {
        letters
    };
    // Pairs that read as one letter.
    kept.replace("rn", "m").replace("vv", "w")
}

fn taken_apart(name: &str) -> String {
    name.nfkd()
        .filter(|c| !is_accent(*c) && !crate::names::is_hidden(*c))
        .collect()
}

/// What a name looks like, as one or two keys: names that share one could be
/// mistaken for each other. See the module docs.
pub fn looks(name: &str) -> Vec<String> {
    let apart = taken_apart(name);
    let mut keys = vec![plain(&apart), plain(&apart.to_lowercase())];
    keys.dedup();
    keys
}

/// True if the two names could be mistaken for each other.
pub fn alike(a: &str, b: &str) -> bool {
    let b = looks(b);
    looks(a).iter().any(|k| b.contains(k))
}

/// Signs that could pass for the mark of someone you compared numbers with.
fn is_tick(c: char) -> bool {
    matches!(
        c,
        '\u{221A}'
            | '\u{237B}'
            | '\u{23B7}'
            | '\u{2611}'
            | '\u{2705}'
            | '\u{2713}'
            | '\u{2714}'
            | '\u{AA9C}'
            | '\u{1F197}'
            | '\u{1F5F8}'
            | '\u{1F5F9}'
            | '\u{1F6E1}'
    )
}

/// True for a name that says something only Pooch can say: that somebody was
/// checked (in words or with a tick), or that it is one of the names Pooch
/// gives (`you`, `member-3fa2c1`). The obvious ones of those are refused
/// ([`crate::names::normalize_name`]); this finds the others.
pub fn misleading(name: &str) -> bool {
    let given = |k: &String| {
        ["member", "agent", "owner"].iter().any(|p| {
            k.strip_prefix(p).is_some_and(|id| {
                id.chars().count() >= 6
                    && id
                        .chars()
                        .take(6)
                        .all(|c| c.is_ascii_hexdigit() || matches!(c, 'o' | 'l'))
            })
        })
    };
    name.chars().any(is_tick)
        || looks(name)
            .iter()
            .any(|k| k == "you" || k.contains("checked") || k.contains("verified") || given(k))
}

/// True if one word of the name has letters of more than one of the
/// alphabets that look alike. Not wrong by itself ("µTorrent"), but worth
/// knowing about somebody you're looking up.
pub fn mixes_alphabets(name: &str) -> bool {
    let alphabet = |c: char| match u32::from(c) {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x2AF | 0x1D00..=0x1D25 | 0x1E00..=0x1EFF => Some(0),
        0x370..=0x3FF | 0x1F00..=0x1FFF => Some(1),
        0x400..=0x52F => Some(2),
        0x530..=0x58F => Some(3),
        0x13A0..=0x13FF | 0xAB70..=0xABBF => Some(4),
        0x2C80..=0x2CFF => Some(5),
        0xA4D0..=0xA4FF => Some(6),
        _ => None,
    };
    taken_apart(name)
        .split(|c: char| !is_letter(c))
        .any(|word| {
            let mut found = word.chars().filter_map(alphabet);
            found.next().is_some_and(|first| found.any(|a| a != first))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_table_is_read_and_no_letter_is_there_twice() {
        let rows = TABLE
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .count();
        assert_eq!(lines(TABLE).count(), rows);
        let mut seen = std::collections::BTreeSet::new();
        for (to, from) in lines(TABLE) {
            assert!(!to.is_empty());
            for c in from {
                let c = c.unwrap_or_else(|| panic!("not a code point in {to}"));
                assert!(seen.insert(c), "U+{:04X} is there twice", u32::from(c));
            }
        }
        assert!(seen.len() > 300, "{}", seen.len());
    }

    /// The same file is read by the desktop app's tests: its pretend backend
    /// and its own comparing of agents' names must agree with this.
    #[test]
    fn names_compare_as_the_shared_examples_say() {
        for line in include_str!("../tests/vectors/looks.txt")
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let mut part = line.split('\t');
            let (kind, name) = (part.next().unwrap_or(""), part.next().unwrap_or(""));
            let rest: Vec<&str> = part.collect();
            match kind {
                "looks" => assert_eq!(looks(name), rest, "{line}"),
                "alike" => assert!(alike(name, rest[0]), "{line}: {:?}", looks(name)),
                "differ" => assert!(!alike(name, rest[0]), "{line}: {:?}", looks(name)),
                "misleading" => assert!(misleading(name), "{line}"),
                "plain" => {
                    assert!(!misleading(name), "{line}");
                    assert!(!mixes_alphabets(name), "{line}");
                    assert!(crate::names::normalize_name(name).is_ok(), "{line}");
                }
                "mixed" => assert!(mixes_alphabets(name), "{line}"),
                _ => panic!("{line}"),
            }
        }
    }

    #[test]
    fn honest_names_in_many_scripts_are_not_taken_for_each_other() {
        let names: Vec<&str> = include_str!("../tests/vectors/looks.txt")
            .lines()
            .filter_map(|l| l.strip_prefix("plain\t"))
            .collect();
        assert!(names.len() >= 40, "{}", names.len());
        for (i, a) in names.iter().enumerate() {
            for b in &names[i + 1..] {
                assert!(!alike(a, b), "{a} / {b}");
            }
        }
    }

    #[test]
    fn every_letter_of_the_common_disguises_is_seen_through() {
        let word = "abcdefghijklmnopqrstuvwxyz";
        // Bold, script, fraktur, double-struck, sans, monospace, fullwidth,
        // circled, and the white-on-black ones.
        for start in [
            0x1D41Au32, 0x1D4EA, 0x1D51E, 0x1D552, 0x1D5BA, 0x1D68A, 0xFF41, 0x24D0, 0x1F150,
            0x1F170,
        ] {
            let disguised: String = (start..start + 26).filter_map(char::from_u32).collect();
            assert!(alike(&disguised, word), "from U+{start:X}: {disguised}");
        }
    }
}

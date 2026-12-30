//! Display names (spike 7; design-decisions "Names").
//!
//! A member sets their own name per community with a signed `profile_set`
//! entry. Names are **not unique**: two people may both be "Ana". So that
//! people can be told apart, apps always show a **badge** made from the
//! member's identity ([`badge()`]) next to the name, and flag names that look
//! like another member's ([`crate::looks`]).
//!
//! ## Rules for a name ([`normalize_name`])
//!
//! - Unicode NFKC, then every kind of white space becomes one plain space,
//!   runs of spaces collapse, and the ends are trimmed.
//! - 1 to [`MAX_NAME_CHARS`] characters.
//! - No control characters, no invisible characters (zero-width spaces and
//!   joiners, fillers, tag characters, variation selectors, soft hyphen…)
//!   and no bidirectional controls (which can make text read backwards).
//! - At most [`MAX_MARKS`] combining marks in a row (no "Zalgo" text that
//!   spills over the lines around it).
//! - Not one of the names apps make up: `you`, `member-xxxxxx`,
//!   `agent-xxxxxx`, or a common lookalike of one. An agent's name comes
//!   from its owner's cert and is always shown with the agent badge; a
//!   person can't take that form.
//!
//! The resolver accepts a `profile_set` only if its name is already in
//! this normal form ([`check_stored_name`]), so every app shows the same
//! characters. An empty name clears the profile.
//!
//! ## The rule and the display are apart (spike 14)
//!
//! Which names are refused is a rule that every device must agree on: if
//! one accepts a `profile_set` that another rejects, they see different
//! communities. So the comparing used for the made-up names above
//! (`rule_skeleton`) keeps the small table of spike 7 and must not change.
//! What an app *says* about a name comes from [`crate::looks`], which has a
//! larger table and can grow.
//!
//! The rules depend on the Unicode tables of the `unicode-normalization`
//! crate. A future Unicode version could normalise a rare character
//! differently; a real release would pin the version in the protocol.

use std::fmt;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

pub use crate::badge::{BADGE_HUES, Badge, badge};
pub use crate::looks::{alike, looks, misleading, mixes_alphabets};

/// The longest name, in characters (after normalisation).
pub const MAX_NAME_CHARS: usize = 32;
/// The most combining marks allowed in a row.
pub const MAX_MARKS: usize = 2;

/// Why a name or avatar was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    /// Nothing left after trimming.
    Empty,
    /// Longer than [`MAX_NAME_CHARS`].
    TooLong,
    /// Contains a control character (a line break, a tab…).
    Control,
    /// Contains an invisible character.
    Invisible,
    /// Contains a character that changes text direction.
    Bidi,
    /// Too many accents stacked on one letter.
    TooManyMarks,
    /// Looks like a name Pooch makes up (`you`, `member-…`, `agent-…`).
    Reserved,
    /// Not in normal form (a signed name must already be normalised).
    NotNormalized,
    /// The avatar is not one emoji or a colour.
    BadAvatar,
}

impl NameError {
    /// The problem in plain words.
    pub fn words(self) -> &'static str {
        match self {
            NameError::Empty => "a name can't be empty",
            NameError::TooLong => "a name can be at most 32 characters",
            NameError::Control => "a name can't contain line breaks or tabs",
            NameError::Invisible => "a name can't contain invisible characters",
            NameError::Bidi => "a name can't contain characters that flip the text direction",
            NameError::TooManyMarks => "a name can't stack that many accents on one letter",
            NameError::Reserved => {
                "that name looks like one Pooch gives people or agents; pick another"
            }
            NameError::NotNormalized => "the name isn't in normal form",
            NameError::BadAvatar => "an avatar is one emoji or one of the colours",
        }
    }
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.words())
    }
}

impl std::error::Error for NameError {}

/// Bidirectional controls: marks, embeddings, overrides and isolates.
fn is_bidi_control(c: char) -> bool {
    matches!(c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Characters that draw nothing (format characters, fillers, tags,
/// variation selectors). Bidi controls are reported separately.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}'
        | '\u{034F}'
        | '\u{0600}'..='\u{0605}'
        | '\u{06DD}'
        | '\u{070F}'
        | '\u{08E2}'
        | '\u{115F}'
        | '\u{1160}'
        | '\u{17B4}'
        | '\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}'..='\u{200D}'
        | '\u{2060}'..='\u{2064}'
        | '\u{206A}'..='\u{206F}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FEFF}'
        | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}'
        | '\u{110CD}'
        | '\u{13430}'..='\u{1343F}'
        | '\u{1BCA0}'..='\u{1BCA3}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E007F}'
        | '\u{E0100}'..='\u{E01EF}')
}

/// True for a character that draws nothing or changes text direction
/// (what names refuse; topics use it too).
pub fn is_hidden(c: char) -> bool {
    is_invisible(c) || is_bidi_control(c)
}

/// The longest channel topic, in characters.
pub const MAX_TOPIC_CHARS: usize = 250;

/// Why a topic isn't allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopicError {
    /// Over [`MAX_TOPIC_CHARS`].
    TooLong,
    /// A line break, tab or other control character.
    Control,
    /// An invisible or direction-changing character.
    Hidden,
    /// Spaces at either end (topics are stored trimmed).
    NotTrimmed,
}

impl TopicError {
    /// Plain words.
    pub fn words(self) -> &'static str {
        match self {
            TopicError::TooLong => "a topic can be at most 250 characters",
            TopicError::Control => "a topic is one line, without tabs",
            TopicError::Hidden => {
                "a topic can't contain invisible or direction-changing characters"
            }
            TopicError::NotTrimmed => "a topic can't start or end with spaces",
        }
    }
}

/// A stored topic: empty (no topic), or one trimmed line of at most
/// [`MAX_TOPIC_CHARS`] with no hidden characters. Emoji joiners and
/// variation selectors are allowed.
pub fn check_topic(t: &str) -> Result<(), TopicError> {
    if t.trim() != t {
        return Err(TopicError::NotTrimmed);
    }
    if t.chars().count() > MAX_TOPIC_CHARS {
        return Err(TopicError::TooLong);
    }
    if t.chars().any(char::is_control) {
        return Err(TopicError::Control);
    }
    if t.chars()
        .any(|c| is_hidden(c) && !matches!(c, '\u{200D}' | '\u{FE0F}'))
    {
        return Err(TopicError::Hidden);
    }
    Ok(())
}

/// Normalises a name someone typed, or says why it can't be a name.
pub fn normalize_name(input: &str) -> Result<String, NameError> {
    let nfkc: String = input.nfkc().collect();
    let mut out = String::with_capacity(nfkc.len());
    let mut marks = 0;
    let mut space = false;
    for c in nfkc.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if is_bidi_control(c) {
            return Err(NameError::Bidi);
        }
        if c.is_control() {
            return Err(NameError::Control);
        }
        if is_invisible(c) {
            return Err(NameError::Invisible);
        }
        if is_combining_mark(c) {
            marks += 1;
            if marks > MAX_MARKS {
                return Err(NameError::TooManyMarks);
            }
        } else {
            marks = 0;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    let n = out.chars().count();
    if n == 0 {
        return Err(NameError::Empty);
    }
    if n > MAX_NAME_CHARS {
        return Err(NameError::TooLong);
    }
    if is_reserved(&out) {
        return Err(NameError::Reserved);
    }
    Ok(out)
}

/// The resolver's check on a signed name: empty (clear), or already
/// normalised.
pub fn check_stored_name(name: &str) -> Result<(), NameError> {
    if name.is_empty() {
        return Ok(());
    }
    match normalize_name(name) {
        Ok(n) if n == name => Ok(()),
        Ok(_) => Err(NameError::NotNormalized),
        Err(e) => Err(e),
    }
}

/// Avatars: `hue:N` for one of the [`BADGE_HUES`] colours, or one emoji
/// (up to 8 code points, so flags, skin tones and joined emoji fit; no
/// letters, digits, spaces or controls).
pub fn check_avatar(a: &str) -> Result<(), NameError> {
    if let Some(n) = a.strip_prefix("hue:") {
        return match n.parse::<u8>() {
            Ok(h) if h < BADGE_HUES && n.len() == 1 => Ok(()),
            _ => Err(NameError::BadAvatar),
        };
    }
    let count = a.chars().count();
    let ok = (1..=8).contains(&count)
        && a.len() <= 32
        && a.chars().all(|c| {
            !c.is_ascii_alphanumeric()
                && !c.is_whitespace()
                && !c.is_control()
                && !is_bidi_control(c)
                && (!is_invisible(c) || c == '\u{200D}' || c == '\u{FE0F}')
                && !is_combining_mark(c)
                && u32::from(c) >= 0x2000
        });
    if ok {
        Ok(())
    } else {
        Err(NameError::BadAvatar)
    }
}

/// One character's look-alike replacement, before case folding. Part of the
/// rule for made-up names: don't change it (see the module docs).
fn confusable_char(c: char) -> Option<&'static str> {
    Some(match c {
        // Cyrillic capitals that look Latin.
        'А' => "A",
        'В' => "B",
        'Е' | 'Ё' => "E",
        'К' => "K",
        'М' => "M",
        'Н' => "H",
        'О' => "O",
        'Р' => "P",
        'С' => "C",
        'Т' => "T",
        'Х' => "X",
        'У' => "Y",
        'І' | 'Ӏ' => "l",
        'Ј' => "J",
        'Ѕ' => "S",
        // Cyrillic small letters.
        'а' => "a",
        'е' | 'ё' => "e",
        'о' => "o",
        'р' => "p",
        'с' => "c",
        'у' => "y",
        'х' => "x",
        'і' => "i",
        'ј' => "j",
        'ѕ' => "s",
        'һ' => "h",
        'ԁ' => "d",
        'ԛ' => "q",
        'ԝ' => "w",
        'ӏ' => "l",
        'к' => "k",
        'м' => "m",
        'т' => "t",
        'н' => "h",
        'в' => "b",
        'ь' => "b",
        'п' => "n",
        'г' => "r",
        // Greek capitals that look Latin.
        'Α' => "A",
        'Β' => "B",
        'Ε' => "E",
        'Ζ' => "Z",
        'Η' => "H",
        'Ι' => "l",
        'Κ' => "K",
        'Μ' => "M",
        'Ν' => "N",
        'Ο' => "O",
        'Ρ' => "P",
        'Τ' => "T",
        'Υ' => "Y",
        'Χ' => "X",
        // Greek small letters.
        'α' => "a",
        'ο' => "o",
        'ν' => "v",
        'ρ' => "p",
        'τ' => "t",
        'υ' => "u",
        'ι' => "i",
        'κ' => "k",
        'χ' => "x",
        'ε' => "e",
        'η' => "n",
        'β' => "b",
        // Latin and ASCII lookalikes.
        'I' | '1' | '|' | 'ǀ' | 'ı' => "l",
        '0' => "o",
        'ſ' => "f",
        _ => return None,
    })
}

/// A "what it looks like" key, only for telling whether a name looks like
/// one Pooch makes up. Part of a rule: don't change it (see the module docs).
fn rule_skeleton(name: &str) -> String {
    let mut mapped = String::with_capacity(name.len());
    for c in name.nfkd() {
        if is_combining_mark(c) || is_invisible(c) || is_bidi_control(c) {
            continue;
        }
        match confusable_char(c) {
            Some(s) => mapped.push_str(s),
            None => mapped.push(c),
        }
    }
    let mut folded: String = mapped
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-' | '.' | '·' | '\'' | '’'))
        .collect();
    // Pairs that read as one letter.
    for (from, to) in [("rn", "m"), ("vv", "w")] {
        while folded.contains(from) {
            folded = folded.replace(from, to);
        }
    }
    folded
}

/// Names apps make up, which people can't take: `you`, `member-xxxxxx`
/// and `agent-xxxxxx` (six hex digits), and lookalikes of them.
fn is_reserved(name: &str) -> bool {
    let s = rule_skeleton(name);
    if s == "you" {
        return true;
    }
    // The separator is dropped by the skeleton: "member3fa2c1".
    for prefix in ["member", "agent"] {
        if let Some(rest) = s.strip_prefix(prefix)
            && rest.len() >= 6
            && rest
                .chars()
                .take(6)
                .all(|c| c.is_ascii_hexdigit() || matches!(c, 'o' | 'l'))
        {
            return true;
        }
    }
    false
}

/// A safety number for two identities: 12 groups of 5 digits, the same
/// on both sides (order-independent). Comparing it in person (or on a
/// call) confirms that each sees the other's real key, not someone using
/// the same name. Hashing is BLAKE3, from `pooch-crypto`.
pub fn safety_number(a: &[u8; 32], b: &[u8; 32]) -> String {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut input = Vec::with_capacity(16 + 64);
    input.extend_from_slice(b"pooch-safety-v1:");
    input.extend_from_slice(lo);
    input.extend_from_slice(hi);
    let h = pooch_crypto::hash_blake3(&input);
    let mut groups = Vec::with_capacity(12);
    // 12 groups of 5 decimal digits from 12 x 20 bits of the hash.
    let bits = &h.0;
    for i in 0..12 {
        let start = i * 20;
        let mut v: u32 = 0;
        for j in 0..20 {
            let bit = start + j;
            let byte = bits[bit / 8];
            v = (v << 1) | u32::from((byte >> (7 - bit % 8)) & 1);
        }
        groups.push(format!("{:05}", v % 100_000));
    }
    groups.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_space_and_compatibility_forms() {
        assert_eq!(normalize_name("  Ana   María ").unwrap(), "Ana María");
        assert_eq!(normalize_name("Ana\u{00A0}B").unwrap(), "Ana B");
        // Fullwidth letters fold to ASCII under NFKC.
        assert_eq!(normalize_name("Ａｎａ").unwrap(), "Ana");
        // Composed and decomposed é give the same name.
        assert_eq!(
            normalize_name("Jose\u{0301}").unwrap(),
            normalize_name("José").unwrap()
        );
    }

    #[test]
    fn refuses_controls_invisibles_and_bidi() {
        assert_eq!(normalize_name("A\u{0007}na"), Err(NameError::Control));
        assert_eq!(normalize_name("A\u{200B}na"), Err(NameError::Invisible));
        assert_eq!(normalize_name("A\u{200D}na"), Err(NameError::Invisible));
        assert_eq!(normalize_name("A\u{2063}na"), Err(NameError::Invisible));
        assert_eq!(normalize_name("\u{3164}"), Err(NameError::Invisible));
        assert_eq!(normalize_name("Ana\u{E0041}"), Err(NameError::Invisible));
        assert_eq!(normalize_name("Ana\u{FE0F}"), Err(NameError::Invisible));
        assert_eq!(normalize_name("\u{202E}anA"), Err(NameError::Bidi));
        assert_eq!(normalize_name("Ana\u{2066}x"), Err(NameError::Bidi));
        assert_eq!(normalize_name("Ana\u{200F}"), Err(NameError::Bidi));
        // A line break is white space: it becomes a space.
        assert_eq!(normalize_name("Ana\nB").unwrap(), "Ana B");
    }

    #[test]
    fn length_and_marks() {
        assert_eq!(normalize_name("   "), Err(NameError::Empty));
        assert_eq!(normalize_name(""), Err(NameError::Empty));
        let long = "a".repeat(MAX_NAME_CHARS);
        assert_eq!(normalize_name(&long).unwrap(), long);
        assert_eq!(normalize_name(&format!("{long}b")), Err(NameError::TooLong));
        // 32 CJK characters are fine (characters, not bytes).
        assert!(normalize_name(&"名".repeat(32)).is_ok());
        assert_eq!(
            normalize_name("x\u{0301}\u{0302}\u{0303}"),
            Err(NameError::TooManyMarks)
        );
        assert!(normalize_name("Ngu\u{0303}\u{0301}").is_ok());
    }

    #[test]
    fn made_up_names_are_reserved() {
        for n in [
            "you",
            "YOU",
            "member-3fa2c1",
            "agent-645e26",
            "agent-645e26 (helper)",
            "Member 3FA2C1",
            "mеmber-3fa2c1", // Cyrillic е
        ] {
            assert_eq!(normalize_name(n), Err(NameError::Reserved), "{n}");
        }
        assert!(normalize_name("member of the pack").is_ok());
        assert!(normalize_name("agent smith").is_ok());
        assert!(normalize_name("Youssef").is_ok());
    }

    #[test]
    fn stored_names_must_be_normal() {
        assert_eq!(check_stored_name(""), Ok(()));
        assert_eq!(check_stored_name("Ana"), Ok(()));
        assert_eq!(check_stored_name(" Ana"), Err(NameError::NotNormalized));
        assert_eq!(
            check_stored_name("Jose\u{0301}"),
            Err(NameError::NotNormalized)
        );
        assert_eq!(check_stored_name("A\u{200B}"), Err(NameError::Invisible));
    }

    /// The rule must not move with the larger table of spike 14: a device
    /// that refuses a name others accept sees another community. What the
    /// rule doesn't refuse is flagged instead.
    #[test]
    fn the_rule_for_made_up_names_is_still_the_one_of_spike_7() {
        for (rule, name) in [
            ("member3fa2cl", "mеmbеr-3fa2c1"), // Cyrillic е
            ("Ꮇember3fa2cl", "Ꮇember-3fa2c1"), // Cherokee, not in the rule
            ("yօu", "yօu"),                    // Armenian, not in the rule
            ("owner3fa2cl", "owner-3fa2c1"),
            ("bjøm", "Bjørn"),
            ("lvan", "Ivan"),
            ("रम", "राम"),
            ("ana✅", "Ana ✅"),
        ] {
            assert_eq!(rule_skeleton(name), rule.to_lowercase(), "{name}");
        }
        assert_eq!(normalize_name("mеmbеr-3fa2c1"), Err(NameError::Reserved));
        for name in ["Ꮇember-3fa2c1", "yօu", "owner-3fa2c1"] {
            assert!(normalize_name(name).is_ok(), "{name}");
            assert!(misleading(name), "{name}");
        }
    }

    #[test]
    fn avatars() {
        assert_eq!(check_avatar("🦊"), Ok(()));
        assert_eq!(check_avatar("👍🏽"), Ok(()));
        assert_eq!(check_avatar("👩‍💻"), Ok(()));
        assert_eq!(check_avatar("🇳🇿"), Ok(()));
        assert_eq!(check_avatar("hue:3"), Ok(()));
        for bad in ["", "hue:10", "hue:x", "A", "a🦊", "🦊 ", "\u{202E}🦊", "x"] {
            assert_eq!(check_avatar(bad), Err(NameError::BadAvatar), "{bad:?}");
        }
    }

    #[test]
    fn safety_numbers_match_both_ways() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let n = safety_number(&a, &b);
        assert_eq!(n, safety_number(&b, &a));
        assert_eq!(n.split(' ').count(), 12);
        assert!(n.split(' ').all(|g| g.len() == 5));
        assert_ne!(n, safety_number(&a, &[3u8; 32]));
    }
}

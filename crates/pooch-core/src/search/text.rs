//! What "matches" means: the words of a search against a message's text.
//!
//! - Case, accents, and other ways to write the same letter don't count:
//!   both sides are [`fold`]ed first (compatibility decomposition, marks
//!   dropped, lower case).
//! - A word matches from the start of a word on (`dep` finds `deploy`), a
//!   quoted phrase only as whole words, in that order, with that
//!   punctuation.
//! - Scripts written without spaces (Chinese, Japanese, Thai, …) have no
//!   word starts to go by, and emoji are no words: they match anywhere.

use std::ops::Range;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Longest text shown of a result, in characters.
const SHOWN: usize = 240;
/// ... of which this many come before the first match, if it is cut.
const LEAD: usize = 60;

/// Marks that only change how a letter is said or look (accents, Hebrew
/// points, Arabic short vowels), characters nobody sees, and what only
/// colours an emoji. Vowel signs that are letters of their own (Hindi,
/// Thai) stay.
fn dropped(c: char) -> bool {
    matches!(u32::from(c),
        0x00AD | 0x034F | 0x061C | 0x180B..=0x180E | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF
        | 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
        | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        | 0x0610..=0x061A | 0x0640 | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC
        | 0x1F3FB..=0x1F3FF | 0xE0100..=0xE01EF)
}

/// Letters that decomposition leaves alone but people type without the
/// extra stroke, and punctuation that keyboards "improve".
fn special(c: char) -> Option<&'static str> {
    Some(match c {
        'ß' => "ss",
        'æ' => "ae",
        'œ' => "oe",
        'ø' => "o",
        'ł' => "l",
        'đ' => "d",
        'ħ' => "h",
        'ı' => "i",
        'ς' => "σ",
        '‘' | '’' | 'ʼ' | '′' => "'",
        '“' | '”' | '„' | '«' | '»' => "\"",
        '‐' | '‑' | '–' | '—' | '−' => "-",
        _ => return None,
    })
}

/// One character, folded: nothing, one, or a few characters.
fn each(c: char, out: &mut impl FnMut(char)) {
    if c.is_ascii() {
        return out(c.to_ascii_lowercase());
    }
    for d in std::iter::once(c).nfkd().filter(|d| !dropped(*d)) {
        for l in d.to_lowercase().filter(|l| !dropped(*l)) {
            match special(l) {
                Some(s) => s.chars().for_each(&mut *out),
                None => out(l),
            }
        }
    }
}

/// `s` as it is compared: folded, with every run of white space as one
/// space.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        each(c, &mut |f| push(&mut out, f));
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn push(out: &mut String, c: char) {
    if !c.is_whitespace() {
        out.push(c);
    } else if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
}

/// Written without spaces between words.
fn no_spaces(c: char) -> bool {
    matches!(u32::from(c),
        0x0E00..=0x0FFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x2E80..=0x2FDF | 0x3005..=0x3007
        | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0x3400..=0x4DBF | 0x4E00..=0xA4CF
        | 0xAA60..=0xAA7F | 0xF900..=0xFAFF | 0x1B000..=0x1B16F | 0x20000..=0x3FFFF)
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c)
}

/// Whether a word can end between `a` and `b`, or start there.
fn boundary(a: Option<char>, b: Option<char>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => !in_word(a) || !in_word(b) || no_spaces(a) || no_spaces(b),
        _ => true,
    }
}

/// One thing a message must have in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    folded: String,
    /// Has to end where a word ends (a quoted phrase).
    whole: bool,
}

impl Term {
    /// A word as someone typed it. Punctuation around it doesn't count
    /// ("hello," finds "hello") unless there is nothing else. `None` if
    /// nothing is left to look for.
    pub fn word(s: &str) -> Option<Term> {
        let folded = fold(s);
        let bare = folded.trim_matches(|c| " ,.;:!?()[]{}\"'".contains(c));
        let folded = if bare.is_empty() { &folded } else { bare };
        Term::new(folded, false)
    }

    /// What someone put in quotes. `closed`: they typed the second quote
    /// too; until then the last word may go on.
    pub fn phrase(s: &str, closed: bool) -> Option<Term> {
        Term::new(&fold(s), closed)
    }

    fn new(folded: &str, whole: bool) -> Option<Term> {
        (!folded.is_empty()).then(|| Term {
            folded: folded.into(),
            whole,
        })
    }

    /// Where it occurs in folded text, from byte `from` on.
    fn find(&self, text: &str, mut from: usize) -> Option<Range<usize>> {
        let step = self.folded.chars().next().map_or(1, char::len_utf8);
        loop {
            let start = from + text.get(from..)?.find(&self.folded)?;
            let end = start + self.folded.len();
            let first = text[start..].chars().next();
            let last = text[..end].chars().next_back();
            if boundary(text[..start].chars().next_back(), first)
                && (!self.whole || boundary(last, text[end..].chars().next()))
            {
                return Some(start..end);
            }
            from = start + step;
        }
    }

    /// Whether folded text has it.
    pub fn is_in(&self, text: &str) -> bool {
        self.find(text, 0).is_some()
    }
}

/// The text with `||hidden parts||` covered, as they are on screen until
/// someone clicks them. Searching still finds what they say.
pub fn hide_spoilers(s: &str) -> std::borrow::Cow<'_, str> {
    const MARK: &str = "||";
    if !s.contains(MARK) {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find(MARK) {
        let inside = &rest[open + MARK.len()..];
        match inside.find(MARK) {
            Some(n) if n > 0 => {
                out.push_str(&rest[..open]);
                out.push_str("▒▒▒");
                rest = &inside[n + MARK.len()..];
            }
            _ => {
                out.push_str(&rest[..open + MARK.len()]);
                rest = inside;
            }
        }
    }
    out.push_str(rest);
    out.into()
}

/// The text without the marks for **bold**, ~~struck~~ and `code`, which
/// the screen shows as looks. Only clear pairs go; anything else, and all
/// that is inside code, stays as it was typed.
pub fn without_marks(s: &str) -> String {
    const BLOCK: &str = "```";
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(inside) = rest.strip_prefix(BLOCK) {
            let n = inside
                .find(BLOCK)
                .map_or(rest.len(), |n| n + 2 * BLOCK.len());
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        }
        if let Some(next) = rest.strip_prefix('\\')
            && next.starts_with(['*', '~', '`', '\\'])
        {
            out.push_str(&next[..1]);
            rest = &next[1..];
            continue;
        }
        if let Some(inside) = rest.strip_prefix('`')
            && let Some(n) = inside.find('`').filter(|n| *n > 0)
        {
            out.push_str(&inside[..n]);
            rest = &inside[n + 1..];
            continue;
        }
        let pair = ["**", "~~"].into_iter().find_map(|m| {
            let inside = rest.strip_prefix(m)?;
            let (text, after) = inside.split_once(m)?;
            let tight = !text.is_empty() && text.trim() == text;
            tight.then_some((text, after))
        });
        if let Some((text, after)) = pair {
            // `text` has no such pair in it, so this goes two deep at most.
            out.push_str(&without_marks(text));
            rest = after;
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A piece of a result's text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Piece {
    /// The text.
    pub text: String,
    /// It is what was searched for: mark it.
    pub hit: bool,
}

/// Where in `src` (not folded) any of the terms are, in order, without
/// overlaps, and never cutting an accent or an emoji in two.
fn hits(src: &str, terms: &[Term]) -> Vec<Range<usize>> {
    // Folded text, and for each byte of it the character it came from.
    let mut folded = String::new();
    let mut from: Vec<Range<usize>> = Vec::new();
    for (at, c) in src.char_indices() {
        each(c, &mut |f| push(&mut folded, f));
        from.resize(folded.len(), at..at + c.len_utf8());
    }
    let mut found: Vec<Range<usize>> = Vec::new();
    for t in terms {
        let mut at = 0;
        while let Some(r) = t.find(&folded, at) {
            at = r.end;
            if let (Some(a), Some(b)) = (from.get(r.start), from.get(r.end - 1)) {
                found.push(grow(src, a.start..b.end));
            }
        }
    }
    found.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in found {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

const JOINER: char = '\u{200D}';

/// Takes in the marks after a match, and all of an emoji made of several.
fn grow(src: &str, mut r: Range<usize>) -> Range<usize> {
    while let Some(c) = src[r.end..].chars().next() {
        if !dropped(c) && !src[..r.end].ends_with(JOINER) {
            break;
        }
        r.end += c.len_utf8();
    }
    while src[..r.start].ends_with(JOINER) {
        let before = src[..r.start].trim_end_matches(dropped);
        r.start = before.char_indices().next_back().map_or(0, |(i, _)| i);
    }
    r
}

/// `src` cut into what matches and what is between, shortened around the
/// first match if it is long.
pub fn mark(src: &str, terms: &[Term]) -> Vec<Piece> {
    let hits = hits(src, terms);
    let window = window(src, hits.first().map_or(0, |r| r.start));
    let mut out: Vec<Piece> = Vec::new();
    let mut add = |text: &str, hit: bool| {
        if !text.is_empty() {
            out.push(Piece {
                text: text.into(),
                hit,
            });
        }
    };
    if window.start > 0 {
        add("…", false);
    }
    let mut at = window.start;
    for r in hits {
        let r = r.start.max(at)..r.end.min(window.end);
        if r.start >= r.end {
            continue;
        }
        add(&src[at..r.start], false);
        add(&src[r.clone()], true);
        at = r.end;
    }
    add(&src[at..window.end], false);
    if window.end < src.len() {
        add("…", false);
    }
    out
}

/// The part of `src` to show so that the match at `hit` is in it.
fn window(src: &str, hit: usize) -> Range<usize> {
    if src.chars().nth(SHOWN).is_none() {
        return 0..src.len();
    }
    let back = |n: usize| src[..hit].char_indices().rev().nth(n - 1).map(|(i, _)| i);
    let start = match back(LEAD) {
        None | Some(0) => 0,
        // Start with a whole word, if there is one.
        Some(i) => src[i..hit]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map_or(i, |(n, c)| i + n + c.len_utf8()),
    };
    let end = src[start..]
        .char_indices()
        .nth(SHOWN)
        .map_or(src.len(), |(i, _)| start + i);
    start..end
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn hidden_parts_stay_covered() {
        assert_eq!(hide_spoilers("it was ||the butler|| ok"), "it was ▒▒▒ ok");
        assert_eq!(hide_spoilers("||a||||b||"), "▒▒▒▒▒▒");
        assert_eq!(hide_spoilers("a || b"), "a || b");
        assert_eq!(hide_spoilers("plain"), "plain");
    }

    #[test]
    fn results_leave_out_the_marks_for_bold_and_code() {
        let shown = [
            ("shall we do **board games**?", "shall we do board games?"),
            ("~~no~~ **yes, ~~maybe~~ `so`**", "no yes, maybe so"),
            ("run `a ** b ** c` now", "run a ** b ** c now"),
            ("2 ** 3 ** 4, a ~~ b", "2 ** 3 ** 4, a ~~ b"),
            ("**open, `open", "**open, `open"),
            (r"\*\*as typed\*\*", "**as typed**"),
            ("```\n**x** `y`\n``` **z**", "```\n**x** `y`\n``` z"),
            ("```never closed **x**", "```never closed **x**"),
            ("**čaj 🍵**", "čaj 🍵"),
        ];
        for (typed, want) in shown {
            assert_eq!(without_marks(typed), want, "{typed}");
        }
        let terms = [Term::word("games").unwrap()];
        let text = mark(&without_marks("**board games**"), &terms);
        assert_eq!(text.len(), 2);
        assert!(text[1].hit && text[1].text == "games");
    }

    fn finds(word: &str, text: &str) -> bool {
        Term::word(word).unwrap().is_in(&fold(text))
    }

    fn phrase(p: &str, text: &str) -> bool {
        Term::phrase(p, true).unwrap().is_in(&fold(text))
    }

    /// The text with matches in brackets.
    fn marked(words: &[&str], text: &str) -> String {
        let terms: Vec<Term> = words.iter().filter_map(|w| Term::word(w)).collect();
        mark(text, &terms)
            .iter()
            .map(|p| match p.hit {
                true => format!("[{}]", p.text),
                false => p.text.clone(),
            })
            .collect()
    }

    #[test]
    fn case_and_accents_dont_count_either_way_round() {
        for (a, b) in [
            ("cafe", "Un CAFÉ, s'il vous plaît"),
            ("CAFÉ", "cafe"),
            ("cafe\u{301}", "café"),
            ("strasse", "Hauptstraße, Straße"),
            ("STRASSE", "straße"),
            ("istanbul", "İstanbul"),
            ("tieng viet", "Tiếng Việt"),
            ("smorrebrod", "Smørrebrød"),
            ("lodz", "Łódź"),
            ("ΟΔΥΣΣΕΥΣ", "Οδυσσεύς"),
            ("елка", "Ёлка"),
            ("שלום", "שָׁלוֹם"),
            ("مرحبا", "مَرْحَبًا"),
            ("don't", "I don’t know"),
            ("fi", "ﬁle"),
            ("abc", "ＡＢＣ"),
        ] {
            assert!(finds(a, b), "{a} in {b}");
        }
        assert!(!finds("cafe", "decaf"));
    }

    #[test]
    fn a_word_matches_from_its_start_only() {
        assert!(finds("dep", "time to deploy"));
        assert!(finds("deploy", "re-deploy"));
        assert!(finds("bar", "foo_bar"));
        assert!(!finds("ploy", "time to deploy"));
        assert!(!finds("deployed", "deploy"));
        // A false start doesn't hide a real one.
        assert!(finds("ana", "banana ana"));
        assert!(finds("aa", "xaaa aa"));
        assert!(finds("hello,", "Hello world"));
        assert!(finds("c++", "I like C++ a lot"));
        assert!(!finds("c++", "vitamin C"));
        assert!(finds("?", "really?"));
        assert!(finds("example.com/a", "see https://example.com/a/b"));
    }

    #[test]
    fn a_phrase_matches_whole_words_in_order_with_their_punctuation() {
        let text = "Deploy it at 3.15, then\n  go home";
        assert!(phrase("deploy it", text));
        assert!(phrase("then go home", text));
        assert!(phrase("3.15", text));
        assert!(!phrase("it deploy", text));
        assert!(!phrase("deploy at", text));
        assert!(!phrase("go hom", text), "a word cut short");
        assert!(!phrase("eploy it", text));
        assert!(!phrase("3 15", text));
        // Still being typed: the last word may go on.
        assert!(Term::phrase("go hom", false).unwrap().is_in(&fold(text)));
    }

    #[test]
    fn scripts_without_spaces_and_emoji_match_anywhere() {
        assert!(finds("東京", "明日は東京へ行く"));
        assert!(finds("天氣", "今天天氣很好"));
        assert!(finds("ภาษา", "ฉันพูดภาษาไทย"));
        assert!(phrase("東京", "明日は東京へ行く"));
        assert!(finds("अच्छा", "बहुत अच्छा"));
        assert!(!finds("की", "क्या"), "another vowel is another word");
        assert!(finds("안녕", "여러분 안녕하세요"));
        assert!(finds("🎉", "done🎉🎉"));
        assert!(finds("👍", "ok 👍🏽"));
        assert!(finds("❤", "I ❤️ this"));
        assert!(!finds("🎉", "no party"));
    }

    #[test]
    fn nothing_visible_is_nothing_to_look_for() {
        assert_eq!(Term::word(""), None);
        assert_eq!(Term::word("\u{200B}"), None);
        assert_eq!(Term::phrase("  ", true), None);
    }

    #[test]
    fn marks_what_matched_in_the_text_as_it_was_written() {
        assert_eq!(marked(&["cafe"], "Le Café!"), "Le [Café]!");
        assert_eq!(marked(&["cafe"], "Le Cafe\u{301}!"), "Le [Cafe\u{301}]!");
        assert_eq!(marked(&["strass"], "Straße 3"), "[Straß]e 3");
        assert_eq!(
            marked(&["dep", "deploy"], "Deploy depot"),
            "[Deploy] [dep]ot"
        );
        assert_eq!(marked(&["👍"], "ok 👍🏽 x"), "ok [👍🏽] x");
        let family = "👨\u{200D}👩\u{200D}👧";
        assert_eq!(
            marked(&["👨"], &format!("a {family} b")),
            format!("a [{family}] b")
        );
        assert_eq!(
            marked(&["👧"], &format!("a {family} b")),
            format!("a [{family}] b")
        );
        assert_eq!(marked(&["x"], "nothing"), "nothing");
    }

    #[test]
    fn a_long_text_is_cut_around_the_first_match() {
        let text = format!("{} needle {}", "før ".repeat(200), "after ".repeat(200));
        let shown = marked(&["needle"], &text);
        assert!(shown.starts_with("…før "), "{shown}");
        assert!(shown.contains("[needle]"));
        assert!(shown.ends_with('…'));
        assert!(shown.chars().count() <= SHOWN + 4, "{shown}");
        // Nothing to point at: the beginning.
        assert!(marked(&[], &text).starts_with("før "));
    }

    proptest! {
        #[test]
        fn folding_twice_changes_nothing(s in "\\PC{0,40}") {
            let once = fold(&s);
            prop_assert_eq!(fold(&once), once);
        }

        #[test]
        fn pieces_add_up_to_the_text(s in "\\PC{0,60}", w in "\\PC{1,3}") {
            let terms: Vec<Term> = Term::word(&w).into_iter().collect();
            let pieces = mark(&s, &terms);
            let all: String = pieces.iter().map(|p| p.text.as_str()).collect();
            prop_assert_eq!(&all, &s);
            // Marked if, and only if, it matches.
            let is_in = terms.iter().any(|t| t.is_in(&fold(&s)));
            prop_assert_eq!(pieces.iter().any(|p| p.hit), is_in);
        }

        #[test]
        fn every_word_of_a_text_finds_it(s in "\\PC{0,60}") {
            for w in s.split_whitespace() {
                if let Some(t) = Term::word(w) {
                    prop_assert!(t.is_in(&fold(&s)), "{:?} in {:?}", w, s);
                }
            }
        }
    }
}

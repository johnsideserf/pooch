//! What someone typed into the search box.
//!
//! Words, phrases in quotes, and three filters: `from:ana`, `in:general`
//! and `has:file`. A name with spaces goes in quotes: `from:"Ana B"`.
//! Several of one kind mean "any of them".
//!
//! **Names that could be more than one person.** Names aren't unique, and
//! one can be made to look like another. They are compared the way
//! lookalikes are ([`pooch_auth::names::looks`]): if more than one
//! person (or channel) fits, nobody is picked. The answer lists them
//! ([`Filter::found`]), and whoever asked chooses.

use pooch_auth::Readers;
use pooch_auth::names::looks;
use pooch_wire::{IdentityId, LogId};

use super::Query;
use super::text::Term;
use crate::member::MemberCore;
use crate::people::{agent_name, chosen_name};

/// Which filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `from:`
    From,
    /// `in:`
    In,
    /// `has:file`
    HasFile,
}

/// A filter as it was typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Typed {
    /// Which.
    pub kind: Kind,
    /// What came after the colon, without quotes.
    pub value: String,
    /// The whole text without this filter.
    pub rest: String,
}

/// A search text taken apart.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// Words and phrases.
    pub terms: Vec<Term>,
    /// Filters, in the order they were typed.
    pub filters: Vec<Typed>,
}

/// Who or what a typed filter means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// These people. Exactly one: that's who is meant.
    People(Vec<IdentityId>),
    /// These channels or DMs. Exactly one: that's the one.
    Channels(Vec<LogId>),
    /// Messages with a file.
    Files,
}

impl Found {
    /// It means exactly one thing.
    pub fn is_clear(&self) -> bool {
        match self {
            Found::People(p) => p.len() == 1,
            Found::Channels(c) => c.len() == 1,
            Found::Files => true,
        }
    }
}

/// A typed filter and what it means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    /// As typed.
    pub typed: Typed,
    /// What it means.
    pub found: Found,
}

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '“' | '”' | '„' | '«' | '»')
}

/// What is in quotes from `at` (just after the first one) on: the text, and
/// where it goes on. The second quote may still be missing.
fn quoted(s: &str, at: usize) -> (&str, usize, bool) {
    match s[at..].char_indices().find(|(_, c)| is_quote(*c)) {
        Some((n, c)) => (&s[at..at + n], at + n + c.len_utf8(), true),
        None => (&s[at..], s.len(), false),
    }
}

/// `s` without the bytes from `a` to `b`.
fn without(s: &str, a: usize, b: usize) -> String {
    let (before, after) = (s[..a].trim_end(), s[b..].trim_start());
    let gap = if before.is_empty() || after.is_empty() {
        ""
    } else {
        " "
    };
    format!("{before}{gap}{after}")
}

/// `from:`, `in:` or `has:` at the start of a word (in any case).
fn keyword(word: &str) -> Option<(&'static str, usize)> {
    ["from", "in", "has"].into_iter().find_map(|k| {
        let head = word.get(..k.len())?;
        (head.eq_ignore_ascii_case(k) && word[k.len()..].starts_with(':'))
            .then_some((k, k.len() + 1))
    })
}

/// Takes a search text apart. Never fails: what isn't a filter is a word.
pub fn parse(s: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut at = 0;
    while let Some(c) = s[at..].chars().next() {
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        let start = at;
        if is_quote(c) {
            let (text, end, closed) = quoted(s, at + c.len_utf8());
            out.terms.extend(Term::phrase(text, closed));
            at = end;
            continue;
        }
        let word_end = s[at..]
            .find(char::is_whitespace)
            .map_or(s.len(), |n| at + n);
        let word = &s[at..word_end];
        at = word_end;
        let Some((key, len)) = keyword(word) else {
            out.terms.extend(Term::word(word));
            continue;
        };
        let from = start + len;
        let mut value = &s[from..word_end];
        if let Some(q) = value.chars().next().filter(|c| is_quote(*c)) {
            let (text, end, _) = quoted(s, from + q.len_utf8());
            (value, at) = (text.trim(), end);
        }
        let typing = at == s.len();
        let kind = match key {
            "from" => Kind::From,
            "in" => Kind::In,
            _ => {
                let v = value.to_ascii_lowercase();
                if v == "file" || v == "files" {
                    Kind::HasFile
                } else if typing && "files".starts_with(&v) {
                    // Not finished yet: say nothing about it.
                    continue;
                } else {
                    out.terms.extend(Term::word(word));
                    continue;
                }
            }
        };
        if value.is_empty() {
            if !typing {
                out.terms.extend(Term::word(word));
            }
            continue;
        }
        out.filters.push(Typed {
            kind,
            value: value.into(),
            rest: without(s, start, at),
        });
    }
    out
}

/// Those that fit exactly; if none does, those that start like it. Every
/// name comes as what it looks like, and so does the one asked for.
fn best<T: Copy>(all: &[(T, Vec<String>)], want: &[String]) -> Vec<T> {
    let fits = |f: &dyn Fn(&String, &String) -> bool| -> Vec<T> {
        all.iter()
            .filter(|(_, names)| names.iter().any(|n| want.iter().any(|w| f(n, w))))
            .map(|(id, _)| *id)
            .collect()
    };
    if want.iter().all(String::is_empty) {
        return Vec::new();
    }
    let exact = fits(&|n, w| n == w);
    if exact.is_empty() {
        fits(&|n, w| n.starts_with(w.as_str()))
    } else {
        exact
    }
}

/// The ID start in `3fa2c1`, `member-3fa2c1` or `agent-3fa2c1 (helper)`.
fn id_start(value: &str) -> Option<String> {
    let first = value.split_whitespace().next()?.to_ascii_lowercase();
    let hex = ["member-", "agent-", "owner-", "dm-"]
        .iter()
        .find_map(|p| first.strip_prefix(p))
        .unwrap_or(&first);
    (hex.len() >= 4 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_string())
}

impl MemberCore {
    /// Everyone `name` could mean: members, and people who wrote something
    /// this device can search. An exact name comes before the start of one.
    fn people_called(&self, name: &str) -> Vec<IdentityId> {
        let name = name.trim().trim_start_matches('@');
        let state = self.state();
        let me = self.identity();
        if name.eq_ignore_ascii_case("me") {
            return vec![me];
        }
        let mut ids: Vec<IdentityId> = state.members.keys().copied().collect();
        let written = self.search.logs.values().flat_map(|h| &h.docs);
        ids.extend(written.map(|d| d.author));
        ids.sort();
        ids.dedup();
        ids.retain(|id| !state.servers.contains(id));
        let all: Vec<(IdentityId, Vec<String>)> = ids
            .iter()
            .map(|id| {
                let names = [
                    chosen_name(&state, id),
                    agent_name(&state, id),
                    self.nicknames().get(id).map(str::to_string),
                ];
                (*id, names.iter().flatten().flat_map(|n| looks(n)).collect())
            })
            .collect();
        let mut found = best(&all, &looks(name));
        if let Some(hex) = id_start(name) {
            let by_id = ids.iter().filter(|id| id.to_hex().starts_with(&hex));
            found.extend(by_id.copied());
            found.sort();
            found.dedup();
        }
        // Who is here now first.
        found.sort_by_key(|id| !state.is_member(id));
        found
    }

    /// Every channel or DM `name` could mean, of those this member reads.
    fn channels_called(&self, name: &str) -> Vec<LogId> {
        let name = name.trim();
        let list = self.channels();
        if let Some(who) = name.strip_prefix('@') {
            let people = self.people_called(who);
            let me = self.identity();
            let state = self.state();
            let with = |alone: bool| -> Vec<LogId> {
                list.iter()
                    .filter(|c| {
                        let Some(Readers::Dm(m)) = state.readers(&c.id) else {
                            return false;
                        };
                        let mut others = m.iter().filter(|p| **p != me);
                        m.iter()
                            .any(|p| people.contains(p) && (*p != me || m.len() == 1))
                            && (!alone || others.clone().count() <= 1)
                            && others.next().is_some()
                    })
                    .map(|c| c.id)
                    .collect()
            };
            let alone = with(true);
            return if alone.is_empty() { with(false) } else { alone };
        }
        let all: Vec<(LogId, Vec<String>)> = list
            .iter()
            .filter(|c| !c.name.is_empty())
            .map(|c| (c.id, looks(&c.name)))
            .collect();
        let mut found = best(&all, &looks(name.trim_start_matches('#')));
        if found.is_empty()
            && let Some(hex) = id_start(name)
        {
            let by_id = list.iter().filter(|c| c.id.to_hex().starts_with(&hex));
            found.extend(by_id.map(|c| c.id));
        }
        found
    }

    /// What the typed filters mean here.
    pub fn read_filters(&self, typed: &[Typed]) -> Vec<Filter> {
        typed
            .iter()
            .map(|t| Filter {
                typed: t.clone(),
                found: match t.kind {
                    Kind::From => Found::People(self.people_called(&t.value)),
                    Kind::In => Found::Channels(self.channels_called(&t.value)),
                    Kind::HasFile => Found::Files,
                },
            })
            .collect()
    }
}

/// Adds the filters to `q`; `None` if one of them isn't clear.
pub fn apply(mut q: Query, filters: &[Filter]) -> Option<Query> {
    for f in filters {
        match &f.found {
            Found::People(p) => match p.as_slice() {
                [one] => q.from.push(*one),
                _ => return None,
            },
            Found::Channels(c) => match c.as_slice() {
                [one] => q.channels.push(*one),
                _ => return None,
            },
            Found::Files => q.files = true,
        }
    }
    Some(q)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn filters(s: &str) -> Vec<(Kind, String, String)> {
        parse(s)
            .filters
            .into_iter()
            .map(|f| (f.kind, f.value, f.rest))
            .collect()
    }

    fn words(s: &str) -> Vec<Term> {
        s.split_whitespace().filter_map(Term::word).collect()
    }

    #[test]
    fn filters_and_words_are_told_apart() {
        let p = parse("game from:ana night in:#general has:file");
        assert_eq!(p.terms, words("game night"));
        let kinds: Vec<Kind> = p.filters.iter().map(|f| f.kind).collect();
        assert_eq!(kinds, [Kind::From, Kind::In, Kind::HasFile]);
        assert_eq!(p.filters[0].value, "ana");
        assert_eq!(p.filters[0].rest, "game night in:#general has:file");
        assert_eq!(p.filters[1].value, "#general");
        assert_eq!(p.filters[2].rest, "game from:ana night in:#general");
    }

    #[test]
    fn a_name_in_quotes_may_have_spaces_and_case_doesnt_count() {
        let want = (Kind::From, "Ana B".to_string(), "cake".to_string());
        assert_eq!(filters("FROM:\"Ana B\" cake"), std::slice::from_ref(&want));
        assert_eq!(filters("cake From:“Ana B”"), std::slice::from_ref(&want));
        // The second quote is still to come.
        assert_eq!(filters("cake from:\"Ana B"), [want]);
    }

    #[test]
    fn quotes_make_a_phrase_of_anything() {
        let p = parse("\"from:ana\" 'x' \"a b\" c");
        assert!(p.filters.is_empty());
        let mut want = vec![Term::phrase("from:ana", true).unwrap()];
        want.extend(words("x"));
        want.push(Term::phrase("a b", true).unwrap());
        want.extend(words("c"));
        assert_eq!(p.terms, want);
        // One quote inside a word is no phrase.
        assert_eq!(parse("5\"10 tall").terms, words("5\"10 tall"));
    }

    #[test]
    fn what_is_still_being_typed_isnt_looked_for() {
        for s in ["from:", "cake in:", "has:", "has:fi", "from:\"", ""] {
            let p = parse(s);
            assert!(p.filters.is_empty(), "{s}");
            assert_eq!(
                p.terms,
                words(s.split(' ').next().filter(|w| *w == "cake").unwrap_or(""))
            );
        }
        // Finished, and no filter after all.
        assert_eq!(parse("from: here").terms, words("from here"));
        assert_eq!(parse("has:cheese x").terms, words("has:cheese x"));
        assert_eq!(parse("https://example.org/in:x").filters, []);
    }

    proptest! {
        #[test]
        fn any_text_can_be_taken_apart(s in "(\\PC|from:|in:|has:file|\"| ){0,20}") {
            let p = parse(&s);
            for f in p.filters {
                prop_assert!(!f.value.is_empty());
                // Taking a filter out leaves the others.
                prop_assert!(f.rest.len() < s.len());
            }
        }
    }
}

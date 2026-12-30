//! Whom you compared numbers with (spike 14).
//!
//! Two people see the same safety number if each has the other's real
//! identity. This remembers, for you alone, with whom you compared it and
//! whether it matched.
//!
//! - **Bound to the identity ID.** Not to a name, a nickname or a badge. A
//!   new identity starts unchecked, whatever it is called.
//! - **About a person, not their devices.** The number is made from the two
//!   identities. A device somebody adds later belongs to the same person,
//!   and the mark stays; so it does if a thief adds one.
//! - **Until they use their recovery code** (spike 17). Then all their
//!   devices are others, and whoever did it had the code, which can be
//!   found. So a match counts for nothing from then on
//!   ([`Checks::changed`]) until you compare again. The number itself stays
//!   the same, because it is about the identity: what counts is that you
//!   see or hear the person while you compare. "Didn't match" stays.
//! - **On this device only**, in `checked.json` in this community's profile
//!   folder: owner-only (0600 on Unix), not encrypted. It holds identity
//!   IDs, whether the numbers matched, and when. Nothing sends it, and no
//!   text made for others or for agents uses it ([`MemberCore::label`]
//!   doesn't).
//! - **Gone when your time in the community is over.**
//! - **Fails safe.** A file that can't be read in full counts for nothing:
//!   nobody is checked, and Pooch goes on ([`Checks::damaged`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pooch_store::files::{Privacy, read_optional, write_atomic};
use pooch_wire::IdentityId;
use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::member::MemberCore;

/// File name in a member profile.
pub const FILE: &str = "checked.json";
const VERSION: u32 = 1;

/// One comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    /// The numbers were the same on both sides.
    #[serde(rename = "match")]
    pub matched: bool,
    /// When you said so (ms, this device's clock).
    pub ts: u64,
    /// How often they had used a recovery code by then (spike 17).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub recoveries: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u32,
    people: BTreeMap<String, Check>,
}

/// The comparisons remembered in one profile.
#[derive(Default)]
pub struct Checks {
    path: PathBuf,
    map: BTreeMap<IdentityId, Check>,
    /// Those who used a recovery code since you compared numbers and they
    /// matched.
    changed: BTreeSet<IdentityId>,
    damaged: bool,
}

/// Says how many there are, never who: this must not end up in a log.
impl std::fmt::Debug for Checks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Checks")
            .field("people", &self.map.len())
            .field("damaged", &self.damaged)
            .finish_non_exhaustive()
    }
}

/// All of it or nothing: with one wrong entry, the others can't be trusted
/// either.
fn parse(bytes: &[u8]) -> Option<BTreeMap<IdentityId, Check>> {
    let saved: Saved = serde_json::from_slice(bytes).ok()?;
    if saved.version != VERSION {
        return None;
    }
    saved
        .people
        .into_iter()
        .map(|(id, c)| crate::profile::parse_hash(&id).map(|id| (id, c)))
        .collect()
}

impl Checks {
    /// Reads them from `dir`. Never fails: see the module docs.
    pub fn open(dir: &Path) -> Checks {
        let path = dir.join(FILE);
        let map = match read_optional(&path) {
            Ok(None) => Some(BTreeMap::new()),
            Ok(Some(b)) => parse(&b),
            Err(_) => None,
        };
        Checks {
            damaged: map.is_none(),
            map: map.unwrap_or_default(),
            changed: BTreeSet::new(),
            path,
        }
    }

    /// What you said about `id`, if anything that still holds.
    pub fn get(&self, id: &IdentityId) -> Option<Check> {
        self.map
            .get(id)
            .copied()
            .filter(|_| !self.changed.contains(id))
    }

    /// True if the numbers matched with `id`, but they used a recovery code
    /// since: compare again (spike 17).
    pub fn changed(&self, id: &IdentityId) -> bool {
        self.changed.contains(id)
    }

    /// Looks who used a recovery code since.
    pub(crate) fn look(&mut self, recoveries: impl Fn(&IdentityId) -> u32) {
        self.changed = self
            .map
            .iter()
            .filter(|(id, c)| c.matched && recoveries(id) != c.recoveries)
            .map(|(id, _)| *id)
            .collect();
    }

    /// The numbers matched with `id`.
    pub fn matched(&self, id: &IdentityId) -> bool {
        self.get(id).is_some_and(|c| c.matched)
    }

    /// Everyone there is something about.
    pub fn people(&self) -> impl Iterator<Item = &IdentityId> {
        self.map.keys()
    }

    /// There is a file, but it can't be read, so nobody counts as checked.
    /// The next comparison replaces it.
    pub fn damaged(&self) -> bool {
        self.damaged
    }

    fn set(&mut self, id: IdentityId, check: Option<Check>) -> Result<(), CoreError> {
        let mut map = self.map.clone();
        match check {
            Some(c) => map.insert(id, c),
            None => map.remove(&id),
        };
        let saved = Saved {
            version: VERSION,
            people: map.iter().map(|(k, v)| (k.to_hex(), *v)).collect(),
        };
        let json = serde_json::to_vec_pretty(&saved)
            .map_err(|e| CoreError::corrupt(&self.path, &e.to_string()))?;
        // Saved first: what is shown must survive a restart.
        write_atomic(&self.path, &json, Privacy::OwnerOnly)?;
        self.map = map;
        self.changed.remove(&id);
        self.damaged = false;
        Ok(())
    }

    /// Forgets everything, the file too.
    pub(crate) fn clear(&mut self) -> Result<(), CoreError> {
        self.map.clear();
        self.damaged = false;
        match std::fs::remove_file(&self.path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(pooch_store::StoreError::Io {
                    path: self.path.clone(),
                    doing: "remove",
                    source: e,
                }
                .into())
            }
            _ => Ok(()),
        }
    }
}

impl MemberCore {
    /// Whom you compared numbers with. For your own eyes: nothing that is
    /// sent, logged or shown to an agent may be made from it.
    pub fn checks(&self) -> &Checks {
        &self.checks
    }

    /// Remembers that you compared numbers with `id` and whether they
    /// matched, or with `None` forgets it. On this device only.
    pub fn set_check(&mut self, id: IdentityId, matched: Option<bool>) -> Result<(), CoreError> {
        let check = match matched {
            None => None,
            Some(matched) => {
                self.can_check(&id)?;
                Some(Check {
                    matched,
                    ts: (self.clock)(),
                    recoveries: self.recoveries_of(&id),
                })
            }
        };
        if check.is_none() && !self.checks.map.contains_key(&id) {
            return Ok(());
        }
        self.checks.set(id, check)
    }

    fn recoveries_of(&self, id: &IdentityId) -> u32 {
        self.store().membership().identities().recovery_count(id)
    }

    /// After a change to the membership log: whose match doesn't hold any
    /// more (spike 17).
    pub(crate) fn look_at_checks(&mut self) {
        let ids = self.node.store().membership().identities();
        self.checks.look(|id| ids.recovery_count(id));
    }

    /// Whether there is anybody to compare numbers with, and why not.
    pub fn can_check(&self, id: &IdentityId) -> Result<(), CoreError> {
        self.check_in()?;
        let state = self.state();
        let no = |why: &str, instead: &'static str| Err(CoreError::Cannot(why.into(), instead));
        if state.agents.contains_key(&self.identity()) {
            return no(
                "An agent can't compare numbers with anyone.",
                "The person who runs it can.",
            );
        }
        if *id == self.identity() {
            return no(
                "That's you: there is nothing to compare.",
                "Pick someone else.",
            );
        }
        if state.agents.contains_key(id) {
            return no(
                "An agent can't compare numbers with you.",
                "Compare them with the person who runs it: Pooch makes sure that the agent is theirs.",
            );
        }
        if !state.is_member(id) || state.servers.contains(id) {
            return no(
                "They aren't in this community now.",
                "Compare numbers when they are back.",
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use pooch_wire::Hash;

    use super::*;

    const YES: Option<Check> = Some(Check {
        matched: true,
        ts: 5,
        recoveries: 0,
    });

    #[test]
    fn a_new_identity_with_the_same_badge_is_not_checked() {
        let ana = Hash([7; 32]);
        let want = pooch_auth::names::badge(&ana.0);
        // As an impostor would: try until the badge is the same.
        let copy = (0u64..)
            .map(|n| {
                let mut id = [9u8; 32];
                id[..8].copy_from_slice(&n.to_le_bytes());
                Hash(id)
            })
            .find(|id| pooch_auth::names::badge(&id.0) == want)
            .unwrap();
        let d = tempfile::tempdir().unwrap();
        let mut c = Checks::open(d.path());
        c.set(ana, YES).unwrap();
        assert!(c.matched(&ana));
        assert!(!c.matched(&copy) && c.get(&copy).is_none());
    }

    #[test]
    fn numbers_that_differ_are_remembered_and_are_no_check() {
        let d = tempfile::tempdir().unwrap();
        let id = Hash([1; 32]);
        let mut c = Checks::open(d.path());
        c.set(id, YES).unwrap();
        let no = Check {
            matched: false,
            ts: 6,
            recoveries: 0,
        };
        c.set(id, Some(no)).unwrap();
        let c = Checks::open(d.path());
        assert_eq!(c.get(&id), Some(no));
        assert!(!c.matched(&id));
    }

    #[test]
    fn the_file_is_owner_only_and_holds_nothing_but_ids_answers_and_times() {
        let d = tempfile::tempdir().unwrap();
        let mut c = Checks::open(d.path());
        c.set(Hash([0xab; 32]), YES).unwrap();
        let path = d.path().join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let want = serde_json::json!({
            "version": 1,
            "people": { "ab".repeat(32): { "match": true, "ts": 5 } }
        });
        assert_eq!(v, want);
        assert_ne!(
            pooch_store::files::check_private(&path).unwrap(),
            pooch_store::files::PrivacyCheck::Exposed(0o644)
        );
        assert!(!format!("{c:?}").contains("ab"), "{c:?}");
    }

    #[test]
    fn a_damaged_file_checks_nobody_and_the_next_answer_replaces_it() {
        let good = |id: &str| format!(r#""{id}":{{"match":true,"ts":5}}"#);
        let (a, b) = ("aa".repeat(32), "bb".repeat(32));
        let whole = format!(r#"{{"version":1,"people":{{{},{}}}}}"#, good(&a), good(&b));
        let ida = Hash([0xaa; 32]);
        for (what, text) in [
            ("cut off", whole[..whole.len() - 20].to_string()),
            ("empty", String::new()),
            ("not JSON", "checked: everyone".into()),
            ("another version", whole.replace(":1,", ":2,")),
            ("a bad ID beside a good one", whole.replace(&b, "bb")),
            ("no answer", whole.replacen("true", "null", 1)),
            (
                "something unknown",
                whole.replacen("\"ts\"", "\"by\":1,\"ts\"", 1),
            ),
        ] {
            let d = tempfile::tempdir().unwrap();
            std::fs::write(d.path().join(FILE), text).unwrap();
            let mut c = Checks::open(d.path());
            assert!(c.damaged(), "{what}");
            assert_eq!(c.people().count(), 0, "{what}");
            assert!(!c.matched(&ida), "{what}");
            c.set(Hash([1; 32]), YES).unwrap();
            let c = Checks::open(d.path());
            assert!(!c.damaged() && c.matched(&Hash([1; 32])), "{what}");
            assert!(!c.matched(&ida), "{what}");
        }
        // Unharmed, it counts: the cases above fail for their own reasons.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE), &whole).unwrap();
        let c = Checks::open(d.path());
        assert!(!c.damaged() && c.matched(&ida));
        // Something else in its place.
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(FILE)).unwrap();
        assert!(Checks::open(d.path()).damaged());
    }
}

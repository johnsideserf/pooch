//! What somebody who recovers has to know (spike 17): what their devices
//! changed in the community, and what the recovery entry must cite. The
//! server works it out for somebody who has nothing yet but a code, and an
//! app for itself from its own log (`pooch recovery review`).
//!
//! **The size is bounded by what the person's own account did,** and by
//! fixed numbers. Nobody else's entries make it larger, however many there
//! are. That is why the server sends this and not the history: any member
//! can make that as long as they like.
//!
//! **It is the server's word.** The signed entry that names the code's key
//! is in it, so a code isn't led to an account that has nothing to do with
//! it. That isn't proof: the key is public, and a hostile server can make an
//! account that names it. The rest can't be checked before the new device
//! has the log. A server that lies here can hide what a device did, and can
//! have the recovery leave things out, which then fall for everybody. After
//! the recovery, the same list comes from this device's own log.

use std::collections::{BTreeMap, BTreeSet};

use pooch_auth::{CommunityState, MembershipView, ModAction, Undone};
use pooch_crypto::PublicKey;
use pooch_wire::body::{Body, Role};
use pooch_wire::codec::{Dec, Enc, decode_canonical};
use pooch_wire::{EntryId, IdentityId, Kind, SignedEntry, WireError};
use unicode_normalization::char::is_combining_mark;

use crate::devices::id_of;
use crate::recovery::{Change, OldDevice};

/// Changes listed, the latest first.
const MAX_CHANGES: usize = 300;
/// Devices listed.
const MAX_DEVICES: usize = 64;
/// Entries by others that a recovery cites besides the person's own.
pub(crate) const MAX_OTHERS: usize = 64;
/// The most one entry cites of the person's own, or what a removal cites.
/// If there are more, the server or the app ties them together first, with
/// entries of its own that change nothing.
pub(crate) const MAX_OWN: usize = 180;
/// How many one such entry ties together (besides what it stands on).
pub(crate) const MAX_TIED: usize = 180;
const _: () = assert!(MAX_OWN + MAX_OTHERS <= pooch_wire::MAX_CITED);
const _: () = assert!(MAX_TIED < pooch_wire::MAX_CITED);
/// The longest line of text taken from a server.
const MAX_TEXT: usize = 300;
/// So many of the bans in one `void` are named, or the line would be cut.
const MAX_VOIDS: usize = 2;

/// The report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Report {
    /// The community's first entry.
    pub(crate) genesis: Vec<u8>,
    /// The key that signs heads statements.
    pub(crate) statement_key: PublicKey,
    /// Who the code speaks for.
    pub(crate) identity: IdentityId,
    /// The entry that names the code's key: the person's first one, or
    /// their last recovery.
    pub(crate) names_key: Vec<u8>,
    /// Their name, if they chose one.
    pub(crate) name: Option<String>,
    /// Their role; `None` if they were removed.
    pub(crate) role: Option<Role>,
    /// Their devices now, and how many more there are.
    pub(crate) devices: Vec<(PublicKey, Option<u64>)>,
    pub(crate) more_devices: u32,
    /// What their devices changed, latest first by the devices' clocks, and
    /// how much more there is.
    pub(crate) changes: Vec<Told>,
    pub(crate) more_changes: u32,
    /// What the entry has to cite, sorted.
    pub(crate) cite: Vec<EntryId>,
}

/// One change, as told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Told {
    pub(crate) id: EntryId,
    pub(crate) when: u64,
    pub(crate) device: PublicKey,
    pub(crate) what: String,
}

/// The name in the entries: for somebody who has no profile here yet.
fn name_of(state: &CommunityState, id: &IdentityId) -> String {
    let short = &id.to_hex()[..6];
    if let Some(agent) = crate::people::agent_name(state, id) {
        return format!("agent-{short} ({agent})");
    }
    crate::people::chosen_name(state, id).unwrap_or_else(|| {
        let what = if *id == state.owner {
            "owner"
        } else if state.servers.contains(id) {
            return "the server".into();
        } else {
            "member"
        };
        format!("{what}-{short}")
    })
}

/// What an entry did, in plain words. `None` for what isn't worth telling.
fn describe(
    view: &MembershipView,
    state: &CommunityState,
    e: &SignedEntry,
    devices: &BTreeSet<PublicKey>,
    names_before: &BTreeMap<EntryId, String>,
) -> Option<String> {
    let name = |id: &IdentityId| name_of(state, id);
    let channel = |id: &EntryId| {
        let c = state.channels.get(id);
        c.map_or("a channel".into(), |c| channel_name(&c.name))
    };
    Some(match Body::decode(e.entry().kind, &e.entry().body).ok()? {
        Body::DeviceAdd(d) => format!("added {}", id_of(&d.device, devices)),
        Body::DeviceRemove(d) => format!("removed {}", id_of(&d.device, devices)),
        Body::Ban(b) => format!("banned {}", name(&b.target)),
        Body::Unban(b) => format!("lifted the ban of {}", name(&b.target)),
        Body::MemberRemove(b) => format!("removed {}", name(&b.target)),
        Body::RoleSet(b) => {
            let role = match b.role {
                Role::Owner => "the owner",
                Role::Admin => "an admin",
                Role::Mod => "a moderator",
                Role::Member => "an ordinary member",
            };
            format!("made {} {role}", name(&b.target))
        }
        Body::ChannelCreate(b) => format!("made the channel {}", channel_name(&b.name)),
        Body::ChannelSet(b) => match (b.name, b.topic) {
            (Some(n), _) => match names_before.get(&e.id()) {
                Some(was) => format!("renamed {} to {}", channel_name(was), channel_name(&n)),
                None => format!("renamed a channel to {}", channel_name(&n)),
            },
            _ => format!("changed the topic of {}", channel(&b.channel)),
        },
        Body::ChannelMembers(b) => match b.members {
            None => format!("opened {} to everyone", channel(&b.channel)),
            Some(m) => format!("limited {} to {} people", channel(&b.channel), m.len()),
        },
        Body::ProfileSet(b) => format!("set your name to {}", b.name),
        Body::AgentCert(b) => format!("set up the agent {}", name(&b.agent)),
        Body::AgentPause(b) if b.on => format!("paused the agent {}", name(&b.agent)),
        Body::AgentPause(b) => format!("resumed the agent {}", name(&b.agent)),
        Body::AgentMute(b) if b.on => format!("muted the agent {}", name(&b.agent)),
        Body::AgentMute(b) => format!("unmuted the agent {}", name(&b.agent)),
        Body::AgentCap(b) => format!("changed what the agent {} may do", name(&b.agent)),
        Body::MemberAdd(b) => format!("added {}", name(&b.identity)),
        Body::Void(_) => {
            // What it did, not what it lists.
            let one = |(target, action): &(IdentityId, ModAction)| {
                let ModAction::DeclaredVoid { by, was, .. } = action else {
                    return None;
                };
                let whose = if *by == e.author_identity() {
                    "your".into()
                } else {
                    format!("{}'s", name(by))
                };
                Some(match was {
                    Undone::Ban => format!("{whose} ban of {}", name(target)),
                    Undone::Removal => format!("{whose} removal of {}", name(target)),
                    Undone::Role(_) => format!("{whose} lower role for {}", name(target)),
                })
            };
            let done = view.undone_by(&e.id());
            if done.is_empty() {
                return Some("cancelled something that didn't count any more".into());
            }
            let said: Vec<String> = done.iter().filter_map(one).take(MAX_VOIDS).collect();
            let more = match done.len().saturating_sub(said.len()) {
                0 => String::new(),
                n => format!(", and {n} more"),
            };
            format!("cancelled {}{more}", said.join(", "))
        }
        _ => return None,
    })
}

/// Fit to print: names come from other people, and all of it from a server.
fn plain(text: &str) -> String {
    let fine = |c: &char| !c.is_control() && !('\u{202a}'..='\u{202e}').contains(c);
    let shown = text.chars().filter(fine);
    shown.take(MAX_TEXT).collect()
}

/// `#name`, for a line of text. The rules let an admin with a modified app
/// call a channel anything, also something with room for a line of its own,
/// or nothing that can be seen.
fn channel_name(name: &str) -> String {
    // Joiners are part of some scripts' spelling and of emoji.
    let spelled = |c: char| matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE0F}');
    let blank = |c: char| if c.is_whitespace() { ' ' } else { c };
    let hidden = |c: char| c.is_control() || pooch_auth::names::is_hidden(c);
    let shown = name
        .chars()
        .map(blank)
        .filter(|&c| spelled(c) || !hidden(c));
    let shown: String = shown.collect();
    let words: Vec<&str> = shown.split_whitespace().collect();
    let name: Vec<char> = words.join(" ").chars().collect();
    if name.iter().all(|&c| spelled(c) || c == ' ') {
        return "(without a name)".into();
    }
    if name.len() <= MAX_SHOWN {
        return format!("#{}", String::from_iter(name));
    }
    // Not between an emoji or a letter and what belongs to it.
    let skin = |c: char| ('\u{1F3FB}'..='\u{1F3FF}').contains(&c);
    let goes_on = |c: char| spelled(c) || skin(c) || is_combining_mark(c);
    let parts = |at: &usize| !goes_on(name[*at]) && name[*at - 1] != '\u{200D}';
    let at = (1..=MAX_SHOWN).rev().find(parts).unwrap_or(MAX_SHOWN);
    format!("#{}…", String::from_iter(&name[..at]))
}

/// So much of a channel's name is shown, in characters.
const MAX_SHOWN: usize = 40;

/// Every device that ever signed for `identity` here or was named by it, so
/// that short names are told apart the same way everywhere.
fn all_devices(view: &MembershipView, identity: &IdentityId) -> BTreeSet<PublicKey> {
    let mut out: BTreeSet<PublicKey> = BTreeSet::new();
    for e in view.entries() {
        if e.entry().author == *identity || e.id() == *identity {
            out.insert(e.entry().device);
            if let Ok(Body::DeviceAdd(d) | Body::DeviceRemove(d)) =
                Body::decode(e.entry().kind, &e.entry().body)
            {
                out.insert(d.device);
            }
        }
    }
    out
}

/// What each channel was called before each renaming that counts. One pass,
/// because the server does this for whoever proves a code. (Of two at the
/// same time, the later one in this log counts as such.)
fn names_before(view: &MembershipView) -> BTreeMap<EntryId, String> {
    let mut now: BTreeMap<EntryId, String> = BTreeMap::new();
    let mut before = BTreeMap::new();
    for e in view.entries() {
        let kind = e.entry().kind;
        if !matches!(kind, Kind::CHANNEL_CREATE | Kind::CHANNEL_SET) || !view.is_effective(&e.id())
        {
            continue;
        }
        match Body::decode(kind, &e.entry().body) {
            Ok(Body::ChannelCreate(b)) => {
                now.insert(e.id(), b.name);
            }
            Ok(Body::ChannelSet(b)) => {
                if let Some(n) = b.name
                    && let Some(was) = now.insert(b.channel, n)
                {
                    before.insert(e.id(), was);
                }
            }
            _ => {}
        }
    }
    before
}

/// What `identity`'s devices changed in the community that counts, latest
/// first by their clocks.
pub(crate) fn changes(view: &MembershipView, identity: &IdentityId) -> Vec<Told> {
    let state = view.state();
    let devices = all_devices(view, identity);
    let names_before = names_before(view);
    let told = |e: &SignedEntry| {
        let f = e.entry();
        if f.author != *identity || f.kind == Kind::IDENTITY_RECOVER {
            return None;
        }
        Some(Told {
            id: e.id(),
            when: f.ts,
            device: f.device,
            what: plain(&describe(view, &state, e, &devices, &names_before)?),
        })
    };
    let counted = view.entries().iter();
    let counted = counted.filter(|e| view.is_effective(&e.id()));
    let mut all: Vec<Told> = counted.filter_map(told).collect();
    all.sort_by(|a, b| b.when.cmp(&a.when).then(b.id.cmp(&a.id)));
    all
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Report {
    /// For `identity`, who proved the code whose key is `key`; `cite` is
    /// what their entry has to cite. `None` if nothing here names that key.
    pub(crate) fn of(
        view: &MembershipView,
        identity: IdentityId,
        key: &PublicKey,
        mut cite: Vec<EntryId>,
        statement_key: PublicKey,
    ) -> Option<Report> {
        let names_key = view.entries().iter().find(|e| {
            let theirs = e.id() == identity || e.entry().author == identity;
            theirs && names(e, key) && view.is_effective(&e.id())
        })?;
        let state = view.state();
        let mut changes = changes(view, &identity);
        let more_changes = count(changes.len().saturating_sub(MAX_CHANGES));
        changes.truncate(MAX_CHANGES);
        let mut devices: Vec<(PublicKey, Option<u64>)> = view
            .devices_of(&identity)
            .into_iter()
            .map(|(d, by)| {
                // (Without the second, one that got back in with a code
                // would pass for the first device.)
                let added = by.map(|(_, ts)| ts);
                (d, added.or_else(|| view.recovered_at(&identity, &d)))
            })
            .collect();
        let more_devices = count(devices.len().saturating_sub(MAX_DEVICES));
        devices.truncate(MAX_DEVICES);
        cite.sort_unstable();
        cite.dedup();
        Some(Report {
            genesis: view.entries().first()?.bytes().to_vec(),
            statement_key,
            identity,
            names_key: names_key.bytes().to_vec(),
            name: crate::people::chosen_name(&state, &identity).map(|n| plain(&n)),
            role: state.role(&identity),
            devices,
            more_devices,
            changes,
            more_changes,
            cite,
        })
    }

    /// Whether the signed entries in it say that `key` is this person's in
    /// this community.
    pub(crate) fn is_for(&self, community: &EntryId, key: &PublicKey) -> bool {
        let genesis = SignedEntry::decode(&self.genesis);
        let named = SignedEntry::decode(&self.names_key);
        let here = |e: &SignedEntry| e.id() == *community || e.entry().community == *community;
        genesis.is_ok_and(|g| g.id() == *community)
            && named.is_ok_and(|e| {
                let theirs = e.id() == self.identity || e.entry().author == self.identity;
                theirs && here(&e) && names(&e, key)
            })
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let told = |e: &mut Enc, t: &Told| {
            e.array(4).hash(&t.id).u64(t.when).key(&t.device);
            e.str(&t.what);
        };
        let mut e = Enc::new();
        e.array(11)
            .bytes(&self.genesis)
            .key(&self.statement_key)
            .hash(&self.identity)
            .bytes(&self.names_key);
        e.opt(&self.name, |e, n| {
            e.str(n);
        });
        e.opt(&self.role, |e, r| {
            e.u64(role_code(*r));
        });
        e.list(&self.devices, |e, (d, ts)| {
            e.array(2).key(d);
            e.opt(ts, |e, ts| {
                e.u64(*ts);
            });
        });
        e.u64(u64::from(self.more_devices));
        e.list(&self.changes, told);
        e.u64(u64::from(self.more_changes));
        e.hash_set(&self.cite);
        e.into_bytes()
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Report, WireError> {
        fn told(d: &mut Dec<'_>) -> Result<Told, WireError> {
            d.array_of(4)?;
            let (id, when, device) = (d.hash()?, d.u64()?, d.key()?);
            let what = d.str()?;
            if plain(&what) != what {
                return Err(WireError::Shape("not fit to print".into()));
            }
            Ok(Told {
                id,
                when,
                device,
                what,
            })
        }
        let r = decode_canonical(
            bytes,
            |d| {
                d.array_of(11)?;
                Ok(Report {
                    genesis: d.bytes()?.to_vec(),
                    statement_key: d.key()?,
                    identity: d.hash()?,
                    names_key: d.bytes()?.to_vec(),
                    name: d.opt(|d| d.str())?,
                    role: d.opt(|d| d.u64().and_then(role_from))?,
                    devices: d.list(|d| {
                        d.array_of(2)?;
                        Ok((d.key()?, d.opt(|d| d.u64())?))
                    })?,
                    more_devices: d.u32()?,
                    changes: d.list(told)?,
                    more_changes: d.u32()?,
                    cite: d.hash_set()?,
                })
            },
            Report::encode,
        )?;
        if r.name.as_ref().is_some_and(|n| plain(n) != *n) || r.cite.len() > MAX_OWN + MAX_OTHERS {
            return Err(WireError::Shape("report out of bounds".into()));
        }
        Ok(r)
    }

    /// Every device in it.
    pub(crate) fn all_devices(&self) -> BTreeSet<PublicKey> {
        let now = self.devices.iter().map(|(d, _)| *d);
        now.chain(self.changes.iter().map(|t| t.device)).collect()
    }

    /// The lines for people.
    pub(crate) fn lines(&self) -> Vec<Change> {
        lines(&self.changes, &self.all_devices())
    }

    /// The devices that go, without `me`.
    pub(crate) fn old_devices(&self, me: &PublicKey) -> Vec<OldDevice> {
        let all = self.all_devices();
        let others = self.devices.iter().filter(|(d, _)| d != me);
        let old = |(d, added): &(PublicKey, Option<u64>)| OldDevice {
            id: id_of(d, &all),
            added: *added,
        };
        others.map(old).collect()
    }
}

/// The lines for people.
pub(crate) fn lines(changes: &[Told], all: &BTreeSet<PublicKey>) -> Vec<Change> {
    let line = |t: &Told| Change {
        id: t.id,
        when: t.when,
        by: id_of(&t.device, all),
        what: t.what.clone(),
    };
    changes.iter().map(line).collect()
}

fn names(e: &SignedEntry, key: &PublicKey) -> bool {
    match Body::decode(e.entry().kind, &e.entry().body) {
        Ok(Body::CommunityGenesis(b)) => b.recovery == *key,
        Ok(Body::IdentityGenesis(b)) => b.recovery() == Some(*key),
        Ok(Body::IdentityRecover(b)) => b.next == *key,
        _ => false,
    }
}

fn role_code(r: Role) -> u64 {
    match r {
        Role::Member => 0,
        Role::Mod => 1,
        Role::Admin => 2,
        Role::Owner => 3,
    }
}

fn role_from(c: u64) -> Result<Role, WireError> {
    Ok(match c {
        0 => Role::Member,
        1 => Role::Mod,
        2 => Role::Admin,
        3 => Role::Owner,
        _ => return Err(WireError::Shape(format!("unknown role {c}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pooch_wire::Hash;

    fn report(what: &str) -> Report {
        let line = Told {
            id: Hash([1; 32]),
            when: 5,
            device: PublicKey([2; 32]),
            what: what.into(),
        };
        Report {
            genesis: vec![1],
            statement_key: PublicKey([3; 32]),
            identity: Hash([4; 32]),
            names_key: vec![2],
            name: Some("Bob".into()),
            role: Some(Role::Mod),
            devices: vec![(PublicKey([2; 32]), None), (PublicKey([5; 32]), Some(9))],
            more_devices: 1,
            changes: vec![line],
            more_changes: 2,
            cite: vec![Hash([1; 32]), Hash([6; 32])],
        }
    }

    #[test]
    fn a_report_survives_the_way() {
        let r = report("banned Carl");
        assert_eq!(Report::decode(&r.encode()).unwrap(), r);
        let none = Report {
            name: None,
            role: None,
            ..report("x")
        };
        assert_eq!(Report::decode(&none.encode()).unwrap(), none);
    }

    /// Everything at its limit, with the widest letters: it still fits into
    /// what somebody who recovers takes in, so nobody can write their way
    /// past that (finding 3 of the review).
    #[test]
    fn the_largest_report_there_can_be_is_taken_in() {
        let wide = "\u{1f436}".repeat(MAX_TEXT);
        assert_eq!(plain(&wide), wide);
        let mut r = report(&wide);
        let line = r.changes[0].clone();
        r.changes = vec![line; MAX_CHANGES];
        r.devices = vec![(PublicKey([5; 32]), Some(u64::MAX)); MAX_DEVICES];
        r.genesis = vec![0; pooch_transport::MAX_FRAME];
        r.names_key = r.genesis.clone();
        let cites = 34 * (MAX_OWN + MAX_OTHERS);
        assert!(r.encode().len() + cites < crate::recovery::REPORT_MAX);
        assert!(plain(&"x".repeat(MAX_TEXT + 1)).len() == MAX_TEXT);
    }

    /// Somebody with more loose ends than they can list gets what an entry
    /// cites along with it. The entry itself, and the one that makes its
    /// log, have to fit in as well.
    #[test]
    fn what_an_entry_cites_fits_into_one_answer() {
        let answer = pooch_sync::Limits::default().max_entries_per_request;
        assert!(pooch_wire::MAX_CITED + 2 <= answer as usize);
    }

    /// An admin with a modified app can call a channel anything, also
    /// something that looks like a line of its own or hides letters.
    #[test]
    fn a_channel_cant_write_more_than_its_name() {
        let long = format!("a{}\u{2066}b\u{200b}{}", " ".repeat(200), "c".repeat(200));
        assert_eq!(channel_name(&long), format!("#a b{}…", "c".repeat(37)));
        assert_eq!(channel_name("general"), "#general");
        let forty = "x".repeat(40);
        assert_eq!(channel_name(&forty), format!("#{forty}"));
    }

    /// However much there is that can't be seen.
    #[test]
    fn a_channel_of_hidden_characters_has_no_name() {
        for name in ["", "   ", "\u{200b}", "\u{200d}\u{fe0f}", "\u{2066}\n"] {
            assert_eq!(channel_name(name), "(without a name)", "{name:?}");
        }
        let hidden = "\u{200b}".repeat(400);
        assert_eq!(channel_name(&hidden), "(without a name)");
        assert_eq!(channel_name(&format!("{hidden}den")), "#den");
    }

    /// Several emoji joined are one, and aren't cut in two either, nor is a
    /// letter parted from its accent.
    #[test]
    fn joined_emoji_stay_joined() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(channel_name(family), format!("#{family}"));
        let x = "x".repeat(37);
        assert_eq!(channel_name(&format!("{x}{family}")), format!("#{x}…"));
        let x = "x".repeat(39);
        assert_eq!(channel_name(&format!("{x}e\u{301}")), format!("#{x}…"));
        let hand = "\u{1f44d}\u{1f3fd}";
        assert_eq!(channel_name(&format!("{x}{hand}")), format!("#{x}…"));
        // Nothing but accents is cut somewhere all the same.
        let marks = "\u{301}".repeat(60);
        assert_eq!(channel_name(&marks).chars().count(), 42);
    }

    /// A server can't write over the terminal or fill it.
    #[test]
    fn what_isnt_fit_to_print_is_refused() {
        for bad in ["\u{1b}[2J", "a\nb", "\u{202e}x", &"x".repeat(MAX_TEXT + 1)] {
            assert!(Report::decode(&report(bad).encode()).is_err(), "{bad:?}");
        }
        let mut long = report("x");
        long.cite = (0..=MAX_OWN + MAX_OTHERS)
            .map(|n| {
                let mut h = [0; 32];
                h[..8].copy_from_slice(&n.to_be_bytes());
                Hash(h)
            })
            .collect();
        assert!(Report::decode(&long.encode()).is_err());
    }
}

//! Channels, restricted channels and DMs (spike 5), and how people name
//! them and each other.
//!
//! - Every member sees every open channel; a restricted channel or a DM is
//!   listed only for the people in it.
//! - Creating, renaming and changing who's in a restricted channel are
//!   admin actions (the rule table in `pooch-auth`); anyone may open a DM
//!   with other members. Each is one membership entry, so it can be done
//!   offline and syncs later. The MLS group follows from the membership
//!   log (spike 4): adding a person to a restricted channel adds their
//!   devices to its group; removing them makes the next epoch exclude
//!   them, and nobody posts there until it does.
//! - A refusal is checked against the same rules before anything is
//!   signed, and comes back in plain words.
//!
//! ## Addresses
//!
//! What `say`, `read` and the app accept as "where":
//!
//! - `general` or `#general`: a channel by name (or an ID start, 6+
//!   characters);
//! - `@member-3fa2c1` or `@3fa2c1`, `@owner` for the community's owner,
//!   or `@helper` for an agent by its name: the DM with that person.
//!   Several people: `@a,b` or `@a @b`;
//! - `dm-3fa2c1…`: a DM by ID start;
//! - otherwise a thread's title or the start of its ID (spike 12: if two
//!   threads have that title, neither is taken).
//!
//! Members don't have chosen names yet, so a person is named by the label
//! `pooch members` shows (`member-3fa2c1`), or any 4+ characters of their
//! ID; an agent also by the name its owner gave it.

use pooch_auth::{ContentReason, Readers, Reason};
use pooch_wire::body::{Body, ChannelCreate, ChannelMembers, ChannelSet, DmOpen};
use pooch_wire::{EntryId, IdentityId, LogId};

use crate::error::CoreError;
use crate::member::MemberCore;

/// What kind of conversation a log is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    /// Every member can read it.
    Open,
    /// Only listed members, and whoever runs the server, can read it.
    Restricted,
    /// A DM or group DM.
    Dm,
}

/// A channel or DM as a list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelSummary {
    /// The log ID.
    pub id: LogId,
    /// `#name` for a channel; for a DM, the other people's labels.
    pub label: String,
    /// The channel's name (empty for a DM).
    pub name: String,
    /// The topic (empty for a DM).
    pub topic: String,
    /// Open, restricted or DM.
    pub kind: ChannelKind,
    /// Who's in it (restricted channels and DMs).
    pub members: Vec<IdentityId>,
}

/// A channel or DM name: lowercase letters, digits, `-` and `_`, up to 32.
pub fn check_channel_name(name: &str) -> Result<String, CoreError> {
    let n = name.trim().trim_start_matches('#').to_lowercase();
    let ok = !n.is_empty()
        && n.chars().count() <= 32
        && n.chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(n)
    } else {
        Err(CoreError::Cannot(
            format!("\"{name}\" can't be a channel name."),
            "Use up to 32 letters, digits, - or _, with no spaces (e.g. `team-chat`).",
        ))
    }
}

pub use pooch_auth::names::MAX_TOPIC_CHARS;

/// A topic someone typed, trimmed, or refused in plain words (the rules
/// are [`pooch_auth::names::check_topic`]). Empty clears it.
pub fn check_topic(topic: &str) -> Result<String, CoreError> {
    let t = topic.trim();
    pooch_auth::names::check_topic(t).map_err(|e| {
        CoreError::Cannot(
            format!("{}.", capitalise(e.words())),
            "Write the topic as one plain line.",
        )
    })?;
    Ok(t.to_string())
}

/// The first letter in upper case.
pub(crate) fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// A rule-table refusal in plain words.
pub fn reason_words(r: &Reason) -> &'static str {
    match r {
        Reason::InsufficientRank => "only admins can do that",
        Reason::AuthorNotMember => "you're not a member any more",
        Reason::DeviceNotValid | Reason::DeviceRevokedConcurrently | Reason::Overruled => {
            "this device was removed from your account"
        }
        Reason::UnknownIdentity | Reason::TargetNotMember => "that person isn't a member",
        Reason::TargetBanned => "that person is banned",
        Reason::UnknownChannel => "there's no such channel",
        Reason::BadDmMembers => "a DM needs at least one other member",
        Reason::OwnerImmune => "the owner can't be changed",
        Reason::OnlyTheOwner => {
            "that is one of the community's servers, and only the owner decides about those"
        }
        Reason::ServerRank => "that is one of the community's servers, and those have no role",
        Reason::BadName(e) => e.words(),
        Reason::AgentProfile => "an agent's name comes from its owner, not a profile",
        Reason::AgentStopped => "this agent is paused or muted",
        Reason::BadTopic(e) => e.words(),
        Reason::NotAnAgent => "that member isn't an agent",
        Reason::NotAgentOwner => "only the person who runs that agent can do that",
        _ => "the community's rules don't allow it",
    }
}

/// A content refusal in plain words.
pub fn content_reason_words(r: &ContentReason) -> &'static str {
    match r {
        ContentReason::NoAccess => "you're not in it",
        ContentReason::NotAMember => "you're not a member any more",
        ContentReason::DeviceNotValid => "this device was removed from your account",
        ContentReason::UnknownChannel => "it doesn't exist",
        ContentReason::AgentNotCertified => "this agent hasn't been approved by its owner yet",
        ContentReason::AgentOwnerNotMember => "this agent's owner isn't a member any more",
        ContentReason::AgentNotPermitted => "an admin hasn't allowed this agent there",
        ContentReason::MissingAuthHeads => "this device hasn't caught up yet",
        ContentReason::AgentPaused => "this agent is paused by its owner",
        ContentReason::AgentMuted => "this agent is muted by an admin",
    }
}

impl MemberCore {
    /// Channels everyone sees, then restricted channels and DMs this
    /// member is in. Sorted by label.
    pub fn channels(&self) -> Vec<ChannelSummary> {
        let state = self.store().membership().state();
        let me = self.identity();
        let mut out: Vec<ChannelSummary> = Vec::new();
        for (id, info) in &state.channels {
            let (kind, members) = match &info.members {
                None => (ChannelKind::Open, Vec::new()),
                Some(list) => (ChannelKind::Restricted, list.clone()),
            };
            if kind == ChannelKind::Restricted && !members.contains(&me) {
                continue;
            }
            out.push(ChannelSummary {
                id: *id,
                label: format!("#{}", info.name),
                name: info.name.clone(),
                topic: info.topic.clone(),
                kind,
                members,
            });
        }
        let mut dms: Vec<ChannelSummary> = state
            .dms
            .iter()
            .filter(|(_, m)| m.contains(&me))
            .map(|(id, m)| ChannelSummary {
                id: *id,
                label: self.dm_label(m),
                name: String::new(),
                topic: String::new(),
                kind: ChannelKind::Dm,
                members: m.clone(),
            })
            .collect();
        out.sort_by(|a, b| a.label.cmp(&b.label));
        dms.sort_by(|a, b| a.label.cmp(&b.label));
        out.extend(dms);
        out
    }

    /// `@a, @b`: the other people in a DM.
    pub fn dm_label(&self, members: &[IdentityId]) -> String {
        let me = self.identity();
        let others: Vec<String> = members
            .iter()
            .filter(|m| **m != me)
            .map(|m| format!("@{}", self.who(m)))
            .collect();
        if others.is_empty() {
            "@you".into()
        } else {
            others.join(", ")
        }
    }

    /// `#name` for a channel or a thread's channel, the DM label for a
    /// DM, else a short ID.
    pub fn log_label(&self, log: &LogId) -> String {
        let store = self.store();
        let state = store.membership().state();
        let ch = match self.outbox().unsent_thread(log) {
            Some(i) => i.log,
            None => store.channel_of(log).unwrap_or(*log),
        };
        if let Some(info) = state.channels.get(&ch) {
            return format!("#{}", info.name);
        }
        if let Some(m) = state.dms.get(&ch) {
            return format!("the DM with {}", self.dm_label(m));
        }
        format!("log {}", &log.to_hex()[..8])
    }

    /// Finds a member: `me`, `owner`, a label from `pooch members`
    /// (`member-3fa2c1`, `agent-3fa2c1 (helper)`), 4+ characters of an ID,
    /// or a name: the one they chose, your nickname for them, or an agent's.
    /// A leading `@` is ignored.
    ///
    /// Never guesses: a name counts for everyone whose name looks like it
    /// (spike 14), and also if it could be the start of somebody's ID. If
    /// that is more than one member, the answer names them with their IDs.
    pub fn find_member(&self, who: &str) -> Result<IdentityId, CoreError> {
        let w = who.trim().trim_start_matches('@');
        let first = w.split_whitespace().next().unwrap_or("");
        if first == "me" || first == "you" {
            return Ok(self.identity());
        }
        if first == "owner" {
            return Ok(self.store().membership().owner());
        }
        let state = self.state();
        let here = || state.members.keys().filter(|id| state.is_member(id));
        let kind = ["member-", "agent-", "owner-"]
            .iter()
            .find_map(|k| first.strip_prefix(k));
        let hex = kind.unwrap_or(first).to_lowercase();
        let by_id: Vec<IdentityId> = here()
            .filter(|id| hex.len() >= 4 && id.to_hex().starts_with(&hex))
            .copied()
            .collect();
        // Written as an ID, it is one: somebody may have taken
        // "owner-3fa2c1" for a name.
        let is_id = kind.is_some() && hex.len() >= 4 && hex.bytes().all(|b| b.is_ascii_hexdigit());
        let mut hits = by_id;
        if !is_id {
            hits.extend(here().filter(|id| self.goes_by(id, w)));
            if hits.is_empty() {
                // "helper, please": an agent by the first word.
                hits.extend(here().filter(|id| {
                    crate::people::agent_name(&state, id).is_some_and(|n| n == first)
                }));
            }
            hits.sort();
            hits.dedup();
        }
        match hits.as_slice() {
            [one] => Ok(*one),
            [] => Err(CoreError::NotFound(format!("No member matches \"{who}\"."))),
            several => Err(CoreError::NotFound(format!(
                "More than one member could be \"{w}\": {}. Use the ID.",
                self.with_ids(several)
            ))),
        }
    }

    /// Whether somebody's name, or your nickname for them, looks like `name`.
    pub(crate) fn goes_by(&self, id: &IdentityId, name: &str) -> bool {
        let state = self.state();
        let want = pooch_auth::names::looks(name);
        let is = |looks: &[String]| looks.iter().any(|l| !l.is_empty() && want.contains(l));
        crate::people::chosen_name(&state, id)
            .or_else(|| crate::people::agent_name(&state, id))
            .is_some_and(|n| is(&pooch_auth::names::looks(&n)))
            || is(self.nicknames().looks(id))
    }

    /// "Ana (member-3fa2c19b04d7e6a1), …": people with the IDs that tell
    /// them apart.
    pub(crate) fn with_ids(&self, people: &[IdentityId]) -> String {
        let state = self.state();
        let one = |id: &IdentityId| {
            let name = self.nicknames().get(id).map(str::to_string);
            let name = name
                .or_else(|| crate::people::chosen_name(&state, id))
                .or_else(|| crate::people::agent_name(&state, id));
            match name {
                Some(n) => format!("{n} ({})", self.long_id(id)),
                None => self.long_id(id),
            }
        };
        people.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    /// The DM with exactly these people (and this member), if one exists.
    /// With several, the oldest by ID order.
    pub fn find_dm(&self, others: &[IdentityId]) -> Option<LogId> {
        let me = self.identity();
        let mut want: Vec<IdentityId> = others.to_vec();
        want.push(me);
        want.sort();
        want.dedup();
        let state = self.store().membership().state();
        state.dms.iter().find_map(|(id, m)| {
            let mut have = m.clone();
            have.sort();
            have.dedup();
            (have == want).then_some(*id)
        })
    }

    /// Resolves an address (see the module docs) to a log. DMs must exist:
    /// see [`MemberCore::open_dm`].
    pub fn find_log(&self, address: &str) -> Result<LogId, CoreError> {
        let a = address.trim();
        if a.starts_with('@') {
            let others = self.parse_people(a)?;
            return self.find_dm(&others).ok_or_else(|| {
                CoreError::NotFound(format!(
                    "You don't have a DM with {a} yet. Start one with `pooch dm {a}`."
                ))
            });
        }
        if let Some(hex) = a.strip_prefix("dm-") {
            let state = self.store().membership().state();
            let me = self.identity();
            let hits: Vec<LogId> = state
                .dms
                .iter()
                .filter(|(id, m)| m.contains(&me) && hex.len() >= 4 && id.to_hex().starts_with(hex))
                .map(|(id, _)| *id)
                .collect();
            return match hits.as_slice() {
                [one] => Ok(*one),
                _ => Err(CoreError::NotFound(format!(
                    "There's no DM {a}. See `pooch channel list`."
                ))),
            };
        }
        if let Ok(c) = self.channel(a) {
            return Ok(c);
        }
        match self.thread(a) {
            Ok((_, t)) => return Ok(t),
            Err(e @ CoreError::Ambiguous(_)) => return Err(e),
            Err(_) => {}
        }
        Err(CoreError::NotFound(format!(
            "There's no channel, DM or thread called \"{}\".",
            a.trim_start_matches('#')
        )))
    }

    /// `@a,b` or `@a @b` to identities (without this member).
    pub fn parse_people(&self, list: &str) -> Result<Vec<IdentityId>, CoreError> {
        let me = self.identity();
        let mut out = Vec::new();
        // Labels like `agent-3fa2c1 (helper)` contain a space; split on
        // `@` and `,` only, and take each part's first word.
        for part in list.split(['@', ',']) {
            let p = part.trim();
            if p.is_empty() || p.starts_with('(') {
                continue;
            }
            let id = self.find_member(p)?;
            if id != me && !out.contains(&id) {
                out.push(id);
            }
        }
        if out.is_empty() {
            return Err(CoreError::NotFound(
                "Say who: a DM needs at least one other member, e.g. `@member-3fa2c1`.".into(),
            ));
        }
        Ok(out)
    }

    /// Fails with a plain refusal unless the rules would accept `body`
    /// from this device now.
    pub(crate) fn check_membership(&self, body: &Body) -> Result<(), CoreError> {
        self.check_in()?;
        self.check_about_server(body)?;
        self.store()
            .membership()
            .check_new(&self.identity(), &self.profile.device.public(), body)
            .map_err(|r| {
                let mut w = reason_words(&r).to_string();
                if let Some(c) = w.get_mut(0..1) {
                    c.make_ascii_uppercase();
                }
                CoreError::NotAllowed(format!("{w}."))
            })
    }

    /// Creates a channel (admins). Restricted: only you, at first; add
    /// people with [`MemberCore::set_channel_members`].
    pub fn create_channel(&mut self, name: &str, restricted: bool) -> Result<LogId, CoreError> {
        let name = check_channel_name(name)?;
        if self.channel(&name).is_ok() {
            return Err(CoreError::Cannot(
                format!("There's already a channel called #{name}."),
                "Pick another name, or use the existing channel.",
            ));
        }
        let body = Body::ChannelCreate(ChannelCreate {
            name,
            topic: String::new(),
        });
        self.check_membership(&body)?;
        if restricted {
            // The channel alone would be open to everybody.
            self.room_for(2)?;
        }
        let id = self.sign_and_add(None, &body)?;
        if restricted {
            self.sign_and_add(
                None,
                &Body::ChannelMembers(ChannelMembers {
                    channel: id,
                    members: Some(vec![self.identity()]),
                }),
            )?;
        }
        Ok(id)
    }

    /// Renames a channel (admins). History stays: the channel's ID, and so
    /// its messages and keys, don't change.
    pub fn rename_channel(&mut self, channel: LogId, name: &str) -> Result<EntryId, CoreError> {
        let name = check_channel_name(name)?;
        if let Ok(other) = self.channel(&name) {
            if other == channel {
                return Err(CoreError::Cannot(
                    format!("It's already called #{name}."),
                    "Nothing to do.",
                ));
            }
            return Err(CoreError::Cannot(
                format!("There's already a channel called #{name}."),
                "Pick another name.",
            ));
        }
        let body = Body::ChannelSet(ChannelSet {
            channel,
            name: Some(name),
            topic: None,
        });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Sets a channel's topic (admins), or clears it with an empty one.
    /// Last writer wins. At most [`MAX_TOPIC_CHARS`] characters, one line.
    pub fn set_topic(&mut self, channel: LogId, topic: &str) -> Result<EntryId, CoreError> {
        let state = self.store().membership().state();
        let Some(info) = state.channels.get(&channel) else {
            return Err(CoreError::NotFound(
                "Only channels have topics (not DMs or tasks).".into(),
            ));
        };
        let topic = check_topic(topic)?;
        if info.topic == topic {
            return Err(CoreError::Cannot(
                "That's already the topic.".into(),
                "Nothing to do.",
            ));
        }
        let body = Body::ChannelSet(ChannelSet {
            channel,
            name: None,
            topic: Some(topic),
        });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Makes an existing channel restricted to `members` (you are always
    /// kept in), or open to everyone again with `None` (admins).
    ///
    /// Restricting takes everyone else out of the channel's encryption
    /// group: the next epoch excludes them and nobody posts there until it
    /// does, so they can't read anything new. What they could read before
    /// stays readable to them (their devices keep the keys they had).
    /// Opening it again adds every member back; whether they also get the
    /// history they missed follows the community's history setting.
    pub fn set_restricted(
        &mut self,
        channel: LogId,
        members: Option<Vec<IdentityId>>,
    ) -> Result<EntryId, CoreError> {
        let state = self.store().membership().state();
        let label = self.log_label(&channel);
        let current = match state.readers(&channel) {
            Some(Readers::Open) => None,
            Some(Readers::Restricted(list)) => Some(list),
            Some(Readers::Dm(_)) => {
                return Err(CoreError::Cannot(
                    "A DM can't be opened up or restricted.".into(),
                    "Start a channel for a group instead.",
                ));
            }
            None => return Err(CoreError::NotFound("There's no such channel.".into())),
        };
        let members = match members {
            None => {
                if current.is_none() {
                    return Err(CoreError::Cannot(
                        format!("{label} is already open to everyone."),
                        "Nothing to do.",
                    ));
                }
                None
            }
            Some(mut list) => {
                for m in &list {
                    if !state.is_member(m) {
                        return Err(CoreError::Cannot(
                            format!("{} isn't a member of the community.", self.who(m)),
                            "Invite them first.",
                        ));
                    }
                }
                let me = self.identity();
                if !list.contains(&me) {
                    list.push(me);
                }
                list.sort();
                list.dedup();
                if current.as_ref().is_some_and(|c| {
                    let mut c = c.clone();
                    c.sort();
                    c == list
                }) {
                    return Err(CoreError::Cannot(
                        format!("{label} is already restricted to those people."),
                        "Nothing to do.",
                    ));
                }
                Some(list)
            }
        };
        let body = Body::ChannelMembers(ChannelMembers { channel, members });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Adds and removes people in a restricted channel (admins). Fails for
    /// an open channel: everyone is in it.
    pub fn set_channel_members(
        &mut self,
        channel: LogId,
        add: &[IdentityId],
        remove: &[IdentityId],
    ) -> Result<EntryId, CoreError> {
        let state = self.store().membership().state();
        let label = self.log_label(&channel);
        let list = match state.readers(&channel) {
            Some(Readers::Restricted(list)) => list,
            Some(Readers::Open) => {
                return Err(CoreError::Cannot(
                    format!(
                        "{label} is open: every member is in it. Only restricted channels have a member list."
                    ),
                    "For a smaller group, make one with `pooch channel create NAME --restricted`.",
                ));
            }
            Some(Readers::Dm(_)) => {
                return Err(CoreError::Cannot(
                    "People can't be added to or removed from a DM.".into(),
                    "Start a new DM with the people you want: `pooch dm <member> <member>`.",
                ));
            }
            None => return Err(CoreError::NotFound("There's no such channel.".into())),
        };
        let mut new = list.clone();
        for a in add {
            if !state.is_member(a) {
                return Err(CoreError::Cannot(
                    format!("{} isn't a member of the community.", self.who(a)),
                    "Invite them first with `pooch invite`.",
                ));
            }
            if !new.contains(a) {
                new.push(*a);
            }
        }
        new.retain(|m| !remove.contains(m));
        new.sort();
        let mut old = list;
        old.sort();
        if new == old {
            return Err(CoreError::Cannot(
                format!("Nothing to change: {label} already has those people."),
                "Nothing to do.",
            ));
        }
        let body = Body::ChannelMembers(ChannelMembers {
            channel,
            members: Some(new),
        });
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// The DM with these people, opening it if there is none yet. Returns
    /// the DM's log and whether it was new.
    pub fn open_dm(&mut self, others: &[IdentityId]) -> Result<(LogId, bool), CoreError> {
        if let Some(dm) = self.find_dm(others) {
            return Ok((dm, false));
        }
        let me = self.identity();
        let mut members: Vec<IdentityId> = others.iter().copied().filter(|m| *m != me).collect();
        members.sort();
        members.dedup();
        if members.is_empty() {
            return Err(CoreError::NotFound(
                "Say who: a DM needs at least one other member.".into(),
            ));
        }
        members.push(me);
        members.sort();
        let body = Body::DmOpen(DmOpen { members });
        self.check_membership(&body)?;
        Ok((self.sign_and_add(None, &body)?, true))
    }
}

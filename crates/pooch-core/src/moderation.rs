//! Keeping a community in order (spike 10): removing, banning and unbanning
//! people, changing roles, deciding what waits for the owner, and the
//! moderation log.
//!
//! Each action is one signed membership entry, so it works offline and
//! every member's device checks it by the same rules (`pooch_auth::rules`).
//! What is refused here is refused **first**, in plain words; a modified
//! app that skips this is refused by the server and by everyone else.
//!
//! One rule lives only here: no app removes, bans or demotes the
//! community's own server, the owner's app neither, because that would
//! break the community by accident. The server itself takes nothing about
//! its own membership but the owner's word. The rules everyone's device
//! applies say neither, on purpose: a server that was taken over must stay
//! removable.

use std::collections::BTreeMap;

use pooch_auth::{MemberStatus, ModAction, PendingBan, Reason};
use pooch_wire::body::{Ban, Body, MemberRemove, Role, RoleSet, Unban};
use pooch_wire::{EntryId, IdentityId, Kind, LogId};

use crate::cleanup::Window;
use crate::error::CoreError;
use crate::member::MemberCore;

/// Something to do about a person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Take them out; a new invite lets them back in.
    Remove,
    /// Take them out and keep them out. Also for someone who is out
    /// already: then it only keeps them out.
    Ban,
    /// Lift a ban. They still need an invite to come back.
    Unban,
    /// Give them this role.
    Role(Role),
}

impl Act {
    fn body(self, target: IdentityId) -> Body {
        match self {
            Act::Remove => Body::MemberRemove(MemberRemove { target }),
            // No reason: it would stay in everyone's log for good.
            Act::Ban => Body::Ban(Ban {
                target,
                reason: None,
            }),
            Act::Unban => Body::Unban(Unban { target }),
            Act::Role(role) => Body::RoleSet(RoleSet { target, role }),
        }
    }
}

/// What goes with a ban.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BanWith {
    /// Delete their messages this far back; `None` leaves them.
    pub delete: Option<Window>,
    /// Turn off every open invite link.
    pub links_off: bool,
}

impl Default for BanWith {
    fn default() -> Self {
        BanWith {
            delete: None,
            links_off: true,
        }
    }
}

/// What this device may offer to do about someone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    /// Remove.
    pub remove: bool,
    /// Ban.
    pub ban: bool,
    /// Unban.
    pub unban: bool,
    /// The other roles they could be given.
    pub roles: Vec<Role>,
}

/// A banned person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Banned {
    /// Who.
    pub who: IdentityId,
    /// Who banned them.
    pub by: Option<IdentityId>,
    /// When, by that person's clock (ms).
    pub ts: Option<u64>,
}

/// One line of the moderation log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLine {
    /// The signed entry (the newest, for several deletions).
    pub id: EntryId,
    /// Who did it.
    pub by: IdentityId,
    /// To whom.
    pub target: IdentityId,
    /// When, by the actor's clock (ms).
    pub ts: u64,
    /// What.
    pub what: What,
}

/// What a [`LogLine`] says happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// From the membership log. `held`: two people did it to each other
    /// while disconnected, so it waited for the owner.
    Action {
        /// What.
        action: ModAction,
        /// See above.
        held: bool,
        /// The owner declared it void since.
        void: bool,
    },
    /// Deleted this many of their messages, one shortly after the other.
    Deleted {
        /// How many.
        count: usize,
        /// In this channel (a task counts as its channel).
        channel: LogId,
    },
}

/// Deletions by one moderator of one person's messages in one channel this
/// close together (ms) make one line.
const TOGETHER: u64 = 10 * 60 * 1000;

/// "member", "moderator", "admin" or "owner".
pub fn role_words(r: Role) -> &'static str {
    match r {
        Role::Member => "member",
        Role::Mod => "moderator",
        Role::Admin => "admin",
        Role::Owner => "owner",
    }
}

fn a_role(r: Role) -> &'static str {
    match r {
        Role::Member => "an ordinary member",
        Role::Mod => "a moderator",
        Role::Admin => "an admin",
        Role::Owner => "the owner",
    }
}

fn cannot(what: String, action: &'static str) -> CoreError {
    CoreError::Cannot(what, action)
}

impl MemberCore {
    /// The community's own server: the identity whose device signs the
    /// server's statements to us. Not simply "whoever is on the server
    /// list", which any admin can change.
    pub fn server_identity(&self) -> Option<IdentityId> {
        let key = crate::setup::statement_key(&self.profile.config.server).ok()?;
        let view = self.store().membership();
        let heads = view.heads();
        let state = self.state();
        // It normally is on the list, so look there first.
        state
            .servers
            .iter()
            .chain(state.members.keys())
            .find(|id| view.device_valid_at(id, &key, &heads))
            .copied()
    }

    /// Fails if `body` is about whether the community's own server is in, or
    /// as what, and this device may not sign it. Only the owner may at all:
    /// the server doesn't take it from anybody else, nor what their device
    /// signs later, because that builds on it. And no app puts the server
    /// out or demotes it, the owner's neither.
    pub(crate) fn check_about_server(&self, body: &Body) -> Result<(), CoreError> {
        let Some(server) = self.server_identity() else {
            return Ok(());
        };
        if pooch_auth::puts_out_or_demotes(body, &server) {
            return Err(cannot(
                "That's the community's own server, not a person. Without it nobody can join and messages stop.".into(),
                "Leave it as it is.",
            ));
        }
        let view = self.store().membership();
        if view.only_the_owner_may(&self.identity(), body, &server) {
            return Err(CoreError::NotAllowed(
                "That's the community's own server. Only the owner decides about it.".into(),
            ));
        }
        Ok(())
    }

    /// Fails in plain words unless `act` on `target` would be accepted.
    pub fn check_act(&self, target: &IdentityId, act: Act) -> Result<(), CoreError> {
        self.check_in()?;
        self.check_about_server(&act.body(*target))?;
        let state = self.state();
        let name = self.label(target);
        let status = state.members.get(target);
        if matches!(act, Act::Remove | Act::Ban) && *target == self.identity() {
            return Err(cannot(
                "You can't remove or ban yourself.".into(),
                "Ask another moderator, an admin or the owner.",
            ));
        }
        match (act, status) {
            (Act::Role(r), Some(MemberStatus::Member(now))) if r == *now => {
                return Err(cannot(
                    format!("{name} is already {}.", a_role(r)),
                    "Nothing to do.",
                ));
            }
            (Act::Unban, s) if s != Some(&MemberStatus::Banned) => {
                return Err(cannot(format!("{name} isn't banned."), "Nothing to do."));
            }
            (Act::Ban, Some(MemberStatus::Banned)) => {
                return Err(cannot(
                    format!("{name} is already banned."),
                    "Nothing to do.",
                ));
            }
            (Act::Remove | Act::Role(_), Some(MemberStatus::Banned))
            | (Act::Remove | Act::Role(_), None) => {
                return Err(cannot(
                    format!("{name} isn't in the community."),
                    "Check the list with `pooch members`.",
                ));
            }
            _ => {}
        }
        let my_role = state.role(&self.identity());
        self.store()
            .membership()
            .check_new(
                &self.identity(),
                &self.profile.device.public(),
                &act.body(*target),
            )
            .map_err(|r| {
                CoreError::NotAllowed(match (&r, act) {
                    (Reason::OwnerImmune, _) => {
                        "The owner can't be removed, banned or given another role.".into()
                    }
                    (Reason::CannotGrantOwner, _) => "Ownership can't be handed over yet.".into(),
                    (Reason::UnknownIdentity, _) => {
                        "Nobody with that ID has been in this community.".into()
                    }
                    (Reason::AgentRole, _) => "An agent can only be an ordinary member.".into(),
                    (Reason::PendingOwnerReview, _) => format!(
                        "The owner has to decide about {name} first: people removed or banned each other while they were disconnected."
                    ),
                    (Reason::InsufficientRank, Act::Role(_)) if my_role < Some(Role::Admin) => {
                        "Only admins and the owner can change roles.".into()
                    }
                    (Reason::InsufficientRank, _) if my_role < Some(Role::Mod) => {
                        "Only moderators, admins and the owner can do that.".into()
                    }
                    (Reason::InsufficientRank, _) => {
                        "You can't do that to someone with a higher role than yours.".into()
                    }
                    _ => format!(
                        "{}.",
                        crate::channels::capitalise(crate::channels::reason_words(&r))
                    ),
                })
            })
    }

    /// What an app may offer to do about `target`. Never anything about
    /// yourself or the community's own server.
    pub fn offers(&self, target: &IdentityId) -> Offers {
        if *target == self.identity() {
            return Offers::default();
        }
        let ok = |a: Act| self.check_act(target, a).is_ok();
        Offers {
            remove: ok(Act::Remove),
            ban: ok(Act::Ban),
            unban: ok(Act::Unban),
            roles: [Role::Member, Role::Mod, Role::Admin]
                .into_iter()
                .filter(|r| ok(Act::Role(*r)))
                .collect(),
        }
    }

    fn act(&mut self, target: IdentityId, act: Act) -> Result<EntryId, CoreError> {
        self.check_act(&target, act)?;
        self.sign_and_add(None, &act.body(target))
    }

    /// Removes someone (mods and up, not above your own role). They can
    /// come back with an invite made after this. `links_off` also turns
    /// off every open invite link ([`MemberCore::turn_off_links`]).
    pub fn remove_member(
        &mut self,
        target: IdentityId,
        links_off: bool,
    ) -> Result<EntryId, CoreError> {
        let id = self.act(target, Act::Remove)?;
        if links_off {
            self.turn_off_links()?;
        }
        Ok(id)
    }

    /// Bans someone (mods and up, not above your own role): no invite lets
    /// this identity back in until the ban is lifted. They may be out
    /// already ([`MemberCore::former_members`]).
    pub fn ban_member(&mut self, target: IdentityId, with: BanWith) -> Result<EntryId, CoreError> {
        self.check_act(&target, Act::Ban)?;
        // The clean-up is saved first: a crash in between leaves one that
        // sees no ban and stops, not a ban whose clean-up was forgotten.
        if let Some(w) = with.delete {
            let now = (self.clock)();
            self.cleanup.add(target, w.since(now))?;
        }
        let id = match self.act(target, Act::Ban) {
            Ok(id) => id,
            Err(e) => {
                self.cleanup.drop_for(&target)?;
                return Err(e);
            }
        };
        if with.links_off {
            self.turn_off_links()?;
        }
        Ok(id)
    }

    /// Lifts a ban (mods and up). The person isn't back by that: they need
    /// an invite made after they were banned.
    pub fn unban_member(&mut self, target: IdentityId) -> Result<EntryId, CoreError> {
        self.act(target, Act::Unban)
    }

    /// Changes someone's role (admins and up, neither theirs nor the new
    /// one above your own).
    pub fn set_role(&mut self, target: IdentityId, role: Role) -> Result<EntryId, CoreError> {
        self.act(target, Act::Role(role))
    }

    /// Everyone who is banned, newest first.
    pub fn banned(&self) -> Vec<Banned> {
        let state = self.state();
        let mut last: BTreeMap<IdentityId, (IdentityId, u64)> = BTreeMap::new();
        for e in self.store().membership().moderation_events() {
            if e.action == ModAction::Banned && !e.void {
                last.insert(e.target, (e.by, e.ts));
            }
        }
        let mut out: Vec<Banned> = state
            .members
            .iter()
            .filter(|(_, s)| **s == MemberStatus::Banned)
            .map(|(who, _)| Banned {
                who: *who,
                by: last.get(who).map(|l| l.0),
                ts: last.get(who).map(|l| l.1),
            })
            .collect();
        out.sort_by(|a, b| b.ts.cmp(&a.ts).then(a.who.cmp(&b.who)));
        out
    }

    /// Finds a banned person by name, handle or 4+ characters of their ID.
    pub fn find_banned(&self, who: &str) -> Result<IdentityId, CoreError> {
        let banned = self.banned().into_iter().map(|b| b.who);
        match self.matching(who, banned).as_slice() {
            [one] => Ok(*one),
            [] => Err(CoreError::NotFound(format!(
                "Nobody banned matches \"{who}\". See `pooch member banned`."
            ))),
            _ => Err(CoreError::NotFound(format!(
                "More than one banned person matches \"{who}\": use the ID shown by `pooch member banned`."
            ))),
        }
    }

    /// Everyone who was let in once and is out now without being banned:
    /// removed, or unbanned and not back yet. Sorted by identity.
    pub fn former_members(&self) -> Vec<IdentityId> {
        let state = self.state();
        let mut out = self.store().membership().ever_added();
        out.retain(|id| !state.members.contains_key(id));
        out.into_iter().collect()
    }

    /// Finds someone by name, handle or 4+ characters of their ID: a
    /// member, or else someone banned or removed. When a member matches,
    /// only members count, so that acting on "Ben" never means a Ben who
    /// left.
    pub fn find_person(&self, who: &str) -> Result<IdentityId, CoreError> {
        let not_a_member = match self.find_member(who) {
            Ok(id) => return Ok(id),
            Err(e) => e,
        };
        let state = self.state();
        let members = state.members.keys().filter(|id| state.is_member(id));
        if !self.matching(who, members.copied()).is_empty() {
            return Err(not_a_member);
        }
        let banned = self.banned().into_iter().map(|b| b.who);
        let out = banned.chain(self.former_members());
        match self.matching(who, out).as_slice() {
            [one] => Ok(*one),
            [] => Err(not_a_member),
            several => Err(CoreError::NotFound(format!(
                "More than one person who was in the community matches \"{who}\": {}. Use the ID.",
                self.with_ids(several)
            ))),
        }
    }

    /// Those of `among` that `who` names: by a name that looks like the one
    /// they chose, an agent's or your nickname for them, or by 4+ characters
    /// of their ID, alone or as in `member-3fa2c1`.
    fn matching(&self, who: &str, among: impl Iterator<Item = IdentityId>) -> Vec<IdentityId> {
        let w = who.trim().trim_start_matches('@');
        let first = w.split_whitespace().next().unwrap_or("").to_lowercase();
        let id = first.rsplit('-').next().unwrap_or("");
        among
            .filter(|b| self.goes_by(b, w) || (id.len() >= 4 && b.to_hex().starts_with(id)))
            .collect()
    }

    /// Bans and removals that wait for the owner: people did it to each
    /// other while disconnected, and all of them stay ordinary members
    /// until the owner decides.
    pub fn reviews(&self) -> Vec<PendingBan> {
        self.state().pending.clone()
    }

    /// The owner decides about someone a ban or removal waits for: uphold
    /// it, or dismiss it (they stay, as an ordinary member).
    pub fn decide(&mut self, target: IdentityId, uphold: bool) -> Result<EntryId, CoreError> {
        self.check_in()?;
        let state = self.state();
        if self.identity() != state.owner {
            return Err(CoreError::NotAllowed(
                "Only the owner can decide that.".into(),
            ));
        }
        let about: Vec<&PendingBan> = state
            .pending
            .iter()
            .filter(|p| p.target == target)
            .collect();
        if about.is_empty() {
            return Err(cannot(
                format!("Nothing about {} is waiting for you.", self.label(&target)),
                "Nothing to do.",
            ));
        }
        let act = if !uphold {
            Act::Unban
        } else if about.iter().all(|p| p.remove) {
            Act::Remove
        } else {
            Act::Ban
        };
        let body = act.body(target);
        self.check_membership(&body)?;
        self.sign_and_add(None, &body)
    }

    /// Current members that are `owner`'s agents.
    pub fn agents_of(&self, owner: &IdentityId) -> Vec<IdentityId> {
        let view = self.store().membership();
        let state = self.state();
        state
            .members
            .keys()
            .filter(|id| {
                state.is_member(id)
                    && view.identities().agent_of(view.graph(), id).as_ref() == Some(owner)
            })
            .copied()
            .collect()
    }

    /// True for an agent whose owner was removed or banned: it can't do
    /// anything any more. It starts again if its owner comes back.
    pub fn stopped_with_owner(&self, agent: &IdentityId) -> bool {
        self.store()
            .membership()
            .stopped_with_owner(&self.state(), agent)
            .is_some()
    }

    /// Fails in plain words unless this device may delete message `m` in
    /// `log`: your own, or in a channel, as a moderator or above, anyone's.
    pub(crate) fn check_delete(&self, log: &LogId, m: &EntryId) -> Result<(), CoreError> {
        let store = self.store();
        let Some(author) = store
            .get(m)
            .map(|e| e.entry())
            .filter(|f| f.kind == Kind::MESSAGE && f.log == *log)
            .map(|f| f.author)
        else {
            return Err(CoreError::NotFound("There's no such message there.".into()));
        };
        let heads = store.membership().heads();
        if store.may_delete(log, &self.identity(), &heads, &author) {
            return Ok(());
        }
        Err(CoreError::NotAllowed(
            if store.is_channel(log) {
                "Only moderators, admins and the owner can delete other people's messages."
            } else {
                "In a DM, only the person who wrote a message can delete it."
            }
            .into(),
        ))
    }

    /// True if this device may delete a message by `author` in `log`.
    pub fn may_delete(&self, log: &LogId, author: &IdentityId) -> bool {
        let heads = self.store().membership().heads();
        self.ended().is_none()
            && self
                .store()
                .may_delete(log, &self.identity(), &heads, author)
    }

    /// The moderation log, newest first: who removed, banned, unbanned,
    /// muted, re-ranked or deleted messages of whom (mods and up).
    ///
    /// A view, not a secret: it is read from the membership log and the
    /// channels this device can read, which every member's device holds
    /// too. Times are the actors' clocks.
    pub fn moderation_log(&self) -> Result<Vec<LogLine>, CoreError> {
        let state = self.state();
        if state.role(&self.identity()) < Some(Role::Mod) {
            return Err(CoreError::NotAllowed(
                "The moderation log is for moderators, admins and the owner.".into(),
            ));
        }
        let store = self.store();
        let mut events = store.membership().moderation_events();
        // Making the server an admin is part of founding the community, not
        // moderation. Only that: anything done to it later is listed.
        let server = self.server_identity();
        if events.first().is_some_and(|e| {
            Some(e.target) == server
                && matches!(
                    e.action,
                    ModAction::Role {
                        to: Role::Admin,
                        ..
                    }
                )
        }) {
            events.remove(0);
        }
        let mut lines: Vec<LogLine> = events
            .into_iter()
            .map(|e| LogLine {
                id: e.id,
                by: e.by,
                target: e.target,
                ts: e.ts,
                what: What::Action {
                    action: e.action,
                    held: e.held,
                    void: e.void,
                },
            })
            .collect();
        for l in store.content_logs() {
            let log = l.id(store.community());
            let Some(channel) = store.channel_of(&log).filter(|_| store.is_channel(&log)) else {
                continue;
            };
            let has_deletions = store
                .display_order(&log)
                .unwrap_or_default()
                .iter()
                .any(|id| {
                    store
                        .get(id)
                        .is_some_and(|e| e.entry().kind == Kind::DELETE)
                });
            if !has_deletions {
                continue;
            }
            let Some(view) = self.view(&log) else {
                continue;
            };
            lines.extend(view.messages.iter().filter_map(|m| {
                let by = m.removed_by()?;
                let d = m.deletion?;
                Some(LogLine {
                    id: d.id,
                    by,
                    target: m.author,
                    ts: d.ts,
                    what: What::Deleted { count: 1, channel },
                })
            }));
        }
        lines.sort_by(|a, b| b.ts.cmp(&a.ts).then(b.id.cmp(&a.id)));
        Ok(together(lines))
    }
}

/// Joins deletions that belong together into one line each. `lines` is
/// newest first; so is the result.
fn together(lines: Vec<LogLine>) -> Vec<LogLine> {
    let mut out: Vec<LogLine> = Vec::new();
    // (moderator, person, channel) → its last line in `out` and the oldest
    // time joined into it.
    let mut open: BTreeMap<(IdentityId, IdentityId, LogId), (usize, u64)> = BTreeMap::new();
    for l in lines {
        let What::Deleted { channel, .. } = l.what else {
            // What was deleted before someone was banned, say, stays apart
            // from what was deleted after.
            open.retain(|(_, target, _), _| *target != l.target);
            out.push(l);
            continue;
        };
        let key = (l.by, l.target, channel);
        if let Some((i, oldest)) = open.get_mut(&key)
            && oldest.saturating_sub(l.ts) <= TOGETHER
            && let What::Deleted { count, .. } = &mut out[*i].what
        {
            *count += 1;
            *oldest = l.ts;
            continue;
        }
        open.insert(key, (out.len(), l.ts));
        out.push(l);
    }
    out
}

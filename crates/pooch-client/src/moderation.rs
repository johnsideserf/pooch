//! Moderation for an app (spike 10): remove, ban, unban, roles, what waits
//! for the owner, the banned list, the moderation log, clean-ups, and what
//! a removed person's app does.
//!
//! The rules live in `pooch-auth` and the plain-words refusals in
//! `pooch_core::moderation`; this turns them into the types an app shows.
//! An app offers what [`MemberInfo::can`] and
//! [`ChannelInfo::can_moderate`] allow, and nothing else.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use pooch_auth::{CommunityState, ModAction, PendingBan, Undone};
use pooch_core::CoreError;
use pooch_core::cleanup::{Progress, ProgressState, Window};
use pooch_core::member::MemberCore;
use pooch_core::moderation::{BanWith, LogLine, What, role_words};
use pooch_wire::IdentityId;
use pooch_wire::body::Role as CoreRole;

use crate::convert::{hex, is_mod, member, parse_id, person};
use crate::types::*;
use crate::{Actor, Community, JOIN_WAIT};

fn window(w: DeleteWindow) -> Window {
    match w {
        DeleteWindow::Hour => Window::Hour,
        DeleteWindow::Day => Window::Day,
        DeleteWindow::Week => Window::Week,
        DeleteWindow::All => Window::All,
    }
}

pub(crate) fn clean_up(core: &MemberCore, p: &Progress) -> CleanUp {
    CleanUp {
        who: person(core, &p.target),
        done: p.done,
        left: p.left,
        state: match p.state {
            ProgressState::Working => CleanUpState::Working,
            ProgressState::Finished => CleanUpState::Finished,
            ProgressState::Stopped => CleanUpState::Stopped,
        },
    }
}

pub(crate) fn links(r: &Result<u32, String>) -> LinksOff {
    match r {
        Ok(count) => LinksOff::Done { count: *count },
        Err(reason) => LinksOff::Refused {
            reason: reason.clone(),
        },
    }
}

/// "a moderator (before: member)".
fn role_change(from: CoreRole, to: CoreRole) -> String {
    let to = match to {
        CoreRole::Member => "an ordinary member",
        CoreRole::Mod => "a moderator",
        CoreRole::Admin => "an admin",
        CoreRole::Owner => "the owner",
    };
    format!("{to} (before: {})", role_words(from))
}

/// The end of a line about something that doesn't count any more.
fn marked_void(detail: &str) -> String {
    let mark = "(cancelled by the owner)";
    if detail.is_empty() {
        mark.into()
    } else {
        format!("{detail} {mark}")
    }
}

/// "cancelled Bob's ban of": what stands before the person it was about,
/// after whoever cancelled it. `signer`: who had done it, as this device
/// calls them; `own`: that was the one who declares it void.
fn declared_void(was: Undone, signer: &str, own: bool) -> String {
    let whose = match (signer, own) {
        ("you", true) => "your own".into(),
        ("you", false) => "your".into(),
        (_, true) => "their own".into(),
        (name, false) => format!("{name}'s"),
    };
    let what = match was {
        Undone::Ban => format!("{whose} ban of"),
        Undone::Removal => format!("{whose} removal of"),
        Undone::Role(_) if own && signer != "you" => "the lower role that they gave".into(),
        Undone::Role(_) => format!("the lower role that {signer} gave"),
    };
    format!("cancelled {what}")
}

fn log_entry(core: &MemberCore, l: &LogLine) -> ModLogEntry {
    let mut id = hex(&l.id);
    let (action, mut detail) = match l.what {
        What::Action { action, .. } => match action {
            ModAction::DeclaredVoid { entry, by, was } => {
                // (One entry can make several void.)
                id = format!("{id}:{}", hex(&entry));
                let action = declared_void(was, &core.who(&by), by == l.by);
                (action, String::new())
            }
            ModAction::Removed => ("removed".to_string(), String::new()),
            ModAction::Banned => ("banned".into(), String::new()),
            ModAction::Unbanned => ("lifted the ban on".into(), String::new()),
            ModAction::Dismissed => ("let".into(), "stay".into()),
            ModAction::Role { from, to } => ("made".into(), role_change(from, to)),
            ModAction::Muted => ("muted".into(), String::new()),
            ModAction::Unmuted => ("unmuted".into(), String::new()),
            ModAction::Recovered => (
                "used a recovery code: only new devices speak for".into(),
                String::new(),
            ),
        },
        What::Deleted { count, channel } => (
            if count == 1 {
                "deleted a message by".into()
            } else {
                format!("deleted {count} messages by")
            },
            format!("in {}", core.log_label(&channel)),
        ),
    };
    if matches!(l.what, What::Action { held: true, .. }) {
        detail = "(both did it at once, so it was left to the owner)".into();
    }
    if matches!(l.what, What::Action { void: true, .. }) {
        detail = marked_void(&detail);
    }
    ModLogEntry {
        id,
        ts: l.ts,
        by: person(core, &l.by),
        action,
        target: person(core, &l.target),
        detail,
    }
}

/// "Ana", "Ana and Ben", "Ana, Ben and Cleo".
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn did(remove: bool) -> &'static str {
    if remove { "removed" } else { "banned" }
}

/// What a review says. `you_decide`: to the owner.
fn review_text(core: &MemberCore, group: &[&PendingBan], you_decide: bool) -> String {
    let name = |id: &IdentityId| core.who(id);
    let who: BTreeSet<IdentityId> = group.iter().map(|p| p.target).collect();
    let names: Vec<String> = who.iter().map(name).collect();
    let same = group.iter().all(|p| p.remove == group[0].remove);
    let mutual = group.len() == 2 && who.len() == 2 && group[0].by == group[1].target;
    let what = if mutual && same {
        format!("{} {} each other", list(&names), did(group[0].remove))
    } else {
        let each: Vec<String> = group
            .iter()
            .map(|p| format!("{} {} {}", name(&p.by), did(p.remove), name(&p.target)))
            .collect();
        list(&each)
    };
    let members = match names.as_slice() {
        [one] => format!("{one} is an ordinary member"),
        [_, _] => "Both are ordinary members".into(),
        _ => "All of them are ordinary members".into(),
    };
    let owner = if you_decide {
        "you decide"
    } else {
        "the owner decides"
    };
    let text = format!("{what} while disconnected. {members} until {owner}.");
    let mut c = text.chars();
    match c.next() {
        // A sentence may start with "you".
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => text,
    }
}

/// What waits for the owner, people who did it to each other together.
pub(crate) fn reviews(core: &MemberCore) -> Vec<Review> {
    let pending = core.reviews();
    let you_decide = core.identity() == core.state().owner;
    let mut left: Vec<&PendingBan> = pending.iter().collect();
    let mut out = Vec::new();
    while let Some(first) = left.pop() {
        let mut people = BTreeSet::from([first.by, first.target]);
        let mut group = vec![first];
        while let Some(i) = left
            .iter()
            .position(|p| people.contains(&p.by) || people.contains(&p.target))
        {
            let p = left.remove(i);
            people.extend([p.by, p.target]);
            group.push(p);
        }
        group.sort_by_key(|p| (p.target, p.by));
        let targets: BTreeSet<IdentityId> = group.iter().map(|p| p.target).collect();
        out.push(Review {
            text: review_text(core, &group, you_decide),
            you_decide,
            people: targets
                .iter()
                .map(|t| {
                    let about = || group.iter().filter(|p| p.target == *t);
                    ReviewPerson {
                        person: person(core, t),
                        by: about().map(|p| person(core, &p.by)).collect(),
                        ban: about().any(|p| !p.remove),
                    }
                })
                .collect(),
        });
    }
    out.sort_by(|a, b| a.text.cmp(&b.text));
    out
}

/// Who an app must show anew after the community's state went from `old` to
/// `new`: whoever's standing changed, the agents of whoever was put out or
/// came back, everyone who may be offered something else now.
pub(crate) fn affected(
    core: &MemberCore,
    old: &CommunityState,
    new: &CommunityState,
) -> BTreeSet<IdentityId> {
    let me = core.identity();
    let people = || {
        new.members
            .keys()
            .chain(old.members.keys())
            .filter(|id| !new.servers.contains(id))
    };
    if old.role(&me) != new.role(&me) {
        return people().copied().collect();
    }
    let mut out: BTreeSet<IdentityId> = people()
        .filter(|id| old.members.get(id) != new.members.get(id))
        .copied()
        .collect();
    if old.pending != new.pending {
        out.extend(old.pending.iter().chain(&new.pending).map(|p| p.target));
    }
    let agents: Vec<IdentityId> = out.iter().flat_map(|id| core.agents_of(id)).collect();
    out.extend(agents);
    out
}

impl Actor {
    /// Someone who may not be a member any more: by full ID, or as the
    /// banned list names them.
    fn banned_id(&self, who: &str) -> Result<IdentityId, ClientError> {
        match parse_id(who) {
            Some(id) if self.s.core.state().members.contains_key(&id) => Ok(id),
            _ => Ok(self.s.core.find_banned(who)?),
        }
    }

    /// Someone in the community, or who was: people who were removed can
    /// still be banned.
    pub(crate) fn person_id(&self, who: &str) -> Result<IdentityId, ClientError> {
        let core = &self.s.core;
        match parse_id(who) {
            Some(id)
                if core.state().members.contains_key(&id)
                    || core.former_members().contains(&id) =>
            {
                Ok(id)
            }
            _ => Ok(core.find_person(who)?),
        }
    }

    fn done(&mut self, id: IdentityId) -> MemberInfo {
        self.translate();
        member(&self.s.core, &id)
    }
}

impl Community {
    /// Finds someone by ID or name, people who were banned or removed
    /// included, and says what you may do about them. Someone in the
    /// community comes before someone who isn't any more.
    pub async fn find_person(&self, who: &str) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            Ok(member(&a.s.core, &id))
        })
        .await
    }

    /// Removes someone (moderators and up, not above your own role). They
    /// can come back with an invite made after this. `links_off` also
    /// turns off every open invite link ([`Community::links_off`]).
    pub async fn remove_member(
        &self,
        who: &str,
        links_off: bool,
    ) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            a.s.core.remove_member(id, links_off)?;
            Ok(a.done(id))
        })
        .await
    }

    /// Bans someone (moderators and up, not above your own role): no
    /// invite lets them back in until the ban is lifted. `delete` also
    /// deletes their messages that far back, in the background
    /// ([`Community::clean_ups`]). Works for someone who was removed
    /// before, too.
    pub async fn ban_member(
        &self,
        who: &str,
        delete: Option<DeleteWindow>,
        links_off: bool,
    ) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            let with = BanWith {
                delete: delete.map(window),
                links_off,
            };
            a.s.core.ban_member(id, with)?;
            Ok(a.done(id))
        })
        .await
    }

    /// Lifts a ban (moderators and up). They're not back by that: they
    /// need an invite made after they were banned.
    pub async fn unban_member(&self, who: &str) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.banned_id(&who)?;
            a.s.core.unban_member(id)?;
            Ok(a.done(id))
        })
        .await
    }

    /// Makes someone a member, moderator or admin (admins and up).
    pub async fn set_role(&self, who: &str, role: Role) -> Result<MemberInfo, ClientError> {
        let role = match role {
            Role::Member => CoreRole::Member,
            Role::Mod => CoreRole::Mod,
            Role::Admin => CoreRole::Admin,
            Role::Owner | Role::Removed => {
                return Err(ClientError::new(
                    "role.not_offered",
                    "People can be made members, moderators or admins. Ownership can't be handed over yet.",
                    "Pick one of those.",
                ));
            }
        };
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            a.s.core.set_role(id, role)?;
            Ok(a.done(id))
        })
        .await
    }

    /// Everyone who is banned, newest first (moderators and up).
    pub async fn banned(&self) -> Result<Vec<BannedPerson>, ClientError> {
        self.try_call(|a| {
            let core = &a.s.core;
            if !is_mod(core) {
                return Err(CoreError::NotAllowed(
                    "The list of banned people is for moderators, admins and the owner.".into(),
                )
                .into());
            }
            Ok(core
                .banned()
                .iter()
                .map(|b| BannedPerson {
                    member: member(core, &b.who),
                    by: b.by.map(|p| person(core, &p)),
                    ts: b.ts,
                })
                .collect())
        })
        .await
    }

    /// What waits for the owner: people who removed or banned each other
    /// while disconnected.
    pub async fn reviews(&self) -> Result<Vec<Review>, ClientError> {
        self.call(|a| reviews(&a.s.core)).await
    }

    /// The owner upholds the removal or ban of someone in a [`Review`], or
    /// dismisses it: then they stay, as an ordinary member.
    pub async fn decide_review(&self, who: &str, uphold: bool) -> Result<MemberInfo, ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            a.s.core.decide(id, uphold)?;
            Ok(a.done(id))
        })
        .await
    }

    /// The moderation log, newest first (moderators and up). Every
    /// member's device holds what it is made from: it is a view, not a
    /// secret.
    pub async fn moderation_log(&self) -> Result<Vec<ModLogEntry>, ClientError> {
        self.try_call(|a| {
            let core = &a.s.core;
            Ok(core
                .moderation_log()?
                .iter()
                .map(|l| log_entry(core, l))
                .collect())
        })
        .await
    }

    /// Turns off every open invite link (moderators and up), now or when
    /// connected. See [`Community::links_off`].
    pub async fn turn_off_links(&self) -> Result<(), ClientError> {
        self.try_call(|a| Ok(a.s.core.turn_off_links()?)).await
    }

    /// Where turning off the invite links stands.
    pub async fn links_off(&self) -> Result<LinksOff, ClientError> {
        self.call(|a| {
            let core = &a.s.core;
            if core.links_off_waiting() {
                return LinksOff::Waiting;
            }
            core.links_off().map_or(LinksOff::None, links)
        })
        .await
    }

    /// Clean-ups under way.
    pub async fn clean_ups(&self) -> Result<Vec<CleanUp>, ClientError> {
        self.call(|a| {
            let core = &a.s.core;
            core.clean_ups().iter().map(|p| clean_up(core, p)).collect()
        })
        .await
    }

    /// Stops deleting a banned person's messages. What is deleted stays
    /// deleted.
    pub async fn stop_clean_up(&self, who: &str) -> Result<(), ClientError> {
        let who = who.to_string();
        self.try_call(move |a| {
            let id = a.person_id(&who)?;
            Ok(a.s.core.stop_clean_up(id)?)
        })
        .await
    }

    /// Removed or banned: asks the community once whether that still
    /// stands. The answer comes as [`Event::Connection`].
    pub async fn check_again(&self) -> Result<(), ClientError> {
        self.call(|a| {
            a.s.set_offline(false);
            a.s.core.check_again();
        })
        .await
    }

    /// Looks for the community at the address in a new invite link, for
    /// somebody who is in it: the host's address may have changed. Only the
    /// address counts, and the known ones are kept
    /// ([`pooch_core::member::MemberCore::look_at`]). Done once it answers.
    pub async fn look_at(&self, link: &str) -> Result<(), ClientError> {
        let text = link.to_string();
        self.try_call(move |a| {
            a.s.core.look_at(&text)?;
            a.s.set_offline(false);
            a.s.redial();
            Ok(())
        })
        .await?;
        let until = Instant::now() + JOIN_WAIT;
        loop {
            match self.connection().await? {
                ConnectionStatus::Online | ConnectionStatus::Ended { .. } => return Ok(()),
                _ if Instant::now() < until => {}
                _ => {
                    let text = link.to_string();
                    return self
                        .try_call(move |a| Err(a.s.not_there(&text).into()))
                        .await;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Comes back with a new invite after a removal, as the same person.
    pub async fn rejoin(&self, link: &str) -> Result<(), ClientError> {
        let link = link.to_string();
        self.try_call(move |a| {
            a.s.core.rejoin(&link)?;
            a.s.set_offline(false);
            Ok(())
        })
        .await?;
        let until = Instant::now() + JOIN_WAIT;
        loop {
            let answer = self
                .call(|a| {
                    a.s.core.rejoin_result().map(|r| match r {
                        Ok(()) => Ok(()),
                        Err(e) => Err(ClientError {
                            code: e.code(),
                            message: e.to_string(),
                            action: e.action().into(),
                        }),
                    })
                })
                .await?;
            if let Some(r) = answer {
                return r;
            }
            if Instant::now() >= until {
                return self
                    .try_call(|a| {
                        let e = a.s.not_let_in();
                        a.s.core.cancel_rejoin();
                        Err(e.into())
                    })
                    .await;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_read_well() {
        let l = |n: &[&str]| list(&n.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(l(&["Ana"]), "Ana");
        assert_eq!(l(&["Ana", "Ben"]), "Ana and Ben");
        assert_eq!(l(&["Ana", "Ben", "Cleo"]), "Ana, Ben and Cleo");
    }

    #[test]
    fn a_void_says_whose_ban_of_whom() {
        let says = |was, signer, own| format!("Ana {} Mal", declared_void(was, signer, own));
        let role = Undone::Role(CoreRole::Member);
        for (is, want) in [
            (
                says(Undone::Ban, "Bob", false),
                "Ana cancelled Bob's ban of Mal",
            ),
            (
                says(Undone::Ban, "you", false),
                "Ana cancelled your ban of Mal",
            ),
            (
                says(Undone::Ban, "Ana", true),
                "Ana cancelled their own ban of Mal",
            ),
            (
                says(Undone::Ban, "you", true),
                "Ana cancelled your own ban of Mal",
            ),
            (
                says(Undone::Removal, "Bob", false),
                "Ana cancelled Bob's removal of Mal",
            ),
            (
                says(role, "Bob", false),
                "Ana cancelled the lower role that Bob gave Mal",
            ),
            (
                says(role, "Ana", true),
                "Ana cancelled the lower role that they gave Mal",
            ),
        ] {
            assert_eq!(is, want);
        }
        assert_eq!(marked_void(""), "(cancelled by the owner)");
        assert_eq!(marked_void("a mod"), "a mod (cancelled by the owner)");
    }

    /// The window goes by these words.
    #[test]
    fn a_void_reaches_the_window_as_it_expects_it() {
        use crate::types::{PeopleWhat, Undone};
        for (was, word) in [
            (Undone::Ban, "ban"),
            (Undone::Removal, "removal"),
            (Undone::Role, "role"),
        ] {
            let sent = serde_json::to_value(PeopleWhat::DeclaredVoid { was }).unwrap();
            let want = serde_json::json!({ "kind": "declared_void", "was": word });
            assert_eq!(sent, want);
        }
    }

    #[test]
    fn role_changes_name_both_roles() {
        assert_eq!(
            role_change(CoreRole::Member, CoreRole::Mod),
            "a moderator (before: member)"
        );
        assert_eq!(
            role_change(CoreRole::Admin, CoreRole::Member),
            "an ordinary member (before: admin)"
        );
    }
}

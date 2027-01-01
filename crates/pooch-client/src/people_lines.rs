//! The quiet lines about people in a channel.
//!
//! They have a call of their own instead of coming with
//! [`Community::messages`], so that nothing that reads messages (unread
//! counts, notifications, search, "For you", an agent's MCP tools, `pooch
//! read`) can take one for a message.

use pooch_auth::{Happening, PeopleEvent};
use pooch_core::member::MemberCore;
use pooch_wire::LogId;

use crate::Community;
use crate::convert::{channel, hex, person, role};
use crate::types::{ClientError, PeopleLine, PeopleWhat, Undone};

/// The line for `e` in `log`, if it has one there. `main`: that is the
/// community's main channel.
fn line(core: &MemberCore, log: &LogId, main: bool, e: &PeopleEvent) -> Option<PeopleLine> {
    let here = match e.what {
        Happening::AddedTo(ch) | Happening::TakenOutOf(ch) => ch == *log,
        _ => main,
    };
    // Being out has a notice of its own.
    let out = matches!(e.what, Happening::Removed | Happening::Banned);
    if !here || (out && !e.void && e.who == core.identity() && core.ended().is_some()) {
        return None;
    }
    let (mut signed_by, mut id) = (None, format!("{}:{}", hex(&e.id), hex(&e.who)));
    let what = match e.what {
        Happening::DeclaredVoid { entry, by, was } => {
            signed_by = Some(person(core, &by));
            // (Two bans of one person can be void by one entry.)
            id = format!("{}:{}", hex(&e.id), hex(&entry));
            PeopleWhat::DeclaredVoid {
                was: match was {
                    pooch_auth::Undone::Ban => Undone::Ban,
                    pooch_auth::Undone::Removal => Undone::Removal,
                    pooch_auth::Undone::Role(_) => Undone::Role,
                },
            }
        }
        Happening::Joined => PeopleWhat::Joined,
        Happening::CameBack => PeopleWhat::CameBack,
        Happening::Removed => PeopleWhat::Removed,
        Happening::Banned => PeopleWhat::Banned,
        Happening::Unbanned => PeopleWhat::Unbanned,
        Happening::Role { from, to } => PeopleWhat::Role {
            from: role(from),
            to: role(to),
        },
        Happening::AddedTo(_) => PeopleWhat::Added,
        Happening::TakenOutOf(_) => PeopleWhat::TakenOut,
    };
    // The server lets in whoever has a link: that's nobody's doing. An
    // agent was added by whoever runs it.
    let by = match e.what {
        Happening::Joined | Happening::CameBack => {
            let view = core.store().membership();
            view.identities().agent_of(view.graph(), &e.who)
        }
        _ => Some(e.by),
    };
    Some(PeopleLine {
        id,
        ts: e.ts,
        what,
        who: person(core, &e.who),
        by: by.map(|b| person(core, &b)),
        signed_by,
        void: e.void,
    })
}

impl Community {
    /// What happened to people here, oldest first: in the community's main
    /// channel, everything but who was put in or taken out of a channel
    /// that is only for some; in such a channel, just that. Worked out on
    /// this device from the signed membership log. The times are other
    /// people's clocks. Not messages: never count them as unread and never
    /// notify about them.
    pub async fn people_lines(&self, in_channel: &str) -> Result<Vec<PeopleLine>, ClientError> {
        let id = in_channel.to_string();
        self.try_call(move |a| {
            let log = a.resolve(&id)?;
            let core = &a.s.core;
            if channel(core, &log).is_none() {
                return Ok(Vec::new());
            }
            let view = core.store().membership();
            let main = view.main_channel() == Some(log);
            let all = view.people_events();
            Ok(all
                .iter()
                .filter_map(|e| line(core, &log, main, e))
                .collect())
        })
        .await
    }
}

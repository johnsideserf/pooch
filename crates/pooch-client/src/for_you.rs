//! What is for you, in one list (spike 13): mentions, replies in threads
//! you are in, tasks someone gave you, and requests that wait for your
//! answer. Worked out from what is on this device; it asks nobody.

use pooch_core::member::MemberCore;
use pooch_wire::{IdentityId, LogId};

use crate::convert::*;
use crate::types::*;
use crate::{ClientError, Community};

/// The longest list.
const MOST: usize = 200;

/// Stands in for what a message says if it was written around its author's
/// removal, as in the conversation and in search.
const FOLDED: &str = "Written while its author was being removed from the community.";

/// Something found, before it is made ready to show.
struct Found {
    kind: ForYouKind,
    log: LogId,
    parent: Option<LogId>,
    id: Option<String>,
    by: IdentityId,
    ts: u64,
    text: String,
}

/// Messages by others in a channel (`joined`: a thread you are in, where
/// every one of them is for you).
fn messages(
    core: &MemberCore,
    log: LogId,
    parent: Option<LogId>,
    joined: bool,
    out: &mut Vec<Found>,
) {
    let me = core.identity();
    let Some(view) = core.view(&log) else { return };
    for m in view.messages {
        // A pending one (spike 8) may still turn out not to count.
        if m.author == me || m.deleted || m.pending {
            continue;
        }
        let kind = if m.mentions.contains(&me) {
            ForYouKind::Mention
        } else if joined {
            ForYouKind::Reply
        } else {
            continue;
        };
        out.push(Found {
            kind,
            log,
            parent,
            id: Some(hex(&m.id)),
            by: m.author,
            ts: m.ts,
            // Folded away where it stands, so not given away here either.
            text: match m.flagged {
                Some(_) => FOLDED.into(),
                None => m.text,
            },
        });
    }
    let now = pooch_core::entries::now_ms();
    let open = view.approvals.iter().filter(|a| {
        a.state == pooch_log::ApprovalState::Pending && !a.expired(now) && core.may_answer(a)
    });
    out.extend(open.map(|a| Found {
        kind: ForYouKind::Approval,
        log,
        parent,
        id: None,
        by: a.author,
        ts: a.ts,
        text: a.summary.clone(),
    }));
}

fn for_you(core: &MemberCore, limit: usize) -> Vec<ForYou> {
    let me = core.identity();
    let mut found = Vec::new();
    let all = core.channels().into_iter();
    for channel in all.filter(|c| !crate::private::is_old_log(core, &c.id)) {
        messages(core, channel.id, None, false, &mut found);
        for t in core.threads(&channel.id) {
            if t.waiting {
                continue;
            }
            messages(core, t.log, Some(channel.id), t.joined, &mut found);
            let given = t.task.as_ref().filter(|k| k.assignee == Some(me));
            let entry = given
                .and_then(|k| k.assigned_in)
                .and_then(|e| core.store().get(&e));
            if let Some(e) = entry.map(|e| e.entry()).filter(|e| e.author != me) {
                found.push(Found {
                    kind: ForYouKind::Task,
                    log: t.log,
                    parent: Some(channel.id),
                    id: None,
                    by: e.author,
                    ts: e.ts,
                    text: t.title.clone(),
                });
            }
        }
    }
    found.sort_by_key(|f| std::cmp::Reverse((f.ts, f.log)));
    found.truncate(limit.min(MOST));
    found
        .into_iter()
        .map(|f| ForYou {
            kind: f.kind,
            channel: SearchChannel {
                id: hex(&f.log),
                label: core.log_label(&f.parent.unwrap_or(f.log)),
                parent: f.parent.as_ref().map(hex),
            },
            message: f.id,
            by: person(core, &f.by),
            ts: f.ts,
            text: f.text,
        })
        .collect()
}

impl Community {
    /// What is for you here, newest first: at most `limit` (and never more
    /// than 200).
    pub async fn for_you(&self, limit: usize) -> Result<Vec<ForYou>, ClientError> {
        self.call(move |a| for_you(&a.s.core, limit)).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use pooch_core::memnet::MemCommunity;
    use pooch_core::moderation::BanWith;
    use pooch_core::send::Draft;

    const MAX: u32 = 3000;

    fn town(dir: &std::path::Path, seed: u64) -> (MemCommunity, LogId) {
        let mut c = MemCommunity::new(dir, "pack", seed).unwrap();
        let link = c.invite(None).unwrap();
        c.join("bob", &link, None).unwrap();
        c.join("carl", &link, None).unwrap();
        let general = c.nodes["owner"].core.channel("general").unwrap();
        c.settle(MAX).unwrap();
        for who in ["owner", "bob", "carl"] {
            c.wait_can_post(who, &general, MAX).unwrap();
        }
        (c, general)
    }

    fn call(c: &mut MemCommunity, who: &str, whom: &str, log: LogId, text: &str) {
        let mentions = vec![c.identity(whom).unwrap()];
        let draft = Draft::Message {
            text: text.into(),
            reply_to: None,
            mentions,
        };
        c.node(who).unwrap().core.queue(log, draft).unwrap();
        c.run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
    }

    fn texts(c: &MemCommunity, who: &str) -> Vec<String> {
        let list = for_you(&c.nodes[who].core, MOST);
        list.into_iter().map(|f| f.text).collect()
    }

    /// In the conversation it is folded away behind "Show it": the list
    /// mustn't show it instead.
    #[test]
    fn what_someone_wrote_while_being_banned_is_not_read_out_here() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, general) = town(dir.path(), 1801);
        call(&mut c, "bob", "owner", general, "hello");
        c.settle(MAX).unwrap();
        // The owner bans bob without knowing of his last message, which
        // builds on something the owner doesn't know of either.
        c.cut("owner").unwrap();
        let seen = &mut c.node("carl").unwrap().core;
        let seen = seen.set_profile("Carla", None).unwrap();
        c.run_until(MAX, |c| c.nodes["bob"].core.store().contains(&seen))
            .unwrap();
        call(&mut c, "bob", "owner", general, "vile words");
        let bob = c.identity("bob").unwrap();
        let o = &mut c.node("owner").unwrap().core;
        o.ban_member(bob, BanWith::default()).unwrap();
        c.reconnect("owner");
        c.run_until(MAX, |c| {
            let v = c.nodes["owner"].core.view(&general).unwrap();
            v.messages.iter().any(|m| m.flagged.is_some())
        })
        .unwrap();
        assert_eq!(texts(&c, "owner"), [FOLDED, "hello"]);
    }

    #[test]
    fn a_channel_you_were_taken_out_of_has_nothing_for_you() {
        let dir = tempfile::tempdir().unwrap();
        let (mut c, _) = town(dir.path(), 1802);
        let bob = c.identity("bob").unwrap();
        let o = &mut c.node("owner").unwrap().core;
        let plans = o.create_channel("plans", true).unwrap();
        o.set_channel_members(plans, &[bob], &[]).unwrap();
        c.settle(MAX).unwrap();
        c.wait_can_post("bob", &plans, MAX).unwrap();
        c.wait_can_post("owner", &plans, MAX).unwrap();
        call(&mut c, "owner", "bob", plans, "come here");
        c.settle(MAX).unwrap();
        assert_eq!(texts(&c, "bob"), ["come here"]);
        let o = &mut c.node("owner").unwrap().core;
        o.set_channel_members(plans, &[], &[bob]).unwrap();
        c.settle(MAX).unwrap();
        assert!(texts(&c, "bob").is_empty());
    }
}

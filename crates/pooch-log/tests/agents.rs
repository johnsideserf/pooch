//! Spike 7 resolver rules, through the entry store with hand-made entries
//! (what a modified client could sign): names and topics, agent pause and
//! mute (including posts concurrent with them), the loop limit, and
//! approval answers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use pooch_auth::names::{NameError, TopicError};
use pooch_auth::{ContentReason, Reason};
use pooch_log::{AGENT_LOOP_LIMIT, ApprovalState, EntryStatus, Invalid};
use pooch_wire::body::*;
use pooch_wire::{EntryId, Hash, LogId};

fn invalid_membership(s: EntryStatus) -> Reason {
    match s {
        EntryStatus::Invalid(Invalid::Membership(r)) => r,
        other => panic!("expected an invalid membership entry, got {other:?}"),
    }
}

/// The standard community plus carol's agent `bot`, certified and added.
/// Returns the world, owner, alice (admin), carol (member, bot's owner),
/// bot, the channel and the membership head.
fn with_agent() -> (World, Person, Person, Person, Person, EntryId, EntryId) {
    let (mut w, owner, alice, _bob, carol, ch) = community();
    let bot = w.identity_with(50, Some(carol.id), &[ch]);
    let cert = w.mem(
        &carol,
        Body::AgentCert(AgentCert {
            agent: bot.id,
            provider: "local:bot".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        }),
        &[bot.id],
    );
    let joined = w.add(&owner, &bot, &[cert]);
    (w, owner, alice, carol, bot, ch, joined)
}

fn flag(agent: &Person, on: bool) -> AgentFlag {
    AgentFlag {
        agent: agent.id,
        on,
    }
}

// ---------------------------------------------------------------- names

#[test]
fn profiles_are_checked_and_agents_have_none() {
    let (mut w, _owner, _alice, carol, bot, _ch, head) = with_agent();
    let p = |name: &str| {
        Body::ProfileSet(ProfileSet {
            name: name.into(),
            avatar: None,
        })
    };
    let ok = w.mem(&carol, p("Carol"), &[head]);
    assert_eq!(w.status(&ok), EntryStatus::Valid);
    let later = w.mem(&carol, p("Caz"), &[ok]);
    assert_eq!(w.status(&later), EntryStatus::Valid);
    assert_eq!(
        w.store.membership().state().profiles[&carol.id].name,
        "Caz",
        "last writer wins"
    );
    // Not in normal form, hidden characters, a reserved handle.
    for (bad, why) in [
        ("Caz  Lee", NameError::NotNormalized),
        ("Ca\u{200B}z", NameError::Invisible),
        ("Caz\u{202E}", NameError::Bidi),
        ("agent-123abc", NameError::Reserved),
    ] {
        let e = w.mem(&carol, p(bad), &[later]);
        assert_eq!(
            invalid_membership(w.status(&e)),
            Reason::BadName(why),
            "{bad:?}"
        );
    }
    let e = w.mem(
        &carol,
        Body::ProfileSet(ProfileSet {
            name: "Caz".into(),
            avatar: Some("two words".into()),
        }),
        &[later],
    );
    assert_eq!(
        invalid_membership(w.status(&e)),
        Reason::BadName(NameError::BadAvatar)
    );
    // An agent can't give itself a (human-looking) name.
    let e = w.mem(&bot, p("Caz"), &[later]);
    assert_eq!(invalid_membership(w.status(&e)), Reason::AgentProfile);
    assert!(!w.store.membership().state().profiles.contains_key(&bot.id));
}

#[test]
fn topics_need_an_admin_and_one_clean_line() {
    let (mut w, _owner, alice, carol, _bot, ch, head) = with_agent();
    let topic = |t: &str| {
        Body::ChannelSet(ChannelSet {
            channel: ch,
            name: None,
            topic: Some(t.into()),
        })
    };
    let ok = w.mem(&alice, topic("Plans for the trip"), &[head]);
    assert_eq!(w.status(&ok), EntryStatus::Valid);
    assert_eq!(
        w.store.membership().state().channels[&ch].topic,
        "Plans for the trip"
    );
    let e = w.mem(&carol, topic("mine now"), &[ok]);
    assert_eq!(invalid_membership(w.status(&e)), Reason::InsufficientRank);
    let long = "x".repeat(251);
    for (bad, why) in [
        (long.as_str(), TopicError::TooLong),
        ("two\nlines", TopicError::Control),
        ("a\u{202E}b", TopicError::Hidden),
        (" padded", TopicError::NotTrimmed),
    ] {
        let e = w.mem(&alice, topic(bad), &[ok]);
        assert_eq!(
            invalid_membership(w.status(&e)),
            Reason::BadTopic(why),
            "{bad:?}"
        );
    }
    // Emoji sequences are fine; empty clears it.
    let emoji = w.mem(&alice, topic("🏳️‍🌈 pride week"), &[ok]);
    assert_eq!(w.status(&emoji), EntryStatus::Valid);
    let clear = w.mem(&alice, topic(""), &[emoji]);
    assert_eq!(w.status(&clear), EntryStatus::Valid);
    assert_eq!(w.store.membership().state().channels[&ch].topic, "");
}

// --------------------------------------------------------- pause / mute

#[test]
fn only_the_owner_pauses_and_only_admins_mute() {
    let (mut w, _owner, alice, carol, bot, _ch, head) = with_agent();
    let e = w.mem(&alice, Body::AgentPause(flag(&bot, true)), &[head]);
    assert_eq!(invalid_membership(w.status(&e)), Reason::NotAgentOwner);
    let e = w.mem(&carol, Body::AgentMute(flag(&bot, true)), &[head]);
    assert_eq!(invalid_membership(w.status(&e)), Reason::InsufficientRank);
    let e = w.mem(&alice, Body::AgentMute(flag(&carol, true)), &[head]);
    assert_eq!(invalid_membership(w.status(&e)), Reason::NotAnAgent);
    let p = w.mem(&carol, Body::AgentPause(flag(&bot, true)), &[head]);
    assert_eq!(w.status(&p), EntryStatus::Valid);
    let m = w.mem(&alice, Body::AgentMute(flag(&bot, true)), &[p]);
    assert_eq!(w.status(&m), EntryStatus::Valid);
    let st = w.store.membership().state();
    assert!(st.paused.contains(&bot.id) && st.muted.contains(&bot.id));
    // A stopped agent can't sign membership entries either (opening a DM
    // here; its own device list is identity upkeep, not an action).
    let e = w.mem(
        &bot,
        Body::DmOpen(DmOpen {
            members: vec![bot.id, carol.id],
        }),
        &[m],
    );
    assert_eq!(invalid_membership(w.status(&e)), Reason::AgentStopped);
}

#[test]
fn a_stopped_agents_posts_are_rejected_even_when_concurrent() {
    for mute in [false, true] {
        let (mut w, owner, alice, carol, bot, ch, head) = with_agent();
        let community = w.community;
        let before = w.say(&bot, ch, "working", &[], &[head]);
        assert_eq!(w.status(&before), EntryStatus::Valid);
        // Spike 8: the owner sequences (no server here) and states it.
        w.statement(&owner, &[(community, &[head]), (ch, &[before])]);
        let stop = if mute {
            w.mem(&alice, Body::AgentMute(flag(&bot, true)), &[head])
        } else {
            w.mem(&carol, Body::AgentPause(flag(&bot, true)), &[head])
        };
        // The stop is outside `before`'s auth heads, but the community saw
        // `before` first: still valid once the stop is stated.
        w.statement(&owner, &[(community, &[stop]), (ch, &[before])]);
        assert_eq!(w.status(&before), EntryStatus::Valid);
        let reason = if mute {
            ContentReason::AgentMuted
        } else {
            ContentReason::AgentPaused
        };
        // Citing the stop.
        let after = w.say(&bot, ch, "still working", &[before], &[stop]);
        assert_eq!(
            w.status(&after),
            EntryStatus::Invalid(Invalid::Content(reason))
        );
        // Concurrent: cites something the stop hadn't seen (a channel made
        // on another branch), but not the stop.
        let side = w.channel(&owner, "side", &[head]);
        let concurrent = w.say(&bot, ch, "racing the stop", &[before], &[side]);
        assert_eq!(
            w.status(&concurrent),
            EntryStatus::Invalid(Invalid::Content(reason)),
            "mute={mute}"
        );
        // Citing only what the stop had seen used to be indistinguishable
        // from a post made before it (the spike 7 gap). Spike 8: the
        // community first saw it after the stop, so it is rejected.
        let old_heads = w.say(&bot, ch, "from before", &[before], &[head]);
        assert_eq!(
            w.status(&old_heads),
            EntryStatus::Invalid(Invalid::SeenAfter(reason)),
            "mute={mute}"
        );
        w.statement(&owner, &[(community, &[stop, side]), (ch, &[old_heads])]);
        // Turned off again: it posts.
        let resume = if mute {
            w.mem(&alice, Body::AgentMute(flag(&bot, false)), &[stop, side])
        } else {
            w.mem(&carol, Body::AgentPause(flag(&bot, false)), &[stop, side])
        };
        assert_eq!(w.status(&resume), EntryStatus::Valid);
        // Until the resume is stated, the backdated post could still be
        // later than it (and allowed): pending. Then rejected for good.
        assert_eq!(w.status(&old_heads), EntryStatus::Pending);
        w.statement(&owner, &[(community, &[resume]), (ch, &[old_heads])]);
        assert_eq!(
            w.status(&old_heads),
            EntryStatus::Invalid(Invalid::SeenAfter(reason))
        );
        let back = w.say(&bot, ch, "back", &[before], &[resume]);
        assert_eq!(w.status(&back), EntryStatus::Valid, "mute={mute}");
        // Every replica agrees, whatever order it receives things in,
        // entries and statements alike.
        let mut rev = w.entries.clone();
        rev.reverse();
        let mut other = deliver_in_order(&w.entries[0], &rev);
        let mut statements = w.all_statements.clone();
        statements.reverse();
        for s in statements {
            other.add_statement(s);
        }
        assert_eq!(
            all_statuses(&other, &w.entries),
            all_statuses(&w.store, &w.entries)
        );
    }
}

// ------------------------------------------------------------ loop limit

#[test]
fn the_loop_limit_counts_agent_posts_in_a_row() {
    let (mut w, _owner, alice, carol, bot, ch, head) = with_agent();
    // A second agent: the limit counts agents together (two agents
    // answering each other is the loop it stops).
    let bot2 = w.identity_with(60, Some(alice.id), &[head]);
    let c2 = w.mem(
        &alice,
        Body::AgentCert(AgentCert {
            agent: bot2.id,
            provider: "local:bot2".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        }),
        &[bot2.id],
    );
    let head = w.add(&alice, &bot2, &[c2]);
    let mut last = w.say(&carol, ch, "go", &[], &[head]);
    for i in 0..AGENT_LOOP_LIMIT {
        let who = if i % 2 == 0 { &bot } else { &bot2 };
        last = w.say(who, ch, &format!("agent {i}"), &[last], &[head]);
        assert_eq!(w.status(&last), EntryStatus::Valid, "post {i}");
    }
    let over = w.say(&bot, ch, "one too many", &[last], &[head]);
    assert_eq!(w.status(&over), EntryStatus::Invalid(Invalid::LoopLimit));
    let row = |w: &World, p: &Person| w.store.agents_in_a_row(&ch, &p.key.public());
    assert_eq!(row(&w, &bot), AGENT_LOOP_LIMIT);
    assert_eq!(row(&w, &bot2), AGENT_LOOP_LIMIT, "nothing else to cite");
    // Somebody who writes at the same time doesn't end the row for the
    // agent that is in it. The other one leaves the row out, so that an
    // agent that never stops can't silence it.
    let meanwhile = w.say(&carol, ch, "meanwhile", &[], &[head]);
    assert_eq!(row(&w, &bot), AGENT_LOOP_LIMIT);
    assert_eq!(row(&w, &bot2), 0);
    let cited = |w: &World, target| w.store.cite_as_agent(&ch, &bot2.key.public(), target);
    assert_eq!(cited(&w, None), Some(vec![meanwhile]));
    // But it can't write about something in that row.
    assert_eq!(cited(&w, Some(&last)), None);
    assert_eq!(cited(&w, Some(&meanwhile)), Some(vec![meanwhile]));
    let answer = w.say(&bot2, ch, "answer", &[meanwhile], &[head]);
    assert_eq!(w.status(&answer), EntryStatus::Valid);
    assert_eq!(row(&w, &bot2), 1);
    // Merging two runs doesn't reset it: the longest run counts.
    let branch = w.say(&bot2, ch, "side", &[last], &[head]);
    assert_eq!(w.status(&branch), EntryStatus::Invalid(Invalid::LoopLimit));
    // A person speaks: the run starts again.
    let person = w.say(&carol, ch, "ok, carry on", &[last], &[head]);
    let again = w.say(&bot, ch, "agent again", &[person], &[head]);
    assert_eq!(w.status(&again), EntryStatus::Valid);
}

/// Rows that split and meet again at every step: sixty entries, each on top
/// of all sixty before, five times. There are 700 million ways through
/// them, and an agent's app asks at every try to send.
#[test]
fn counting_a_row_takes_each_entry_once() {
    let (mut w, _owner, _alice, carol, bot, ch, head) = with_agent();
    let mut before = vec![w.say(&carol, ch, "go", &[], &[head])];
    for i in 0..AGENT_LOOP_LIMIT {
        let mut now: Vec<EntryId> = (0..60)
            .map(|k| w.say(&bot, ch, &format!("{i} {k}"), &before, &[head]))
            .collect();
        now.sort();
        before = now;
    }
    assert_eq!(w.status(&before[0]), EntryStatus::Valid);
    let row = w.store.agents_in_a_row(&ch, &carol.key.public());
    assert_eq!(row, AGENT_LOOP_LIMIT);
    let over = w.say(&bot, ch, "one too many", &before, &[head]);
    assert_eq!(w.status(&over), EntryStatus::Invalid(Invalid::LoopLimit));
}

// ------------------------------------------------------------ approvals

fn post_at(
    w: &mut World,
    p: &Person,
    log: LogId,
    body: Body,
    parents: &[EntryId],
    auth: &[EntryId],
    ts: u64,
) -> EntryId {
    let e = w.sign(&p.key, p.id, log, &body, parents, auth, Some(ts), None);
    w.deliver(&e)
}

#[test]
fn approval_answers_need_the_right_person_hash_and_time() {
    let (mut w, _owner, alice, carol, bot, ch, head) = with_agent();
    let hash = pooch_crypto::hash_blake3(b"deploy v2");
    let deadline = T0 + 10_000_000;
    let request = |approvers: Vec<Hash>, admin: bool| {
        Body::ApprovalRequest(ApprovalRequest {
            action_hash: hash,
            summary: "Deploy v2".into(),
            approvers,
            admin,
            expires_at: deadline,
        })
    };
    // Only agents ask.
    let by_person = w.post(&carol, ch, request(vec![carol.id], false), &[], &[head]);
    assert_eq!(
        w.status(&by_person),
        EntryStatus::Invalid(Invalid::BadRequest)
    );
    let empty = w.post(&bot, ch, request(vec![], false), &[], &[head]);
    assert_eq!(w.status(&empty), EntryStatus::Invalid(Invalid::BadRequest));
    let req = w.post(&bot, ch, request(vec![carol.id], false), &[], &[head]);
    assert_eq!(w.status(&req), EntryStatus::Valid);

    let answer = |h: Hash, approve: bool| {
        Body::ApprovalResponse(ApprovalResponse {
            request: req,
            action_hash: h,
            approve,
        })
    };
    // Wrong approver (an admin, but admins weren't asked).
    let wrong = post_at(
        &mut w,
        &alice,
        ch,
        answer(hash, true),
        &[req],
        &[head],
        T0 + 1,
    );
    assert_eq!(w.status(&wrong), EntryStatus::Invalid(Invalid::NotApprover));
    // Hash mismatch.
    let other = pooch_crypto::hash_blake3(b"deploy v3");
    let mismatch = post_at(
        &mut w,
        &carol,
        ch,
        answer(other, true),
        &[req],
        &[head],
        T0 + 2,
    );
    assert_eq!(
        w.status(&mismatch),
        EntryStatus::Invalid(Invalid::ActionMismatch)
    );
    // After the deadline (by the answer's own clock).
    let late = post_at(
        &mut w,
        &carol,
        ch,
        answer(hash, true),
        &[req],
        &[head],
        deadline + 1,
    );
    assert_eq!(w.status(&late), EntryStatus::Invalid(Invalid::Expired));
    // Not citing the request.
    let blind = post_at(&mut w, &carol, ch, answer(hash, true), &[], &[head], T0 + 3);
    assert_eq!(w.status(&blind), EntryStatus::Invalid(Invalid::BadTarget));

    // Approved; a later deny by the same approver wins (deny wins).
    let yes = post_at(
        &mut w,
        &carol,
        ch,
        answer(hash, true),
        &[req],
        &[head],
        T0 + 4,
    );
    assert_eq!(w.status(&yes), EntryStatus::Valid);
    let view = |w: &World| {
        w.store
            .channel_view(&ch)
            .unwrap()
            .approvals
            .into_iter()
            .find(|a| a.id == req)
            .unwrap()
            .state
    };
    assert!(matches!(view(&w), ApprovalState::Approved { by, .. } if by == carol.id));
    // Replaying the same signed answer is the same entry: no change.
    let replay = w.entries.iter().find(|e| e.id() == yes).unwrap().clone();
    w.deliver(&replay);
    assert!(matches!(view(&w), ApprovalState::Approved { .. }));
    let no = post_at(
        &mut w,
        &carol,
        ch,
        answer(hash, false),
        &[yes],
        &[head],
        T0 + 6,
    );
    assert_eq!(w.status(&no), EntryStatus::Valid);
    assert!(matches!(view(&w), ApprovalState::Denied { by, .. } if by == carol.id));

    // With `admin`, any admin may answer.
    let req2 = w.post(&bot, ch, request(vec![carol.id], true), &[req], &[head]);
    let by_admin = post_at(
        &mut w,
        &alice,
        ch,
        Body::ApprovalResponse(ApprovalResponse {
            request: req2,
            action_hash: hash,
            approve: true,
        }),
        &[req2],
        &[head],
        T0 + 7,
    );
    assert_eq!(w.status(&by_admin), EntryStatus::Valid);
}

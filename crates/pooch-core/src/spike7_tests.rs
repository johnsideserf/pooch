//! Spike 7 end to end on the in-memory network, with real profiles: names,
//! presence, topics, restricting an existing channel, approvals, agent
//! pause and mute, and the loop limit.
//!
//! These live inside the crate so a test can sign what the public API
//! refuses (an agent's `profile_set`, a muted agent's post, an answer
//! from the wrong person) and check that every member's resolver rejects
//! it too, not just the app.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_log::ApprovalState;
use pooch_wire::body::{ApprovalResponse, Ban, Body, ChannelSet, Message, ProfileSet};
use pooch_wire::{IdentityId, LogId};

use crate::approvals::{Outcome, action_hash};
use crate::control::PresenceStatus;
use crate::entries::now_ms;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::outbox::Waiting;
use crate::people::Seen;
use crate::send::{Draft, Target};

const MAX: u32 = 3000;

/// owner and bob; with `agent`, also the owner's agent "helper", certified
/// under the name `agent`. Everyone can post in #general.
fn community(dir: &std::path::Path, seed: u64, agent: Option<&str>) -> (MemCommunity, LogId) {
    let mut c = MemCommunity::new(dir, "pack", seed).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    let mut who = vec!["owner", "bob"];
    if let Some(name) = agent {
        let owner = c.identity("owner").unwrap();
        c.join("helper", &link, Some(owner)).unwrap();
        let a = c.identity("helper").unwrap();
        core(&mut c, "owner").certify_agent(a, name).unwrap();
        who.push("helper");
    }
    c.settle(MAX).unwrap();
    let general = core(&mut c, "owner").channel("general").unwrap();
    for w in who {
        c.wait_can_post(w, &general, MAX).unwrap();
    }
    (c, general)
}

fn core<'a>(c: &'a mut MemCommunity, name: &str) -> &'a mut MemberCore {
    &mut c.node(name).unwrap().core
}

fn id(c: &MemCommunity, name: &str) -> IdentityId {
    c.identity(name).unwrap()
}

fn texts(c: &mut MemCommunity, who: &str, log: &LogId) -> Vec<String> {
    core(c, who)
        .view(log)
        .map(|v| v.messages.into_iter().map(|m| m.text).collect())
        .unwrap_or_default()
}

fn post(c: &mut MemCommunity, who: &str, log: LogId, text: &str) {
    c.wait_can_post(who, &log, MAX).unwrap();
    core(c, who).say(log, text).unwrap();
    c.settle(MAX).unwrap();
}

// ---------------------------------------------------------------- names

#[test]
fn names_are_last_writer_wins_normalised_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = community(dir.path(), 71, None);
    let (owner, bob) = (id(&c, "owner"), id(&c, "bob"));

    core(&mut c, "owner").set_profile("Ana", None).unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(core(&mut c, "bob").label(&owner), "Ana");
    assert_eq!(core(&mut c, "owner").who(&owner), "you");

    // Last writer wins, everywhere.
    core(&mut c, "owner")
        .set_profile("Ana Ng", Some("🦊"))
        .unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob"] {
        let st = core(&mut c, who).state();
        assert_eq!(st.profiles[&owner].name, "Ana Ng");
        assert_eq!(st.profiles[&owner].avatar.as_deref(), Some("🦊"));
    }

    // Normalised: compatibility forms and runs of spaces.
    core(&mut c, "bob")
        .set_profile("  \u{FF22}ob   Lee ", None)
        .unwrap();
    assert_eq!(core(&mut c, "bob").my_profile().unwrap().name, "Bob Lee");

    // Refused in plain words, before anything is signed.
    let len = c.host.store().len();
    let long = "x".repeat(33);
    for (bad, words) in [
        ("Bob\u{202E}eiL", "flip the text direction"),
        ("Bo\u{200B}b", "invisible"),
        (long.as_str(), "at most 32"),
        ("member-abcdef", "looks like one Pooch gives"),
        ("Bob\u{7}Lee", "line breaks"),
    ] {
        let e = core(&mut c, "bob").set_profile(bad, None).unwrap_err();
        assert!(e.to_string().contains(words), "{bad:?}: {e}");
        assert_eq!(e.code(), "input.cannot");
    }
    let e = core(&mut c, "bob")
        .set_profile("Bob", Some("hue:12"))
        .unwrap_err();
    assert!(e.to_string().contains("avatar"), "{e}");
    c.settle(MAX).unwrap();
    assert_eq!(c.host.store().len(), len + 1, "only Bob Lee was signed");

    // A name that isn't normalised is rejected by the resolver too, not
    // only by the app.
    let e = core(&mut c, "bob")
        .sign_and_add(
            None,
            &Body::ProfileSet(ProfileSet {
                name: "Bob  Lee".into(),
                avatar: None,
            }),
        )
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");

    // Confusables: bob takes a name that looks like Ana's (Cyrillic А).
    core(&mut c, "bob")
        .set_profile("\u{0410}na Ng", None)
        .unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob"] {
        let faces = core(&mut c, who).faces();
        assert!(faces.has_twin(&bob) && faces.has_twin(&owner));
    }
    let shown = core(&mut c, "owner").label(&bob);
    assert!(
        shown.starts_with("\u{0410}na Ng (member-"),
        "the handle shows: {shown}"
    );
    // Names aren't unique, but lookalikes are shown with a long form of
    // their IDs, so the two labels always differ. (Badges can be the same by
    // chance, once in 40,960, so that isn't asserted. See
    // docs/poc/spike-14.md.)
    let (la, lb) = (
        core(&mut c, "bob").label(&owner),
        core(&mut c, "owner").label(&bob),
    );
    assert!(
        la.ends_with(&format!("(owner-{})", &owner.to_hex()[..16])),
        "{la}"
    );
    assert!(
        lb.ends_with(&format!("(member-{})", &bob.to_hex()[..16])),
        "{lb}"
    );
    assert_ne!(la, lb);

    // Nicknames are private: only on this device, never signed.
    let len = c.host.store().len();
    core(&mut c, "owner")
        .set_nickname(bob, Some("Bobby"))
        .unwrap();
    assert_eq!(core(&mut c, "owner").who(&bob), "Bobby");
    assert!(core(&mut c, "owner").label(&bob).contains("na Ng"));
    assert_ne!(core(&mut c, "bob").who(&bob), "Bobby");
    c.settle(MAX).unwrap();
    assert_eq!(c.host.store().len(), len);
    c.restart("owner").unwrap();
    assert_eq!(core(&mut c, "owner").who(&bob), "Bobby", "kept on disk");

    // An empty name goes back to the key-derived one.
    core(&mut c, "bob").set_profile("", None).unwrap();
    c.settle(MAX).unwrap();
    assert!(core(&mut c, "owner").label(&bob).starts_with("member-"));

    // Safety numbers: the same on both sides.
    assert_eq!(
        core(&mut c, "owner").safety_number(&bob),
        core(&mut c, "bob").safety_number(&owner)
    );
}

#[test]
fn an_agent_cannot_pose_as_a_human() {
    let dir = tempfile::tempdir().unwrap();
    // The owner names the agent "Bob", the same as a person.
    let (mut c, _) = community(dir.path(), 72, Some("Bob"));
    let (bob, helper) = (id(&c, "bob"), id(&c, "helper"));
    core(&mut c, "bob").set_profile("Bob", None).unwrap();
    c.settle(MAX).unwrap();

    // The agent always shows as an agent, with its key name; the person
    // whose name it shares gets their key name shown too.
    let o = core(&mut c, "owner");
    let agent_label = o.label(&helper);
    assert!(agent_label.starts_with("agent-") && agent_label.ends_with("(Bob)"));
    assert!(
        o.label(&bob).starts_with("Bob (member-"),
        "{}",
        o.label(&bob)
    );

    // It can't set a profile through the app...
    let e = core(&mut c, "helper").set_profile("Bob", None).unwrap_err();
    assert!(
        e.to_string().contains("set by the person who runs it"),
        "{e}"
    );
    // ...nor by signing one itself: every resolver rejects it.
    let e = core(&mut c, "helper")
        .sign_and_add(
            None,
            &Body::ProfileSet(ProfileSet {
                name: "Bob".into(),
                avatar: None,
            }),
        )
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    assert!(!core(&mut c, "owner").state().profiles.contains_key(&helper));
}

// ------------------------------------------------------------- presence

fn sees(c: &mut MemCommunity, who: &str, whom: IdentityId) -> Seen {
    core(c, who).presence_of(&whom)
}

#[test]
fn presence_goes_through_the_server_to_members_only() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = community(dir.path(), 73, None);
    let (owner, bob) = (id(&c, "owner"), id(&c, "bob"));

    // Both see each other online (not only the host sees them).
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Online
            && c.nodes["bob"].core.presence_of(&owner) == Seen::Online
    })
    .unwrap();

    // Idle, and back.
    core(&mut c, "bob").set_idle(true);
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Idle
    })
    .unwrap();
    core(&mut c, "bob").set_idle(false);
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Online
    })
    .unwrap();

    // Appear offline: hidden from everyone, itself included, and it
    // stays so across a restart (kept in profile.json).
    core(&mut c, "bob").set_appear_offline(true).unwrap();
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Offline
    })
    .unwrap();
    assert_eq!(sees(&mut c, "bob", bob), Seen::Offline);
    assert!(!c.host.presence().iter().any(|(i, _)| *i == bob));
    c.restart("bob").unwrap();
    c.settle(MAX).unwrap();
    for _ in 0..50 {
        c.step().unwrap();
    }
    assert!(core(&mut c, "bob").appears_offline());
    assert_eq!(sees(&mut c, "owner", bob), Seen::Offline);
    assert_eq!(
        sees(&mut c, "bob", owner),
        Seen::Online,
        "bob still sees others"
    );
    core(&mut c, "bob").set_appear_offline(false).unwrap();
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Online
    })
    .unwrap();

    // The server keeps presence in memory only: after a restart it knows
    // nothing until members reconnect and say how they appear.
    c.restart_host().unwrap();
    assert!(c.host.presence().is_empty());
    c.run_until(MAX, |c| c.nodes["owner"].core.presence().is_empty())
        .unwrap();
    c.run_until(MAX, |c| {
        c.nodes["owner"].core.presence_of(&bob) == Seen::Online
            && c.nodes["bob"].core.presence_of(&owner) == Seen::Online
    })
    .unwrap();

    // Someone removed stops getting it: ban bob, then the owner goes idle.
    core(&mut c, "owner")
        .sign_and_add(
            None,
            &Body::Ban(Ban {
                target: bob,
                reason: None,
            }),
        )
        .unwrap();
    c.run_until(MAX, |c| !c.host.presence().iter().any(|(i, _)| *i == bob))
        .unwrap();
    core(&mut c, "owner").set_idle(true);
    c.run_until(MAX, |c| {
        c.host
            .presence()
            .iter()
            .any(|(i, s)| *i == owner && *s == PresenceStatus::Idle)
    })
    .unwrap();
    for _ in 0..200 {
        c.step().unwrap();
    }
    assert_ne!(
        sees(&mut c, "bob", owner),
        Seen::Idle,
        "a removed member must not hear about presence changes"
    );
}

// --------------------------------------------------------------- topics

#[test]
fn topics_are_set_by_admins_and_checked_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = community(dir.path(), 74, None);
    core(&mut c, "owner")
        .set_topic(general, "  Say hi  ")
        .unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(
        core(&mut c, "bob").state().channels[&general].topic,
        "Say hi"
    );

    // Members can't (the resolver's rule: admins and up).
    let e = core(&mut c, "bob")
        .set_topic(general, "mine now")
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    // Same topic, bad topics.
    let e = core(&mut c, "owner")
        .set_topic(general, "Say hi")
        .unwrap_err();
    assert!(e.to_string().contains("already"), "{e}");
    for bad in ["two\nlines", "a\u{202E}b", &"y".repeat(251)] {
        let e = core(&mut c, "owner").set_topic(general, bad).unwrap_err();
        assert_eq!(e.code(), "input.cannot", "{bad:?}: {e}");
    }
    // A bad topic signed anyway is rejected by the resolver.
    let e = core(&mut c, "owner")
        .sign_and_add(
            None,
            &Body::ChannelSet(ChannelSet {
                channel: general,
                name: None,
                topic: Some("z".repeat(300)),
            }),
        )
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");

    // Cleared.
    core(&mut c, "owner").set_topic(general, "").unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(core(&mut c, "bob").state().channels[&general].topic, "");
}

// ---------------------------------------------------- restrict / open

#[test]
fn restricting_and_opening_a_channel_moves_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, _) = community(dir.path(), 75, None);
    let bob = id(&c, "bob");
    let plans = core(&mut c, "owner")
        .create_channel("plans", false)
        .unwrap();
    c.settle(MAX).unwrap();
    post(&mut c, "owner", plans, "before");
    c.run_until(MAX, |c| {
        c.nodes["bob"]
            .core
            .view(&plans)
            .is_some_and(|v| v.messages.iter().any(|m| m.text == "before"))
    })
    .unwrap();

    // Restrict to the owner only: bob is out of the group, the key
    // changes, and he can't read what is said next.
    let e = core(&mut c, "bob")
        .set_restricted(plans, Some(vec![bob]))
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    core(&mut c, "owner")
        .set_restricted(plans, Some(vec![]))
        .unwrap();
    c.settle(MAX).unwrap();
    post(&mut c, "owner", plans, "secret");
    for _ in 0..100 {
        c.step().unwrap();
    }
    assert_eq!(texts(&mut c, "owner", &plans), ["before", "secret"]);
    let seen = texts(&mut c, "bob", &plans);
    assert!(!seen.contains(&"secret".to_string()), "{seen:?}");
    // What he could read before stays readable on his device.
    assert!(seen.contains(&"before".to_string()), "{seen:?}");
    assert!(core(&mut c, "bob").can_post(&plans).is_err());

    // Open it again: bob is added back. With the default history setting
    // ("everything") he also gets the keys for what he missed.
    let e = core(&mut c, "owner")
        .set_restricted(plans, Some(vec![]))
        .unwrap_err();
    assert!(e.to_string().contains("already"), "{e}");
    core(&mut c, "owner").set_restricted(plans, None).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("bob", &plans, MAX).unwrap();
    post(&mut c, "owner", plans, "after");
    c.run_until(MAX, |c| {
        c.nodes["bob"].core.view(&plans).is_some_and(|v| {
            v.messages.iter().any(|m| m.text == "after")
                && v.messages.iter().any(|m| m.text == "secret")
        })
    })
    .unwrap();
    post(&mut c, "bob", plans, "back");
    assert_eq!(
        texts(&mut c, "owner", &plans),
        ["before", "secret", "after", "back"]
    );
}

#[test]
fn opening_again_with_history_off_keeps_the_restricted_time_closed() {
    // History setting "from join": someone re-added when a channel is
    // opened again comes back like someone joining it now. They keep what
    // they had, but get nothing from the time it was restricted, not even
    // this week's key for it. Those who were in it still read it all.
    let dir = tempfile::tempdir().unwrap();
    let settings = crate::profile::Settings {
        history: "from_join".into(),
        ..Default::default()
    };
    let mut c = MemCommunity::with_settings(dir.path(), "pack", 76, settings).unwrap();
    let link = c.invite(None).unwrap();
    c.join("bob", &link, None).unwrap();
    c.join("cat", &link, None).unwrap();
    c.settle(MAX).unwrap();
    let cat = id(&c, "cat");
    let plans = core(&mut c, "owner")
        .create_channel("plans", false)
        .unwrap();
    c.settle(MAX).unwrap();
    post(&mut c, "owner", plans, "before");
    c.run_until(MAX, |c| {
        ["bob", "cat"].iter().all(|w| {
            c.nodes[*w]
                .core
                .view(&plans)
                .is_some_and(|v| v.messages.iter().any(|m| m.text == "before"))
        })
    })
    .unwrap();

    // Restrict to the owner and cat: bob is out.
    core(&mut c, "owner")
        .set_restricted(plans, Some(vec![cat]))
        .unwrap();
    c.settle(MAX).unwrap();
    post(&mut c, "owner", plans, "secret 1");
    post(&mut c, "cat", plans, "secret 2");
    c.run_until(MAX, |c| {
        c.nodes["cat"]
            .core
            .view(&plans)
            .is_some_and(|v| v.messages.iter().any(|m| m.text == "secret 1"))
    })
    .unwrap();
    assert!(core(&mut c, "bob").can_post(&plans).is_err());

    // Open it again. Bob is back and reads what is said from now on.
    core(&mut c, "owner").set_restricted(plans, None).unwrap();
    c.settle(MAX).unwrap();
    c.wait_can_post("bob", &plans, MAX).unwrap();
    post(&mut c, "owner", plans, "after");
    post(&mut c, "bob", plans, "back");
    c.run_until(MAX, |c| {
        c.nodes["bob"]
            .core
            .view(&plans)
            .is_some_and(|v| v.messages.iter().any(|m| m.text == "after"))
    })
    .unwrap();
    // Give any history grant every chance to arrive.
    for _ in 0..300 {
        c.step().unwrap();
    }
    c.settle(MAX).unwrap();

    // Bob: what he had before, and what came after; nothing between.
    assert_eq!(texts(&mut c, "bob", &plans), ["before", "after", "back"]);
    let hidden = core(&mut c, "bob").view(&plans).map(|v| v.hidden).unwrap();
    assert_eq!(
        hidden, 2,
        "the two restricted-time posts are there for bob, but sealed"
    );
    // Those who were in it still read everything.
    for who in ["owner", "cat"] {
        assert_eq!(
            texts(&mut c, who, &plans),
            ["before", "secret 1", "secret 2", "after", "back"],
            "{who}"
        );
    }
}

// ------------------------------------------------------------ approvals

#[test]
fn approvals_check_approver_hash_expiry_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = community(dir.path(), 76, Some("helper"));
    let owner = id(&c, "owner");
    let action = "git push origin main";
    let hour = now_ms() + 3_600_000;

    core(&mut c, "helper")
        .request_approval(general, action, "Push main to the server", hour, false)
        .unwrap();
    c.settle(MAX).unwrap();
    let reqs = core(&mut c, "owner").approvals(&general);
    assert_eq!(reqs.len(), 1);
    let req = reqs[0].clone();
    assert_eq!(req.state, ApprovalState::Pending);
    assert_eq!(req.approvers, [owner]);
    assert!(core(&mut c, "owner").may_answer(&req));
    assert!(!core(&mut c, "bob").may_answer(&req));
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, action, now_ms())
            .unwrap(),
        Outcome::Pending
    );

    // The wrong approver: refused by the app, and rejected by everyone's
    // view when sent anyway.
    let e = core(&mut c, "bob")
        .answer_approval(general, req.id, true)
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    core(&mut c, "bob")
        .queue(
            general,
            Draft::Approval(Body::ApprovalResponse(ApprovalResponse {
                request: req.id,
                action_hash: req.action_hash,
                approve: true,
            })),
        )
        .unwrap();
    // A mismatched hash from the right approver: rejected too.
    core(&mut c, "owner")
        .queue(
            general,
            Draft::Approval(Body::ApprovalResponse(ApprovalResponse {
                request: req.id,
                action_hash: action_hash("git push --force origin main"),
                approve: true,
            })),
        )
        .unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "helper"] {
        assert_eq!(
            core(&mut c, who).approvals(&general)[0].state,
            ApprovalState::Pending,
            "{who}"
        );
    }
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, action, now_ms())
            .unwrap(),
        Outcome::Pending
    );

    // The owner approves: the agent may run exactly that action, once.
    core(&mut c, "owner")
        .answer_approval(general, req.id, true)
        .unwrap();
    c.settle(MAX).unwrap();
    assert!(matches!(
        core(&mut c, "bob").approvals(&general)[0].state,
        ApprovalState::Approved { by, .. } if by == owner
    ));
    assert!(
        core(&mut c, "helper")
            .take_approval(&general, "git push --force origin main", now_ms())
            .is_err(),
        "another action isn't approved"
    );
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, action, now_ms())
            .unwrap(),
        Outcome::Approved { by: owner }
    );
    // Replay: the same approval doesn't release it twice, even after a
    // restart.
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, action, now_ms())
            .unwrap(),
        Outcome::Used
    );
    c.restart("helper").unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, action, now_ms())
            .unwrap(),
        Outcome::Used
    );
    let e = core(&mut c, "owner")
        .answer_approval(general, req.id, false)
        .unwrap_err();
    assert!(e.to_string().contains("already answered"), "{e}");

    // Expired: nobody may answer after the deadline.
    c.wait_can_post("helper", &general, MAX).unwrap();
    let gone = now_ms().saturating_sub(1);
    core(&mut c, "helper")
        .request_approval(general, "rm -rf build", "Clean the build", gone, false)
        .unwrap();
    c.settle(MAX).unwrap();
    let late = core(&mut c, "owner").approvals(&general)[1].clone();
    let e = core(&mut c, "owner")
        .answer_approval(general, late.id, true)
        .unwrap_err();
    assert!(e.to_string().contains("expired"), "{e}");
    core(&mut c, "owner")
        .queue(
            general,
            Draft::Approval(Body::ApprovalResponse(ApprovalResponse {
                request: late.id,
                action_hash: late.action_hash,
                approve: true,
            })),
        )
        .unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(
        core(&mut c, "helper").approvals(&general)[1].state,
        ApprovalState::Pending
    );
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, "rm -rf build", now_ms())
            .unwrap(),
        Outcome::Expired
    );

    // Denied.
    c.wait_can_post("helper", &general, MAX).unwrap();
    core(&mut c, "helper")
        .request_approval(general, "deploy", "Deploy to production", hour, false)
        .unwrap();
    c.settle(MAX).unwrap();
    let d = core(&mut c, "owner").approvals(&general)[2].clone();
    core(&mut c, "owner")
        .answer_approval(general, d.id, false)
        .unwrap();
    c.settle(MAX).unwrap();
    assert_eq!(
        core(&mut c, "helper")
            .take_approval(&general, "deploy", now_ms())
            .unwrap(),
        Outcome::Denied { by: owner }
    );

    // Only agents ask.
    let e = core(&mut c, "bob")
        .request_approval(general, "x", "y", hour, false)
        .unwrap_err();
    assert_eq!(e.code(), "input.cannot", "{e}");
}

// --------------------------------------------------------- pause / mute

#[test]
fn paused_and_muted_agents_cannot_post_even_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = community(dir.path(), 77, Some("helper"));
    let helper = id(&c, "helper");
    post(&mut c, "helper", general, "hello from helper");

    // Only the owner pauses; only admins mute.
    let e = core(&mut c, "bob").pause_agent(helper, true).unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    let e = core(&mut c, "bob").mute_agent(helper, true).unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed", "{e}");
    let bob = id(&c, "bob");
    let e = core(&mut c, "owner").pause_agent(bob, true).unwrap_err();
    assert!(e.to_string().contains("agent"), "{e}");

    // Paused: the app refuses in plain words.
    core(&mut c, "owner").pause_agent(helper, true).unwrap();
    c.settle(MAX).unwrap();
    let e = core(&mut c, "helper")
        .queue(
            general,
            Draft::Message {
                text: "still here".into(),
                reply_to: None,
                mentions: Vec::new(),
            },
        )
        .unwrap_err();
    assert!(e.to_string().contains("paused by its owner"), "{e}");
    core(&mut c, "owner").pause_agent(helper, false).unwrap();
    c.settle(MAX).unwrap();

    // Muted while cut off: the agent doesn't know, and queues a post (as
    // its MCP server does). Posts are sealed only once caught up, so when
    // it reconnects it learns of the mute first and the post is never
    // sent. (A post signed before reconnecting is a resolver question:
    // see pooch-log's tests/agents.rs.)
    c.cut("helper").unwrap();
    c.run_until(MAX, |c| {
        *c.nodes["helper"].core.auth() == AuthState::Offline
    })
    .unwrap();
    core(&mut c, "owner").mute_agent(helper, true).unwrap();
    c.run_until(MAX, |c| {
        c.host.store().membership().state().muted.contains(&helper)
    })
    .unwrap();
    core(&mut c, "helper")
        .queue(
            general,
            Draft::Message {
                text: "sneaky".into(),
                reply_to: None,
                mentions: Vec::new(),
            },
        )
        .unwrap();
    c.reconnect("helper");
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "helper"] {
        let t = texts(&mut c, who, &general);
        assert!(!t.contains(&"sneaky".to_string()), "{who}: {t:?}");
        assert!(t.contains(&"hello from helper".to_string()), "{who}: {t:?}");
    }
    let failed: Vec<String> = core(&mut c, "helper")
        .outbox()
        .items()
        .filter_map(|i| match &i.state {
            crate::outbox::OutboxState::NotSent(why) => Some(why.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    // Signing anyway, past the app's check: its own resolver rejects it,
    // and so does the server's (it syncs, as every entry does, but is
    // stored as invalid and shown to nobody).
    let shown = |c: &mut MemCommunity| -> usize {
        let s = c.host.store();
        s.display_order(&general)
            .unwrap_or_default()
            .iter()
            .filter(|e| s.get(e).is_some_and(|e| e.author_identity() == helper))
            .filter(|e| s.status(e).is_some_and(|st| st.is_accepted()))
            .count()
    };
    let before = shown(&mut c);
    let e = core(&mut c, "helper")
        .sign_and_add(
            Some(general),
            &Body::Message(Message {
                text: "let me out".into(),
                ..Message::default()
            }),
        )
        .unwrap_err();
    assert!(!e.to_string().is_empty());
    c.settle(MAX).unwrap();
    assert_eq!(
        shown(&mut c),
        before,
        "nothing new from the agent reached the server"
    );
    let e = core(&mut c, "helper")
        .queue(
            general,
            Draft::Message {
                text: "x".into(),
                reply_to: None,
                mentions: Vec::new(),
            },
        )
        .unwrap_err();
    assert!(e.to_string().contains("muted by an admin"), "{e}");

    // Unmuted, it posts again.
    core(&mut c, "owner").mute_agent(helper, false).unwrap();
    c.settle(MAX).unwrap();
    post(&mut c, "helper", general, "back");
    assert!(texts(&mut c, "bob", &general).contains(&"back".to_string()));
}

// ------------------------------------------------------------ loop limit

/// One agent writes its fifth entry in a row at the same moment as a person
/// writes, and another agent answers that fifth entry. The answer has to
/// cite it, so it has to wait for a person, and says so. It doesn't use up
/// a number, and write to disk, each time it is tried.
#[test]
fn an_agents_answer_to_a_full_row_waits_for_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = community(dir.path(), 79, Some("helper"));
    let link = c.invite(None).unwrap();
    let bob = id(&c, "bob");
    c.join("noisy", &link, Some(bob)).unwrap();
    let noisy = id(&c, "noisy");
    core(&mut c, "bob").certify_agent(noisy, "noisy").unwrap();
    c.settle(MAX).unwrap();
    for i in 0..4 {
        post(&mut c, "noisy", general, &format!("noise {i}"));
    }
    c.cut("noisy").unwrap();
    c.run_until(MAX, |c| *c.nodes["noisy"].core.auth() == AuthState::Offline)
        .unwrap();
    let fifth = core(&mut c, "noisy").say(general, "noise 4").unwrap();
    core(&mut c, "owner").say(general, "quiet, please").unwrap();
    c.reconnect("noisy");
    c.settle(MAX).unwrap();

    let answer = Draft::Message {
        text: "what is it?".into(),
        reply_to: Some(Target::Entry(fifth)),
        mentions: Vec::new(),
    };
    let item = core(&mut c, "helper").queue(general, answer).unwrap().item;
    let seq = core(&mut c, "helper").profile.config.next_seq;
    for _ in 0..100 {
        c.step().unwrap();
    }
    let helper = core(&mut c, "helper");
    assert_eq!(helper.outbox().waiting(item), Some(&Waiting::Person));
    assert_eq!(helper.profile.config.next_seq, seq);
    assert!(!texts(&mut c, "bob", &general).contains(&"what is it?".to_string()));

    post(&mut c, "bob", general, "go on");
    c.settle(MAX).unwrap();
    assert!(texts(&mut c, "bob", &general).contains(&"what is it?".to_string()));
}

#[test]
fn the_loop_limit_is_enforced_by_every_resolver() {
    let dir = tempfile::tempdir().unwrap();
    let (mut c, general) = community(dir.path(), 78, Some("helper"));
    let limit = pooch_log::AGENT_LOOP_LIMIT;
    post(&mut c, "owner", general, "go");
    for i in 0..limit {
        post(&mut c, "helper", general, &format!("agent {i}"));
    }
    // One more in a row: signed without the MCP check, and rejected.
    let _ = core(&mut c, "helper").say(general, "one too many");
    c.settle(MAX).unwrap();
    for who in ["owner", "bob"] {
        let t = texts(&mut c, who, &general);
        assert!(!t.contains(&"one too many".to_string()), "{who}: {t:?}");
        assert_eq!(
            t.iter().filter(|m| m.starts_with("agent ")).count(),
            limit,
            "{who}: {t:?}"
        );
    }
    // A person posts: the run starts again.
    post(&mut c, "bob", general, "ok, carry on");
    post(&mut c, "helper", general, "agent again");
    assert!(texts(&mut c, "owner", &general).contains(&"agent again".to_string()));
}

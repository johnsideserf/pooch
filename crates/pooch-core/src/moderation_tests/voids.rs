//! Somebody comes back because their ban counts no more, not because they
//! were invited again: the owner declared it void, or it fell by another
//! rule. What was written meanwhile stays closed to them where the community
//! shows newcomers nothing from before they came.

use pooch_auth::{Reason, Undone, Verdict};
use pooch_wire::body::Void;

use super::*;

impl Town {
    fn void(&mut self, entries: &[EntryId]) -> EntryId {
        let mut entries = entries.to_vec();
        entries.sort();
        let body = Body::Void(Void { entries });
        let id = self.core("owner").sign_and_add(None, &body).unwrap();
        self.settle();
        id
    }

    /// The last ban of `who`.
    fn ban_of(&self, who: &str) -> EntryId {
        let id = self.id(who);
        let is_theirs = |e: &&SignedEntry| {
            let body = Body::decode(e.entry().kind, &e.entry().body);
            matches!(body, Ok(Body::Ban(b)) if b.target == id)
        };
        let view = self.c.host.store().membership();
        let mut all = view.entries().iter().rev();
        all.find(is_theirs).expect("a ban").id()
    }

    fn opens(&mut self, who: &str, id: &EntryId) -> bool {
        assert!(self.core(who).store().contains(id), "{who} was sent it");
        self.core(who).open_entry(id).is_some()
    }

    /// `who` is a member again and signs in with the link from before.
    fn back(&mut self, who: &str) {
        let link = self.link.clone();
        self.c.rejoin(who, &link).unwrap();
        self.settle();
    }
}

fn from_join(seed: u64, who: &[&str]) -> Town {
    let settings = Settings {
        history: "from_join".into(),
        ..Settings::default()
    };
    town_with(seed, who, settings)
}

#[test]
fn from_join_hides_what_was_said_during_a_void_ban() {
    let mut t = from_join(1030, &["bob", "carl"]);
    let (general, carl) = (t.general, t.id("carl"));
    let board = {
        let bob = t.id("bob");
        let board = t.core("owner").create_channel("board", true).unwrap();
        t.core("owner")
            .set_channel_members(board, &[bob, carl], &[])
            .unwrap();
        t.settle();
        board
    };
    let before = t.say("bob", general, "before");
    let on_board = t.say("bob", board, "on the board");
    t.core("owner").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    t.settle();
    let during = t.say("bob", general, "about carl");
    let board_during = t.say("bob", board, "about carl, for some");

    let ban = t.ban_of("carl");
    t.void(&[ban]);
    t.back("carl");
    // Another device of his has nothing from before, so it shows best what
    // he is given.
    t.c.link_device("phone", "carl").unwrap();
    t.settle();
    let after = t.say("bob", general, "hi carl");
    let board_after = t.say("bob", board, "hi carl, for some");
    for who in ["carl", "phone"] {
        assert!(t.opens(who, &after) && t.opens(who, &board_after), "{who}");
        assert!(
            !t.opens(who, &during),
            "{who} reads what was said meanwhile"
        );
        assert!(!t.opens(who, &board_during), "{who}, on the board");
    }
    assert!(t.opens("carl", &before) && t.opens("carl", &on_board));
}

/// He was let in again as anybody is, and later his ban is declared void. By
/// today's reckoning he was never out.
#[test]
fn from_join_hides_it_also_if_he_was_let_in_before_the_void() {
    let mut t = from_join(1031, &["bob", "carl"]);
    let (general, carl) = (t.general, t.id("carl"));
    t.core("owner").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    t.settle();
    let during = t.say("bob", general, "about carl");
    t.core("owner").unban_member(carl).unwrap();
    t.settle();
    let link = t.c.invite(None).unwrap();
    t.c.rejoin("carl", &link).unwrap();
    t.settle();
    let after = t.say("bob", general, "hi carl");
    let ban = t.ban_of("carl");
    t.void(&[ban]);
    t.c.link_device("phone", "carl").unwrap();
    t.settle();
    let last = t.say("bob", general, "hi phone");
    for who in ["carl", "phone"] {
        assert!(t.opens(who, &last), "{who}");
        assert!(
            !t.opens(who, &during),
            "{who} reads what was said meanwhile"
        );
    }
    assert!(t.opens("carl", &after));
}

/// No `void` here: the ban falls because the owner had demoted whoever
/// signed it, and neither knew of the other.
#[test]
fn from_join_hides_what_was_said_during_a_ban_that_fell() {
    let mut t = from_join(1032, &["mo", "bob", "carl"]);
    let (general, carl, mo) = (t.general, t.id("carl"), t.id("mo"));
    t.cut("owner");
    t.core("mo").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    // (Nothing settles while the owner is away.)
    t.steps(200);
    t.c.wait_can_post("bob", &general, MAX).unwrap();
    let during = t.core("bob").say(general, "about carl").unwrap();
    t.c.run_until(MAX, |c| c.host.store().contains(&during))
        .unwrap();
    t.core("owner").set_role(mo, Role::Member).unwrap();
    t.c.reconnect("owner");
    let there = |c: &MemCommunity| c.host.store().membership().state().is_member(&carl);
    t.c.run_until(MAX, there).unwrap();
    t.settle();
    t.back("carl");
    t.c.link_device("phone", "carl").unwrap();
    t.settle();
    let after = t.say("bob", general, "hi carl");
    for who in ["carl", "phone"] {
        assert!(t.opens(who, &after), "{who}");
        assert!(
            !t.opens(who, &during),
            "{who} reads what was said meanwhile"
        );
    }
}

/// The device of an agent of his that `link` lets in, with a certificate that
/// asks for old messages or not.
fn agent_of_carl(t: &mut Town, name: &str, history: bool) -> IdentityId {
    let (link, carl) = (t.c.invite(None).unwrap(), t.id("carl"));
    t.c.join(name, &link, Some(carl)).unwrap();
    let id = t.id(name);
    t.settle();
    let mut caps = pooch_auth::default_agent_cap();
    caps.can_read_history = history;
    t.core("owner").cap_agent(id, caps.clone()).unwrap();
    let cert = Body::AgentCert(pooch_wire::body::AgentCert {
        agent: id,
        provider: format!("local:{name}"),
        memory: false,
        requested: caps,
        ask: Default::default(),
        command: Default::default(),
        expires_at: None,
    });
    t.core("carl").sign_and_add(None, &cert).unwrap();
    t.settle();
    id
}

/// Carl is put out, others talk, and he comes back in some way. He runs his
/// agents, so they aren't given what he isn't: neither those that he had,
/// with old messages or without, nor one that he gets then.
fn his_agents_dont_read_it_either(seed: u64, comes_back: fn(&mut Town)) {
    let mut t = from_join(seed, &["bob", "carl"]);
    let (general, carl) = (t.general, t.id("carl"));
    agent_of_carl(&mut t, "robo", false);
    agent_of_carl(&mut t, "reader", true);
    let before = t.say("bob", general, "before");
    t.core("owner").ban_member(carl, PLAIN).unwrap();
    for who in ["carl", "robo", "reader"] {
        t.put_out(who);
    }
    t.settle();
    let during = t.say("bob", general, "about carl");
    comes_back(&mut t);
    for who in ["robo", "reader"] {
        t.core(who).check_again();
        t.c.run_until(MAX, |c| c.ready(who)).unwrap();
    }
    agent_of_carl(&mut t, "third", true);
    let after = t.say("bob", general, "hi all");
    for who in ["carl", "robo", "reader", "third"] {
        assert!(t.opens(who, &after), "{who}");
        assert!(!t.opens(who, &during), "{who} reads it");
    }
    assert!(t.opens("robo", &before) && t.opens("reader", &before));
}

#[test]
fn from_join_hides_it_from_his_agents_too() {
    his_agents_dont_read_it_either(1038, |t| {
        let ban = t.ban_of("carl");
        t.void(&[ban]);
        t.back("carl");
    });
}

#[test]
fn from_join_hides_it_from_his_agents_after_a_new_invite() {
    his_agents_dont_read_it_either(1039, |t| {
        let carl = t.id("carl");
        t.core("owner").unban_member(carl).unwrap();
        t.settle();
        let link = t.c.invite(None).unwrap();
        t.c.rejoin("carl", &link).unwrap();
        t.settle();
    });
}

/// Whoever comes back is only given keys as far as the server could work out
/// what they were shut out of. Beyond the limit it gives too few, never what
/// was written while they were out.
#[test]
fn beyond_the_limit_the_key_is_held_back() {
    for (seed, limit) in [(1040, false), (1041, true)] {
        let mut t = from_join(seed, &["bob", "carl"]);
        let (general, carl) = (t.general, t.id("carl"));
        t.core("owner").ban_member(carl, PLAIN).unwrap();
        t.put_out("carl");
        t.settle();
        let during = t.say("bob", general, "about carl");
        let ban = t.ban_of("carl");
        t.void(&[ban]);
        t.back("carl");
        let hi = t.say("bob", general, "hi carl");
        if limit {
            t.c.host.judge_nothing_again();
        }
        t.c.link_device("phone", "carl").unwrap();
        t.settle();
        let after = t.say("bob", general, "hi phone");
        assert!(!t.opens("phone", &during), "limit {limit}");
        assert_eq!(t.opens("phone", &hi), !limit);
        assert!(t.opens("phone", &after) && t.opens("carl", &hi));
    }
}

/// Nobody can use up that limit against a newcomer: they were never in, so
/// nothing can have shut them out. Here the channel was for some once, and a
/// ban fell, so there would be something to work out.
#[test]
fn a_newcomer_never_comes_to_the_limit() {
    let mut t = from_join(1042, &["bob", "carl"]);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let board = t.core("owner").create_channel("board", true).unwrap();
    t.core("owner")
        .set_channel_members(board, &[bob], &[])
        .unwrap();
    t.settle();
    t.core("owner").set_restricted(board, None).unwrap();
    t.core("owner").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    t.settle();
    let ban = t.ban_of("carl");
    t.void(&[ban]);
    t.back("carl");
    let now = t.say("bob", board, "now");
    t.c.host.judge_nothing_again();
    let link = t.c.invite(None).unwrap();
    t.c.join("dora", &link, None).unwrap();
    t.settle();
    // (Written in the epoch before she came: that much everybody is given.)
    assert!(t.opens("dora", &now));
}

/// The report says what an entry cancelled, not what it listed: of two that
/// list the same only one did, and a role that took nothing away stays.
#[test]
fn the_report_names_only_what_was_cancelled() {
    let mut t = town(1043, &["ann", "mo", "carl"]);
    let (mo, carl) = (t.id("mo"), t.id("carl"));
    // (Nobody had given Carl a role before.)
    let up = t.core("ann").set_role(carl, Role::Mod);
    up.unwrap();
    t.settle();
    let up = {
        let view = t.c.host.store().membership();
        let mut all = view.entries().iter().rev();
        let is = |e: &&SignedEntry| {
            let body = Body::decode(e.entry().kind, &e.entry().body);
            matches!(body, Ok(Body::RoleSet(b)) if b.target == carl)
        };
        all.find(is).unwrap().id()
    };
    t.core("ann").ban_member(mo, PLAIN).unwrap();
    t.put_out("mo");
    t.settle();
    let ban = t.ban_of("mo");
    let first = t.void(&[up, ban]);
    let second = t.void(&[ban]);
    let changes = t.core("owner").my_changes();
    let says = |id| {
        let mut all = changes.iter();
        all.find(|(c, _)| c.id == id)
            .expect("listed")
            .0
            .what
            .clone()
    };
    let who = |id: IdentityId| format!("member-{}", &id.to_hex()[..6]);
    let ann = t.id("ann");
    let want = format!("cancelled {}'s ban of {}", who(ann), who(mo));
    // (Of two that list the same, the one with the lower ID did it.)
    let none = "cancelled something that didn't count any more".to_string();
    let (did, not) = (first.min(second), first.max(second));
    assert_eq!((says(did), says(not)), (want, none));
}

/// Whoever keeps order sees it in their list, and whoever signed it in the
/// list of what their devices did: that is where a stolen device's shows.
#[test]
fn a_void_is_in_the_lists_of_everybody_who_looks() {
    let mut t = town(1034, &["ann", "mo", "carl"]);
    let (mo, carl, owner) = (t.id("mo"), t.id("carl"), t.id("owner"));
    t.core("mo").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    t.settle();
    let ban = t.ban_of("carl");
    let void = t.void(&[ban]);
    let log = t.core("ann").moderation_log().unwrap();
    let line = |id| log.iter().find(|l| l.id == id).expect("a line");
    let action = |action, void| What::Action {
        action,
        held: false,
        void,
    };
    assert_eq!((line(ban).by, line(ban).target), (mo, carl));
    assert_eq!(line(ban).what, action(ModAction::Banned, true));
    let word = ModAction::DeclaredVoid {
        entry: ban,
        by: mo,
        was: Undone::Ban,
    };
    assert_eq!((line(void).by, line(void).target), (owner, carl));
    assert_eq!(line(void).what, action(word, false));

    let changes = t.core("owner").my_changes();
    let (change, undo) = changes.iter().find(|(c, _)| c.id == void).expect("listed");
    let who = |id: IdentityId| format!("member-{}", &id.to_hex()[..6]);
    let want = format!("cancelled {}'s ban of {}", who(mo), who(carl));
    assert_eq!(change.what, want);
    assert!(matches!(undo, Undo::Never(_)));
}

/// Two banned him at once, and one of that is void: the list of who is
/// banned names the other one.
#[test]
fn whose_ban_stands_is_in_the_list() {
    for (seed, gone, stands) in [(1035, "ann", "mo"), (1036, "mo", "ann")] {
        let mut t = town(seed, &["ann", "mo", "carl"]);
        let carl = t.id("carl");
        t.cut("ann");
        t.core("ann").ban_member(carl, PLAIN).unwrap();
        t.core("mo").ban_member(carl, PLAIN).unwrap();
        t.put_out("carl");
        t.c.reconnect("ann");
        t.settle();
        let by = t.id(gone);
        let all = t.core("owner").moderation_log().unwrap();
        let ban = all.iter().find(|l| l.by == by && l.target == carl);
        let ban = ban.expect("a ban").id;
        t.void(&[ban]);
        let banned = t.core("owner").banned();
        assert_eq!(banned.len(), 1);
        assert_eq!(banned[0].by, Some(t.id(stands)), "{gone}'s is void");
    }
}

/// Mal was banned as if from before he made a channel. The owner wants the
/// channel back and not Mal: the ban is lifted, he is banned anew, and only
/// then the old ban is declared void. Every entry passes the server's door,
/// Mal is in at no moment, and what he held back falls with the new ban.
#[test]
fn his_work_comes_back_without_him() {
    let mut t = town(1037, &["ann", "mal", "bob"]);
    let (mal, bob) = (t.id("mal"), t.id("bob"));
    t.core("owner").set_role(mal, Role::Admin).unwrap();
    t.settle();
    // Signed now, and kept.
    let held_back = {
        let core = t.core("mal");
        let (store, key) = (core.store(), &core.profile().device);
        let seq = store.max_seq(&key.public()) + 1000;
        let ban = Body::Ban(pooch_wire::body::Ban {
            target: bob,
            reason: None,
        });
        crate::entries::membership_entry(store, key, core.identity(), seq, &ban, 1)
    };
    t.cut("ann");
    let den = t.core("mal").create_channel("den", false).unwrap();
    t.c.run_until(MAX, |c| c.host.store().contains(&den))
        .unwrap();
    t.core("ann").ban_member(mal, PLAIN).unwrap();
    t.c.reconnect("ann");
    t.put_out("mal");
    t.settle();
    let host = |t: &Town| t.c.host.store().membership().state();
    assert!(
        !host(&t).channels.contains_key(&den),
        "it fell with the ban"
    );
    let old = t.ban_of("mal");

    // He is banned, so nobody can ban him once more just like that.
    assert!(t.core("owner").ban_member(mal, PLAIN).is_err());
    t.core("owner").unban_member(mal).unwrap();
    t.settle();
    assert!(!host(&t).is_member(&mal), "after the unban");
    t.core("owner").ban_member(mal, PLAIN).unwrap();
    t.settle();
    assert!(!host(&t).is_member(&mal), "after the new ban");
    let new = t.ban_of("mal");
    assert_ne!(old, new);
    let void = t.void(&[old]);
    assert!(host(&t).is_banned(&mal), "after the void");
    assert!(host(&t).channels.contains_key(&den), "his work is back");
    for id in [new, void] {
        assert!(t.accepted_anywhere(&id));
    }

    t.c.host.take_in(held_back.bytes()).unwrap();
    t.settle();
    assert!(host(&t).is_member(&bob));
    assert_eq!(
        t.c.host.store().membership().verdict(&held_back.id()),
        Some(Verdict::Invalid(Reason::ConcurrentRemoval(new)))
    );
    t.agree();
}

/// In a direct message nobody is ever given what was written before their
/// device was there, whatever the community's setting.
#[test]
fn a_dm_stays_closed_for_the_time_of_a_void_ban() {
    let mut t = town(1033, &["bob", "carl"]);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    let (dm, _) = t.core("owner").open_dm(&[bob, carl]).unwrap();
    t.settle();
    let before = t.say("bob", dm, "the three of us");
    assert!(t.opens("carl", &before));
    t.core("owner").ban_member(carl, PLAIN).unwrap();
    t.put_out("carl");
    t.settle();
    let during = t.say("bob", dm, "the two of us");
    let ban = t.ban_of("carl");
    t.void(&[ban]);
    t.back("carl");
    let after = t.say("bob", dm, "three again");
    assert!(t.opens("carl", &after));
    assert!(!t.opens("carl", &during));
}

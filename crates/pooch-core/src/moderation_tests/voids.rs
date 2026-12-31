//! Somebody comes back because their ban counts no more, not because they
//! were invited again: the owner declared it void, or it fell by another
//! rule. What was written meanwhile stays closed to them where the community
//! shows newcomers nothing from before they came.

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

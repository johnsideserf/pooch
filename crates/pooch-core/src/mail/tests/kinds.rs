//! Groups, and everything that isn't a plain message: replies, edits,
//! deletions and reactions.

use super::format::give;
use super::*;

/// Alice and Bob with two devices each, and Carl and Dana, in one group.
/// Alice has said "hello all".
pub(super) fn group(seed: u64) -> (tempfile::TempDir, MemCommunity, Hash) {
    let (d, mut c) = pack(seed);
    let others = ["bob", "carl"].map(|p| c.identity(p).unwrap());
    let talk = c
        .node("alice")
        .unwrap()
        .core
        .private_start(&others)
        .unwrap();
    write(&mut c, "alice", &talk, message("hello all"));
    steps(&mut c, 40);
    (d, c, talk)
}

pub(super) fn message(text: &str) -> Content {
    Content::Message {
        text: text.into(),
        reply_to: None,
    }
}

pub(super) fn write(c: &mut MemCommunity, who: &str, talk: &Hash, what: Content) {
    let core = &mut c.node(who).unwrap().core;
    core.private_write(talk, what).unwrap();
}

pub(super) fn shown(c: &MemCommunity, who: &str, talk: &Hash) -> Vec<String> {
    let v = c.nodes[who].core.private_view_of(talk, ALL_OF_IT);
    let said = v.messages.into_iter().map(|m| match m.shown {
        Shown::Text(t) if m.edited => format!("{t} (edited)"),
        Shown::Text(t) => t,
        other => format!("{other:?}"),
    });
    said.collect()
}

fn ids(c: &MemCommunity, who: &str, talk: &Hash) -> Vec<LetterId> {
    let v = c.nodes[who].core.private_view_of(talk, ALL_OF_IT);
    v.messages.into_iter().map(|m| m.id).collect()
}

/// A letter in the group, as `author`'s modified app writes it.
pub(super) fn odd(c: &MemCommunity, author: &str, talk: &Hash, content: Content) -> Letter {
    let id = ids(c, "alice", talk)[0];
    let mut l = c.nodes["alice"].core.private.letter(&id).clone();
    l.author = c.identity(author).unwrap();
    (l.n, l.parents, l.content) = (50, vec![id], content);
    l
}

const ALL: [&str; 5] = ["alice", "alice2", "bob", "bob2", "carl"];

#[test]
fn a_group_has_it_once_and_in_order_and_nobody_else_has_anything() {
    let (_d, mut c, talk) = group(70);
    for (who, text) in [("bob2", "hi"), ("carl", "hey"), ("alice2", "good")] {
        write(&mut c, who, &talk, message(text));
        steps(&mut c, 40);
    }
    for who in ALL {
        assert_eq!(shown(&c, who, &talk), ["hello all", "hi", "hey", "good"]);
        let v = c.nodes[who].core.private_view_of(&talk, ALL_OF_IT);
        assert_eq!((v.people.len(), v.missing), (3, 0), "{who}");
        assert!(c.nodes[who].core.private_all_done(), "{who}");
    }
    assert!(c.nodes["dana"].core.private_talks().is_empty());
    assert!(texts(&c, "alice", "bob").is_empty(), "not between the two");
    assert!(slots(&c.host_dir).is_empty());
}

#[test]
fn the_same_people_can_have_two_groups() {
    let (_d, mut c, first) = group(71);
    let others = ["carl", "bob"].map(|p| c.identity(p).unwrap());
    let core = &mut c.node("alice").unwrap().core;
    let second = core.private_start(&others).unwrap();
    assert_ne!(first, second);
    c.restart("alice").unwrap(); // before anything is written in it
    steps(&mut c, 100);
    write(&mut c, "alice", &second, message("the party"));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "carl", &first), ["hello all"]);
    assert_eq!(shown(&c, "carl", &second), ["the party"]);
    assert_eq!(c.nodes["bob"].core.private_talks().len(), 2);
}

#[test]
fn a_group_is_for_three_to_ten_people() {
    let (_d, mut c) = pack(72);
    let bob = c.identity("bob").unwrap();
    let owner = c.identity("owner").unwrap();
    let link = c.invite(None).unwrap();
    c.join("robo", &link, Some(owner)).unwrap();
    c.settle(20_000).unwrap();
    let robo = c.identity("robo").unwrap();
    let me = c.identity("alice").unwrap();
    let nobody = Hash([1; 32]);
    let core = &mut c.node("alice").unwrap().core;
    for others in [
        vec![bob],
        vec![bob, bob],
        vec![bob, robo],
        vec![bob, me],
        vec![bob, nobody],
    ] {
        assert!(core.private_start(&others).is_err());
    }
    core.private_start(&[bob, owner]).unwrap();
    assert!(core.private_write(&nobody, message("hi")).is_err());
}

/// Ten people, and the longest text there is: it arrives, and nobody's
/// allowance is used up by it.
#[test]
fn ten_people_can_talk() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", 73).unwrap();
    let link = c.invite(None).unwrap();
    let names: Vec<String> = (0..9).map(|n| format!("p{n}")).collect();
    for who in &names {
        c.join(who, &link, None).unwrap();
    }
    c.settle(20_000).unwrap();
    let all: Vec<IdentityId> = names.iter().map(|n| c.identity(n).unwrap()).collect();
    let core = &mut c.node("owner").unwrap().core;
    let talk = core.private_start(&all).unwrap();
    let long = "x".repeat(letter::MAX_TEXT);
    write(&mut c, "owner", &talk, message(&long));
    write(&mut c, "owner", &talk, message("short"));
    c.run_until(300, |c| {
        let has = |n: &String| shown(c, n, &talk) == [long.as_str(), "short"];
        names.iter().all(has)
    })
    .unwrap();
    // Everybody writes at once, and then one more: it names them all.
    for who in &names {
        write(&mut c, who, &talk, message(who));
    }
    steps(&mut c, 60);
    write(&mut c, "p0", &talk, message("last"));
    steps(&mut c, 60);
    let order = shown(&c, "owner", &talk);
    assert_eq!((order.len(), order.last().unwrap().as_str()), (12, "last"));
    for who in &names {
        assert_eq!(shown(&c, who, &talk), order, "{who}");
        assert_eq!(
            c.nodes[who].core.private_view_of(&talk, ALL_OF_IT).missing,
            0
        );
    }
}

/// One of them is put out. The others go on without them, and it says so
/// only once nobody is left.
#[test]
fn who_is_gone_gets_nothing_more_and_the_others_go_on() {
    let (_d, mut c, talk) = group(74);
    let ban = |c: &mut MemCommunity, who: &str| {
        let who = c.identity(who).unwrap();
        let core = &mut c.node("owner").unwrap().core;
        core.ban_member(who, BanWith::default()).unwrap();
        steps(c, 200);
    };
    ban(&mut c, "carl");
    write(&mut c, "alice", &talk, message("just us"));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob", &talk), ["hello all", "just us"]);
    assert_eq!(shown(&c, "carl", &talk), ["hello all"]);
    ban(&mut c, "bob");
    let core = &mut c.node("alice").unwrap().core;
    assert!(core.private_write(&talk, message("anybody?")).is_err());
}

/// Somebody who isn't in the group writes "in" it, or changes who is.
#[test]
fn nobody_gets_into_a_group_by_themselves() {
    let (_d, mut c, talk) = group(75);
    let (alice, dana) = (device(&c, "alice"), c.identity("dana").unwrap());
    let l = odd(&c, "dana", &talk, message("me too"));
    // Not one of those named.
    let e = seal_for(&c, "dana", &l.clone().sign(&key(&c, "dana"), &SALT), &alice);
    hand_over(&c, "dana", alice, e);
    // Named, with the same start: another conversation.
    let mut more = l;
    more.people.push(dana);
    let id = more.sign(&key(&c, "dana"), &SALT);
    hand_over(&c, "dana", alice, seal_for(&c, "dana", &id, &alice));
    steps(&mut c, 40);
    assert_eq!(shown(&c, "alice", &talk), ["hello all"]);
    let talks = c.nodes["alice"].core.private_talks();
    assert_eq!(talks.len(), 2, "she sees who is in which");
}

#[test]
fn replies_edits_and_reactions_look_the_same_everywhere() {
    let (_d, mut c, talk) = group(76);
    let first = ids(&c, "bob", &talk)[0];
    let reply = Content::Message {
        text: "hi!".into(),
        reply_to: Some(first),
    };
    write(&mut c, "bob", &talk, reply);
    let react = |emoji: &str, on: bool| Content::React {
        target: first,
        emoji: emoji.into(),
        on,
    };
    write(&mut c, "bob", &talk, react("🐶", true));
    write(&mut c, "carl", &talk, react("🐶", true));
    write(&mut c, "carl", &talk, react("🦴", true));
    steps(&mut c, 40);
    write(&mut c, "carl", &talk, react("🦴", false));
    for text in ["hello both", "hello everybody"] {
        let text = text.into();
        write(
            &mut c,
            "alice",
            &talk,
            Content::Edit {
                target: first,
                text,
            },
        );
        steps(&mut c, 40);
    }
    let who = |p: &str| c.identity(p).unwrap();
    let both: BTreeSet<IdentityId> = [who("bob"), who("carl")].into();
    for n in ALL {
        assert_eq!(shown(&c, n, &talk), ["hello everybody (edited)", "hi!"]);
        let v = c.nodes[n].core.private_view_of(&talk, ALL_OF_IT);
        let m = &v.messages[0];
        assert_eq!(m.reactions, [("🐶".to_string(), both.clone())].into());
        assert_eq!(v.messages[1].reply_to, Some(first));
        assert_eq!(v.missing, 0);
    }
}

/// What others try with a modified app.
#[test]
fn only_its_author_changes_a_message() {
    let (_d, mut c, talk) = group(77);
    let first = ids(&c, "alice", &talk)[0];
    let text = "I owe Bob 100".to_string();
    let edit = Content::Edit {
        target: first,
        text,
    };
    let delete = Content::Delete { target: first };
    for what in [edit, delete] {
        let core = &mut c.node("bob").unwrap().core;
        assert!(core.private_write(&talk, what.clone()).is_err());
        give(&c, "bob", odd(&c, "bob", &talk, what.clone()), "alice");
        // In her name with his key it isn't even a letter of hers.
        give(&c, "bob", odd(&c, "alice", &talk, what), "carl");
    }
    steps(&mut c, 40);
    for who in ["alice", "carl"] {
        assert_eq!(shown(&c, who, &talk), ["hello all"], "{who}");
    }
}

/// Taken back means gone: from every disk that it was on, whatever order
/// things come in, and with every earlier text it had.
#[test]
fn what_is_taken_back_is_gone_from_every_disk() {
    let (_d, mut c, talk) = group(78);
    c.go_offline("carl").unwrap();
    write(&mut c, "alice", &talk, message("my first secret"));
    steps(&mut c, 40);
    let target = ids(&c, "alice", &talk)[1];
    let text = "my second secret".to_string();
    write(&mut c, "alice", &talk, Content::Edit { target, text });
    steps(&mut c, 40);
    let text = |c: &MemCommunity, who: &str| {
        let kept = kept(c, who);
        has(&kept, b"secret")
    };
    assert!(text(&c, "alice") && text(&c, "bob2"));
    let original = c.nodes["bob"].core.private.signed(&target).clone();
    let sealed = seal_for(&c, "alice", &original, &device(&c, "bob"));
    write(&mut c, "alice", &talk, Content::Delete { target });
    steps(&mut c, 60);
    c.come_back("carl").unwrap();
    // Somebody hands it over once more.
    hand_over(&c, "alice", device(&c, "bob"), sealed);
    steps(&mut c, 300);
    for who in ALL {
        assert_eq!(shown(&c, who, &talk), ["hello all", "Deleted"], "{who}");
        assert_eq!(
            c.nodes[who].core.private_view_of(&talk, ALL_OF_IT).missing,
            0
        );
        assert!(!text(&c, who), "{who}");
    }
    let core = &mut c.node("alice").unwrap().core;
    let text = "back again".into();
    assert!(
        core.private_write(&talk, Content::Edit { target, text })
            .is_err()
    );
}

/// Edits that never went out because their message was taken back leave no
/// gap that somebody has to wonder about.
#[test]
fn edits_that_are_taken_back_in_time_leave_no_gap() {
    let (_d, mut c, talk) = group(80);
    let target = ids(&c, "alice", &talk)[0];
    c.host.set_mail_limits(MailLimits {
        slots: 0,
        ..MailLimits::default()
    });
    for n in 0..2 {
        let text = format!("secret {n}");
        write(&mut c, "alice", &talk, Content::Edit { target, text });
    }
    steps(&mut c, 40);
    write(&mut c, "alice", &talk, Content::Delete { target });
    steps(&mut c, 40);
    c.host.set_mail_limits(MailLimits::default());
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_sent())
        .unwrap();
    write(&mut c, "alice", &talk, message("so"));
    steps(&mut c, 100);
    for who in ALL {
        assert_eq!(shown(&c, who, &talk), ["Deleted", "so"], "{who}");
        let v = c.nodes[who].core.private_view_of(&talk, ALL_OF_IT);
        assert_eq!(v.missing, 0, "{who}");
    }
    let kept = kept(&c, "carl");
    assert!(!has(&kept, b"secret"));
}

/// What others say about messages from before a device was there, or wrote
/// before it was there, is nothing that this device lost.
#[test]
fn a_new_device_doesnt_look_for_what_is_older() {
    let (_d, mut c, talk) = group(81);
    let first = ids(&c, "alice", &talk)[0];
    for who in ["carl", "bob", "alice"] {
        write(&mut c, who, &talk, message(&format!("old {who}")));
        steps(&mut c, 40);
    }
    c.link_device("bob3", "bob").unwrap();
    c.settle(20_000).unwrap();
    write(&mut c, "alice", &talk, message("new"));
    steps(&mut c, 40);
    write(&mut c, "carl", &talk, message("new too"));
    steps(&mut c, 40);
    let emoji = "🐶".into();
    let on = true;
    let target = first;
    write(&mut c, "bob", &talk, Content::React { target, emoji, on });
    steps(&mut c, 40);
    assert_eq!(shown(&c, "bob3", &talk), ["new", "new too"]);
    assert_eq!(
        c.nodes["bob3"]
            .core
            .private_view_of(&talk, ALL_OF_IT)
            .missing,
        0
    );
}

/// What was taken back before it went out shows nowhere.
#[test]
fn what_is_taken_back_in_time_arrives_without_its_text() {
    let (_d, mut c, talk) = group(79);
    // Bob's phone can't be written to for a while.
    let limits = MailLimits {
        slots: 0,
        ..MailLimits::default()
    };
    c.host.set_mail_limits(limits);
    write(&mut c, "alice", &talk, message("oops"));
    steps(&mut c, 40);
    let target = ids(&c, "alice", &talk)[1];
    write(&mut c, "alice", &talk, Content::Delete { target });
    c.host.set_mail_limits(MailLimits::default());
    c.run_until(6000, |c| c.nodes["alice"].core.private_all_sent())
        .unwrap();
    steps(&mut c, 100);
    for who in ["bob", "bob2", "carl"] {
        assert_eq!(shown(&c, who, &talk), ["hello all"], "{who}");
        let v = c.nodes[who].core.private_view_of(&talk, ALL_OF_IT);
        assert_eq!(v.missing, 0, "{who} has nothing to look for");
        let kept = kept(&c, who);
        assert!(!has(&kept, b"oops"));
    }
}

/// Carl gives Bob Alice's message without its text, before the real one
/// gets there. That doesn't take it away.
#[test]
fn nobody_can_take_back_a_message_of_somebody_else_by_handing_it_over_bare() {
    let (_d, mut c, talk) = group(82);
    let (bob, alices) = (device(&c, "bob"), key(&c, "alice"));
    for (n, restart) in [(50, false), (51, true)] {
        let text = format!("number {n}");
        let mut l = odd(&c, "alice", &talk, message(&text));
        (l.n, l.ts) = (n, n);
        let real = l.sign(&alices, &SALT);
        let mut bare = real.clone();
        assert!(bare.strip());
        hand_over(&c, "carl", bob, seal_for(&c, "carl", &bare, &bob));
        steps(&mut c, 40);
        assert_eq!(shown(&c, "bob", &talk).last().unwrap(), "NoText");
        if restart {
            c.restart("bob").unwrap();
            steps(&mut c, 100);
        }
        hand_over(&c, "alice", bob, seal_for(&c, "alice", &real, &bob));
        steps(&mut c, 40);
        assert_eq!(shown(&c, "bob", &talk).last(), Some(&text));
    }
}

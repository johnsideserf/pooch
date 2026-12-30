//! What the lines about people say, and what gets none.

use pooch_wire::ChannelId;
use pooch_wire::body::ChannelMembers;

use super::*;

/// How many lines there are.
fn count(log: &Log) -> usize {
    log.view().people_events().len()
}

/// The lines after the first `n`: to whom, and what.
fn after(log: &Log, n: usize) -> Vec<(IdentityId, Happening)> {
    let all = log.view().people_events();
    all[n..].iter().map(|e| (e.who, e.what)).collect()
}

fn only_for(log: &mut Log, by: &Who, ch: ChannelId, who: &[&Who], on: EntryId) -> EntryId {
    let body = Body::ChannelMembers(ChannelMembers {
        channel: ch,
        members: (!who.is_empty()).then(|| who.iter().map(|w| w.id).collect()),
    });
    log.write(by, body, &[on])
}

#[test]
fn joining_leaving_and_coming_back_each_have_a_line() {
    let (mut log, owner, alice, bob, _carol, head) = community();
    let out = log.remove(&alice, &bob, &[head]);
    let back = log.add(&owner, &bob, &[out]);
    let ban = log.ban(&alice, &bob, &[back]);
    let unban = log.unban(&alice, &bob, &[ban]);
    let again = log.add(&owner, &bob, &[unban]);
    let role = log.role(&owner, &bob, Role::Mod, &[again]);

    let all = log.view().people_events();
    let his: Vec<_> = all.iter().filter(|e| e.who == bob.id).collect();
    let what: Vec<_> = his.iter().map(|e| e.what).collect();
    let made_mod = Happening::Role {
        from: Role::Member,
        to: Role::Mod,
    };
    assert_eq!(what[0], Happening::Joined);
    assert_eq!(
        what[what.len() - 6..],
        [
            Happening::Removed,
            Happening::CameBack,
            Happening::Banned,
            Happening::Unbanned,
            Happening::CameBack,
            made_mod,
        ]
    );
    let last = his.last().unwrap();
    assert_eq!((last.id, last.by), (role, owner.id));
    assert!(!all.iter().any(|e| e.who == owner.id), "she was here first");
}

#[test]
fn what_does_not_count_has_no_line() {
    let (mut log, owner, alice, bob, carol, head) = community();
    // Carol may not remove anybody.
    let forged = log.remove(&carol, &bob, &[head]);
    let all = log.view().people_events();
    assert!(!all.iter().any(|e| e.id == forged));

    // Alice removes Bob while the owner, elsewhere, bans her: her removal
    // is void, and its line goes when the ban arrives.
    let hers = log.remove(&alice, &bob, &[head]);
    let has = |log: &Log| log.view().people_events().iter().any(|e| e.id == hers);
    assert!(has(&log));
    log.ban(&owner, &alice, &[head]);
    assert!(!log.view().is_effective(&hers), "strong removal");
    assert!(!has(&log));
}

#[test]
fn two_who_remove_each_other_get_no_line_while_the_owner_decides() {
    let (mut log, owner, alice, bob, _carol, head) = community();
    let up = log.role(&owner, &bob, Role::Admin, &[head]);
    let before = count(&log);
    log.ban(&alice, &bob, &[up]);
    log.ban(&bob, &alice, &[up]);
    assert!(!log.view().state().pending.is_empty(), "held");
    assert_eq!(after(&log, before), []);
}

#[test]
fn removed_by_two_at_once_is_one_line() {
    let (mut log, owner, alice, _bob, carol, head) = community();
    log.remove(&alice, &carol, &[head]);
    log.remove(&owner, &carol, &[head]);
    let all = log.view().people_events();
    let out = all.iter().filter(|e| e.what == Happening::Removed);
    assert_eq!(out.count(), 1);
}

#[test]
fn a_channel_for_some_says_who_was_added_or_taken_out() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let open = log.channel(&owner, "general", &[head]);
    let ch = log.channel(&owner, "plans", &[open]);
    // Making it one for some isn't adding everybody in it.
    let before = count(&log);
    let made = only_for(&mut log, &owner, ch, &[&owner, &alice], ch);
    assert_eq!(after(&log, before), []);
    let more = only_for(&mut log, &owner, ch, &[&owner, &alice, &bob], made);
    only_for(&mut log, &owner, ch, &[&owner, &bob, &carol], more);
    assert_eq!(
        after(&log, before),
        [
            (bob.id, Happening::AddedTo(ch)),
            (carol.id, Happening::AddedTo(ch)),
            (alice.id, Happening::TakenOutOf(ch)),
        ]
    );
}

#[test]
fn the_main_channel_is_the_first_that_everyone_reads() {
    let (mut log, owner, alice, _bob, _carol, head) = community();
    let first = log.channel(&owner, "general", &[head]);
    let second = log.channel(&owner, "games", &[first]);
    assert_eq!(log.view().main_channel(), Some(first));
    only_for(&mut log, &owner, first, &[&owner, &alice], second);
    assert_eq!(log.view().main_channel(), Some(second));
}

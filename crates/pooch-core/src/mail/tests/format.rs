//! What a letter carries besides its text: what an older app does with a
//! newer one, and what stays of a deleted one.

use super::*;

/// Hands `l` over for `to`, signed by `as_`.
pub(super) fn give(c: &MemCommunity, as_: &str, l: Letter, to: &str) -> LetterId {
    let (s, to) = (l.sign(&key(c, as_), &SALT), device(c, to));
    hand_over(c, as_, to, seal_for(c, as_, &s, &to));
    s.id()
}

/// Bob has a newer Pooch and writes something that Alice's doesn't know.
#[test]
fn an_unknown_kind_is_kept_and_says_that_it_needs_a_newer_pooch() {
    let (_d, mut c) = pack(60);
    let mut l = letter(&c, "bob", ["alice", "bob"], "");
    let (kind, about, body) = (99, None, vec![1, 2, 3]);
    l.content = Content::Unknown { kind, about, body };
    give(&c, "bob", l.clone(), "alice");
    steps(&mut c, 40);
    for again in [false, true] {
        if again {
            c.restart("alice").unwrap();
            steps(&mut c, 100);
        }
        assert_eq!(texts(&c, "alice", "bob"), ["NeedsNewer"]);
        let id = letters(&c, "alice", "bob")[0];
        assert_eq!(c.nodes["alice"].core.private.letter(&id).content, l.content);
    }
}

#[test]
fn a_letter_says_which_members_and_devices_its_author_knew() {
    let (_d, mut c) = pack(61);
    say(&mut c, "alice", "bob", "hi");
    steps(&mut c, 40);
    let id = letters(&c, "bob", "alice")[0];
    let l = c.nodes["bob"].core.private.letter(&id);
    assert_eq!(l.heads, c.host.store().membership().heads());
    let all = DEVICES.map(|d| device(&c, d));
    assert_eq!(l.devices, letter::devices_hash(&all));
    let view = c.nodes["bob"]
        .core
        .private_view(&c.identity("alice").unwrap());
    assert!(view.messages[0].arrived >= view.messages[0].ts);
}

/// What was deleted here doesn't come back when somebody hands it over
/// again, and nothing of it is left on the disk.
#[test]
fn a_deleted_letter_stays_deleted() {
    let (_d, mut c) = pack(62);
    let l = letter(&c, "bob", ["alice", "bob"], "very embarrassing");
    let id = give(&c, "bob", l.clone(), "alice");
    steps(&mut c, 40);
    say(&mut c, "bob", "alice", "never mind");
    steps(&mut c, 40);
    // He changes it, once before she deletes it and once after.
    let edit = |n: u64| {
        let mut l = l.clone();
        l.n = 10 + n;
        let text = format!("very embarrassing {n}");
        l.content = Content::Edit { target: id, text };
        l
    };
    give(&c, "bob", edit(1), "alice");
    steps(&mut c, 40);
    let on_disk = |c: &MemCommunity| {
        let kept = files(&c.nodes["alice"].dir).remove(bag::FILE).unwrap();
        has(&kept, b"very embarrassing")
    };
    assert!(on_disk(&c));
    c.node("alice").unwrap().core.private_forget(&id).unwrap();
    assert!(!on_disk(&c));
    for n in 0..2 {
        give(&c, "bob", l.clone(), "alice");
        give(&c, "bob", edit(n), "alice");
        steps(&mut c, 40);
        c.restart("alice").unwrap();
        steps(&mut c, 100);
    }
    assert!(!on_disk(&c));
    assert_eq!(texts(&c, "alice", "bob"), ["Deleted", "never mind"]);
}

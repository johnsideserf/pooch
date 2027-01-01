//! Whether what one person is told depends on what others do. It must not:
//! not by a frame, not by when it comes, not by a statement.

use super::desk::Desk;
use super::findings::{a_desk, who};
use super::*;

fn piece(to: PublicKey, n: u32) -> MailMsg {
    let mut envelope = vec![7; SIZES[0]];
    envelope[..4].copy_from_slice(&n.to_be_bytes());
    envelope[4..36].copy_from_slice(&to.0);
    MailMsg::Drop { to, envelope }
}

fn blank(m: &MailMsg) -> String {
    match m {
        MailMsg::Dropped { id, .. } => format!("took {id:?}"),
        MailMsg::Hello { .. } => "hello".into(),
        MailMsg::Mail { id, .. } => format!("mail {id:?}"),
        other => format!("{other:?}"),
    }
}

/// Everything Carl is told while he fills whatever he can, with devices of
/// his own, Dana's mailbox and a hundred thousand pieces' worth of trying.
/// Alice, who has a laptop, writes to Bob meanwhile or doesn't.
fn carl_hears(writes: bool) -> Vec<(u32, String)> {
    let dir = tempfile::tempdir().unwrap();
    let carl = [3, 19, 35, 51, 67].map(|n| PublicKey([n; 32]));
    let [alice, alice2, bob, dana] = [1, 17, 2, 4].map(|n| PublicKey([n; 32]));
    let all = [&carl[..], &[alice, alice2, bob, dana]].concat();
    let mut d: Desk = a_desk(dir.path(), &all);
    d.limits = MailLimits {
        copies: 4 * SIZES[0],
        all_copies: 16 * SIZES[0],
        all_slots: 40,
        drawn: false,
        ..MailLimits::default()
    };
    for c in carl {
        d.handle(who(c), MailMsg::Collect).unwrap();
    }
    let peers = carl.map(|c| who(c).peer);
    let mut heard = Vec::new();
    for n in 0..300 {
        for to in carl[1..].iter().chain([&dana]) {
            d.handle(who(carl[0]), piece(*to, n)).unwrap();
        }
        if writes {
            for to in [alice2, bob] {
                d.handle(who(alice), piece(to, 1000 + n)).unwrap();
            }
            // And sometimes it is fetched.
            if n % 50 == 49 {
                let ids: Vec<Hash> = d.shelf().waits(&bob).copied().collect();
                d.handle(who(bob), MailMsg::Got { ids }).unwrap();
            }
        }
        d.tick(1).unwrap();
        let out = d.drain().unwrap();
        let his = out.iter().filter(|(p, _)| peers.contains(p));
        let mut his: Vec<_> = his.map(|(_, m)| (n, blank(m))).collect();
        his.sort(); // the order of what waits is random
        heard.extend(his);
    }
    heard
}

#[test]
fn nobody_hears_that_others_write_however_full_it_is() {
    let (quiet, busy) = (carl_hears(false), carl_hears(true));
    assert_eq!(quiet, carl_hears(false), "nothing in it is random");
    assert!(quiet.iter().any(|(_, m)| m.contains("NotTaken")), "full");
    assert_eq!(
        quiet.iter().zip(&busy).find(|(a, b)| a != b),
        None,
        "what Carl hears is the same whether Alice writes or not"
    );
    assert_eq!(quiet.len(), busy.len());
}

/// In the server's real loop, frames come in between the tick in which it
/// signs and the look at what it signed. Here they bring changes to the
/// community. A root that stands in two statements would say that letters wait.
#[test]
fn no_root_stands_in_two_statements() {
    let (_d, mut c) = pack(400);
    c.link_device("carl2", "carl").unwrap();
    c.link_device("carl3", "carl").unwrap();
    c.settle(20_000).unwrap();
    c.go_offline("bob").unwrap();
    say(&mut c, "alice", "bob", "psst");
    // From the devices that are removed later: they count all the same.
    say(&mut c, "carl2", "bob", "from the first");
    say(&mut c, "carl3", "bob", "from the second");
    steps(&mut c, 40);
    let collect = MailMsg::Collect.to_frame();
    c.frames_after_the_tick(Some((peer(&c, "carl"), collect)));
    let mut stated: BTreeMap<u64, Hash> = BTreeMap::new();
    for n in 0..240usize {
        if n == 5 || n == 100 {
            let old = device(&c, if n == 5 { "carl2" } else { "carl3" });
            let core = &mut c.node("carl").unwrap().core;
            core.remove_device(&old, OnPurpose::default()).unwrap();
            say(&mut c, "alice", "bob", "one more");
        }
        // Changes take four steps to the server. These come in around the
        // one in which it signs the removal.
        for (k, who) in ["dana", "alice", "owner", "alice2"].iter().enumerate() {
            if n % 95 == 3 + k {
                let core = &mut c.node(who).unwrap().core;
                core.set_profile(&format!("{who} {n}"), None).unwrap();
            }
        }
        c.step().unwrap();
        if let Some(s) = c.host.node().last_statement() {
            stated.insert(s.seq, s.mail);
        }
    }
    let roots: BTreeSet<Hash> = stated.values().copied().collect();
    assert!(stated.len() > 5, "{}", stated.len());
    assert_eq!(roots.len(), stated.len(), "each stands in one only");
    c.frames_after_the_tick(None);
    assert!(!c.host.mail_is_unstated(), "and it goes on");
    c.come_back("bob").unwrap();
    c.run_until(3000, |c| texts(c, "bob", "alice").len() == 3)
        .unwrap();
    steps(&mut c, 60);
    let mut carls = texts(&c, "bob", "carl");
    carls.sort();
    assert_eq!(carls, ["from the first", "from the second"]);
}

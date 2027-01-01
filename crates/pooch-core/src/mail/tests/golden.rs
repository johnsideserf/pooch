//! Golden vectors of the mailbox: the exact bytes of every letter, every
//! frame, and everything that is written on a disk. If one of these changes,
//! other apps don't understand it any more, or an app doesn't find again
//! what it had. Change `vectors.txt` only on purpose.
//!
//! A line is a name and the bytes in hex. For letters: the signing device's
//! key is the Ed25519 key with the seed 07 07 ..., and the ID is BLAKE3 of
//! the first item. What is sealed differs each time and isn't here; what goes
//! into it is.

use pooch_wire::posted::tree;

use super::letter::{Signed, Start, Stated};
use super::*;

const VECTORS: &str = include_str!("vectors.txt");

fn h(n: u8) -> Hash {
    Hash([n; 32])
}

fn base() -> Letter {
    Letter {
        community: h(1),
        talk: Hash::ZERO,
        start: None,
        people: vec![h(2), h(3)],
        author: h(2),
        device: PublicKey([0; 32]),
        n: 5,
        parents: vec![h(8), h(9)],
        heads: vec![h(7)],
        stated: None,
        left_out: Vec::new(),
        left_out_all: 0,
        ts: 1_767_225_600_000,
        quiet: false,
        content: kinds::message("hi"),
    }
}

fn sign(l: Letter) -> Signed {
    l.sign(&SigningKey::from_seed([7; 32]), &SALT)
}

fn of(content: Content) -> Signed {
    let quiet = matches!(content, Content::React { .. });
    sign(Letter {
        content,
        quiet,
        ..base()
    })
}

fn all_letters() -> Vec<(&'static str, Signed)> {
    let target = h(4);
    let emoji = |on| Content::React {
        target,
        emoji: "🐶".into(),
        on,
    };
    let mut group = base();
    group.people = (1..=10).map(h).collect();
    group.start = Some(Start {
        random: [6; 16],
        from: Some(h(5)),
    });
    group.stated = Some(Stated {
        device: PublicKey([3; 32]),
        n: 12,
        id: h(6),
    });
    group.left_out = (1..=12).map(|n| PublicKey([n; 32])).collect();
    group.left_out_all = 15;
    let mut bare = of(kinds::message("hi"));
    assert!(bare.strip());
    vec![
        ("message", of(kinds::message("hi"))),
        (
            "reply",
            of(Content::Message {
                text: "hi".into(),
                reply_to: Some(target),
            }),
        ),
        (
            "edit",
            of(Content::Edit {
                target,
                text: "hello".into(),
            }),
        ),
        ("delete", of(Content::Delete { target })),
        ("react", of(emoji(true))),
        ("unreact", of(emoji(false))),
        (
            "unknown_kind",
            of(Content::Unknown {
                kind: 99,
                about: Some(target),
                body: vec![1, 2, 3],
            }),
        ),
        ("group_of_ten", sign(group)),
        ("bare", bare),
        // For one's own other devices. No app from today writes one.
        (
            "to_oneself",
            sign(Letter {
                people: vec![h(2)],
                quiet: true,
                content: Content::Unknown {
                    kind: 40,
                    about: None,
                    body: vec![1],
                },
                ..base()
            }),
        ),
    ]
}

fn all_frames() -> Vec<(&'static str, MailMsg)> {
    let (run, receipt, id) = ([1; 16], [2; 64], h(3));
    let (_, ways) = tree(&[7; 32], &[id, h(4)]);
    let why = NotTaken::Full;
    let (tally, count) = (h(5), 6);
    let envelope = vec![9; 40];
    let ids = vec![id, h(4)];
    vec![
        ("frame_hello", MailMsg::Hello { run }),
        ("frame_collect", MailMsg::Collect),
        (
            "frame_drop",
            MailMsg::Drop {
                to: PublicKey([8; 32]),
                envelope: envelope.clone(),
            },
        ),
        ("frame_dropped", MailMsg::Dropped { id, receipt }),
        ("frame_not_taken", MailMsg::NotTaken { id, why }),
        (
            "frame_mail",
            MailMsg::Mail {
                id,
                way: None,
                envelope: envelope.clone(),
            },
        ),
        (
            "frame_mail_with_its_way",
            MailMsg::Mail {
                id,
                way: ways.get(&id).cloned(),
                envelope,
            },
        ),
        ("frame_got", MailMsg::Got { ids: ids.clone() }),
        ("frame_missed", MailMsg::Missed { tally, count }),
        ("frame_got_missed", MailMsg::GotMissed { tally, count }),
        ("frame_fetched", MailMsg::Fetched { ids }),
        (
            "frame_check",
            MailMsg::Check {
                receipts: vec![receipt],
            },
        ),
        (
            "frame_checked",
            MailMsg::Checked {
                known: vec![receipt],
                lost: Vec::new(),
            },
        ),
    ]
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn there() -> BTreeMap<&'static str, &'static str> {
    let lines = VECTORS.lines().filter(|l| !l.starts_with('#'));
    lines.filter_map(|l| l.trim_end().split_once(' ')).collect()
}

#[test]
fn golden_vectors_match() {
    let mut all: Vec<(&str, Vec<u8>)> = Vec::new();
    for (name, s) in all_letters() {
        assert_eq!(Signed::decode(&s.bytes()), Ok(s.clone()), "{name}");
        all.push((name, s.bytes()));
    }
    for (name, m) in all_frames() {
        let frame = m.to_frame();
        assert_eq!(MailMsg::decode(&frame[1..]), Ok(m), "{name}");
        all.push((name, frame));
    }
    let people = [h(2), h(3)];
    let start = Start {
        random: [6; 16],
        from: None,
    };
    all.push(("talk_of_two", conversation(&h(1), &people, None).0.to_vec()));
    let three = [h(2), h(3), h(4)];
    let talk = conversation(&h(1), &three, Some(&start));
    all.push(("talk_of_three", talk.0.to_vec()));
    all.push(("sealed_for", envelope_info(&h(1), &PublicKey([8; 32]))));
    all.push(("tree_root", tree(&[7; 32], &[h(3), h(4)]).0.0.to_vec()));
    all.extend(bag::samples(&all_letters()[1].1));
    all.extend(shelf::samples());
    let text = vault::sealed(2, &[9; 32], b"l/name", b"what it says");
    all.push(("app_text", text.unwrap()));
    let there = there();
    let differ = |(name, b): &&(&str, Vec<u8>)| there.get(name) != Some(&hex(b).as_str());
    let wrong: Vec<String> = all
        .iter()
        .filter(differ)
        .map(|(name, b)| format!("{name} {}", hex(b)))
        .collect();
    assert!(wrong.is_empty(), "they differ:\n{}", wrong.join("\n"));
    assert_eq!(there.len(), all.len(), "stray lines in vectors.txt");
}

/// How long a letter is must not say what kind it is, or how many people
/// talk: everything short has the same size.
#[test]
fn everything_short_looks_the_same() {
    for (name, s) in all_letters() {
        let size = pad(&s.bytes()).unwrap().len();
        let first = pad(&[]).unwrap().len();
        // Ten people and all there can be around it need the next one.
        let want = if name == "group_of_ten" { 2048 } else { 0 };
        assert_eq!(size - first, want, "{name}");
    }
}

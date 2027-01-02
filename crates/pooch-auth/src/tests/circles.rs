//! Circles of two to four admins, with everything that can take somebody's
//! word away: bans, removals, demotions by others and by themselves, devices
//! that are removed, and what the owner declares void. (Nobody is given a
//! higher role. With that a good ban can still fall, see protocol-outline
//! §5.4, rule 4.)

use super::same::{Dice, cases, first_case};
use super::*;

/// The owner, four admins with two devices each, and a moderator.
struct Pack {
    log: Log,
    /// Four admins, the moderator, the owner.
    people: Vec<Who>,
    head: EntryId,
}

const SEEDS: [u8; 5] = [10, 20, 40, 41, 42];

/// The second device of whoever has the first one `seed`.
fn second(seed: u8) -> SigningKey {
    key(seed + 100)
}

fn pack() -> Pack {
    let (mut log, owner) = Log::new();
    let mut head = log.genesis();
    let mut people = Vec::new();
    for (n, seed) in SEEDS.into_iter().enumerate() {
        let who = log.identity(seed, &[head]);
        let device = second(seed).public();
        let two = log.write(&who, Body::DeviceAdd(DeviceChange { device }), &[who.id]);
        head = log.add(&owner, &who, &[two]);
        let role = if n < 4 { Role::Admin } else { Role::Mod };
        head = log.role(&owner, &who, role, &[head]);
        people.push(who);
    }
    people.push(owner);
    Pack { log, people, head }
}

/// A history in which everybody builds on anything, but signs nothing that
/// didn't count as far as they knew: no honest server takes that.
fn tangle(seed: u64) -> Pack {
    let mut d = Dice::new(seed);
    let mut p = pack();
    let mut ids = vec![p.head];
    let steps = 3 + d.roll(8);
    for n in 0..steps {
        // (Mostly the admins; the owner decides less often, and is no target.)
        let (a, t) = ([0, 0, 1, 1, 2, 2, 3, 3, 4, 5][d.roll(10)], d.roll(5));
        let mut on: Vec<EntryId> = (0..d.roll(4)).map(|_| ids[d.roll(ids.len())]).collect();
        on.push(p.head);
        on.sort();
        on.dedup();
        let (by, whom) = (&p.people[a], &p.people[t]);
        let id = match d.roll(16) {
            0..=6 => p.log.ban(by, whom, &on),
            7 => p.log.remove(by, whom, &on),
            8 | 9 => p.log.role(by, whom, Role::Mod, &on),
            10..=12 => p.log.role(by, by, Role::Mod, &on),
            13 => p.log.channel(by, &format!("c{n}"), &on),
            14 if a < 5 => {
                let device = by.key.public();
                let out = Body::DeviceRemove(DeviceChange { device });
                p.log.write_ts(&second(SEEDS[a]), by.id, out, &on, 0)
            }
            _ => {
                let one = ids[d.roll(ids.len())];
                let void = Body::Void(Void { entries: vec![one] });
                p.log.write(&p.people[5], void, &on)
            }
        };
        let last = p.log.entries.last().expect("just written");
        if p.log.view().counted_when_signed(last) {
            ids.push(id);
        } else {
            p.log.entries.pop();
        }
    }
    p
}

/// How a history reads, one line for each entry, for whoever has to find out
/// what went wrong.
fn told(p: &Pack) -> String {
    let view = p.log.view();
    let who = |id: &IdentityId| {
        let n = p.people.iter().position(|w| w.id == *id);
        n.map_or("?", |n| ["Ann", "Bob", "Eve", "Zoe", "Mia", "owner"][n])
    };
    let from = view.graph().idx(&p.head).expect("there");
    let name = |id: &EntryId| view.graph().idx(id).map_or(0, |n| n.saturating_sub(from));
    let mut out = String::new();
    for e in p.log.entries.iter().skip(from + 1) {
        let what = match Body::decode(e.entry().kind, &e.entry().body) {
            Ok(Body::Ban(b)) => format!("bans {}", who(&b.target)),
            Ok(Body::MemberRemove(b)) => format!("removes {}", who(&b.target)),
            Ok(Body::RoleSet(b)) => format!("makes {} {:?}", who(&b.target), b.role),
            Ok(Body::Void(b)) => format!("declares {} void", name(&b.entries[0])),
            Ok(b) => format!("{:?}", b.kind()),
            Err(_) => "?".into(),
        };
        let on: Vec<usize> = e.entry().parents.iter().map(name).collect();
        let by = who(&e.author_identity());
        let v = view.verdict(&e.id());
        out += &format!("{}: {by} {what}, on {on:?}: {v:?}\n", name(&e.id()));
    }
    out
}

/// Nobody gets rid of an admin's ban by tying it into a circle: if one falls
/// that way and its signer comes out as they were, then so does nobody whom
/// it was about. Unless the signer gave up their own rank beside it: then
/// it fell with that.
#[test]
fn a_ban_that_falls_in_a_circle_takes_its_signer_or_its_target() {
    let (mut fell, mut wrong) = (0, 0);
    for seed in first_case()..first_case() + cases() {
        let p = tangle(seed);
        let view = p.log.view();
        let st = view.state();
        for e in &p.log.entries {
            let whom = match Body::decode(e.entry().kind, &e.entry().body) {
                Ok(Body::Ban(b)) => b.target,
                Ok(Body::MemberRemove(b)) => b.target,
                _ => continue,
            };
            let by = e.author_identity();
            if view.verdict(&e.id()) != Some(Verdict::Invalid(Reason::AuthorityCycle)) {
                continue;
            }
            fell += 1;
            let n = view.graph().idx(&e.id()).expect("there");
            let gave_up = p.log.entries.iter().any(|x| {
                let own = matches!(Body::decode(x.entry().kind, &x.entry().body),
                    Ok(Body::RoleSet(b)) if b.target == by);
                let m = view.graph().idx(&x.id()).expect("there");
                own && x.author_identity() == by && view.graph().concurrent(m, n)
            });
            let was = view.as_of(&e.entry().parents).expect("all there").state();
            let same = was.role(&by) == Some(Role::Admin) && st.role(&by) == was.role(&by);
            if same && !gave_up && st.role(&whom) >= Some(Role::Admin) && whom != view.owner() {
                wrong += 1;
                if wrong < 6 {
                    println!("history {seed}\n{}", told(&p));
                }
            }
        }
    }
    println!("{fell} fell, {wrong} wrong");
    assert!(wrong == 0, "{wrong} of {fell}");
}

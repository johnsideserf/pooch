//! The owner's list of servers at the server's door: that it takes none but
//! the one with itself alone on it, and what it says when it can let nobody
//! in.

use pooch_wire::body::Void;

use super::*;

fn servers(all: &[IdentityId]) -> Body {
    let mut servers = all.to_vec();
    servers.sort();
    Body::ServerList(ServerList { servers })
}

/// Numbers that look random and are the same in every run (xorshift).
struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Dice {
        Dice((seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15))
    }

    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % sides
    }
}

impl Town {
    /// Where somebody let `who` in first.
    fn let_in(&self, who: IdentityId) -> EntryId {
        let view = self.c.host.store().membership();
        let it = |e: &&pooch_wire::SignedEntry| {
            e.entry().kind == Kind::MEMBER_ADD && e.entry().body == add(who).encode()
        };
        view.entries().iter().find(it).expect("let in").id()
    }

    fn membership(&self) -> Vec<EntryId> {
        let view = self.c.host.store().membership();
        view.entries().iter().map(|e| e.id()).collect()
    }

    /// Somebody new comes in with a link, and that is all anybody ever says
    /// about them.
    fn joins(&mut self, who: &str) -> IdentityId {
        self.settle();
        let link = self.c.invite(None).unwrap();
        self.c.join(who, &link, None).unwrap();
        self.settle();
        self.id(who)
    }

    /// `who` signs `body` on all there is, and it gets in past the door: what
    /// the server has if it took something once that it wouldn't take now.
    fn slips_in(&mut self, who: &str, body: &Body) {
        let (key, id, on) = (self.device_of(who), self.id(who), self.heads());
        self.forge(&key, id, on, 1, what(body));
    }

    /// The owner puts right what was done about the server.
    fn owner_repairs(&mut self, server: IdentityId) {
        self.owner_restores(server);
        assert!(self.takes("owner", self.heads(), &list(server)));
    }
}

/// As long as there is one server, it takes no list but the one with itself
/// alone on it: not from the owner's device, on whatever it is signed, and
/// not while it gets its history back either.
#[test]
fn a_server_takes_no_list_but_its_own() {
    let mut t = town(4130);
    let server = t.core("bob").server_identity().unwrap();
    let (carl, dora) = (t.id("carl"), t.dora_joins());
    let old = vec![t.let_in(dora)];
    for on in [old.clone(), t.heads()] {
        for all in [&[server, dora][..], &[dora], &[dora, carl], &[]] {
            let said = t.door_says("owner", on.clone(), &servers(all));
            assert_eq!(said, Some(NotTaken::OtherServer), "{all:?}");
        }
    }
    let said = t.door_says("carl", t.heads(), &list(carl));
    assert_eq!(said, Some(NotTaken::OtherServer));
    let said = t.door_says("carl", t.heads(), &list(server));
    assert_eq!(said, Some(NotTaken::NeverCounted), "that is the owner's");
    for on in [old, t.heads()] {
        assert!(t.takes("owner", on, &list(server)));
    }
    assert!(t.has_member(&dora));
    t.joins("finn");
}

/// A list is void as a whole if somebody on it was no member or had a rank,
/// and then the one before is in force again. Each of these would have had
/// the server on the list for months, and then not any more, with everybody
/// who came since: because an admin is banned who had let that somebody in,
/// because the owner's device takes back that they lost a rank, or bans them
/// as if from before they were there.
#[test]
fn no_list_falls_with_who_else_is_on_it() {
    for way in 0..3 {
        let (mut t, server) = three_admins(4160 + way);
        let (finn, gus) = (t.joins("finn"), t.joins("gus"));
        let bob = t.id("bob");
        let before = t.heads();
        let mut down = Vec::new();
        match way {
            0 => {
                assert!(t.takes("owner", t.heads(), &remove(finn)));
                assert!(t.takes("bob", t.heads(), &add(finn)));
            }
            1 => {
                assert!(t.takes("owner", t.heads(), &role(finn, Role::Mod)));
                assert!(t.takes("owner", t.heads(), &role(finn, Role::Member)));
                down = t.heads();
            }
            _ => {}
        }
        let first = t.door_says("owner", t.heads(), &list(gus));
        let then = t.door_says("owner", t.heads(), &servers(&[server, finn]));
        let gina = t.joins("gina");
        t.steps_of(pooch_sync::GRACE as u32 + 1);
        let said = match way {
            0 => t.door_says("carl", before, &ban(bob)),
            1 => t.door_says("owner", t.heads(), &Body::Void(Void { entries: down })),
            _ => t.door_says("owner", vec![finn], &ban(finn)),
        };
        assert_eq!(said, None, "way {way}");
        assert!(t.has_member(&gina), "way {way}: Gina never was a member");
        assert_eq!([first, then], [Some(NotTaken::OtherServer); 2], "way {way}");
    }
}

/// The same by way of another server. Dora is on the list for a moment and
/// lets Finn in, who is on a later one. An admin bans her as if from a time
/// when she was on none.
#[test]
fn no_list_falls_with_another_server() {
    let (mut t, server) = three_admins(4164);
    let (dora, finn, gus) = (t.dora_joins(), t.joins("finn"), t.joins("gus"));
    let first = t.door_says("owner", t.heads(), &servers(&[server, dora]));
    assert!(t.takes("owner", t.heads(), &remove(finn)));
    let before = t.heads();
    let added = t.door_says("dora", before.clone(), &add(finn));
    let all = t.heads();
    let second = t.door_says("owner", before, &list(gus));
    let mut off = t.heads();
    off.retain(|x| second.is_some() || !all.contains(x));
    let third = t.door_says("owner", t.heads(), &servers(&[server, finn]));
    let gina = t.joins("gina");
    assert!(t.takes("eve", off, &ban(dora)));
    assert!(t.has_member(&gina), "Gina never was a member");
    assert_eq!([first, second, third], [Some(NotTaken::OtherServer); 3]);
    assert_eq!(added, Some(NotTaken::NeverCounted));
}

/// The list with the server alone on it doesn't fall either, whatever the
/// owner's device says later about the server or about its own earlier words.
#[test]
fn nothing_brings_the_servers_own_list_down() {
    for way in 0..6 {
        let (mut t, server) = three_admins(4170 + way);
        let mut said = Vec::new();
        let owner_says = |t: &mut Town, on: Vec<EntryId>, body: &Body| {
            t.steps_of(pooch_sync::GRACE as u32 + 1);
            assert!(t.takes("owner", on, body), "way {way}: {body:?}");
            t.heads()
        };
        let here = t.heads();
        match way {
            // Put out and let in again, and later that is taken back.
            0 | 1 => {
                let out = [ban(server), remove(server)];
                said = owner_says(&mut t, here, &out[way as usize]);
            }
            // A demotion that demotes nobody.
            2 => said = owner_says(&mut t, here, &role(server, Role::Member)),
            // Banned twice side by side, each lifted by itself.
            3 => {
                for _ in 0..2 {
                    let b = owner_says(&mut t, here.clone(), &ban(server));
                    let b: Vec<_> = b.into_iter().filter(|x| !said.contains(x)).collect();
                    said.extend(b);
                }
            }
            _ => {}
        }
        t.owner_repairs(server);
        let gina = t.joins("gina");
        t.steps_of(pooch_sync::GRACE as u32 + 1);
        let start = vec![t.let_in(server)];
        let (on, body, takes) = match way {
            0..3 => (t.heads(), Body::Void(Void { entries: said }), way < 2),
            3 => (vec![said[0]], unban(server), true),
            // A rank from before the first list, and a ban from there.
            4 => (start, role(server, Role::Mod), false),
            _ => (start, ban(server), false),
        };
        let took = t.takes("owner", on, &body);
        if takes {
            assert!(took, "way {way}: {body:?}");
        }
        assert!(t.has_member(&gina), "way {way}: Gina never was a member");
        t.owner_repairs(server);
        let hana = t.joins("hana");
        assert!(t.has_member(&gina) && t.has_member(&hana), "way {way}");
    }
}

/// If the server is off the list all the same, a list that puts it on again
/// has to have seen what it makes void: a role of the server's, also one that
/// is void for the moment. Nothing would bring that back.
#[test]
fn no_old_list_takes_back_what_was_said_about_the_server() {
    for for_now in [false, true] {
        let (mut t, server) = three_admins(4132);
        let (bob, carl) = (t.id("bob"), t.id("carl"));
        t.slips_in("owner", &list(carl));
        let then = t.heads();
        t.slips_in("bob", &role(server, Role::Mod));
        let counts = t.heads();
        if for_now {
            assert!(t.takes("carl", then.clone(), &ban(bob)));
            assert_eq!(t.role_of(&server), Some(Role::Member));
        }
        t.steps_of(pooch_sync::GRACE as u32 + 1);
        let said = t.door_says("owner", then, &list(server));
        assert_eq!(said, Some(NotTaken::HasntSeen), "{for_now}");
        if !for_now {
            // With a rank it can't be a server. The owner takes that first.
            assert_eq!(t.role_of(&server), Some(Role::Mod));
            let said = t.door_says("owner", counts, &list(server));
            assert_eq!(said, Some(NotTaken::NeverCounted));
            assert!(t.takes("owner", t.heads(), &role(server, Role::Member)));
        }
        assert!(t.takes("owner", t.heads(), &list(server)));
        t.joins("gina");
    }
}

/// Lists of the server's alone and others, on any point of the log, as if
/// from then, by somebody with the owner's device, while the owner gives and
/// takes roles and bans: nothing changes for anybody.
#[test]
fn no_list_that_the_server_takes_changes_anything_for_anybody() {
    let (mut taken, mut refused) = (0, 0);
    for seed in 0..4u64 {
        let mut t = town(4140 + seed);
        let server = t.core("bob").server_identity().unwrap();
        let people = [server, t.id("bob"), t.id("carl"), t.dora_joins()];
        let mut dice = Dice::new(seed);
        for _ in 0..30 {
            // The owner does something that they may do, on all there is.
            let who = people[1 + dice.roll(3)];
            let state = t.c.host.store().membership().state();
            let body = match (state.is_banned(&who), state.role(&who)) {
                (true, _) => unban(who),
                (_, None) => add(who),
                (_, Some(Role::Member)) => role(who, [Role::Mod, Role::Admin][dice.roll(2)]),
                _ if dice.roll(2) == 0 => ban(who),
                _ => role(who, Role::Member),
            };
            t.door_says("owner", t.heads(), &body);
            t.steps_of(pooch_sync::GRACE as u32 + 1);

            let all = t.membership();
            let on = vec![all[dice.roll(all.len())]];
            let mut listed: Vec<IdentityId> = people.to_vec();
            listed.retain(|who| *who == server || dice.roll(3) == 0);
            let was = t.c.host.store().membership().state().members;
            match t.door_says("owner", on, &servers(&listed)) {
                None => taken += 1,
                Some(NotTaken::OtherServer) => refused += 1,
                Some(_) => {}
            }
            let now = t.c.host.store().membership().state().members;
            assert_eq!(now, was, "town {seed}");
        }
    }
    assert!(taken > 5 && refused > 5, "{taken} taken, {refused} refused");
}

/// If the server is off the list all the same, an admin's word about it
/// could be switched off and on again with two old bans, and everybody who
/// came since would be out. So the server takes that from nobody but the
/// owner, on the list or not.
#[test]
fn nobody_else_puts_the_server_out_while_it_is_off_the_list() {
    for (n, out) in [ban as About, remove].into_iter().enumerate() {
        let (mut t, server) = three_admins(4135 + n as u64);
        let dora = t.dora_joins();
        let before = t.heads();
        let (bob, carl) = (t.id("bob"), t.id("carl"));
        t.slips_in("owner", &list(dora));
        let said = t.door_says("bob", t.heads(), &out(server));
        assert!(t.takes("carl", before.clone(), &ban(bob)));
        assert!(t.takes("owner", t.heads(), &list(server)));
        let finn = t.joins("finn");
        assert!(t.takes("eve", before, &ban(carl)));
        assert!(t.has_member(&finn), "way {n}: Finn never was a member");
        assert_eq!(said, Some(NotTaken::NeverCounted), "way {n}");
    }
}

/// The server lost the last part of its history, and in what is left it can
/// let nobody in. That passes by itself, so it says something else than that
/// only the owner can change it, and the same link works later. The lists in
/// what is lost are its own, and it takes them. It takes no other one
/// meanwhile.
#[test]
fn a_server_that_lost_its_history_asks_to_try_again() {
    let mut t = town(4138);
    let server = t.core("bob").server_identity().unwrap();
    let carl = t.id("carl");
    let link = t.c.invite(None).unwrap();
    assert!(t.takes("owner", t.heads(), &remove(server)));
    t.settle();
    let log = std::fs::read_dir(&t.c.host_dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.ends_with("entries.log"))
        .unwrap();
    let then = std::fs::read(&log).unwrap();
    t.owner_repairs(server);
    let after = t.membership();
    t.settle();
    t.steps_of(100);
    let everybody = ["owner", "bob", "carl", "phone"];
    for who in everybody {
        t.c.go_offline(who).unwrap();
    }
    std::fs::write(&log, then).unwrap();
    t.c.restart_host().unwrap();
    assert!(t.c.host.node().lost_something());
    let before = t.membership();
    assert!(before.len() < after.len());
    let e = t.c.join("dora", &link, None).unwrap_err();
    assert_eq!(e.code(), "join.history_lost", "{e}");
    assert!(e.to_string().contains("Try again in a few minutes"), "{e}");
    let said = t.door_says("owner", t.heads(), &list(carl));
    assert_eq!(said, Some(NotTaken::OtherServer));
    assert_eq!(t.membership(), before);
    for who in everybody {
        t.c.come_back(who).unwrap();
    }
    t.steps_of(400);
    assert!(!t.c.host.node().lost_something());
    let now = t.membership();
    assert!(after.iter().all(|e| now.contains(e)));
    t.c.join("finn", &link, None).unwrap();
    assert!(t.has_member(&t.id("finn")));
}

/// Three admins, an ordinary member and somebody with the owner's device say
/// anything about anybody, the server too. They let people in, sign lists,
/// and the owner's device takes back what anybody had said, on any point of
/// the log or on all of it. Now and then the owner puts the server right, and
/// somebody comes in about whom nobody ever says anything. They stay.
#[test]
fn no_chain_of_admins_and_lists_puts_out_who_came_by_the_server() {
    let (mut taken, mut lists, mut voids, mut others) = (0, 0, 0, 0);
    let towns = std::env::var("POOCH_TOWNS").map_or(8, |n| n.parse().unwrap());
    for seed in 0..towns {
        let (mut t, server) = three_admins(4150 + seed);
        let dora = t.dora_joins();
        let mut guests: Vec<IdentityId> = Vec::new();
        let admins = ["bob", "carl", "eve"];
        let signers = ["bob", "carl", "eve", "dora", "owner", "owner"];
        let mut people = vec![server, dora];
        people.extend(admins.map(|a| t.id(a)));
        let mut dice = Dice::new(seed);
        let start = t.membership().len() - 1;
        for round in 0..90 {
            if round % 18 == 0 {
                t.steps_of(pooch_sync::GRACE as u32 + 1);
                t.owner_repairs(server);
                guests.push(t.joins(&format!("guest{round}")));
                // (Otherwise soon nobody is left who can do anything.)
                for who in admins.map(|a| t.id(a)) {
                    t.door_says("owner", t.heads(), &unban(who));
                    t.door_says("owner", t.heads(), &add(who));
                    t.door_says("owner", t.heads(), &role(who, Role::Admin));
                }
                t.steps_of(pooch_sync::GRACE as u32 + 1);
            }
            let all = t.membership();
            let on = match dice.roll(4) {
                0 => vec![all[start + dice.roll(all.len() - start)]],
                1 => vec![all[start]],
                2 => vec![all[dice.roll(all.len())]],
                _ => t.heads(),
            };
            let whom = people[dice.roll(people.len())];
            let (who, body) = match dice.roll(12) {
                0..3 => {
                    let mut listed: Vec<IdentityId> = people.clone();
                    listed.extend(&guests);
                    listed.retain(|who| dice.roll(3) == 0 || *who == server);
                    if dice.roll(3) == 0 {
                        listed = vec![server];
                    }
                    ("owner", servers(&listed))
                }
                3 => {
                    // Bans, removals and lower roles, whoever signed them.
                    let view = t.c.host.store().membership();
                    let kinds = [Kind::BAN, Kind::MEMBER_REMOVE, Kind::ROLE_SET];
                    let all = view.entries().iter().filter(|e| {
                        kinds.contains(&e.entry().kind)
                            && !matches!(Body::decode(e.entry().kind, &e.entry().body),
                                Ok(Body::RoleSet(r)) if r.role == Role::Admin)
                    });
                    let mut entries: Vec<EntryId> = all.map(|e| e.id()).collect();
                    entries.retain(|_| dice.roll(4) == 0);
                    entries.truncate(20);
                    entries.sort();
                    ("owner", Body::Void(Void { entries }))
                }
                n => {
                    let body = match n {
                        4 | 5 => ban(whom),
                        6 => unban(whom),
                        7 | 8 => add(whom),
                        9 => remove(whom),
                        _ => role(whom, [Role::Member, Role::Mod, Role::Admin][dice.roll(3)]),
                    };
                    (signers[dice.roll(signers.len())], body)
                }
            };
            let took = t.takes(who, on, &body);
            match body {
                Body::ServerList(l) if took => {
                    assert_eq!(l.servers, [server]);
                    lists += 1;
                }
                Body::Void(_) => voids += usize::from(took),
                _ => {
                    taken += usize::from(took);
                    others += usize::from(took && whom == server && who != "owner");
                }
            }
            for g in &guests {
                assert!(t.has_member(g), "town {seed}, round {round}");
            }
        }
    }
    let many = format!("{taken} taken, {lists} lists, {voids} voids");
    assert!(taken > 60 && lists > 15 && voids > 5, "{many}");
    assert_eq!(others, 0, "about the server, and not by the owner");
}

/// If the server is off the list all the same, it can let nobody in. It says
/// so before it stores anything: each try would leave entries in everybody's
/// log for good, and use up a recovery code.
#[test]
fn a_server_off_the_list_refuses_in_plain_words_and_stores_nothing() {
    let mut t = town(4134);
    let server = t.core("bob").server_identity().unwrap();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    assert!(t.takes("owner", t.heads(), &remove(bob)));
    t.settle();
    let link = t.c.invite(None).unwrap();
    t.slips_in("owner", &list(carl));
    t.settle();
    let before = t.membership();
    let refused = |e: CoreError| {
        assert_eq!(e.code(), "join.server_off", "{e}");
        let words = e.to_string();
        assert!(words.contains("Only the owner can change that"), "{words}");
    };
    refused(t.c.join("dora", &link, None).unwrap_err());
    refused(t.c.rejoin("bob", &link).unwrap_err());
    let (code, dir) = (t.code.clone(), t.new.path().to_path_buf());
    let with_code = |t: &mut Town| {
        let r = t.proof(&code, &dir).invited(&link);
        t.c.recover_with("new", r, |_| ())
    };
    refused(with_code(&mut t).unwrap_err());
    assert_eq!(t.membership(), before);

    // Once it is on again, the same link works, and the code as well.
    assert!(t.takes("owner", t.heads(), &list(server)));
    t.settle();
    t.c.join("eve", &link, None).unwrap();
    assert!(t.has_member(&t.id("eve")));
    with_code(&mut t).unwrap();
    assert!(t.has_member(&bob));
}

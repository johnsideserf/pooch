//! The owner's list of servers at the server's door: what it may not undo,
//! and what the server says when it is off the list.

use super::*;

fn servers(all: &[IdentityId]) -> Body {
    let mut servers = all.to_vec();
    servers.sort();
    Body::ServerList(ServerList { servers })
}

impl Town {
    /// Where the server let `who` in.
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
}

/// Somebody with a stolen device of the owner's puts Dora on the list of
/// servers, as if from before she was made an admin. Everybody would void her
/// role then, and with it all she did, and no later word could bring that
/// back. So the server wants a list to have seen what it makes void.
#[test]
fn no_old_list_takes_a_role_from_anybody() {
    let mut t = town(4130);
    let server = t.core("bob").server_identity().unwrap();
    let (carl, dora) = (t.id("carl"), t.dora_joins());
    let then = vec![t.let_in(dora)];
    assert!(t.takes("owner", t.heads(), &role(dora, Role::Admin)));
    t.settle();
    assert!(t.takes("dora", t.heads(), &ban(carl)));
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    for list in [servers(&[server, dora]), servers(&[dora])] {
        let said = t.door_says("owner", then.clone(), &list);
        assert_eq!(said, Some(NotTaken::HasntSeen));
        assert_eq!(t.role_of(&dora), Some(Role::Admin));
        assert!(!t.has_member(&carl), "her ban fell");
    }
    // With a role she can't be a server, and a list that undoes nothing is
    // taken, old or not.
    let said = t.door_says("owner", t.heads(), &servers(&[server, dora]));
    assert_eq!(said, Some(NotTaken::NeverCounted));
    let bob = t.id("bob");
    assert!(t.takes("owner", then, &servers(&[server, bob])));
}

/// Nor with the detour that her role is void for the moment: what made it so
/// can fall again, and the list would stay.
#[test]
fn no_old_list_takes_a_role_that_is_void_for_now() {
    let mut t = town(4131);
    let server = t.core("bob").server_identity().unwrap();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    for who in [bob, carl] {
        assert!(t.takes("owner", t.heads(), &role(who, Role::Admin)));
    }
    let dora = t.dora_joins();
    let then = vec![t.let_in(dora)];
    assert!(t.takes("bob", t.heads(), &role(dora, Role::Mod)));
    // Carl bans Bob as if before that, so Dora's role falls with him.
    assert!(t.takes("carl", then.clone(), &ban(bob)));
    assert_eq!(t.role_of(&dora), Some(Role::Member));
    t.steps_of(pooch_sync::GRACE as u32 + 1);
    let said = t.door_says("owner", then, &servers(&[server, dora]));
    assert_eq!(said, Some(NotTaken::HasntSeen));
}

/// Any list on any point of the log, as if from then, by somebody with the
/// owner's device, while the owner gives and takes roles and bans: what the
/// server takes changes who is on the list, and nothing else for anybody.
#[test]
fn no_list_that_the_server_takes_changes_anything_for_anybody() {
    let (mut taken, mut refused) = (0, 0);
    for seed in 0..4u64 {
        let mut t = town(4140 + seed);
        let server = t.core("bob").server_identity().unwrap();
        let people = [server, t.id("bob"), t.id("carl"), t.dora_joins()];
        let mut x = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut dice = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) as usize % n
        };
        for _ in 0..30 {
            // The owner does something that they may do, on all there is.
            let who = people[1 + dice(3)];
            let state = t.c.host.store().membership().state();
            let body = match (state.is_banned(&who), state.role(&who)) {
                (true, _) => unban(who),
                (_, None) => add(who),
                (_, Some(Role::Member)) => role(who, [Role::Mod, Role::Admin][dice(2)]),
                _ if dice(2) == 0 => ban(who),
                _ => role(who, Role::Member),
            };
            t.door_says("owner", t.heads(), &body);
            t.steps_of(pooch_sync::GRACE as u32 + 1);

            let all = t.membership();
            let on = vec![all[dice(all.len())]];
            let mut listed: Vec<IdentityId> = people.to_vec();
            listed.retain(|_| dice(2) == 0);
            if listed.is_empty() {
                continue;
            }
            let was = t.c.host.store().membership().state().members;
            match t.door_says("owner", on, &servers(&listed)) {
                None => taken += 1,
                Some(NotTaken::HasntSeen) => refused += 1,
                Some(_) => {}
            }
            let now = t.c.host.store().membership().state().members;
            assert_eq!(now, was, "town {seed}");
        }
    }
    assert!(taken > 5 && refused > 5, "{taken} taken, {refused} refused");
}

impl Town {
    /// Somebody new comes in with a link, and that is all anybody ever says
    /// about them.
    fn joins(&mut self, who: &str) -> IdentityId {
        self.settle();
        let link = self.c.invite(None).unwrap();
        self.c.join(who, &link, None).unwrap();
        self.settle();
        self.id(who)
    }
}

/// Somebody with a stolen device of the owner's takes the server off the
/// list for a moment. An admin's word about it from then could be switched
/// off and on again with two old bans, and everybody who came since would be
/// out. So the server takes that from nobody but the owner, on the list or
/// not.
#[test]
fn nobody_else_puts_the_server_out_while_it_is_off_the_list() {
    for (n, out) in [ban as About, remove].into_iter().enumerate() {
        let (mut t, server) = three_admins(4135 + n as u64);
        let dora = t.dora_joins();
        let before = t.heads();
        let (bob, carl) = (t.id("bob"), t.id("carl"));
        assert!(t.takes("owner", t.heads(), &list(dora)));
        let said = t.door_says("bob", t.heads(), &out(server));
        assert!(t.takes("carl", before.clone(), &ban(bob)));
        assert!(t.takes("owner", t.heads(), &list(server)));
        let finn = t.joins("finn");
        assert!(t.takes("eve", before, &ban(carl)));
        assert!(t.has_member(&finn), "way {n}: Finn never was a member");
        assert_eq!(said, Some(NotTaken::NeverCounted), "way {n}");
    }
}

/// A list is void as a whole if somebody on it was no member. If an admin
/// let them in, an old ban of that admin makes it so, long after the server
/// took the list. Then the one before is in force again, without the server.
#[test]
fn no_list_that_the_server_took_falls_later() {
    let (mut t, server) = three_admins(4137);
    let (bob, dora) = (t.id("bob"), t.dora_joins());
    let finn = t.joins("finn");
    let before = t.heads();
    assert!(t.takes("owner", t.heads(), &remove(dora)));
    assert!(t.takes("bob", t.heads(), &add(dora)));
    assert!(t.takes("owner", t.heads(), &list(finn)));
    let said = t.door_says("owner", t.heads(), &servers(&[server, dora]));
    if said.is_some() {
        assert!(t.takes("owner", t.heads(), &list(server)));
    }
    let gina = t.joins("gina");
    assert!(t.takes("carl", before, &ban(bob)));
    assert!(t.has_member(&gina), "Gina never was a member");
    assert_eq!(said, Some(NotTaken::CanFall));
}

/// The server lost the last part of its history, and in what is left it is
/// off the list. That passes by itself, so it says something else than that
/// only the owner can change it, and the same link works later.
#[test]
fn a_server_that_lost_its_history_asks_to_try_again() {
    let mut t = town(4138);
    let server = t.core("bob").server_identity().unwrap();
    let carl = t.id("carl");
    let link = t.c.invite(None).unwrap();
    assert!(t.takes("owner", t.heads(), &list(carl)));
    t.settle();
    let log = std::fs::read_dir(&t.c.host_dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.ends_with("entries.log"))
        .unwrap();
    let then = std::fs::read(&log).unwrap();
    assert!(t.takes("owner", t.heads(), &list(server)));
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
    let e = t.c.join("dora", &link, None).unwrap_err();
    assert_eq!(e.code(), "join.history_lost", "{e}");
    assert!(e.to_string().contains("Try again in a few minutes"), "{e}");
    assert_eq!(t.membership(), before);
    for who in everybody {
        t.c.come_back(who).unwrap();
    }
    t.steps_of(400);
    assert!(!t.c.host.node().lost_something());
    t.c.join("finn", &link, None).unwrap();
    assert!(t.has_member(&t.id("finn")));
}

/// Three admins and somebody with the owner's device say anything about
/// anybody, the server too, and sign lists, on any point of the log or on
/// all of it. Now and then the server is put on the list again, and somebody
/// comes in about whom nobody ever says anything. They stay.
#[test]
fn no_chain_of_admins_and_lists_puts_out_who_came_by_the_server() {
    let (mut taken, mut lists, mut about_me) = (0, 0, 0);
    let towns = std::env::var("POOCH_TOWNS").map_or(8, |n| n.parse().unwrap());
    for seed in 0..towns {
        let (mut t, server) = three_admins(4150 + seed);
        let dora = t.dora_joins();
        let mut guests: Vec<IdentityId> = Vec::new();
        let admins = ["bob", "carl", "eve"];
        let mut people = vec![server, dora];
        people.extend(admins.map(|a| t.id(a)));
        let mut x = (seed + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut dice = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 20) as usize % n
        };
        let start = t.membership().len() - 1;
        for round in 0..90 {
            if round % 18 == 0 {
                t.steps_of(pooch_sync::GRACE as u32 + 1);
                assert!(t.takes("owner", t.heads(), &list(server)), "town {seed}");
                guests.push(t.joins(&format!("guest{round}")));
                // (Otherwise soon nobody is left who can do anything.)
                for who in admins.map(|a| t.id(a)) {
                    t.door_says("owner", t.heads(), &unban(who));
                    t.door_says("owner", t.heads(), &add(who));
                    t.door_says("owner", t.heads(), &role(who, Role::Admin));
                }
            }
            let all = t.membership();
            let on = match dice(3) {
                0 => vec![all[start + dice(all.len() - start)]],
                1 => vec![all[start]],
                _ => t.heads(),
            };
            if dice(4) == 0 {
                let mut listed: Vec<IdentityId> = people.clone();
                listed.extend(&guests);
                listed.retain(|_| dice(3) == 0);
                if !listed.is_empty() {
                    let said = t.door_says("owner", on, &servers(&listed));
                    lists += usize::from(said.is_none());
                }
            } else {
                let whom = people[dice(people.len())];
                let body = match dice(6) {
                    0 | 1 => ban(whom),
                    2 => unban(whom),
                    3 => add(whom),
                    4 => remove(whom),
                    _ => role(whom, [Role::Member, Role::Mod, Role::Admin][dice(3)]),
                };
                let said = t.door_says(admins[dice(3)], on, &body);
                taken += usize::from(said.is_none());
                about_me += usize::from(said.is_none() && whom == server);
            }
            for g in &guests {
                assert!(t.has_member(g), "town {seed}, round {round}");
            }
        }
    }
    assert!(taken > 60 && lists > 15, "{taken} taken, {lists} lists");
    assert_eq!(about_me, 0);
}

/// The owner (or a thief with their device) has put another server on the
/// list, and not this one. This one can let nobody in then. It says so
/// before it stores anything: each try would leave entries in everybody's
/// log for good, and use up a recovery code.
#[test]
fn a_server_off_the_list_refuses_in_plain_words_and_stores_nothing() {
    let mut t = town(4132);
    let server = t.core("bob").server_identity().unwrap();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    assert!(t.takes("owner", t.heads(), &remove(bob)));
    t.settle();
    let link = t.c.invite(None).unwrap();
    assert!(t.takes("owner", t.heads(), &servers(&[carl])));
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
    assert!(t.takes("owner", t.heads(), &servers(&[server])));
    t.settle();
    t.c.join("eve", &link, None).unwrap();
    assert!(t.has_member(&t.id("eve")));
    with_code(&mut t).unwrap();
    assert!(t.has_member(&bob));
}

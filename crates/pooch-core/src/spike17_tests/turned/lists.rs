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

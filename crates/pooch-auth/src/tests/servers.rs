//! Who says which servers there are, and what a ban of one voids.

use super::*;

pub(crate) fn listing(servers: &[&Who]) -> Body {
    let servers = servers.iter().map(|w| w.id).collect();
    Body::ServerList(ServerList { servers })
}

/// The first server in the list decides what the community saw first, and
/// lets people in. So an admin, or somebody with an admin's stolen device,
/// can't put themselves there.
#[test]
fn only_the_owner_changes_the_server_list() {
    let (mut log, owner, alice, bob, carol, head) = community();
    let dave = log.identity(40, &[head]);
    let on = log.add(&owner, &dave, &[dave.id]);
    let first = log.write(&owner, listing(&[&carol]), &[on]);
    let by_admin = log.write(&bob, listing(&[&dave]), &[first]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&by_admin)), Reason::InsufficientRank);
    assert_eq!(view.state().servers, [carol.id]);
    // No server takes it either, and no app signs one.
    let e = log.entries.last().expect("there");
    assert!(!view.counted_when_signed(e));
    let body = listing(&[&dave]);
    assert!(view.check_new(&bob.id, &bob.key.public(), &body).is_err());
    // The owner can put another one there at any time.
    let second = log.write(&owner, listing(&[&dave, &carol]), &[by_admin]);
    let view = log.view();
    assert_eq!(view.verdict(&second), Some(Verdict::Valid));
    assert_eq!(view.state().servers, [dave.id, carol.id]);
    // But nobody who has a rank.
    let ranked = log.write(&owner, listing(&[&dave, &alice]), &[second]);
    let view = log.view();
    assert_eq!(invalid(view.verdict(&ranked)), Reason::ServerRank);
    assert_eq!(view.state().servers, [dave.id, carol.id]);
}

/// What an honest server (Alice here) leaves to the owner: whatever says if
/// it is in, and as what. Nothing else that names it, and nothing about
/// anybody else.
#[test]
fn only_the_owner_may_say_whether_a_server_is_in() {
    let (log, owner, alice, bob, carol, _head) = community();
    let view = log.view();
    let standing = |target: IdentityId| {
        let reason = None;
        let mut all = vec![
            Body::MemberAdd(MemberAdd { identity: target }),
            Body::MemberRemove(MemberRemove { target }),
            Body::Ban(Ban { target, reason }),
            Body::Unban(Unban { target }),
        ];
        for role in [Role::Member, Role::Mod, Role::Admin, Role::Owner] {
            all.push(Body::RoleSet(RoleSet { target, role }));
        }
        all
    };
    let left = |by: &Who, body: &Body| view.only_the_owner_may(&by.id, body, &alice.id);
    for body in standing(alice.id) {
        assert!(left(&bob, &body), "{body:?}");
        assert!(!left(&owner, &body), "{body:?}");
    }
    let (device, channel) = (alice.key.public(), log.genesis());
    let (agent, on, topic) = (alice.id, true, None);
    let name = || "plans".to_string();
    let mut others = standing(carol.id);
    others.extend([
        listing(&[&alice]),
        Body::DeviceAdd(DeviceChange { device }),
        Body::DeviceRemove(DeviceChange { device }),
        Body::ProfileSet(ProfileSet {
            name: name(),
            avatar: None,
        }),
        Body::ProtocolLevel(ProtocolLevel { level: 2 }),
        Body::ChannelCreate(ChannelCreate {
            name: name(),
            topic: String::new(),
        }),
        Body::ChannelSet(ChannelSet {
            channel,
            name: Some(name()),
            topic,
        }),
        Body::ChannelMembers(ChannelMembers {
            channel,
            members: Some(vec![alice.id]),
        }),
        Body::DmOpen(DmOpen {
            members: vec![alice.id, bob.id],
        }),
        Body::AgentPause(AgentFlag { agent, on }),
        Body::AgentMute(AgentFlag { agent, on }),
        Body::AgentCap(AgentCap {
            agent,
            caps: AgentCaps::all(),
        }),
        Body::AgentCert(AgentCert {
            agent,
            provider: "local".into(),
            memory: false,
            requested: AgentCaps::all(),
            ask: Scope::default(),
            command: Scope::default(),
            expires_at: None,
        }),
    ]);
    for body in others {
        assert!(!left(&bob, &body), "{body:?}");
    }
}

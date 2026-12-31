//! Moderation end to end (spike 10) on the in-memory network, with real
//! profiles on disk. Inside the crate, so that a test can play a modified
//! app: one that signs and sends what the public API refuses.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_auth::ModAction;
use pooch_crypto::PublicKey;
use pooch_files::stage::{Options, prepare};
use pooch_invite::{Invite, JoinTranscript, join_proof};
use pooch_log::CommunityStore;
use pooch_transport::{Frame, PeerId, Transport, TransportEvent};
use pooch_wire::body::{Ban, Body, Delete, MemberRemove, Role, RoleSet, Unban};
use pooch_wire::file::{FileId, FileMsg, Part};
use pooch_wire::{EntryId, IdentityId, Kind, LogId, SignedEntry};

use crate::Out;
use crate::cleanup::Window;
use crate::control::{CH_CONTROL, Control, Ended};
use crate::entries::{now_ms, now_secs};
use crate::error::CoreError;
use crate::files::host::Asker;
use crate::host::HostEvent;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::moderation::{Act, BanWith, Offers, What};
use crate::people::Seen;
use crate::profile::Settings;
use crate::recovery::Undo;
use crate::send::{Draft, Target};

mod voids;

const MAX: u32 = 4000;

struct Town {
    dir: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
    /// A link anyone can use any number of times, made at the start.
    link: String,
}

/// owner, and `who` as ordinary members, except that "ann" is an admin and
/// "mo" a moderator.
fn town(seed: u64, who: &[&str]) -> Town {
    town_with(seed, who, Settings::default())
}

fn town_with(seed: u64, who: &[&str], settings: Settings) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::with_settings(dir.path(), "pack", seed, settings).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let link = c.invite(None).unwrap();
    for w in who {
        c.join(w, &link, None).unwrap();
        let role = match *w {
            "ann" => Role::Admin,
            "mo" => Role::Mod,
            _ => continue,
        };
        let id = c.identity(w).unwrap();
        c.settle(MAX).unwrap();
        c.node("owner").unwrap().core.set_role(id, role).unwrap();
    }
    c.settle(MAX).unwrap();
    for w in std::iter::once(&"owner").chain(who) {
        c.wait_can_post(w, &general, MAX).unwrap();
    }
    Town {
        dir,
        c,
        general,
        link,
    }
}

const PLAIN: BanWith = BanWith {
    delete: None,
    links_off: false,
};

fn cleaning(w: Window) -> BanWith {
    BanWith {
        delete: Some(w),
        links_off: false,
    }
}

fn message(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

fn deletion(m: EntryId) -> Draft {
    Draft::Delete {
        target: Target::Entry(m),
    }
}

impl Town {
    fn core(&mut self, who: &str) -> &mut MemberCore {
        &mut self.c.node(who).unwrap().core
    }

    fn id(&self, who: &str) -> IdentityId {
        self.c.identity(who).unwrap()
    }

    fn settle(&mut self) {
        self.c.settle(MAX).unwrap();
    }

    fn steps(&mut self, n: u32) {
        for _ in 0..n {
            self.c.step().unwrap();
        }
    }

    fn say(&mut self, who: &str, log: LogId, text: &str) -> EntryId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let id = self.core(who).say(log, text).unwrap();
        self.settle();
        id
    }

    /// A message with a file.
    fn say_with_file(&mut self, who: &str, log: LogId, text: &str) -> (EntryId, FileId) {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let path = self.dir.path().join("to-send.bin");
        std::fs::write(&path, format!("{text} {who}").repeat(100)).unwrap();
        let core = self.core(who);
        let ready = prepare(
            core.files_dir(),
            &path,
            "a.bin",
            core.max_file(),
            &Options::default(),
        )
        .unwrap();
        let f = ready.attachment.id;
        core.queue_with_files(log, message(text), vec![ready])
            .unwrap();
        self.sent(who);
        let v = self.core(who).view(&log).unwrap();
        let m = v.messages.iter().find(|m| m.text == text).unwrap().id;
        assert!(self.host_has(&f));
        (m, f)
    }

    fn sent(&mut self, who: &str) {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
        self.settle();
    }

    fn delete(&mut self, who: &str, log: LogId, m: EntryId) {
        self.core(who).queue(log, deletion(m)).unwrap();
        self.sent(who);
    }

    /// The messages `who` sees that aren't deleted.
    fn texts(&mut self, who: &str, log: LogId) -> Vec<String> {
        let Some(v) = self.core(who).view(&log) else {
            return Vec::new();
        };
        let shown = v.messages.into_iter().filter(|m| !m.deleted);
        shown.map(|m| m.text).collect()
    }

    fn sees(&mut self, who: &str, log: LogId, text: &str) -> bool {
        self.texts(who, log).iter().any(|t| t == text)
    }

    fn host_has(&self, id: &FileId) -> bool {
        self.c.host.file_store().complete(id)
    }

    /// The server's answer to a modified app that knows a file's ID.
    fn served(&mut self, who: &str, id: FileId) -> bool {
        let n = &self.c.nodes[who];
        let asker = Asker {
            peer: n.net.local_peer(),
            identity: n.core.identity(),
            device: n.core.profile().device.public(),
        };
        let get = FileMsg::Get {
            id,
            part: Part::Manifest,
        };
        let a = self.c.host.file_answer(asker, get, now_secs());
        matches!(a.as_slice(), [FileMsg::Data { .. }])
    }

    /// Steps until `who`'s app knows it is out.
    fn put_out(&mut self, who: &str) -> Ended {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.ended().is_some())
            .unwrap();
        self.core(who).ended().unwrap()
    }

    fn cut(&mut self, who: &str) {
        self.c.cut(who).unwrap();
        self.c
            .run_until(MAX, |c| *c.nodes[who].core.auth() == AuthState::Offline)
            .unwrap();
    }

    /// Every connected device and the server see the same people.
    fn agree(&mut self) {
        self.settle();
        let host = self.c.host.store().membership().state();
        for (name, n) in &self.c.nodes {
            if n.core.ended().is_none() {
                assert_eq!(*n.core.state(), host, "{name} sees something else");
            }
        }
    }

    fn stores(&self) -> impl Iterator<Item = &CommunityStore> {
        let members = self.c.nodes.values().map(|n| n.core.store());
        members.chain([self.c.host.store()])
    }

    fn accepted_anywhere(&self, id: &EntryId) -> bool {
        self.stores()
            .any(|s| s.status(id).is_some_and(|s| s.is_accepted()))
    }

    /// Hands an entry straight from one device to another, past the server.
    fn hand_over(&mut self, id: &EntryId, from: &str, to: &str) {
        let e = self.core(from).store().get(id).unwrap().bytes().to_vec();
        let _ = self.core(to).node.take_in(&e);
    }

    /// Signs a membership entry our own app would refuse. An honest server
    /// refuses it too, so this one is told to store it: nobody
    /// relies on that.
    fn forge(&mut self, who: &str, body: &Body) -> EntryId {
        let id = self.forge_at_home(who, body);
        let e = self.core(who).store().get(&id).unwrap().bytes().to_vec();
        assert!(self.c.host.take_in(&e).is_err(), "{body:?} was let in");
        self.c.host.store_past_the_door(&e);
        id
    }

    fn forge_at_home(&mut self, who: &str, body: &Body) -> EntryId {
        let len = self.core(who).store().len();
        assert!(
            self.core(who).sign_and_add(None, body).is_err(),
            "{body:?} counted on the forger's own device"
        );
        assert_eq!(self.core(who).store().len(), len, "an honest app keeps it");
        let core = self.core(who);
        let (store, key) = (core.store(), &core.profile().device);
        let seq = store.max_seq(&key.public()) + 1000;
        let e = crate::entries::membership_entry(store, key, core.identity(), seq, body, 1);
        core.node.add_local(e.bytes()).unwrap();
        e.id()
    }

    fn host_events(&mut self) -> Vec<HostEvent> {
        std::iter::from_fn(|| self.c.host.next_event()).collect()
    }
}

/// Every entry a store holds: membership, keys, then content.
fn everything(s: &CommunityStore) -> Vec<SignedEntry> {
    let mut all: Vec<SignedEntry> = s.membership().entries().to_vec();
    all.extend(s.key_entries().into_iter().cloned());
    for l in s.content_logs() {
        let ids = s.display_order(&l.id(s.community())).unwrap_or_default();
        all.extend(ids.iter().filter_map(|id| s.get(id)).cloned());
    }
    all
}

fn code(r: Result<(), CoreError>) -> String {
    r.expect_err("refused").code()
}

// ------------------------------------------------- after a removal or ban

/// Everything that must stop, for a modified app too.
fn shut_out(seed: u64, ban: bool) {
    let mut t = town(seed, &["mo", "bob", "carl"]);
    let general = t.general;
    let (bob, mo) = (t.id("bob"), t.id("mo"));
    let old = t.say("carl", general, "before");
    let (_, f) = t.say_with_file("carl", general, "with a file");
    assert!(t.served("bob", f));
    t.c.run_until(MAX, |c| {
        c.nodes["carl"].core.presence_of(&bob) == Seen::Online
            && c.nodes["bob"].core.presence_of(&mo) == Seen::Online
    })
    .unwrap();

    let why = if ban {
        t.core("mo").ban_member(bob, PLAIN).unwrap();
        Ended::Banned
    } else {
        t.core("mo").remove_member(bob, false).unwrap();
        Ended::Removed
    };
    assert_eq!(t.put_out("bob"), why);
    t.settle();

    // Rekeyed: even handed every entry, bob can't open what came after.
    let after = t.say("carl", general, "after");
    for e in everything(t.c.host.store()) {
        let _ = t.core("bob").node.take_in(e.bytes());
    }
    assert!(t.core("bob").store().contains(&after));
    assert!(t.core("bob").open_entry(&after).is_none());
    assert!(t.core("bob").open_entry(&old).is_some(), "keeps the past");
    assert!(t.sees("bob", general, "before"));

    // Files.
    assert!(!t.served("bob", f));

    // Posting: refused by the app, and counted by nobody from a modified
    // one, even if a friend passes it on.
    let e = t.core("bob").check_post(&general).unwrap_err();
    assert_eq!(e.code(), why.code());
    if let Ok(id) = t.core("bob").say(general, "still here") {
        t.hand_over(&id, "bob", "carl");
        t.settle();
        for who in ["owner", "mo", "carl"] {
            assert!(!t.sees(who, general, "still here"), "{who}");
        }
    }

    // Presence, both ways.
    t.c.run_until(MAX, |c| {
        c.nodes["carl"].core.presence_of(&bob) == Seen::Offline
    })
    .unwrap();
    assert!(t.core("bob").presence().is_empty());
    assert!(!t.c.host.connected().contains(&bob));

    // Not a loop: no more connections by itself, not even after a restart.
    t.steps(50);
    t.host_events();
    t.steps(400);
    t.c.restart("bob").unwrap();
    assert_eq!(t.core("bob").ended(), Some(why), "remembered");
    t.steps(400);
    assert!(t.host_events().is_empty(), "bob's app kept knocking");
    assert!(matches!(
        t.core("bob").auth(),
        AuthState::Refused { code, .. } if code == why.code()
    ));
    assert!(t.sees("bob", general, "before"), "still there to read");

    // Asked to look again, it tries once and hears the same.
    let refused = HostEvent::Refused {
        code: why.code().into(),
    };
    t.core("bob").check_again();
    t.steps(600);
    let n = t.host_events().iter().filter(|e| **e == refused).count();
    assert_eq!(n, 1);
    assert!(matches!(t.core("bob").auth(), AuthState::Refused { .. }));

    // A modified app that forgets it was put out and keeps dialling gets
    // the same answer every time, and never a session.
    for _ in 0..3 {
        t.core("bob").profile.config.ended = None;
        t.core("bob").check_again();
        for _ in 0..100 {
            t.c.step().unwrap();
            assert!(!t.c.host.connected().contains(&bob));
        }
        assert!(!t.served("bob", f));
    }
    let n = t.host_events().iter().filter(|e| **e == refused).count();
    assert_eq!(n, 3);
}

#[test]
fn after_a_remove_they_cant_read_fetch_post_be_seen_or_reconnect() {
    shut_out(1001, false);
}

#[test]
fn after_a_ban_they_cant_read_fetch_post_be_seen_or_reconnect() {
    shut_out(1002, true);
}

#[test]
fn someone_removed_while_offline_hears_it_when_they_come_back() {
    let mut t = town(1003, &["bob", "carl"]);
    let (general, bob) = (t.general, t.id("bob"));
    t.cut("bob");
    t.core("bob")
        .queue(general, message("from the train"))
        .unwrap();
    t.core("owner").remove_member(bob, false).unwrap();
    t.steps(300);
    assert_eq!(t.core("bob").ended(), None, "offline looks like offline");
    t.c.reconnect("bob");
    assert_eq!(t.put_out("bob"), Ended::Removed);
    t.settle();
    assert!(!t.sees("carl", general, "from the train"));
}

// --------------------------------------------------------------- invites

#[test]
fn an_invite_from_before_a_remove_is_refused_and_a_new_one_works() {
    let mut t = town(1011, &["bob", "carl"]);
    let (general, bob) = (t.general, t.id("bob"));
    let old = t.link.clone();
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    t.settle();
    assert_eq!(code(t.c.rejoin("bob", &old)), "invite.before_removal");
    assert_eq!(t.core("bob").ended(), Some(Ended::Removed));
    t.c.restart_host().unwrap();
    assert_eq!(code(t.c.rejoin("bob", &old)), "invite.before_removal");
    // It still lets others in.
    t.c.join("dora", &old, None).unwrap();
    // A new one lets bob in, as the same person and an ordinary member.
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    t.agree();
    assert_eq!(t.core("bob").ended(), None);
    assert_eq!(t.id("bob"), bob);
    assert_eq!(t.core("carl").state().role(&bob), Some(Role::Member));
    t.say("bob", general, "back again");
    assert!(t.sees("carl", general, "back again"));
    t.say("carl", general, "welcome");
    assert!(t.sees("bob", general, "welcome"));
    // Removed again, that link is old too.
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    t.settle();
    assert_eq!(code(t.c.rejoin("bob", &new)), "invite.before_removal");
}

#[test]
fn no_invite_lets_a_banned_person_in_until_the_ban_is_lifted() {
    let mut t = town(1012, &["mo", "bob"]);
    let bob = t.id("bob");
    let old = t.link.clone();
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.put_out("bob");
    t.settle();
    let during = t.c.invite(None).unwrap();
    for link in [&old, &during] {
        assert_eq!(code(t.c.rejoin("bob", link)), "member.banned");
    }
    // Lifting it doesn't bring them back by itself.
    t.core("mo").unban_member(bob).unwrap();
    t.settle();
    t.core("bob").check_again();
    t.steps(300);
    assert_eq!(t.core("bob").ended(), Some(Ended::Removed));
    assert!(!t.core("mo").state().is_member(&bob));
    assert_eq!(code(t.c.rejoin("bob", &old)), "invite.before_removal");
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    t.agree();
    assert!(t.core("mo").state().is_member(&bob));
}

/// Someone who was removed and still has a good link: a moderator bans them
/// before they use it.
#[test]
fn someone_already_removed_can_be_banned_by_name_or_id() {
    let mut t = town(1018, &["mo", "bob", "carl"]);
    let (general, bob, carl) = (t.general, t.id("bob"), t.id("carl"));
    t.core("bob").set_profile("Bob Lee", None).unwrap();
    t.settle();
    t.say("bob", general, "buy my thing");
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    t.settle();
    t.say("carl", general, "rekeyed by now");
    let good = t.c.invite(None).unwrap();

    assert_eq!(t.core("mo").former_members(), [bob]);
    let hex = bob.to_hex();
    let handle = format!("member-{}", &hex[..6]);
    for who in ["bob lee", "@Bob Lee", &hex[..6], &handle, &hex] {
        assert_eq!(t.core("mo").find_person(who).unwrap(), bob, "{who}");
    }
    assert!(t.core("mo").find_person("nobody").is_err());
    // Someone here with the same name comes first.
    t.core("carl").set_profile("Bob Lee", None).unwrap();
    t.settle();
    assert_eq!(t.core("mo").find_person("Bob Lee").unwrap(), carl);
    assert_eq!(t.core("mo").find_person(&handle).unwrap(), bob);

    let offers = t.core("mo").offers(&bob);
    assert!(offers.ban && !offers.remove && !offers.unban && offers.roles.is_empty());
    assert_eq!(t.core("carl").offers(&bob), Offers::default());
    let e = t.core("carl").ban_member(bob, PLAIN).unwrap_err();
    assert!(e.to_string().contains("Only moderators"), "{e}");
    let e = t.core("mo").remove_member(bob, false).unwrap_err();
    assert!(e.to_string().contains("isn't in the community"), "{e}");

    // They hold no keys any more, so nothing is rekeyed again.
    let commits = |t: &Town| {
        let keys = t.c.host.store().key_entries();
        let commits = keys.iter().filter(|e| e.entry().kind == Kind::MLS_COMMIT);
        commits.count()
    };
    let before = commits(&t);
    t.core("mo").ban_member(bob, cleaning(Window::All)).unwrap();
    finished(&mut t, "mo");
    t.agree();
    assert_eq!(commits(&t), before);
    assert!(!t.sees("carl", general, "buy my thing"), "cleaned up");
    assert!(t.core("carl").state().is_banned(&bob));
    assert!(t.core("mo").former_members().is_empty());
    let e = t.core("mo").ban_member(bob, PLAIN).unwrap_err();
    assert!(e.to_string().contains("already banned"), "{e}");
    assert_eq!(code(t.c.rejoin("bob", &good)), "member.banned");
    assert_eq!(t.core("bob").ended(), Some(Ended::Banned), "told so");

    t.core("mo").unban_member(bob).unwrap();
    t.settle();
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    t.agree();
    assert!(t.core("mo").state().is_member(&bob));
}

#[test]
fn nobody_can_come_back_as_somebody_else() {
    let mut t = town(1013, &["bob", "carl"]);
    let bob = t.id("bob");
    // Carl knows bob's public entries, and has a good link. A modified app
    // sends them as its own.
    let s = t.core("carl").store();
    let kp = s
        .key_entries()
        .into_iter()
        .find(|e| e.entry().kind == Kind::KEY_PACKAGE && e.entry().author == bob);
    let kp = kp.unwrap().bytes().to_vec();
    let genesis = s.get(&bob).unwrap().bytes().to_vec();
    let invite = Invite::from_link(&t.link).unwrap();
    let me = PeerId(pooch_transport_iroh::endpoint_id(&[7; 32]));
    let mut net = t.c.net.add_node(me);
    let info = crate::setup::server_info_from(invite.iroh().unwrap(), &PublicKey([0; 32]));
    let dial = crate::setup::dial_info(&info).unwrap();
    for (returning, want) in [(false, "join.known"), (true, "device.bad_signature")] {
        let mut answer = None;
        net.connect(&dial).unwrap();
        for _ in 0..200 {
            t.c.step().unwrap();
            while let Some(ev) = net.poll_event() {
                let TransportEvent::Frame { frame, from } = ev else {
                    continue;
                };
                let b = frame.as_bytes();
                assert_eq!(b[0], CH_CONTROL, "the server talks to an impostor");
                match Control::decode(&b[1..]).unwrap() {
                    Control::Level { level } => {
                        let m = Control::Level { level };
                        net.send(&from, Frame::new(m.to_frame()).unwrap()).unwrap();
                    }
                    Control::Challenge { nonce, .. } => {
                        let transcript = JoinTranscript {
                            community: invite.community,
                            host_peer: from.0,
                            joiner_peer: me.0,
                            challenge: nonce,
                            identity_genesis: &genesis,
                            key_package: if returning { &[] } else { &kp },
                        };
                        let invite_id = invite.secret.id();
                        let proof = join_proof(&invite.secret, &transcript);
                        let device = t.c.nodes["bob"].core.profile().device.public();
                        let m = if returning {
                            Control::Rejoin {
                                invite_id,
                                proof,
                                identity: bob,
                                device,
                                sig: t.core("carl").profile().device.sign(b"I'm bob"),
                            }
                        } else {
                            Control::Join {
                                invite_id,
                                proof,
                                identity_genesis: genesis.clone(),
                                key_package: kp.clone(),
                            }
                        };
                        net.send(&from, Frame::new(m.to_frame()).unwrap()).unwrap();
                    }
                    Control::Refused { code, .. } => answer = Some(code),
                    other => panic!("let in as bob: {other:?}"),
                }
            }
        }
        assert_eq!(answer.as_deref(), Some(want));
    }
}

#[test]
fn turning_off_links_stops_an_outstanding_one() {
    let mut t = town(1014, &["mo", "bob"]);
    let (mo, bob) = (t.id("mo"), t.id("bob"));
    let link = t.link.clone();
    t.host_events();
    let with = BanWith::default();
    assert!(with.links_off, "on by default for a ban");
    t.core("mo").ban_member(bob, with).unwrap();
    t.c.run_until(MAX, |c| c.nodes["mo"].core.links_off().is_some())
        .unwrap();
    assert_eq!(t.core("mo").links_off(), Some(&Ok(1)));
    assert!(!t.core("mo").links_off_waiting());
    assert_eq!(t.c.host.open_invites(), 0);
    let done = HostEvent::InvitesRevoked { by: mo, count: 1 };
    assert!(t.host_events().contains(&done));
    assert_eq!(code(t.c.join("eve", &link, None)), "invite.withdrawn");
    t.c.restart_host().unwrap();
    assert_eq!(code(t.c.join("eve", &link, None)), "invite.withdrawn");
    // New ones work.
    let new = t.c.invite(None).unwrap();
    t.c.join("dora", &new, None).unwrap();
}

#[test]
fn turning_off_links_waits_for_the_connection_and_survives_a_restart() {
    let mut t = town(1015, &["mo", "bob"]);
    let bob = t.id("bob");
    t.cut("mo");
    t.core("mo").remove_member(bob, true).unwrap();
    t.steps(50);
    assert_eq!(t.c.host.open_invites(), 1);
    t.c.restart("mo").unwrap();
    assert!(t.core("mo").links_off_waiting());
    t.c.reconnect("mo");
    t.c.run_until(MAX, |c| c.host.open_invites() == 0).unwrap();
    t.put_out("bob");
    t.settle();
    assert!(!t.core("mo").links_off_waiting());
}

#[test]
fn only_mods_and_above_can_turn_off_links() {
    let mut t = town(1016, &["bob"]);
    let e = t.core("bob").turn_off_links().unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed");
    // A modified app asks anyway.
    let to = t.core("bob").server_peer();
    let bytes = Control::RevokeInvites.to_frame();
    t.core("bob").queue_out(Out::Send { to, bytes });
    t.c.run_until(MAX, |c| c.nodes["bob"].core.links_off().is_some())
        .unwrap();
    assert!(t.core("bob").links_off().unwrap().is_err());
    assert_eq!(t.c.host.open_invites(), 1);
    assert_eq!(
        *t.core("bob").auth(),
        AuthState::Ready,
        "not put out for it"
    );
}

#[test]
fn someone_who_comes_back_cant_read_what_was_said_while_they_were_out() {
    let settings = Settings {
        history: "from_join".into(),
        ..Settings::default()
    };
    let mut t = town_with(1017, &["bob", "carl"], settings);
    let (general, bob) = (t.general, t.id("bob"));
    let before = t.say("carl", general, "before");
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    t.settle();
    let during = t.say("carl", general, "about bob");
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    t.settle();
    let after = t.say("carl", general, "hi bob");
    t.c.run_until(MAX, |c| c.nodes["bob"].core.open_entry(&after).is_some())
        .unwrap();
    assert!(t.core("bob").store().contains(&during));
    assert!(t.core("bob").open_entry(&before).is_some());
    assert!(t.core("bob").open_entry(&during).is_none());
}

// ------------------------------------------------------ modified clients

#[test]
fn forged_membership_actions_count_nowhere() {
    let mut t = town(1021, &["mo", "bob", "carl"]);
    let (owner, mo, bob, carl) = (t.id("owner"), t.id("mo"), t.id("bob"), t.id("carl"));
    let before = t.core("owner").state();
    let ban = |target| {
        Body::Ban(Ban {
            target,
            reason: Some("because".into()),
        })
    };
    let remove = |target| Body::MemberRemove(MemberRemove { target });
    let make = |target, role| Body::RoleSet(RoleSet { target, role });
    let all_roles = [Role::Member, Role::Mod, Role::Admin, Role::Owner];
    let mut forged = Vec::new();
    for target in [carl, mo, owner] {
        forged.push(t.forge("bob", &remove(target)));
        forged.push(t.forge("bob", &ban(target)));
        for role in all_roles {
            forged.push(t.forge("bob", &make(target, role)));
        }
    }
    for role in &all_roles[1..] {
        forged.push(t.forge("bob", &make(bob, *role)));
    }
    // A moderator can't reach up either, nor hand out roles.
    forged.push(t.forge("mo", &ban(owner)));
    forged.push(t.forge("mo", &remove(owner)));
    forged.push(t.forge("mo", &make(carl, Role::Mod)));
    t.agree();
    assert_eq!(t.core("owner").state().members, before.members);
    assert!(t.core("owner").reviews().is_empty());
    for id in &forged {
        assert!(t.stores().all(|s| s.contains(id)), "it did get around");
        assert!(!t.accepted_anywhere(id));
    }
    // A banned person lifting their own ban, passed on by a friend.
    t.core("owner").ban_member(bob, PLAIN).unwrap();
    t.put_out("bob");
    let id = t.forge_at_home("bob", &Body::Unban(Unban { target: bob }));
    t.hand_over(&id, "bob", "carl");
    let e = t.core("bob").store().get(&id).unwrap().bytes().to_vec();
    assert!(t.c.host.take_in(&e).is_err());
    t.c.host.store_past_the_door(&e);
    t.agree();
    assert!(t.core("carl").state().is_banned(&bob));
    let log = t.core("owner").moderation_log().unwrap();
    assert!(log.iter().all(|l| l.by != bob), "nor is it in the log");
}

/// An agent has no rank, whoever it belongs to: here the owner's own, in
/// a modified app that signs whatever it likes.
#[test]
fn an_agent_cant_moderate_even_with_a_modified_client() {
    let mut t = town(1024, &["mo", "bob"]);
    let (general, owner) = (t.general, t.id("owner"));
    let (mo, bob) = (t.id("mo"), t.id("bob"));
    let link = t.link.clone();
    t.c.join("robo", &link, Some(owner)).unwrap();
    let robo = t.id("robo");
    t.settle();
    t.core("owner").certify_agent(robo, "Robo").unwrap();
    t.settle();
    t.say("robo", general, "beep");
    let (m, f) = t.say_with_file("bob", general, "bob's");
    let (dm, _) = t.core("owner").open_dm(&[bob]).unwrap();
    t.settle();

    // The honest core refuses before it signs anything.
    let len = t.core("robo").store().len();
    for target in [bob, mo, owner] {
        assert_eq!(t.core("robo").offers(&target), Offers::default());
        assert!(t.core("robo").remove_member(target, false).is_err());
        assert!(t.core("robo").ban_member(target, PLAIN).is_err());
        assert!(t.core("robo").set_role(target, Role::Admin).is_err());
    }
    assert!(t.core("robo").queue(general, deletion(m)).is_err());
    assert!(t.core("robo").turn_off_links().is_err());
    assert!(t.core("robo").moderation_log().is_err());
    assert_eq!(t.core("robo").store().len(), len);

    // A modified one signs it all, and it counts nowhere.
    let before = t.core("owner").state();
    let mut forged = Vec::new();
    for target in [bob, mo, owner] {
        for body in [
            Body::MemberRemove(MemberRemove { target }),
            Body::Ban(Ban {
                target,
                reason: None,
            }),
            Body::RoleSet(RoleSet {
                target,
                role: Role::Admin,
            }),
        ] {
            forged.push(t.forge("robo", &body));
        }
    }
    forged.push(t.forge(
        "robo",
        &Body::RoleSet(RoleSet {
            target: robo,
            role: Role::Admin,
        }),
    ));
    t.agree();
    assert!(forged.iter().all(|id| !t.accepted_anywhere(id)));
    assert_eq!(t.core("owner").state().members, before.members);
    let body = Body::Delete(Delete { target: m });
    let _ = t.core("robo").sign_and_add(Some(general), &body);
    let _ = t.core("robo").sign_and_add(Some(dm), &body);
    let to = t.core("robo").server_peer();
    let bytes = Control::RevokeInvites.to_frame();
    t.core("robo").queue_out(Out::Send { to, bytes });
    t.c.run_until(MAX, |c| c.nodes["robo"].core.links_off().is_some())
        .unwrap();
    assert!(t.core("robo").links_off().unwrap().is_err());
    assert_eq!(t.c.host.open_invites(), 1);
    t.settle();
    for who in ["owner", "mo", "bob"] {
        assert!(t.sees(who, general, "bob's"), "{who}");
    }
    assert!(t.host_has(&f));
}

#[test]
fn a_member_cant_delete_other_peoples_messages_even_with_a_modified_app() {
    let mut t = town(1022, &["mo", "bob", "carl"]);
    let (general, mo) = (t.general, t.id("mo"));
    let (m, f) = t.say_with_file("carl", general, "carl's");
    let e = t.core("bob").queue(general, deletion(m)).unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed");
    let body = Body::Delete(Delete { target: m });
    let _ = t.core("bob").sign_and_add(Some(general), &body);
    t.settle();
    for who in ["owner", "mo", "bob", "carl"] {
        assert!(t.sees(who, general, "carl's"), "{who}");
    }
    assert!(t.host_has(&f));
    // The moderator can, and it says who did.
    t.delete("mo", general, m);
    assert!(!t.host_has(&f));
    for who in ["owner", "bob", "carl"] {
        let v = t.core(who).view(&general).unwrap();
        let shown = v.messages.iter().find(|x| x.id == m).unwrap();
        assert!(shown.deleted && shown.text.is_empty());
        assert_eq!(shown.removed_by(), Some(mo), "{who}");
    }
    // Your own deletion isn't a moderator's.
    let own = t.say("carl", general, "never mind");
    t.delete("carl", general, own);
    let v = t.core("bob").view(&general).unwrap();
    let shown = v.messages.iter().find(|x| x.id == own).unwrap();
    assert!(shown.deleted);
    assert_eq!(shown.removed_by(), None);
}

#[test]
fn nobody_can_delete_another_persons_dm_message() {
    let mut t = town(1023, &["ann", "mo", "bob"]);
    let bob = t.id("bob");
    let everyone = [t.id("owner"), t.id("ann"), t.id("mo")];
    let (dm, _) = t.core("bob").open_dm(&everyone).unwrap();
    t.settle();
    let (m, f) = t.say_with_file("bob", dm, "just us");
    for who in ["mo", "ann", "owner"] {
        t.c.wait_can_post(who, &dm, MAX).unwrap();
        assert!(!t.core(who).may_delete(&dm, &bob));
        let e = t.core(who).queue(dm, deletion(m)).unwrap_err();
        assert_eq!(e.code(), "auth.not_allowed", "{who}");
        assert!(e.to_string().contains("In a DM"), "{e}");
        // A modified app signs it anyway.
        let body = Body::Delete(Delete { target: m });
        let _ = t.core(who).sign_and_add(Some(dm), &body);
        t.settle();
        for reader in ["owner", "ann", "mo", "bob"] {
            assert!(t.sees(reader, dm, "just us"), "{who} for {reader}");
        }
        assert!(t.host_has(&f), "the file index took {who}'s word");
        assert!(t.served(who, f));
        assert!(t.core("bob").file_store().complete(&f));
    }
    // The author can.
    t.delete("bob", dm, m);
    assert!(!t.host_has(&f));
}

// -------------------------------------------------------- the rules here

#[test]
fn what_is_refused_is_refused_in_plain_words() {
    let mut t = town(1031, &["ann", "mo", "bob"]);
    let (owner, ann, mo, bob) = (t.id("owner"), t.id("ann"), t.id("mo"), t.id("bob"));
    let mut says = |who: &str, target: IdentityId, act: Act, words: &str| {
        let e = t.core(who).check_act(&target, act).unwrap_err().to_string();
        assert!(e.contains(words), "{who} {act:?}: {e}");
    };
    says("bob", mo, Act::Ban, "Only moderators, admins and the owner");
    says("mo", ann, Act::Remove, "higher role than yours");
    says("mo", bob, Act::Role(Role::Mod), "Only admins and the owner");
    says("mo", mo, Act::Remove, "can't remove or ban yourself");
    says("ann", owner, Act::Ban, "The owner can't be");
    says("ann", bob, Act::Role(Role::Owner), "can't be handed over");
    says("ann", bob, Act::Role(Role::Member), "already an ordinary");
    says("ann", bob, Act::Unban, "isn't banned");
    let offers = t.core("owner").offers(&bob);
    assert!(offers.remove && offers.ban && !offers.unban);
    assert_eq!(offers.roles, [Role::Mod, Role::Admin]);
    let offers = t.core("mo").offers(&bob);
    assert!(offers.remove && offers.ban && offers.roles.is_empty());
    for (who, target) in [("bob", mo), ("mo", ann), ("ann", owner), ("owner", owner)] {
        assert_eq!(t.core(who).offers(&target), Offers::default(), "{who}");
    }
    assert!(t.core("bob").moderation_log().is_err());
}

#[test]
fn the_server_cant_be_removed_banned_or_demoted() {
    let mut t = town(1032, &["ann"]);
    let server = crate::host::server_identity(t.c.host.profile()).unwrap();
    for who in ["owner", "ann"] {
        assert_eq!(t.core(who).server_identity(), Some(server));
        assert_eq!(t.core(who).offers(&server), Offers::default());
        for act in [
            Act::Remove,
            Act::Ban,
            Act::Role(Role::Member),
            Act::Role(Role::Mod),
        ] {
            let e = t.core(who).check_act(&server, act).unwrap_err();
            assert!(e.to_string().contains("own server"), "{act:?}: {e}");
        }
        let len = t.core(who).store().len();
        assert!(t.core(who).remove_member(server, false).is_err());
        assert!(t.core(who).ban_member(server, BanWith::default()).is_err());
        assert!(t.core(who).set_role(server, Role::Member).is_err());
        assert_eq!(t.core(who).store().len(), len, "nothing was signed");
        assert!(!t.core(who).links_off_waiting());
    }
}

/// The owner's own changes have the server in them, from when the community
/// was founded. Undoing those would put it out.
#[test]
fn what_founding_did_with_the_server_cant_be_undone() {
    let mut t = town(1034, &["ann"]);
    let server = t.core("owner").server_identity().unwrap();
    let owner = t.core("owner");
    let of_server = |id: &EntryId| {
        let e = owner.store().get(id).unwrap().entry();
        match Body::decode(e.kind, &e.body).unwrap() {
            Body::RoleSet(b) => b.target == server,
            Body::MemberAdd(b) => b.identity == server,
            _ => false,
        }
    };
    let mut about = owner.my_changes();
    about.retain(|(c, _)| of_server(&c.id));
    assert_eq!(about.len(), 2, "added, and made an admin: {about:?}");
    let len = owner.store().len();
    for (c, undo) in about {
        let Undo::NotYou(why) = &undo else {
            panic!("the app offers it: {} ({undo:?})", c.what);
        };
        assert!(why.contains("own server"), "{why}");
        let e = owner.undo(&c.id).unwrap_err();
        assert!(e.to_string().contains("own server"), "{e}");
        assert_eq!(owner.store().len(), len, "nothing was signed");
    }
}

#[test]
fn agents_of_someone_removed_stop_and_start_again_with_them() {
    let mut t = town(1033, &["mo", "bob"]);
    let (general, bob) = (t.general, t.id("bob"));
    let link = t.link.clone();
    t.c.join("robo", &link, Some(bob)).unwrap();
    let robo = t.id("robo");
    t.settle();
    t.core("bob").certify_agent(robo, "Robo").unwrap();
    t.settle();
    t.say("robo", general, "beep");
    assert!(!t.core("mo").stopped_with_owner(&robo));
    assert_eq!(t.core("mo").agents_of(&bob), [robo]);

    t.core("mo").remove_member(bob, false).unwrap();
    assert_eq!(t.put_out("robo"), Ended::AgentStopped);
    t.put_out("bob");
    t.settle();
    assert!(t.core("mo").stopped_with_owner(&robo));
    let after = t.say("mo", general, "quiet now");
    t.hand_over(&after, "mo", "robo");
    assert!(t.core("robo").open_entry(&after).is_none(), "rekeyed");
    assert!(!t.c.host.connected().contains(&robo));
    if let Ok(id) = t.core("robo").say(general, "beep beep") {
        t.hand_over(&id, "robo", "mo");
        t.settle();
        assert!(!t.sees("mo", general, "beep beep"));
    }
    // No way back in without bob, for it or a new one.
    let new = t.c.invite(None).unwrap();
    assert_eq!(code(t.c.rejoin("robo", &new)), "member.agent_stopped");
    assert_eq!(code(t.c.join("robo2", &new, Some(bob))), "join.no_owner");

    t.c.rejoin("bob", &new).unwrap();
    t.settle();
    assert!(!t.core("mo").stopped_with_owner(&robo));
    t.core("robo").check_again();
    t.c.run_until(MAX, |c| c.ready("robo")).unwrap();
    t.say("robo", general, "beep again");
    assert!(t.sees("mo", general, "beep again"));
}

// ------------------------------------------------------------ concurrent

#[test]
fn two_admins_who_remove_each_other_wait_for_the_owner() {
    let mut t = town(1041, &["ann", "bob"]);
    let (ann, bob) = (t.id("ann"), t.id("bob"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.cut("ann");
    t.cut("bob");
    t.core("ann").remove_member(bob, false).unwrap();
    t.core("bob").ban_member(ann, PLAIN).unwrap();
    t.c.reconnect("ann");
    t.c.reconnect("bob");
    t.steps(200);
    t.agree();
    let state = t.core("owner").state();
    assert_eq!(state.role(&ann), Some(Role::Member));
    assert_eq!(state.role(&bob), Some(Role::Member));
    for who in ["ann", "bob"] {
        assert_eq!(t.core(who).ended(), None, "{who}");
        assert!(t.core(who).decide(ann, true).is_err(), "only the owner");
    }
    let mut waiting: Vec<_> = t
        .core("owner")
        .reviews()
        .iter()
        .map(|p| (p.by, p.target, p.remove))
        .collect();
    waiting.sort();
    let mut want = vec![(ann, bob, true), (bob, ann, false)];
    want.sort();
    assert_eq!(waiting, want);
    t.core("owner").decide(ann, false).unwrap();
    t.core("owner").decide(bob, true).unwrap();
    t.put_out("bob");
    t.agree();
    let s = t.core("ann").state();
    assert_eq!(s.role(&ann), Some(Role::Member));
    assert!(
        !s.is_member(&bob) && !s.is_banned(&bob),
        "removed, not banned"
    );
    assert!(t.core("owner").reviews().is_empty());
}

#[test]
fn whoever_comes_back_second_is_still_heard() {
    let mut t = town(1044, &["ann", "bob"]);
    let (ann, bob) = (t.id("ann"), t.id("bob"));
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    t.cut("bob");
    t.core("bob").ban_member(ann, PLAIN).unwrap();
    // Ann's side is known to everyone long before bob is back.
    t.core("ann").ban_member(bob, PLAIN).unwrap();
    t.steps(200);
    assert!(t.core("owner").state().is_banned(&bob));
    t.c.reconnect("bob");
    t.c.run_until(MAX, |c| {
        c.nodes["owner"].core.reviews().len() == 2 && c.ready("bob")
    })
    .unwrap();
    t.agree();
    assert_eq!(t.core("bob").ended(), None);
    // The owner's word is final: bob's old side doesn't bring it up again.
    t.core("owner").decide(bob, true).unwrap();
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.core("bob").check_again();
    t.steps(300);
    t.agree();
    assert!(t.core("owner").state().is_banned(&bob));
}

#[test]
fn an_appeal_that_changes_nothing_leaves_no_trace() {
    let mut t = town(1045, &["ann", "mo", "bob"]);
    let (ann, mo, bob) = (t.id("ann"), t.id("mo"), t.id("bob"));
    t.cut("mo");
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.core("ann").remove_member(mo, false).unwrap();
    t.steps(100);
    let len = t.c.host.store().len();
    // The higher rank wins, so mo's own ban falls with them.
    t.c.reconnect("mo");
    assert_eq!(t.put_out("mo"), Ended::Removed);
    t.agree();
    assert!(t.core("owner").state().is_member(&bob));
    assert_eq!(t.c.host.store().len(), len, "nothing was kept");
    // A modified app that asks with other people's entries, or a second
    // time, gets nowhere either.
    let to = t.core("mo").server_peer();
    let other = t.core("mo").store().get(&ann).unwrap().bytes().to_vec();
    t.core("mo").check_again();
    for _ in 0..200 {
        let entries = vec![other.clone()];
        let bytes = Control::Appeal { entries }.to_frame();
        t.core("mo").queue_out(Out::Send { to, bytes });
        t.c.step().unwrap();
        assert!(!t.c.host.connected().contains(&mo));
    }
    assert_eq!(t.c.host.store().len(), len);
}

#[test]
fn a_ban_beats_a_return_it_didnt_know_about() {
    let mut t = town(1042, &["mo", "bob", "carl"]);
    let bob = t.id("bob");
    t.cut("mo");
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    // Mo knows of neither.
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.c.reconnect("mo");
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.agree();
    assert!(t.core("carl").state().is_banned(&bob));
}

#[test]
fn a_remove_beats_a_promotion_it_didnt_know_about() {
    let mut t = town(1043, &["ann", "bob", "carl"]);
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner").set_role(carl, Role::Admin).unwrap();
    t.settle();
    t.cut("ann");
    t.core("ann").remove_member(bob, false).unwrap();
    // Someone of the same rank promotes bob meanwhile.
    t.core("carl").set_role(bob, Role::Admin).unwrap();
    t.steps(100);
    t.c.reconnect("ann");
    assert_eq!(t.put_out("bob"), Ended::Removed);
    t.agree();
    assert!(!t.core("carl").state().is_member(&bob));
}

/// Mo knows bob was removed and bans him while cut off; meanwhile the
/// server lets him back in with a new link.
#[test]
fn a_ban_of_someone_removed_beats_a_return_it_didnt_know_about() {
    let mut t = town(1046, &["mo", "bob", "carl"]);
    let (general, bob) = (t.general, t.id("bob"));
    t.core("owner").remove_member(bob, false).unwrap();
    t.put_out("bob");
    t.settle();
    t.cut("mo");
    let new = t.c.invite(None).unwrap();
    t.c.rejoin("bob", &new).unwrap();
    t.steps(200);
    assert!(t.core("carl").state().is_member(&bob));
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.c.reconnect("mo");
    assert_eq!(t.put_out("bob"), Ended::Banned);
    t.agree();
    assert!(t.core("carl").state().is_banned(&bob));
    let after = t.say("carl", general, "after");
    t.hand_over(&after, "carl", "bob");
    assert!(t.core("bob").open_entry(&after).is_none(), "rekeyed");
}

// -------------------------------------------------------------- clean-up

const HOUR: u64 = 60 * 60 * 1000;

fn two_hours_ago() -> u64 {
    now_ms() - 2 * HOUR
}

fn two_days_ago() -> u64 {
    now_ms() - 48 * HOUR
}

fn a_month_ago() -> u64 {
    now_ms() - 30 * 24 * HOUR
}

fn finished(t: &mut Town, who: &str) {
    t.c.run_until(MAX, |c| c.nodes[who].core.clean_ups().is_empty())
        .unwrap();
    t.settle();
}

/// Bob writes at four ages, each with a file, and in a DM; carl writes
/// too. Then mo bans bob; `want` is what is left.
fn window(seed: u64, delete: Option<Window>, want: &[&str]) {
    let mut t = town(seed, &["mo", "bob", "carl"]);
    let (general, bob, mo) = (t.general, t.id("bob"), t.id("mo"));
    type Clock = fn() -> u64;
    let ages: [(&str, Clock); 4] = [
        ("month", a_month_ago),
        ("days", two_days_ago),
        ("hours", two_hours_ago),
        ("now", now_ms),
    ];
    let mut files = Vec::new();
    for (text, clock) in ages {
        t.core("bob").set_clock(clock);
        files.push((text, t.say_with_file("bob", general, text).1));
    }
    t.say("carl", general, "carl");
    let (dm, _) = t.core("bob").open_dm(&[mo]).unwrap();
    t.settle();
    t.say("bob", dm, "in a dm");
    let with = BanWith {
        delete,
        links_off: false,
    };
    t.core("mo").ban_member(bob, with).unwrap();
    finished(&mut t, "mo");
    for who in ["owner", "mo", "carl"] {
        let mut shown = t.texts(who, general);
        assert_eq!(shown.remove(0), "Welcome to pack!");
        assert_eq!(shown, want, "{who}");
    }
    for (text, f) in &files {
        assert_eq!(t.host_has(f), want.contains(text), "{text}");
    }
    assert_eq!(t.texts("mo", dm), ["in a dm"], "never in DMs");
}

#[test]
fn a_ban_leaves_messages_alone_unless_asked() {
    window(1051, None, &["month", "days", "hours", "now", "carl"]);
}

#[test]
fn a_ban_can_delete_the_last_hour() {
    window(
        1052,
        Some(Window::Hour),
        &["month", "days", "hours", "carl"],
    );
}

#[test]
fn a_ban_can_delete_the_last_day() {
    window(1053, Some(Window::Day), &["month", "days", "carl"]);
}

#[test]
fn a_ban_can_delete_the_last_week() {
    window(1054, Some(Window::Week), &["month", "carl"]);
}

#[test]
fn a_ban_can_delete_everything() {
    window(1055, Some(Window::All), &["carl"]);
}

/// Posts `n` short messages at once, as an app that floods would.
fn flood(t: &mut Town, who: &str, n: u64) {
    let general = t.general;
    t.c.wait_can_post(who, &general, MAX).unwrap();
    let core = t.core(who);
    let first = crate::entries::next_seq(
        core.node.store(),
        &core.profile.device.public(),
        core.profile.config.next_seq,
    );
    core.profile.config.next_seq = first + n;
    core.profile.save_config().unwrap();
    for i in 0..n {
        let body = Body::Message(pooch_wire::body::Message {
            text: format!("spam {i}"),
            ..Default::default()
        });
        let (node, profile) = (&mut core.node, &core.profile);
        core.groups
            .post_with_seq(node, profile, general, &body, now_ms(), first + i)
            .unwrap();
    }
    t.c.settle(100_000).unwrap();
}

fn spam_left(c: &MemCommunity, who: &str, general: &LogId) -> usize {
    let v = c.nodes[who].core.view(general).unwrap();
    let spam = v.messages.iter().filter(|m| m.text.starts_with("spam"));
    spam.count()
}

#[test]
fn a_clean_up_interrupted_halfway_goes_on_after_a_restart() {
    let mut t = town(1056, &["mo", "bob", "carl"]);
    let (general, bob) = (t.general, t.id("bob"));
    flood(&mut t, "bob", 120);
    t.core("mo").ban_member(bob, cleaning(Window::All)).unwrap();
    t.c.run_until(MAX, |c| spam_left(c, "mo", &general) < 80)
        .unwrap();
    t.c.restart("mo").unwrap();
    assert_eq!(t.core("mo").clean_ups().len(), 1, "remembered");
    assert!(spam_left(&t.c, "mo", &general) > 0);
    // And once more, this time without a connection.
    t.c.run_until(MAX, |c| spam_left(c, "mo", &general) < 40)
        .unwrap();
    t.cut("mo");
    t.c.restart("mo").unwrap();
    let left = spam_left(&t.c, "mo", &general);
    assert!(left > 0);
    t.steps(100);
    assert_eq!(spam_left(&t.c, "mo", &general), left, "waits");
    t.c.reconnect("mo");
    finished(&mut t, "mo");
    for who in ["owner", "mo", "carl"] {
        assert_eq!(spam_left(&t.c, who, &general), 0, "{who}");
    }
    let all = everything(t.c.host.store());
    let n = all.iter().filter(|e| e.entry().kind == Kind::DELETE);
    let n = n.count();
    assert_eq!(n, 120, "nothing was deleted twice");
    t.c.restart("mo").unwrap();
    assert!(t.core("mo").clean_ups().is_empty(), "done is done");
}

#[test]
fn a_clean_up_stops_when_the_ban_is_lifted() {
    let mut t = town(1057, &["mo", "bob"]);
    let (general, bob) = (t.general, t.id("bob"));
    flood(&mut t, "bob", 60);
    t.core("mo").ban_member(bob, cleaning(Window::All)).unwrap();
    t.c.run_until(MAX, |c| spam_left(c, "mo", &general) < 60)
        .unwrap();
    t.core("mo").unban_member(bob).unwrap();
    finished(&mut t, "mo");
    let left = spam_left(&t.c, "owner", &general);
    assert!(left > 0 && left < 60, "{left}");
}

#[test]
fn five_thousand_messages_are_deleted_without_starving_chat() {
    const N: u64 = 5000;
    let mut t = town(1058, &["mo", "bob", "carl"]);
    let (general, bob) = (t.general, t.id("bob"));
    let start = std::time::Instant::now();
    flood(&mut t, "bob", N);
    println!("flooded in {:?}", start.elapsed());
    t.core("mo").ban_member(bob, cleaning(Window::All)).unwrap();
    t.put_out("bob");
    let start = std::time::Instant::now();
    let mut slowest = std::time::Duration::ZERO;
    let (mut ticks, mut said, mut worst) = (0u32, 0u32, 0u32);
    let mut waiting: Option<(EntryId, u32)> = None;
    while !t.core("mo").clean_ups().is_empty() {
        let s = std::time::Instant::now();
        t.c.step().unwrap();
        slowest = slowest.max(s.elapsed());
        ticks += 1;
        assert!(ticks < 60_000, "never finished");
        // Carl and mo keep talking meanwhile.
        if let Some((id, since)) = waiting {
            if t.core("owner").open_entry(&id).is_some() {
                worst = worst.max(ticks - since);
                waiting = None;
            }
        } else if ticks % 50 == 0 {
            let who = if said % 2 == 0 { "carl" } else { "mo" };
            t.c.wait_can_post(who, &general, MAX).unwrap();
            let id = t.core(who).say(general, &format!("chat {said}")).unwrap();
            said += 1;
            waiting = Some((id, ticks));
        }
    }
    println!(
        "{ticks} ticks in {:?}, the slowest {slowest:?}; {said} messages, the slowest took {worst} ticks",
        start.elapsed()
    );
    t.settle();
    for who in ["owner", "carl"] {
        assert_eq!(spam_left(&t.c, who, &general), 0, "{who}");
    }
    let shown = t.texts("carl", general).len();
    assert_eq!(
        shown,
        said as usize + 1,
        "the chat and the welcome are left"
    );
    assert!(said > 3, "chat was tried");
    assert!(worst <= 40, "a message took {worst} ticks (50 ms each)");
}

// ----------------------------------------------------------------- the log

#[test]
fn the_moderation_log_says_who_did_what_to_whom() {
    let mut t = town(1061, &["ann", "mo", "bob", "carl"]);
    let (general, owner) = (t.general, t.id("owner"));
    let (ann, mo) = (t.id("ann"), t.id("mo"));
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    for text in ["one", "two", "three"] {
        let m = t.say("bob", general, text);
        t.delete("mo", general, m);
    }
    let own = t.say("carl", general, "mine");
    t.delete("carl", general, own);
    t.core("ann").set_role(carl, Role::Mod).unwrap();
    t.settle();
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.put_out("bob");
    t.settle();
    t.core("ann").unban_member(bob).unwrap();
    t.core("ann").remove_member(mo, false).unwrap();
    t.put_out("mo");
    t.settle();
    let log = t.core("ann").moderation_log().unwrap();
    assert!(log.windows(2).all(|w| w[0].ts >= w[1].ts), "newest first");
    let did = |action| What::Action {
        action,
        held: false,
        void: false,
    };
    let role = |from, to| did(ModAction::Role { from, to });
    let deleted = What::Deleted {
        count: 3,
        channel: general,
    };
    let mut want = vec![
        (ann, mo, did(ModAction::Removed)),
        (ann, bob, did(ModAction::Unbanned)),
        (mo, bob, did(ModAction::Banned)),
        (ann, carl, role(Role::Member, Role::Mod)),
        (mo, bob, deleted),
        (owner, mo, role(Role::Member, Role::Mod)),
        (owner, ann, role(Role::Member, Role::Admin)),
    ];
    // The server becoming an admin when the community was made isn't
    // something anyone did to a person.
    let server = t.core("ann").server_identity().unwrap();
    let mut got: Vec<_> = log
        .iter()
        .filter(|l| l.target != server)
        .map(|l| (l.by, l.target, l.what))
        .collect();
    got.sort_by_key(|x| format!("{x:?}"));
    want.sort_by_key(|x| format!("{x:?}"));
    assert_eq!(got, want);
    assert!(t.core("owner").banned().is_empty());
}

#[test]
fn the_banned_list_finds_people_by_name_and_id() {
    let mut t = town(1062, &["mo", "bob"]);
    let (mo, bob) = (t.id("mo"), t.id("bob"));
    t.core("bob").set_profile("Bob Lee", None).unwrap();
    t.settle();
    t.core("mo").ban_member(bob, PLAIN).unwrap();
    t.put_out("bob");
    t.settle();
    let list = t.core("owner").banned();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].who, list[0].by), (bob, Some(mo)));
    let hex = bob.to_hex();
    let handle = format!("member-{}", &hex[..6]);
    for who in ["bob lee", "@Bob Lee", &hex[..6], &handle] {
        assert_eq!(t.core("owner").find_banned(who).unwrap(), bob, "{who}");
    }
    assert!(t.core("owner").find_banned("nobody").is_err());
}

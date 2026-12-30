//! Spike 15 on the in-memory network, with real profiles: what happens to a
//! device once it is removed, and to the person's others. Inside the crate,
//! so that a test can play a modified app.
//!
//! Bob has a laptop ("bob") and a phone ("phone"). Carl is somebody else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_crypto::PublicKey;
use pooch_files::stage::{Options, prepare};
use pooch_transport::{Frame, PeerId, Transport, TransportEvent};
use pooch_wire::body::{Body, DeviceChange, Role};
use pooch_wire::file::{FileId, FileMsg, Part};
use pooch_wire::{EntryId, IdentityId, LogId};

use crate::control::{CH_CONTROL, Control, Ended};
use crate::devices::{OnPurpose, removal_of};
use crate::entries::now_secs;
use crate::error::CoreError;
use crate::files::host::Asker;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::send::Draft;
use crate::{Core, Out};

const MAX: u32 = 4000;
const PLAIN: OnPurpose = OnPurpose {
    this_device: false,
    last_device: false,
};

struct Town {
    dir: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
    link: String,
}

fn town(seed: u64) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::new(dir.path(), "pack", seed).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let link = c.invite(None).unwrap();
    for who in ["bob", "carl"] {
        c.join(who, &link, None).unwrap();
    }
    c.settle(MAX).unwrap();
    c.link_device("phone", "bob").unwrap();
    c.settle(MAX).unwrap();
    for who in ["owner", "bob", "carl", "phone"] {
        c.wait_can_post(who, &general, MAX).unwrap();
    }
    Town {
        dir,
        c,
        general,
        link,
    }
}

fn message(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

impl Town {
    fn core(&mut self, who: &str) -> &mut MemberCore {
        &mut self.c.node(who).unwrap().core
    }

    fn id(&self, who: &str) -> IdentityId {
        self.c.identity(who).unwrap()
    }

    fn key(&self, who: &str) -> PublicKey {
        self.c.nodes[who].core.profile().device.public()
    }

    fn peer(&self, who: &str) -> PeerId {
        self.c.nodes[who].net.local_peer()
    }

    fn settle(&mut self) {
        self.c.settle(MAX).unwrap();
    }

    /// For when somebody is cut off, so that nothing settles.
    fn steps(&mut self, n: u32) {
        for _ in 0..n {
            self.c.step().unwrap();
        }
    }

    fn say(&mut self, who: &str, text: &str) -> EntryId {
        let general = self.general;
        self.c.wait_can_post(who, &general, MAX).unwrap();
        let id = self.core(who).say(general, text).unwrap();
        self.settle();
        id
    }

    fn sees(&mut self, who: &str, text: &str) -> bool {
        let general = self.general;
        let view = self.core(who).view(&general);
        view.is_some_and(|v| v.messages.iter().any(|m| m.text == text))
    }

    fn cut(&mut self, who: &str) {
        self.c.cut(who).unwrap();
        self.c
            .run_until(MAX, |c| *c.nodes[who].core.auth() == AuthState::Offline)
            .unwrap();
    }

    /// `by` removes the device at `gone`: the entry the server took.
    fn remove(&mut self, by: &str, gone: &str) -> EntryId {
        let key = self.key(gone);
        self.core(by).remove_device(&key, PLAIN).unwrap();
        for _ in 0..MAX {
            if let Some(e) = removal_of(self.c.host.store(), &key) {
                return e;
            }
            self.c.step().unwrap();
        }
        panic!("{by} couldn't remove {gone}");
    }

    fn put_out(&mut self, who: &str) -> Ended {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.ended().is_some())
            .unwrap();
        self.core(who).ended().unwrap()
    }

    fn online(&mut self, who: &str) -> bool {
        *self.core(who).auth() == AuthState::Ready
    }

    /// The devices the server takes for `who`'s.
    fn devices(&self, who: &str) -> Vec<PublicKey> {
        let all = self.c.host.store().membership().devices_of(&self.id(who));
        all.into_iter().map(|(k, _)| k).collect()
    }

    /// Everything the server holds, handed to `to` past the network.
    fn hand_all(&mut self, to: &str) {
        let s = self.c.host.store();
        let mut all: Vec<Vec<u8>> = Vec::new();
        let entries = s.membership().entries().iter();
        all.extend(entries.map(|e| e.bytes().to_vec()));
        all.extend(s.key_entries().into_iter().map(|e| e.bytes().to_vec()));
        for l in s.content_logs() {
            let ids = s.display_order(&l.id(s.community())).unwrap_or_default();
            all.extend(
                ids.iter()
                    .filter_map(|i| s.get(i))
                    .map(|e| e.bytes().to_vec()),
            );
        }
        for e in all {
            self.core(to).receive_unanchored(&e);
        }
    }

    fn file(&mut self, who: &str) -> FileId {
        let general = self.general;
        let path = self.dir.path().join("to-send.bin");
        std::fs::write(&path, "a file ".repeat(100)).unwrap();
        let core = self.core(who);
        let how = Options::default();
        let ready = prepare(core.files_dir(), &path, "a.bin", core.max_file(), &how).unwrap();
        let id = ready.attachment.id;
        core.queue_with_files(general, message("with a file"), vec![ready])
            .unwrap();
        self.c
            .run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
        self.settle();
        id
    }

    /// The server's answer to a modified app that knows a file's ID.
    fn served(&mut self, who: &str, id: FileId) -> bool {
        let asker = Asker {
            peer: self.peer(who),
            identity: self.id(who),
            device: self.key(who),
        };
        let part = Part::Manifest;
        let get = FileMsg::Get { id, part };
        let a = self.c.host.file_answer(asker, get, now_secs());
        matches!(a.as_slice(), [FileMsg::Data { .. }])
    }
}

fn code(r: Result<(), CoreError>) -> String {
    r.expect_err("refused").code()
}

#[test]
fn a_removed_device_is_disconnected_and_the_persons_others_stay() {
    let mut t = town(1501);
    t.say("carl", "before");
    let file = t.file("carl");
    assert!(t.sees("phone", "before") && t.online("phone"));
    assert!(t.served("phone", file) && t.served("bob", file));
    let peers = (t.peer("bob"), t.peer("phone"));

    t.remove("bob", "phone");
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    assert!(!t.online("phone") && t.online("bob"));
    assert_ne!(peers.0, peers.1);
    let here = t.c.host.connected();
    let bob = t.id("bob");
    assert_eq!(here.iter().filter(|i| **i == bob).count(), 1);
    t.settle();

    // Bob goes on as before; the phone hears nothing of it, and can't get
    // at files.
    let after = t.say("carl", "after");
    t.say("bob", "still me");
    assert!(t.sees("bob", "after") && t.sees("carl", "still me"));
    assert!(!t.core("phone").store().contains(&after));
    assert!(!t.served("phone", file) && t.served("bob", file));

    // It says so, remembers it, and keeps what it had.
    t.c.restart("phone").unwrap();
    t.steps(200);
    let AuthState::Refused { code, message } = t.core("phone").auth().clone() else {
        panic!("it doesn't know");
    };
    assert_eq!(code, "device.removed");
    assert!(message.contains("This device was removed from your account"));
    assert!(t.sees("phone", "before") && !t.sees("phone", "after"));
    let general = t.general;
    let e = t.core("phone").check_post(&general).unwrap_err();
    assert_eq!(e.code(), "device.removed");
}

/// The encryption, not only the server: new keys are made without the
/// removed device.
#[test]
fn a_removed_device_cant_read_later_messages_even_if_handed_them() {
    let mut t = town(1502);
    let old = t.say("carl", "before");
    // Handing it over works while it is a device.
    assert!(t.core("phone").open_entry(&old).is_some());
    t.remove("bob", "phone");
    t.put_out("phone");
    t.settle();
    let after = t.say("carl", "after");
    let mine = t.say("bob", "from my laptop");
    t.hand_all("phone");
    for id in [after, mine] {
        assert!(t.core("phone").store().contains(&id), "handed over");
        assert!(t.core("phone").open_entry(&id).is_none(), "rekeyed");
        assert!(t.core("bob").open_entry(&id).is_some());
        assert!(t.core("owner").open_entry(&id).is_some());
    }
    assert!(t.core("phone").open_entry(&old).is_some(), "the past stays");
}

/// The server has no part in a DM's encryption: somebody in it has to make
/// the new keys, and nobody writes with the old ones until then.
#[test]
fn a_removed_device_cant_read_later_direct_messages() {
    let mut t = town(1510);
    let bob = t.id("bob");
    let (dm, _) = t.core("carl").open_dm(&[bob]).unwrap();
    t.settle();
    for who in ["carl", "bob", "phone"] {
        t.c.wait_can_post(who, &dm, MAX).unwrap();
    }
    let old = t.core("carl").say(dm, "psst").unwrap();
    t.settle();
    assert!(t.core("phone").open_entry(&old).is_some());

    let gone = t.remove("bob", "phone");
    assert!(
        t.core("bob").say(dm, "at once").is_err(),
        "not with keys the phone has"
    );
    t.put_out("phone");
    t.settle();
    assert!(t.core("carl").store().contains(&gone));
    t.c.wait_can_post("carl", &dm, MAX).unwrap();
    let after = t.core("carl").say(dm, "psst again").unwrap();
    t.settle();
    t.hand_all("phone");
    assert!(t.core("phone").store().contains(&after));
    assert!(t.core("phone").open_entry(&after).is_none(), "rekeyed");
    assert!(t.core("bob").open_entry(&after).is_some());
}

/// A modified app that ignores the answer and goes on asking on the same
/// connection.
#[test]
fn nothing_but_the_refusal_reaches_a_removed_device_that_goes_on_asking() {
    let mut t = town(1503);
    // An admin, so that only the removal stands in the way.
    let bob = t.id("bob");
    t.core("owner").set_role(bob, Role::Admin).unwrap();
    t.settle();
    let file = t.file("carl");
    let (phone, server) = (t.peer("phone"), t.core("phone").server_peer());
    // An entry that the server hasn't got yet.
    let device = t.key("phone");
    let gone = Body::DeviceRemove(DeviceChange { device });
    let gone = t.core("bob").sign_and_add(None, &gone).unwrap();
    let entry = t.core("bob").store().get(&gone).unwrap().bytes().to_vec();
    let general = t.general;
    let post = t.core("phone").say(general, "let me stay").unwrap();
    // An answer that waits to go out when the removal comes in stays here.
    t.core("phone").request_invite(3600, None);
    for o in t.core("phone").drain().unwrap() {
        if let Out::Send { bytes, .. } = o {
            let frame = Frame::new(bytes).unwrap();
            let from = phone;
            t.c.host.handle(TransportEvent::Frame { from, frame });
        }
    }
    t.core("phone").fetch_unchecked(file);
    // Something the server does at once, without a question back.
    t.core("phone").request_invite(3600, None);
    let invites = t.c.host.open_invites();
    // From here on nobody but the phone talks to the server, and it never
    // sees what the server says. Its first requests come before the server
    // has sent a thing since the removal.
    t.c.host.store_past_the_door(&entry);
    let (mut told, mut asked, mut hung_up) = (0, 0, false);
    for round in 0..400 {
        let core = t.core("phone");
        core.on_tick();
        let mut outs = core.drain().unwrap();
        if round == 20 {
            let entries = vec![entry.clone()];
            let bytes = Control::Appeal { entries }.to_frame();
            outs.push(Out::Send { to: server, bytes });
        }
        for o in outs {
            if let Out::Send { bytes, .. } = o {
                asked += 1;
                let frame = Frame::new(bytes).unwrap();
                let from = phone;
                t.c.host.handle(TransportEvent::Frame { from, frame });
            }
        }
        t.c.host.on_tick();
        for o in t.c.host.drain().unwrap() {
            match o {
                Out::Send { to, bytes } if to == phone => {
                    assert_eq!(bytes[0], CH_CONTROL, "only an answer");
                    let said = Control::decode(&bytes[1..]).unwrap();
                    let Control::Refused { code, .. } = said else {
                        panic!("{said:?}");
                    };
                    assert_eq!(code, "device.removed");
                    told += 1;
                }
                Out::Disconnect(p) if p == phone => hung_up = true,
                _ => {}
            }
        }
    }
    assert!(asked >= 3, "the test asks: {asked}");
    assert_eq!(told, 1);
    assert!(hung_up);
    assert!(!t.c.host.store().contains(&post), "nor is anything taken");
    assert_eq!(t.c.host.open_invites(), invites, "or done for it");
}

#[test]
fn a_device_removed_while_offline_hears_it_when_it_comes_back() {
    let mut t = town(1504);
    t.cut("phone");
    let general = t.general;
    t.core("phone")
        .queue(general, message("from the train"))
        .unwrap();
    t.remove("bob", "phone");
    t.steps(300);
    assert_eq!(t.core("phone").ended(), None, "offline looks like offline");
    let len = t.c.host.store().len();
    t.c.reconnect("phone");
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    t.settle();
    assert!(!t.sees("carl", "from the train"));
    assert_eq!(t.c.host.store().len(), len, "nothing was taken from it");
    // No loop, and no way in with an invite.
    let new = t.c.invite(None).unwrap();
    let e = t.core("phone").rejoin(&new).unwrap_err().to_string();
    assert!(e.contains("an invite link can't bring it back"), "{e}");
    assert_eq!(t.core("phone").ended(), Some(Ended::DeviceRemoved));
    assert!(!t.devices("bob").contains(&t.key("phone")));
    // A modified app that forgets it was put out: the same, every time.
    for link in [t.link.clone(), new] {
        t.core("phone").profile.config.ended = Some("member.removed".into());
        assert_eq!(code(t.c.rejoin("phone", &link)), "device.removed");
        t.core("phone").profile.config.ended = None;
        t.core("phone").check_again();
        assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    }
    assert!(t.online("bob"));
}

/// A stolen device tries to stay, from end to end. The thief's entries reach the server through
/// somebody else's connection, since the phone gets none.
#[test]
fn on_the_network_the_stolen_phone_stays_out() {
    let mut t = town(1505);
    t.cut("phone");
    let laptop = t.key("bob");
    let helper = pooch_crypto::SigningKey::from_seed([99; 32]).public();
    let add = t.core("phone").add_device(helper).unwrap();
    let change = DeviceChange { device: laptop };
    let back = Body::DeviceRemove(change);
    let back = t.core("phone").sign_and_add(None, &back).unwrap();
    let forged: Vec<Vec<u8>> = [add, back]
        .iter()
        .map(|id| t.core("phone").store().get(id).unwrap().bytes().to_vec())
        .collect();
    t.remove("bob", "phone");
    t.steps(300);
    t.c.reconnect("phone");
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    assert_eq!(t.devices("bob"), [laptop], "they didn't come in this way");

    // The server was there when the phone went, so it doesn't take the
    // removal (spike 17). Before that, this cost Bob his laptop as well.
    let taken = forged.iter().map(|e| t.c.host.take_in(e).is_ok());
    assert_eq!(taken.collect::<Vec<_>>(), [true, false]);
    t.steps(300);
    assert_eq!(t.devices("bob"), [laptop]);
    assert!(t.online("bob"));
    t.core("phone").profile.config.ended = None;
    t.core("phone").check_again();
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    let after = t.say("carl", "after");
    t.hand_all("phone");
    assert!(t.core("phone").open_entry(&after).is_none());
}

/// An agent is somebody of its own: it goes on when one of its owner's
/// devices goes.
#[test]
fn the_persons_agent_goes_on_when_a_device_is_removed() {
    let mut t = town(1506);
    let bob = t.id("bob");
    let link = t.link.clone();
    t.c.join("robo", &link, Some(bob)).unwrap();
    let robo = t.id("robo");
    t.settle();
    // The phone vouches for it, and the laptop has seen that.
    t.core("phone").certify_agent(robo, "Robo").unwrap();
    t.settle();
    t.say("robo", "beep");
    t.remove("bob", "phone");
    t.put_out("phone");
    t.settle();
    assert!(t.online("robo") && !t.core("carl").stopped_with_owner(&robo));
    t.say("robo", "still beeping");
    assert!(t.sees("carl", "still beeping"));
}

#[test]
fn the_list_names_devices_and_removing_refuses_likely_slips() {
    let mut t = town(1507);
    let (laptop, phone) = (t.key("bob"), t.key("phone"));
    t.core("bob").name_device(&phone, "Pixel").unwrap();
    let list = t.core("bob").my_devices();
    let short: Vec<_> = list
        .iter()
        .map(|d| (d.key, d.name.as_deref(), d.this))
        .collect();
    assert_eq!(
        short,
        [(laptop, Some("bob"), true), (phone, Some("Pixel"), false)]
    );
    assert_eq!(list[0].added, None);
    assert_eq!(list[1].added.map(|(by, _)| by), Some(laptop));
    // The phone doesn't know what the laptop is called.
    assert_eq!(t.core("phone").my_devices()[0].name, None);

    let core = t.core("bob");
    for which in ["pixel", " Pixel ", &list[1].id, &list[1].id[7..]] {
        assert_eq!(core.find_device(which).unwrap().key, phone, "{which}");
    }
    let e = core.find_device("tablet").unwrap_err().to_string();
    assert!(e.contains("None of your devices"), "{e}");
    // Five digits are too few, however clear they'd be.
    assert!(core.find_device(&list[1].id[7..12]).is_err());

    let len = core.store().len();
    let e = core.remove_device(&laptop, PLAIN).unwrap_err();
    assert!(e.to_string().contains("using now"), "{e}");
    let strange = PublicKey([7; 32]);
    assert!(core.remove_device(&strange, PLAIN).is_err());
    assert_eq!(core.store().len(), len, "nothing was signed");

    // Two with the same name are never guessed between.
    t.c.link_device("third", "bob").unwrap();
    t.settle();
    let third = t.key("third");
    t.core("bob").name_device(&third, "PIXEL").unwrap();
    let e = t.core("bob").find_device("pixel").unwrap_err().to_string();
    assert!(e.contains("More than one") && e.matches("device-").count() == 2);

    t.remove("bob", "phone");
    t.remove("bob", "third");
    let e = t.core("bob").remove_device(&laptop, PLAIN).unwrap_err();
    assert!(e.to_string().contains("only device"), "{e}");
    let this = OnPurpose {
        this_device: true,
        last_device: false,
    };
    assert!(t.core("bob").remove_device(&laptop, this).is_err());
    t.settle();
    assert_eq!(t.core("bob").my_devices().len(), 1);
}

#[test]
fn a_device_can_remove_itself_on_purpose() {
    let mut t = town(1508);
    let phone = t.key("phone");
    let meant = OnPurpose {
        this_device: true,
        last_device: false,
    };
    t.core("phone").remove_device(&phone, meant).unwrap();
    assert_eq!(t.put_out("phone"), Ended::DeviceRemoved);
    assert_eq!(t.devices("bob"), [t.key("bob")]);
    assert!(t.online("bob"));
}

/// Removing the person's session says so once per device, and a person who
/// was removed isn't told it was their device.
#[test]
fn a_removed_person_hears_that_not_that_a_device_went() {
    let mut t = town(1509);
    let bob = t.id("bob");
    t.core("owner").remove_member(bob, false).unwrap();
    assert_eq!(t.put_out("bob"), Ended::Removed);
    assert_eq!(t.put_out("phone"), Ended::Removed);
}

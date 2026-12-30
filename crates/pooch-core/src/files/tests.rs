//! Files end to end on the in-memory network, with real profiles on disk.
//!
//! These live inside the crate so a test can play a modified app: one that
//! knows every ID and asks the server directly, or posts what the public
//! API refuses.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_files::stage::{Options, Prepared, prepare};
use pooch_log::EntryStatus;
use pooch_transport::Transport;
use pooch_transport_mem::{Faults, SimRng};
use pooch_wire::body::{Ban, Body};
use pooch_wire::file::{Attachment, CHUNK, FileId, FileMsg, Part};
use pooch_wire::{EntryId, LogId};

use super::host::{Asker, IDLE_LIFE, UNUSED_LIFE};
use super::member::Which;
use super::{FileLimits, MB};
use crate::entries::now_ms;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::outbox::{OutboxState, Waiting};
use crate::profile::Settings;
use crate::send::{Draft, Target};

const MAX: u32 = 4000;

struct Town {
    dir: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
}

/// owner, bob and carl, all able to post in #general.
fn town(seed: u64) -> Town {
    town_with(seed, Settings::default())
}

fn town_with(seed: u64, settings: Settings) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let c = MemCommunity::with_settings(dir.path(), "pack", seed, settings).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let mut t = Town { dir, c, general };
    let link = t.c.invite(None).unwrap();
    for who in ["bob", "carl"] {
        t.c.join(who, &link, None).unwrap();
    }
    t.c.settle(MAX).unwrap();
    for who in ["owner", "bob", "carl"] {
        t.c.wait_can_post(who, &general, MAX).unwrap();
    }
    t
}

fn noise(n: usize, seed: u64) -> Vec<u8> {
    let mut rng = SimRng::new(seed);
    let mut out: Vec<u8> = Vec::with_capacity(n + 8);
    while out.len() < n {
        out.extend_from_slice(&rng.next_u64().to_le_bytes());
    }
    out.truncate(n);
    out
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

    fn prepare(&mut self, who: &str, name: &str, b: &[u8]) -> Prepared {
        let path = self.dir.path().join("to-send.bin");
        std::fs::write(&path, b).unwrap();
        let core = self.core(who);
        prepare(
            core.files_dir(),
            &path,
            name,
            core.max_file(),
            &Options::default(),
        )
        .unwrap()
    }

    /// Queues a message with one file per entry of `files`.
    fn queue(&mut self, who: &str, log: LogId, text: &str, files: &[&[u8]]) -> u64 {
        let ready = files
            .iter()
            .enumerate()
            .map(|(i, b)| self.prepare(who, &format!("file-{i}.bin"), b))
            .collect();
        self.core(who)
            .queue_with_files(log, message(text), ready)
            .unwrap()
            .item
    }

    fn flushed(&self, who: &str) -> bool {
        self.c.nodes[who].core.outbox().is_empty()
    }

    fn sent(&mut self, who: &str) {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
        self.c.settle(MAX).unwrap();
    }

    fn send(&mut self, who: &str, log: LogId, text: &str, files: &[&[u8]]) -> EntryId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        self.queue(who, log, text, files);
        self.sent(who);
        self.find(who, log, text).expect("sent")
    }

    fn find(&mut self, who: &str, log: LogId, text: &str) -> Option<EntryId> {
        let v = self.core(who).view(&log)?;
        v.messages.iter().find(|m| m.text == text).map(|m| m.id)
    }

    fn files_of(&mut self, who: &str, id: EntryId) -> Vec<Attachment> {
        match self.core(who).open_entry(&id) {
            Some(Body::Message(m)) => m.files,
            other => panic!("{other:?}"),
        }
    }

    /// Downloads and reads a file as the app would.
    fn open(&mut self, who: &str, id: EntryId, index: usize) -> Result<Vec<u8>, String> {
        self.open_which(who, id, index, Which::File)
    }

    fn open_which(
        &mut self,
        who: &str,
        id: EntryId,
        index: usize,
        which: Which,
    ) -> Result<Vec<u8>, String> {
        let m = Target::Entry(id);
        let f = self
            .core(who)
            .fetch(m, index, which)
            .map_err(|e| e.to_string())?;
        self.c
            .run_until(MAX, |c| {
                let t = c.nodes[who].core.transfer(&f);
                t.is_some_and(|t| t.complete || t.failed.is_some())
            })
            .map_err(|e| e.to_string())?;
        if let Some(why) = self.core(who).transfer(&f).unwrap().failed {
            return Err(why);
        }
        self.core(who)
            .open_file(m, index, which)
            .map_err(|e| e.to_string())
            .map(|mut r| r.read_all(u64::MAX).unwrap())
    }

    fn asker(&self, who: &str) -> Asker {
        let n = &self.c.nodes[who];
        Asker {
            peer: n.net.local_peer(),
            identity: n.core.identity(),
            device: n.core.profile().device.public(),
        }
    }

    /// What a modified app gets that knows the ID and asks for every kind
    /// of piece. True only if it gets them all; getting some would be a
    /// bug of its own.
    fn served(&mut self, who: Asker, id: FileId) -> bool {
        self.c.step().unwrap();
        self.served_now(who, id)
    }

    /// [`Town::served`] without a step first, in which the server could
    /// sign a statement that settles a pending message.
    fn served_now(&mut self, who: Asker, id: FileId) -> bool {
        let got: Vec<bool> = [Part::Manifest, Part::Page(0), Part::Chunk(0)]
            .into_iter()
            .map(|part| {
                let a = self
                    .c
                    .host
                    .file_answer(who, FileMsg::Get { id, part }, now_ms() / 1000);
                match a.as_slice() {
                    [FileMsg::Data { .. }] => true,
                    [FileMsg::Refused { code, .. }] => {
                        assert_eq!(code, "file.unavailable", "every no reads the same");
                        false
                    }
                    other => panic!("{other:?}"),
                }
            })
            .collect();
        assert!(got.iter().all(|g| *g == got[0]), "{got:?}");
        got[0]
    }

    /// Asks over the real connection too, from a modified app.
    fn gets_over_the_wire(&mut self, who: &str, id: FileId) -> bool {
        self.core(who).fetch_unchecked(id);
        for _ in 0..200 {
            self.c.step().unwrap();
            let core = &self.c.nodes[who].core;
            if core.file_store().complete(&id) {
                return true;
            }
        }
        false
    }

    /// Uploads a file's pieces from `who`'s store straight to the server.
    fn upload_raw(&mut self, who: &str, id: FileId) -> Vec<FileMsg> {
        let asker = self.asker(who);
        let now = now_ms() / 1000;
        let store = &mut self.c.node(who).unwrap().core.files.store;
        let m = store.manifest(&id).unwrap().clone();
        let parts: Vec<Part> = (0..m.pages.len() as u64)
            .map(Part::Page)
            .chain((0..m.chunk_count()).map(Part::Chunk))
            .collect();
        let puts: Vec<FileMsg> = parts
            .into_iter()
            .map(|part| FileMsg::Put {
                id,
                part,
                bytes: store.get(&id, part).unwrap(),
            })
            .collect();
        let begin = FileMsg::Begin {
            id,
            manifest: m.encode(),
        };
        let mut out = self.c.host.file_answer(asker, begin, now);
        for p in puts {
            self.c.step().unwrap();
            out.extend(self.c.host.file_answer(asker, p, now));
        }
        out
    }

    /// Uploads a file and posts it as an app whose clock says `clock`.
    fn send_dated(
        &mut self,
        who: &str,
        log: LogId,
        b: &[u8],
        clock: fn() -> u64,
    ) -> (EntryId, FileId) {
        let ready = self.prepare(who, "dated.bin", b);
        let id = ready.attachment.id;
        for s in ready.files {
            let store = &mut self.core(who).files.store;
            store.adopt(s, None, 1).unwrap();
        }
        self.upload_raw(who, id);
        assert!(self.host_has(&id));
        self.core(who).set_clock(clock);
        let m = self
            .core(who)
            .post_attachments_unchecked(log, vec![ready.attachment])
            .unwrap();
        self.core(who).set_clock(now_ms);
        self.c.settle(MAX).unwrap();
        (m, id)
    }

    fn host_has(&self, id: &FileId) -> bool {
        self.c.host.file_store().complete(id)
    }

    fn ban(&mut self, who: &str) -> EntryId {
        let target = self.c.identity(who).unwrap();
        let ban = Body::Ban(Ban {
            target,
            reason: None,
        });
        self.core("owner").sign_and_add(None, &ban).unwrap()
    }

    fn delete(&mut self, who: &str, log: LogId, id: EntryId) {
        let target = Target::Entry(id);
        self.core(who).queue(log, Draft::Delete { target }).unwrap();
        self.sent(who);
    }

    fn set_limits(&mut self, max_file: u64, max_total: u64) {
        self.c
            .host
            .set_file_limits(FileLimits {
                max_file,
                max_total,
            })
            .unwrap();
    }

    fn state_of(&mut self, who: &str, item: u64) -> Option<OutboxState> {
        self.core(who).outbox().get(item).map(|i| i.state.clone())
    }
}

/// A PNG big enough to get a preview.
fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let p = image::RgbImage::from_fn(900, 600, |x, y| image::Rgb([x as u8, y as u8, 40]));
    p.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

// --------------------------------------------------------- the good path

#[test]
fn files_arrive_intact_in_a_channel_a_thread_and_a_dm() {
    let mut t = town(901);
    let general = t.general;
    let carl = t.c.identity("carl").unwrap();
    let thread = t.core("owner").open_task(general, "Fix the roof").unwrap();
    let (dm, _) = t.core("bob").open_dm(&[carl]).unwrap();
    t.c.settle(MAX).unwrap();
    for (n, log) in [general, thread, dm].into_iter().enumerate() {
        let (a, b) = (noise(CHUNK * 3 + 5, n as u64), png());
        let text = format!("files {n}");
        let id = t.send("bob", log, &text, &[&a, &b]);
        let files = t.files_of("carl", id);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].size, a.len() as u64);
        assert_eq!(files[1].kind, "image/png");
        assert_eq!(files[1].dims, Some((900, 600)));
        // Nothing comes by itself.
        assert!(t.core("carl").file_store().info(&files[0].id).is_none());
        assert_eq!(t.open("carl", id, 0).unwrap(), a, "log {n}");
        // Nothing hidden to remove, so it is the same picture.
        let got = t.open("carl", id, 1).unwrap();
        assert_eq!(
            image::load_from_memory(&got).unwrap(),
            image::load_from_memory(&b).unwrap()
        );
        let small = t.open_which("carl", id, 1, Which::Preview).unwrap();
        assert!(small.len() < 256 * 1024);
        assert!(image::load_from_memory(&small).unwrap().width() <= 480);
    }
}

#[test]
fn composed_offline_then_sent_with_its_file() {
    let mut t = town(902);
    let general = t.general;
    let b = noise(CHUNK * 4, 1);
    t.c.cut("bob").unwrap();
    t.c.run_until(400, |c| *c.nodes["bob"].core.auth() == AuthState::Offline)
        .unwrap();
    let item = t.queue("bob", general, "from the train", &[&b]);
    t.core("bob").queue(general, message("just text")).unwrap();
    assert_eq!(
        t.core("bob").outbox().waiting(item),
        Some(&Waiting::Offline)
    );
    // The original can go: Pooch has its own (encrypted) copy.
    std::fs::remove_file(t.dir.path().join("to-send.bin")).unwrap();
    t.c.restart("bob").unwrap();
    t.c.reconnect("bob");
    t.sent("bob");
    assert!(t.find("owner", general, "just text").is_some());
    let id = t.find("owner", general, "from the train").unwrap();
    assert_eq!(t.open("owner", id, 0).unwrap(), b);
}

#[test]
fn a_message_shows_only_once_the_server_has_the_whole_file() {
    let mut t = town(903);
    let general = t.general;
    t.c.net.set_bandwidth(Some(40_000));
    let b = noise(CHUNK * 40, 2);
    let item = t.queue("bob", general, "big one", &[&b]);
    // Text sent after it isn't held up by it.
    t.core("bob").queue(general, message("meanwhile")).unwrap();
    let mut meanwhile = None;
    for tick in 0..MAX {
        t.c.step().unwrap();
        let shown = t.find("owner", general, "big one");
        if meanwhile.is_none() && t.find("owner", general, "meanwhile").is_some() {
            meanwhile = Some(tick);
            assert!(shown.is_none());
            assert_eq!(
                t.core("bob").outbox().waiting(item),
                Some(&Waiting::Uploading)
            );
            let p = t.core("bob").upload_progress(item).unwrap();
            assert!(!p.complete && p.done < p.total && p.failed.is_none());
        }
        if let Some(id) = shown {
            let f = t.files_of("owner", id)[0].id;
            assert!(t.host_has(&f), "shown before the server had it");
            assert!(meanwhile.is_some(), "the text waited for the file");
            return;
        }
    }
    panic!("never arrived");
}

// --------------------------------------------------------- who may fetch

#[test]
fn a_non_member_cannot_fetch_even_knowing_every_hash() {
    let mut t = town(911);
    let general = t.general;
    let id = t.send("bob", general, "hi", &[&noise(CHUNK * 2, 3)]);
    let f = t.files_of("bob", id)[0].id;
    let carl = t.asker("carl");
    assert!(t.served(carl, f), "a member can");
    let stranger = pooch_crypto::SigningKey::from_seed([9; 32]).public();
    let bob = t.asker("bob");
    for (what, who) in [
        (
            "an unknown identity",
            Asker {
                identity: pooch_wire::Hash([7; 32]),
                device: stranger,
                ..carl
            },
        ),
        (
            "a member's name on a stranger's device",
            Asker {
                device: stranger,
                peer: pooch_transport::PeerId([1; 32]),
                ..bob
            },
        ),
    ] {
        let peer = pooch_transport::PeerId([what.len() as u8; 32]);
        assert!(!t.served(Asker { peer, ..who }, f), "{what}");
    }
}

#[test]
fn a_removed_member_cannot_fetch_what_was_theirs_to_read() {
    let mut t = town(912);
    let general = t.general;
    let id = t.send("bob", general, "hi", &[&noise(CHUNK * 2, 4)]);
    let f = t.files_of("carl", id)[0].id;
    let carl = t.asker("carl");
    assert!(t.served(carl, f));
    t.ban("carl");
    let who = t.c.identity("carl").unwrap();
    t.c.run_until(MAX, |c| {
        !c.host.store().membership().state().is_member(&who)
    })
    .unwrap();
    assert!(!t.served(carl, f), "nor on a session that is still open");
    assert!(!t.gets_over_the_wire("carl", f));
    // Removing someone doesn't take back what they posted.
    let bob = t.asker("bob");
    assert!(t.served(bob, f));
}

#[test]
fn a_member_outside_a_restricted_channel_cannot_fetch_its_files() {
    let mut t = town(913);
    let bob = t.c.identity("bob").unwrap();
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.core("owner")
        .set_channel_members(ops, &[bob], &[])
        .unwrap();
    t.c.settle(MAX).unwrap();
    let id = t.send("owner", ops, "plans", &[&noise(CHUNK, 5)]);
    let f = t.files_of("bob", id)[0].id;
    let (b, carl) = (t.asker("bob"), t.asker("carl"));
    assert!(t.served(b, f));
    assert!(!t.served(carl, f));
    assert!(!t.gets_over_the_wire("carl", f));
    // Quoting the ID in a channel carl can read doesn't open it either:
    // only the uploader's own messages count.
    let quoted = t.files_of("bob", id);
    let general = t.general;
    t.core("carl")
        .post_attachments_unchecked(general, quoted)
        .unwrap();
    t.c.settle(MAX).unwrap();
    assert!(!t.served(carl, f));
    // Bob leaves the channel: the same answer as carl from then on.
    t.core("owner")
        .set_channel_members(ops, &[], &[bob])
        .unwrap();
    t.c.settle(MAX).unwrap();
    assert!(!t.served(b, f));
}

#[test]
fn someone_outside_a_dm_cannot_fetch_its_files() {
    let mut t = town(914);
    let carl = t.c.identity("carl").unwrap();
    let (dm, _) = t.core("bob").open_dm(&[carl]).unwrap();
    t.c.settle(MAX).unwrap();
    let id = t.send("bob", dm, "just us", &[&noise(CHUNK, 6)]);
    let f = t.files_of("carl", id)[0].id;
    let (c, owner) = (t.asker("carl"), t.asker("owner"));
    assert!(t.served(c, f));
    assert!(!t.served(owner, f), "not even the community's owner");
    assert!(!t.gets_over_the_wire("owner", f));
}

#[test]
fn an_agent_needs_both_permissions_to_fetch() {
    let mut t = town(915);
    let general = t.general;
    // Bob's agent, so that owner and admins are different people.
    let bob = t.c.identity("bob").unwrap();
    let link = t.c.invite(None).unwrap();
    t.c.join("helper", &link, Some(bob)).unwrap();
    let helper = t.c.identity("helper").unwrap();
    t.core("bob").certify_agent(helper, "helper").unwrap();
    t.c.settle(MAX).unwrap();
    t.c.wait_can_post("helper", &general, MAX).unwrap();
    let id = t.send("owner", general, "read this", &[&noise(CHUNK, 7)]);
    let f = t.files_of("helper", id)[0].id;
    let agent = t.asker("helper");
    let check = |t: &mut Town, want: bool, when: &str| {
        t.c.settle(MAX).unwrap();
        assert_eq!(t.served(agent, f), want, "{when}");
        let app = t.core("helper").attachment(Target::Entry(id), 0);
        assert_eq!(app.is_ok(), want, "{when}: {app:?}");
    };
    check(&mut t, false, "nobody allowed it");
    assert!(!t.gets_over_the_wire("helper", f));
    let now = t.core("bob").set_agent_attachments(helper, true).unwrap();
    assert!(now.owner && !now.admins && !now.allowed());
    check(&mut t, false, "only its owner allowed it");
    let now = t.core("owner").set_agent_attachments(helper, true).unwrap();
    assert!(now.allowed() || !now.owner, "{now:?}");
    check(&mut t, true, "both allowed it");
    t.core("bob").set_agent_attachments(helper, false).unwrap();
    check(&mut t, false, "its owner took it back");
    let e = t
        .core("carl")
        .set_agent_attachments(helper, true)
        .unwrap_err();
    assert_eq!(e.code(), "auth.not_allowed");
    // Agents can't send files, and the server doesn't take them.
    let ready = t.prepare("helper", "a.txt", b"beep");
    let e = t
        .core("helper")
        .queue_with_files(general, message("x"), vec![ready])
        .unwrap_err();
    assert_eq!(e.to_string(), "Agents can't send files yet.");
}

#[test]
fn a_member_who_joined_with_history_off_cannot_open_older_files() {
    let mut t = town_with(
        916,
        Settings {
            history: "from_join".into(),
            ..Settings::default()
        },
    );
    let general = t.general;
    let old = t.send("bob", general, "before", &[&noise(CHUNK, 8)]);
    let old = t.files_of("bob", old)[0].id;
    let link = t.c.invite(None).unwrap();
    t.c.join("dave", &link, None).unwrap();
    t.c.settle(MAX).unwrap();
    t.c.wait_can_post("dave", &general, MAX).unwrap();
    let new = t.send("bob", general, "after", &[&noise(CHUNK, 9)]);
    let f = t.files_of("dave", new)[0].id;
    let (dave, carl) = (t.asker("dave"), t.asker("carl"));
    assert!(t.served(dave, f), "what came after");
    assert!(!t.served(dave, old), "what came before");
    assert!(!t.gets_over_the_wire("dave", old));
    assert!(t.served(carl, old), "carl was there");
}

#[test]
fn with_history_on_a_new_member_opens_older_files() {
    let mut t = town(917);
    let general = t.general;
    let b = noise(CHUNK, 10);
    let id = t.send("bob", general, "before", &[&b]);
    let link = t.c.invite(None).unwrap();
    t.c.join("dave", &link, None).unwrap();
    t.c.settle(MAX).unwrap();
    t.c.run_until(MAX, |c| {
        let v = c.nodes["dave"].core.view(&general);
        v.is_some_and(|v| v.messages.iter().any(|m| m.id == id))
    })
    .unwrap();
    assert_eq!(t.open("dave", id, 0).unwrap(), b);
}

const DAY: u64 = 86_400_000;

#[test]
fn with_last_n_days_a_new_member_opens_files_from_inside_the_window_only() {
    let mut t = town_with(
        918,
        Settings {
            history: "last_days:7".into(),
            ..Settings::default()
        },
    );
    let general = t.general;
    let (_, before) = t.send_dated("bob", general, &noise(CHUNK, 20), || now_ms() - 30 * DAY);
    let b = noise(CHUNK, 21);
    let (inside_id, inside) = t.send_dated("bob", general, &b, || now_ms() - 3 * DAY);
    let link = t.c.invite(None).unwrap();
    t.c.join("dave", &link, None).unwrap();
    t.c.settle(MAX).unwrap();
    t.c.wait_can_post("dave", &general, MAX).unwrap();
    let (dave, carl) = (t.asker("dave"), t.asker("carl"));
    assert!(t.served(dave, inside), "inside the window");
    assert!(!t.served(dave, before), "before the window");
    assert!(!t.gets_over_the_wire("dave", before));
    assert!(t.served(carl, before), "carl was there");
    // And dave's own app can open the one from inside it.
    t.c.run_until(MAX, |c| {
        let v = c.nodes["dave"].core.view(&general);
        v.is_some_and(|v| v.messages.iter().any(|m| m.id == inside_id))
    })
    .unwrap();
    assert_eq!(t.open("dave", inside_id, 0).unwrap(), b);
}

#[test]
fn with_last_n_days_the_window_counts_from_being_let_into_the_channel() {
    // Carl has been in the community all along, but not in #ops. What
    // counts is when he was let in there, not when he joined.
    let mut t = town_with(
        919,
        Settings {
            history: "last_days:7".into(),
            ..Settings::default()
        },
    );
    let (bob, carl) = (t.c.identity("bob").unwrap(), t.c.identity("carl").unwrap());
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.core("owner")
        .set_channel_members(ops, &[bob], &[])
        .unwrap();
    t.c.settle(MAX).unwrap();
    t.c.wait_can_post("owner", &ops, MAX).unwrap();
    let (_, before) = t.send_dated("owner", ops, &noise(CHUNK, 22), now_ms);
    let (_, inside) = t.send_dated("owner", ops, &noise(CHUNK, 23), || now_ms() + 27 * DAY);
    // Thirty days on, carl is let in.
    t.core("owner").set_clock(|| now_ms() + 30 * DAY);
    t.core("owner")
        .set_channel_members(ops, &[carl], &[])
        .unwrap();
    t.core("owner").set_clock(now_ms);
    t.c.settle(MAX).unwrap();
    let (b, carl) = (t.asker("bob"), t.asker("carl"));
    assert!(t.served(carl, inside), "inside the window");
    assert!(!t.served(carl, before), "before the window");
    assert!(!t.gets_over_the_wire("carl", before));
    assert!(t.served(b, before), "bob was there");
}

#[test]
fn files_from_while_a_channel_was_restricted_stay_closed_when_it_opens_again() {
    let mut t = town_with(
        920,
        Settings {
            history: "from_join".into(),
            ..Settings::default()
        },
    );
    let carl = t.c.identity("carl").unwrap();
    let plans = t.core("owner").create_channel("plans", false).unwrap();
    t.c.settle(MAX).unwrap();
    let id = t.send("owner", plans, "before", &[&noise(CHUNK, 24)]);
    let before = t.files_of("bob", id)[0].id;
    // Restricted to the owner and carl: bob is shut out.
    t.core("owner")
        .set_restricted(plans, Some(vec![carl]))
        .unwrap();
    t.c.settle(MAX).unwrap();
    let b = noise(CHUNK, 25);
    let secret_id = t.send("owner", plans, "secret", &[&b]);
    let secret = t.files_of("carl", secret_id)[0].id;
    let (bob, carl) = (t.asker("bob"), t.asker("carl"));
    assert!(!t.served(bob, secret), "while it is restricted");
    assert!(!t.served(bob, before), "nor older ones, while he is out");
    // Open again: bob is back, like someone joining it now.
    t.core("owner").set_restricted(plans, None).unwrap();
    t.c.settle(MAX).unwrap();
    t.c.wait_can_post("bob", &plans, MAX).unwrap();
    let id = t.send("owner", plans, "after", &[&noise(CHUNK, 26)]);
    let after = t.files_of("bob", id)[0].id;
    assert!(!t.served(bob, secret), "from while it was restricted");
    assert!(!t.gets_over_the_wire("bob", secret));
    assert!(t.served(bob, after), "what came after");
    assert!(t.served(bob, before), "what he could read when it was sent");
    // Carl was in it all along.
    assert!(t.served(carl, secret));
    assert_eq!(t.open("carl", secret_id, 0).unwrap(), b);
}

// ----------------------------------------------- pending and rejected

#[test]
fn files_of_pending_messages_are_not_opened() {
    let mut t = town(921);
    let general = t.general;
    let b = noise(CHUNK, 11);
    // The owner removes bob while offline, not knowing of bob's message.
    t.c.cut("owner").unwrap();
    let id = {
        t.queue("bob", general, "last words", &[&b]);
        t.c.run_until(MAX, |c| c.nodes["bob"].core.outbox().is_empty())
            .unwrap();
        t.find("bob", general, "last words").unwrap()
    };
    t.ban("bob");
    // The message arrives without a server's word on when it came.
    let entry = t.c.host.store().get(&id).unwrap().bytes().to_vec();
    t.core("owner").receive_unanchored(&entry);
    let v = t.core("owner").view(&general).unwrap();
    assert!(v.messages.iter().any(|m| m.id == id && m.pending));
    let e = t
        .core("owner")
        .fetch(Target::Entry(id), 0, Which::File)
        .unwrap_err();
    assert!(e.to_string().contains("still checking"), "{e}");
    // The server says it came before the removal: it opens.
    t.c.reconnect("owner");
    t.c.run_until(MAX, |c| {
        let v = c.nodes["owner"].core.view(&general).unwrap();
        v.messages.iter().any(|m| m.id == id && !m.pending)
    })
    .unwrap();
    assert_eq!(t.open("owner", id, 0).unwrap(), b);
}

#[test]
fn the_server_serves_files_of_pending_messages_only_once_accepted() {
    let mut t = town(923);
    let general = t.general;
    let m = t.send("bob", general, "just in time", &[&noise(CHUNK, 14)]);
    let id = t.files_of("carl", m)[0].id;
    // The server has said it holds the message.
    t.c.run_until(MAX, |c| {
        let last = c.host.node().last_statement();
        last.is_some_and(|s| s.heads_of(&general).contains(&m))
    })
    .unwrap();
    // Bob's removal reaches it. Until its next statement, nothing says
    // which of the two came first.
    let ban = t.ban("bob");
    let ban = t.core("owner").store().get(&ban).unwrap().bytes().to_vec();
    t.c.host.store_past_the_door(&ban);
    let status = |t: &Town| t.c.host.store().status(&m).unwrap();
    assert_eq!(status(&t), EntryStatus::Pending);
    // Carl may read the channel, and his app knows every ID.
    let carl = t.asker("carl");
    assert!(!t.served_now(carl, id), "while it is pending");
    assert_eq!(status(&t), EntryStatus::Pending, "it still was");
    // The next statement puts the message first.
    t.c.run_until(MAX, |c| c.host.store().status(&m).unwrap().is_accepted())
        .unwrap();
    assert!(t.served(carl, id), "once it is accepted");
    assert!(t.gets_over_the_wire("carl", id));
}

#[test]
fn files_of_rejected_messages_are_neither_served_nor_kept() {
    let mut t = town(922);
    let general = t.general;
    // Bob uploads, is removed, and only then posts, claiming not to know.
    let ready = t.prepare("bob", "late.bin", &noise(CHUNK, 12));
    let attachment = ready.attachment.clone();
    let id = attachment.id;
    for s in ready.files {
        let store = &mut t.core("bob").files.store;
        store.adopt(s, None, 1).unwrap();
    }
    t.upload_raw("bob", id);
    assert!(t.host_has(&id));
    t.c.cut("bob").unwrap();
    t.ban("bob");
    let bob = t.c.identity("bob").unwrap();
    t.c.run_until(MAX, |c| {
        !c.host.store().membership().state().is_member(&bob)
    })
    .unwrap();
    let m = t
        .core("bob")
        .post_attachments_unchecked(general, vec![attachment])
        .unwrap();
    let entry = t.core("bob").store().get(&m).unwrap().bytes().to_vec();
    t.c.go_offline("bob").unwrap();
    t.c.host.store_past_the_door(&entry);
    let carl = t.asker("carl");
    t.c.settle(MAX).unwrap();
    assert!(!t.c.host.store().status(&m).unwrap().is_accepted());
    assert!(!t.served(carl, id), "once it is rejected");
    t.c.host.sweep_files(now_ms() / 1000 + IDLE_LIFE + 1);
    assert!(!t.host_has(&id), "cleaned up like any unused upload");
}

// ------------------------------------- kept on this device (spike 11)

const HOUR: u64 = 3_600_000;

/// Carl opens the first file of each message, an hour apart, the first
/// one now.
fn open_hourly(t: &mut Town, ids: &[EntryId]) {
    let clocks: [fn() -> u64; 4] = [
        now_ms,
        || now_ms() + HOUR,
        || now_ms() + 2 * HOUR,
        || now_ms() + 3 * HOUR,
    ];
    for (id, clock) in ids.iter().zip(clocks) {
        t.core("carl").set_clock(clock);
        t.open("carl", *id, 0).unwrap();
        t.core("carl")
            .file_opened(Target::Entry(*id), 0, Which::File);
    }
}

fn has(t: &mut Town, who: &str, ids: &[EntryId]) -> Vec<bool> {
    ids.iter()
        .map(|id| {
            let f = t.files_of("owner", *id)[0].id;
            t.core(who).file_store().complete(&f)
        })
        .collect()
}

/// A limit below what the public API takes, to test with small files.
fn keep(t: &mut Town, who: &str, bytes: u64) {
    let core = t.core(who);
    core.profile.config.keep_files = Some(bytes);
    core.trim_files();
}

#[test]
fn over_the_limit_the_files_not_opened_for_longest_go_first() {
    let mut t = town(930);
    let general = t.general;
    let ids: Vec<EntryId> = (0..4u8)
        .map(|i| {
            let b = noise(CHUNK, 40 + u64::from(i));
            t.send("bob", general, &format!("f{i}"), &[&b])
        })
        .collect();
    open_hourly(&mut t, &ids);
    // The oldest is opened again: now it is the newest.
    t.core("carl").set_clock(|| now_ms() + 4 * HOUR);
    t.core("carl")
        .file_opened(Target::Entry(ids[0]), 0, Which::File);
    t.core("carl").set_clock(|| now_ms() + 5 * HOUR);
    let one = t.core("carl").kept_used() / 4;
    keep(&mut t, "carl", 4 * one);
    assert_eq!(has(&mut t, "carl", &ids), [true; 4], "just enough room");
    keep(&mut t, "carl", 3 * one);
    assert_eq!(has(&mut t, "carl", &ids), [true, false, true, true]);
    keep(&mut t, "carl", one);
    assert_eq!(has(&mut t, "carl", &ids), [true, false, false, false]);
    assert!(t.core("carl").kept_used() <= one);
    // It comes back when someone wants it, and the server never lost it.
    for id in &ids {
        let f = t.files_of("carl", *id)[0].id;
        assert!(t.host_has(&f));
        assert!(t.core("carl").file_wanted(&f));
    }
    assert!(t.open("carl", ids[2], 0).is_ok());
}

#[test]
fn the_order_files_were_opened_in_survives_a_restart() {
    let mut t = town(931);
    let general = t.general;
    let a = t.send("bob", general, "a", &[&noise(CHUNK, 50)]);
    let b = t.send("bob", general, "b", &[&noise(CHUNK, 51)]);
    open_hourly(&mut t, &[a, b]);
    t.core("carl").set_clock(|| now_ms() + 3 * HOUR);
    t.core("carl").file_opened(Target::Entry(a), 0, Which::File);
    // Written down within a few seconds.
    for _ in 0..200 {
        t.c.step().unwrap();
    }
    t.c.restart("carl").unwrap();
    t.core("carl").set_clock(|| now_ms() + 5 * HOUR);
    let one = t.core("carl").kept_used() / 2;
    keep(&mut t, "carl", one);
    assert_eq!(has(&mut t, "carl", &[a, b]), [true, false]);
}

#[test]
fn a_file_just_used_stays_until_the_limit_is_looked_at_later() {
    let mut t = town(932);
    let general = t.general;
    let a = t.send("bob", general, "a", &[&noise(CHUNK, 52)]);
    t.open("carl", a, 0).unwrap();
    keep(&mut t, "carl", 1);
    assert_eq!(has(&mut t, "carl", &[a]), [true], "about to be looked at");
    // A while later it goes by itself.
    t.core("carl").set_clock(|| now_ms() + HOUR);
    for _ in 0..200 {
        t.c.step().unwrap();
    }
    assert_eq!(has(&mut t, "carl", &[a]), [false]);
}

#[test]
fn files_being_sent_downloaded_or_read_are_never_removed() {
    let mut t = town(933);
    let general = t.general;
    let shown = t.send("bob", general, "shown", &[&noise(CHUNK, 53)]);
    let coming = t.send("bob", general, "coming", &[&noise(8 * CHUNK, 54)]);
    t.open("carl", shown, 0).unwrap();
    let coming_file = t.files_of("carl", coming)[0].id;
    t.core("carl")
        .fetch(Target::Entry(coming), 0, Which::File)
        .unwrap();
    t.c.run_until(MAX, |c| {
        let i = c.nodes["carl"].core.file_store().info(&coming_file);
        i.is_some_and(|i| !i.complete)
    })
    .unwrap();
    t.c.cut("carl").unwrap();
    let item = t.queue("carl", general, "mine", &[&noise(CHUNK, 55)]);
    let mine = match &t.core("carl").outbox().get(item).unwrap().body {
        Body::Message(m) => m.files[0].id,
        other => panic!("{other:?}"),
    };
    let reader = t
        .core("carl")
        .open_file(Target::Entry(shown), 0, Which::File)
        .unwrap();
    let shown_file = t.files_of("carl", shown)[0].id;
    t.core("carl").set_clock(|| now_ms() + HOUR);
    // Neither the limit nor the button.
    keep(&mut t, "carl", 1);
    t.core("carl").clear_files();
    let store = t.core("carl").file_store();
    for (id, why) in [
        (mine, "being sent"),
        (coming_file, "being downloaded"),
        (shown_file, "being read"),
    ] {
        assert!(store.info(&id).is_some(), "{why}");
    }
    // Read to the end: now it may go.
    drop(reader);
    t.core("carl").clear_files();
    assert!(t.core("carl").file_store().info(&shown_file).is_none());
    // What was being sent arrives, and then may go too.
    t.core("carl").set_clock(now_ms);
    t.c.reconnect("carl");
    t.sent("carl");
    assert!(t.host_has(&mine));
    t.c.run_until(MAX, |c| !c.nodes["carl"].core.transferring())
        .unwrap();
    t.core("carl").clear_files();
    assert_eq!(t.core("carl").kept_used(), 0);
}

#[test]
fn clearing_never_touches_the_servers_files_even_on_the_same_computer() {
    let mut t = town(934);
    let general = t.general;
    // The owner runs the server too: both folders are on this computer.
    let b = noise(2 * CHUNK, 56);
    let id = t.send("owner", general, "from the host", &[&b]);
    let f = t.files_of("owner", id)[0].id;
    let (mine, servers) = (
        t.core("owner").files_dir().to_path_buf(),
        t.c.host.file_store().dir().to_path_buf(),
    );
    assert!(!mine.starts_with(&servers) && !servers.starts_with(&mine));
    let used = t.c.host.file_store().used();
    assert!(t.core("owner").clear_files() > 0);
    t.core("owner").set_clock(|| now_ms() + HOUR);
    keep(&mut t, "owner", 1);
    t.core("owner").set_clock(now_ms);
    assert_eq!(t.core("owner").kept_used(), 0);
    assert!(!mine.join(f.to_hex()).exists());
    assert!(servers.join(f.to_hex()).join("data").exists());
    assert_eq!(t.c.host.file_store().used(), used);
    // Everyone can still open it, the owner by downloading it.
    assert_eq!(t.open("carl", id, 0).unwrap(), b);
    assert_eq!(t.open("owner", id, 0).unwrap(), b);
}

#[test]
fn the_limit_is_two_gigabytes_unless_chosen_and_is_remembered() {
    let mut t = town(935);
    let core = t.core("carl");
    assert_eq!(core.kept_limit(), 2048 * MB);
    assert!(core.set_kept_limit(MB).is_err());
    core.set_kept_limit(500 * MB).unwrap();
    t.c.restart("carl").unwrap();
    assert_eq!(t.core("carl").kept_limit(), 500 * MB);
    assert_eq!(t.core("bob").kept_limit(), 2048 * MB);
}

// -------------------------------------------------------------- limits

#[test]
fn the_per_file_limit_is_kept_by_the_app_and_by_the_server() {
    let mut t = town(931);
    let general = t.general;
    let limit = MB;
    t.set_limits(limit, 100 * MB);
    t.c.run_until(200, |c| c.nodes["bob"].core.max_file() == limit)
        .unwrap();
    let id = t.send("bob", general, "exactly", &[&noise(limit as usize, 13)]);
    assert_eq!(t.open("carl", id, 0).unwrap().len(), limit as usize);
    // One byte more: the app refuses before encrypting anything.
    let over = noise(limit as usize + 1, 14);
    let path = t.dir.path().join("over.bin");
    std::fs::write(&path, &over).unwrap();
    let core = t.core("bob");
    let e = prepare(
        core.files_dir(),
        &path,
        "over.bin",
        core.max_file(),
        &Options::default(),
    )
    .unwrap_err();
    assert!(e.to_string().contains("1 MB"), "{e}");
    // A modified app that sends it anyway: the server refuses.
    let core = t.core("bob");
    let ready = prepare(
        core.files_dir(),
        &path,
        "over.bin",
        u64::MAX,
        &Options::default(),
    )
    .unwrap();
    let f = ready.attachment.id;
    let item = t
        .core("bob")
        .queue_with_files(general, message("over"), vec![ready])
        .unwrap()
        .item;
    t.c.run_until(MAX, |c| {
        let i = c.nodes["bob"].core.outbox().get(item).unwrap();
        matches!(i.state, OutboxState::NotSent(_))
    })
    .unwrap();
    let Some(OutboxState::NotSent(why)) = t.state_of("bob", item) else {
        unreachable!()
    };
    assert_eq!(
        why,
        "That file is too big. This community takes files up to 1 MB."
    );
    assert!(t.c.host.file_store().info(&f).is_none());
    assert!(t.find("carl", general, "over").is_none());
    // The host raises the limit: a retry goes through.
    t.set_limits(2 * MB, 100 * MB);
    t.core("bob").retry(item).unwrap();
    t.sent("bob");
    let id = t.find("carl", general, "over").unwrap();
    assert_eq!(t.open("carl", id, 0).unwrap(), over);
}

#[test]
fn a_message_takes_at_most_ten_files() {
    let mut t = town(932);
    let general = t.general;
    let ready: Vec<Prepared> = (0..11)
        .map(|i| t.prepare("bob", "f.txt", &[i as u8 + 1; 10]))
        .collect();
    let all: Vec<Attachment> = ready.iter().map(|r| r.attachment.clone()).collect();
    let e = t
        .core("bob")
        .queue_with_files(general, message("many"), ready)
        .unwrap_err();
    assert_eq!(e.to_string(), "A message can have at most 10 files.");
    // A modified app: nobody accepts such a message.
    assert!(
        t.core("bob")
            .post_attachments_unchecked(general, all)
            .is_err()
    );
    let ten: Vec<Vec<u8>> = (0..10).map(|i| vec![i as u8 + 1; 10]).collect();
    let ten: Vec<&[u8]> = ten.iter().map(Vec::as_slice).collect();
    let id = t.send("bob", general, "ten", &ten);
    assert_eq!(t.files_of("carl", id).len(), 10);
    assert_eq!(t.open("carl", id, 9).unwrap(), [10; 10]);
}

#[test]
fn a_full_server_says_so_and_takes_files_again_after_a_delete() {
    let mut t = town(933);
    let general = t.general;
    t.set_limits(MB, 3 * MB);
    let mut first = None;
    for i in 0..2 {
        let id = t.send("bob", general, &format!("f{i}"), &[&noise(MB as usize, i)]);
        first.get_or_insert(id);
    }
    let item = t.queue("carl", general, "one more", &[&noise(MB as usize, 9)]);
    t.c.run_until(MAX, |c| {
        let i = c.nodes["carl"].core.outbox().get(item).unwrap();
        matches!(i.state, OutboxState::NotSent(_))
    })
    .unwrap();
    let Some(OutboxState::NotSent(why)) = t.state_of("carl", item) else {
        unreachable!()
    };
    assert!(
        why.starts_with("This community's file storage is full (3 MB)."),
        "{why}"
    );
    assert!(t.c.host.files_used() <= 3 * MB);
    t.delete("bob", general, first.unwrap());
    t.core("carl").retry(item).unwrap();
    t.sent("carl");
    assert!(t.find("bob", general, "one more").is_some());
}

#[test]
fn uploads_no_message_uses_cant_fill_the_disk_and_are_cleaned_up() {
    let mut t = town(934);
    t.set_limits(MB, 8 * MB);
    // A modified app uploads file after file and never posts.
    let mut taken = Vec::new();
    let mut refused = 0;
    for i in 0..12 {
        let ready = t.prepare("bob", "junk", &noise(MB as usize - 5000, i));
        let id = ready.attachment.id;
        for s in ready.files {
            let store = &mut t.core("bob").files.store;
            store.adopt(s, None, 1).unwrap();
        }
        match t.upload_raw("bob", id).as_slice() {
            [FileMsg::Refused { code, .. }, ..] => {
                assert_eq!(code, "file.wait");
                refused += 1;
            }
            _ => taken.push(id),
        }
    }
    assert!(refused >= 9, "{refused}");
    assert!(
        t.c.host.files_used() <= 2 * MB,
        "at most a quarter for one member's unused files"
    );
    let general = t.general;
    // Carl isn't affected.
    let kept = t.send("carl", general, "still room", &[&noise(MB as usize, 99)]);
    let kept = t.files_of("carl", kept)[0].id;
    let now = now_ms() / 1000;
    t.c.host.sweep_files(now + IDLE_LIFE - 100);
    assert!(taken.iter().all(|f| t.host_has(f)), "not too early");
    t.c.host.sweep_files(now + IDLE_LIFE + 100);
    assert!(taken.iter().all(|f| !t.host_has(f)), "{taken:?}");
    // What a message uses stays, however old.
    t.c.host.sweep_files(now + 100 * UNUSED_LIFE);
    assert!(t.host_has(&kept));
}

#[test]
fn keeping_an_unused_upload_warm_doesnt_keep_it_for_ever() {
    let mut t = town(935);
    let ready = t.prepare("bob", "junk", &noise(CHUNK * 3, 1));
    let id = ready.attachment.id;
    for s in ready.files {
        let store = &mut t.core("bob").files.store;
        store.adopt(s, None, 1).unwrap();
    }
    let m = t.core("bob").files.store.manifest(&id).unwrap().encode();
    let (bob, start) = (t.asker("bob"), now_ms() / 1000);
    let begin = FileMsg::Begin { id, manifest: m };
    for day in 0..7 {
        let now = start + day * IDLE_LIFE;
        t.c.step().unwrap();
        t.c.host.file_answer(bob, begin.clone(), now);
        t.c.host.sweep_files(now + 10);
        assert!(t.c.host.file_store().info(&id).is_some(), "day {day}");
    }
    t.c.host.sweep_files(start + UNUSED_LIFE);
    assert!(t.c.host.file_store().info(&id).is_none());
}

#[test]
fn files_too_big_together_say_so_instead_of_waiting_for_ever() {
    let mut t = town(936);
    let general = t.general;
    t.set_limits(MB, 4 * MB);
    let b = noise(MB as usize - 5000, 1);
    let item = t.queue("bob", general, "both", &[&b, &b]);
    t.c.run_until(MAX, |c| {
        let i = c.nodes["bob"].core.outbox().get(item).unwrap();
        matches!(i.state, OutboxState::NotSent(_))
    })
    .unwrap();
    let Some(OutboxState::NotSent(why)) = t.state_of("bob", item) else {
        unreachable!()
    };
    assert!(why.contains("Send them in separate messages"), "{why}");
}

#[test]
fn cancelling_an_upload_frees_its_space_on_both_sides() {
    let mut t = town(937);
    let general = t.general;
    t.c.net.set_bandwidth(Some(30_000));
    let item = t.queue("bob", general, "never mind", &[&noise(CHUNK * 40, 1)]);
    t.c.run_until(MAX, |c| c.host.files_used() > 0).unwrap();
    for _ in 0..40 {
        t.c.step().unwrap();
    }
    t.core("bob").discard(item).unwrap();
    assert!(t.core("bob").file_store().list().is_empty());
    t.c.run_until(400, |c| c.host.files_used() == 0).unwrap();
    t.c.settle(MAX).unwrap();
    assert!(t.find("carl", general, "never mind").is_none());
}

// -------------------------------------------------------------- resume

/// Runs until `pieces` pieces of `f` are stored by `held`.
fn until_pieces(t: &mut Town, pieces: u64, held: impl Fn(&MemCommunity) -> Option<u64>) {
    t.c.run_until(MAX, |c| held(c).is_some_and(|n| n >= pieces))
        .unwrap();
}

#[test]
fn an_upload_interrupted_at_any_piece_goes_on_from_there() {
    for seed in 0..4 {
        let mut rng = SimRng::new(940 + seed);
        let mut t = town(940 + seed);
        let general = t.general;
        t.c.net.set_bandwidth(Some(60_000));
        let chunks = 30;
        let b = noise(CHUNK * chunks, seed);
        t.queue("bob", general, "resume", &[&b]);
        let f = t.core("bob").file_store().list()[0].id;
        let stop = rng.range(1, chunks as u64 - 1);
        until_pieces(&mut t, stop, |c| {
            c.host.file_store().info(&f).map(|i| i.progress.0)
        });
        let before = t.c.host.file_store().info(&f).unwrap().progress.0;
        match seed % 4 {
            // The connection drops.
            0 => {
                t.c.cut("bob").unwrap();
                for _ in 0..50 {
                    t.c.step().unwrap();
                }
                t.c.reconnect("bob");
            }
            // The app is killed and started again.
            1 => t.c.restart("bob").unwrap(),
            // The server is.
            2 => t.c.restart_host().unwrap(),
            _ => {
                t.c.restart("bob").unwrap();
                t.c.restart_host().unwrap();
            }
        }
        let sent = t.c.net.stats().bytes_sent;
        t.sent("bob");
        let id = t.find("carl", general, "resume").unwrap();
        let resent = t.c.net.stats().bytes_sent - sent;
        if seed % 4 < 2 {
            let left = (chunks as u64 + 1 - before) * CHUNK as u64;
            assert!(
                resent < left + 8 * CHUNK as u64,
                "seed {seed}: {resent} bytes for {left} left"
            );
        }
        assert_eq!(t.open("carl", id, 0).unwrap(), b, "seed {seed}");
    }
}

#[test]
fn a_download_interrupted_at_any_piece_goes_on_from_there() {
    for seed in 0..3 {
        let mut rng = SimRng::new(950 + seed);
        let mut t = town(950 + seed);
        let general = t.general;
        let chunks = 30;
        let b = noise(CHUNK * chunks, seed);
        let id = t.send("bob", general, "resume", &[&b]);
        t.c.net.set_bandwidth(Some(60_000));
        let m = Target::Entry(id);
        let f = t.core("carl").fetch(m, 0, Which::File).unwrap();
        let stop = rng.range(2, chunks as u64 - 1);
        let have = |c: &MemCommunity| {
            let i = c.nodes["carl"].core.file_store().info(&f);
            i.map(|i| i.progress.0)
        };
        until_pieces(&mut t, stop, have);
        match seed {
            0 => {
                t.c.cut("carl").unwrap();
                for _ in 0..50 {
                    t.c.step().unwrap();
                }
                t.c.reconnect("carl");
            }
            1 => {
                // Written down every few seconds; a clean stop and an old
                // enough piece both survive a restart.
                t.core("carl").files.store.flush().unwrap();
                let n = have(&t.c).unwrap();
                t.c.restart("carl").unwrap();
                assert_eq!(have(&t.c), Some(n), "kept across a restart");
            }
            _ => t.core("carl").stop_fetch(&f),
        }
        t.c.settle(MAX).unwrap();
        let before = have(&t.c).unwrap();
        assert!(before >= stop);
        assert_eq!(t.open("carl", id, 0).unwrap(), b, "seed {seed}");
    }
}

// ------------------------------------------------------------ deleting

#[test]
fn deleting_a_message_deletes_its_files_everywhere() {
    let mut t = town(961);
    let general = t.general;
    let id = t.send("bob", general, "oops", &[&png()]);
    t.open("carl", id, 0).unwrap();
    t.open_which("carl", id, 0, Which::Preview).unwrap();
    let a = t.files_of("carl", id).remove(0);
    let ids = [a.id, a.thumb.unwrap().id];
    // An edit in between doesn't lose track of them.
    let edit = Draft::Edit {
        target: Target::Entry(id),
        text: "oops!".into(),
    };
    t.core("bob").queue(general, edit).unwrap();
    t.sent("bob");
    t.c.go_offline("carl").unwrap();
    t.delete("bob", general, id);
    for f in ids {
        assert!(t.c.host.file_store().info(&f).is_none(), "the server");
        assert!(t.core("bob").file_store().info(&f).is_none(), "the sender");
        assert!(
            t.core("carl").file_store().info(&f).is_some(),
            "not before carl's app hears of it"
        );
    }
    t.c.come_back("carl").unwrap();
    assert!(t.core("carl").file_store().complete(&ids[0]));
    t.c.settle(MAX).unwrap();
    for f in ids {
        assert!(t.core("carl").file_store().info(&f).is_none(), "carl");
    }
    let m = Target::Entry(id);
    assert!(t.core("carl").fetch(m, 0, Which::File).is_err());
    let carl = t.asker("carl");
    assert!(!t.served(carl, ids[0]));
}

#[test]
fn a_file_two_messages_use_goes_with_the_last_one() {
    let mut t = town(962);
    let general = t.general;
    let b = noise(CHUNK, 1);
    let first = t.send("bob", general, "one", &[&b]);
    let files = t.files_of("bob", first);
    let f = files[0].id;
    let second = t
        .core("bob")
        .post_attachments_unchecked(general, files)
        .unwrap();
    t.c.settle(MAX).unwrap();
    t.open("carl", first, 0).unwrap();
    t.delete("bob", general, first);
    assert!(t.host_has(&f));
    assert!(t.core("carl").file_store().complete(&f));
    assert_eq!(t.open("owner", second, 0).unwrap(), b);
    t.delete("bob", general, second);
    assert!(!t.host_has(&f));
    for who in ["owner", "bob", "carl"] {
        assert!(t.core(who).file_store().info(&f).is_none(), "{who}");
    }
}

#[test]
fn only_a_deletion_that_counts_deletes_files() {
    let mut t = town(963);
    let general = t.general;
    let id = t.send("bob", general, "mine", &[&noise(CHUNK, 1)]);
    let f = t.files_of("bob", id)[0].id;
    // Carl isn't bob or a moderator. A modified app signs it anyway.
    let body = Body::Delete(pooch_wire::body::Delete { target: id });
    let _ = t.core("carl").sign_and_add(Some(general), &body);
    t.c.settle(MAX).unwrap();
    assert!(t.host_has(&f));
    assert!(t.find("owner", general, "mine").is_some());
    // The owner may.
    t.delete("owner", general, id);
    assert!(!t.host_has(&f));
}

#[test]
fn a_deletion_the_server_missed_while_down_still_frees_the_space() {
    let mut t = town(964);
    let general = t.general;
    let id = t.send("bob", general, "gone", &[&noise(CHUNK, 1)]);
    let f = t.files_of("bob", id)[0].id;
    // The store survives as if the server had stopped between saving the
    // deletion and deleting the file.
    let dir = t.c.host_dir.join("files");
    let copy = t.dir.path().join("copy");
    copy_dir(&dir, &copy);
    t.delete("bob", general, id);
    assert!(!t.host_has(&f));
    copy_dir(&copy, &dir);
    t.c.restart_host().unwrap();
    assert!(t.host_has(&f));
    t.c.step().unwrap();
    assert!(!t.host_has(&f), "the first look around finds it");
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

// --------------------------------------------------------- chat latency

/// Ticks from queueing a text to `to` seeing it, for `n` texts in a row.
fn latencies(t: &mut Town, from: &str, to: &str, tag: &str, n: usize) -> Vec<u32> {
    let general = t.general;
    (0..n)
        .map(|i| {
            let text = format!("{tag} {i}");
            t.core(from).queue(general, message(&text)).unwrap();
            for tick in 0..MAX {
                if t.find(to, general, &text).is_some() {
                    return tick;
                }
                t.c.step().unwrap();
            }
            panic!("{text} never arrived");
        })
        .collect()
}

#[test]
fn chat_stays_quick_while_a_large_file_uploads_and_downloads() {
    // Per 50 ms tick: 1 MB/s (a good home uplink) and 300 kB/s.
    for (rate, allowed, chunks) in [(52_000u64, 8, 800), (15_000, 14, 300)] {
        let mut t = town(971);
        let general = t.general;
        t.c.net.set_bandwidth(Some(rate));
        let quiet = latencies(&mut t, "bob", "owner", "quiet", 10);
        let base = *quiet.iter().max().unwrap();

        let b = noise(CHUNK * chunks, 1);
        t.queue("bob", general, "big", &[&b]);
        // Let the upload find its speed.
        for _ in 0..100 {
            t.c.step().unwrap();
        }
        let up = latencies(&mut t, "bob", "owner", "during upload", 20);
        assert!(!t.flushed("bob"), "{rate}: the upload was still running");
        let worst = *up.iter().max().unwrap();
        assert!(
            worst <= base + allowed,
            "{rate}: {worst} ticks while uploading, {base} without: {up:?}"
        );
        // And the upload does get on with it: over half the link.
        let f = t.core("bob").file_store().list()[0].id;
        let from = t.c.host.file_store().info(&f).unwrap().progress.0;
        for _ in 0..100 {
            t.c.step().unwrap();
        }
        let info = t.c.host.file_store().info(&f).unwrap();
        let speed = (info.progress.0 - from) * CHUNK as u64 / 100;
        assert!(info.complete || speed > rate / 2, "{rate}: {speed}");

        t.c.run_until(20_000, |c| c.nodes["bob"].core.outbox().is_empty())
            .unwrap();
        let id = t.find("bob", general, "big").unwrap();
        t.c.settle(MAX).unwrap();
        t.core("carl")
            .fetch(Target::Entry(id), 0, Which::File)
            .unwrap();
        for _ in 0..100 {
            t.c.step().unwrap();
        }
        let down = latencies(&mut t, "owner", "carl", "during download", 20);
        assert!(!t.core("carl").file_store().complete(&f), "{rate}");
        let worst = *down.iter().max().unwrap();
        assert!(
            worst <= base + allowed,
            "{rate}: {worst} ticks while downloading, {base} without: {down:?}"
        );
    }
}

// ------------------------------------------------------ bad connections

/// A random run of losses, partitions, restarts and crashes, for several
/// files. Every file either arrives intact or its message isn't shown;
/// once things calm down, all of them have arrived.
///
/// Each case runs a whole community with real profiles, so there is one
/// per ten of `PROPTEST_CASES` (at least one; default 4). Replay one with
/// `POOCH_FILES_SEED`.
#[test]
fn files_arrive_intact_or_not_at_all_on_a_bad_network() {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(40)
        .div_ceil(10)
        .max(1);
    let seeds: Vec<u64> = match std::env::var("POOCH_FILES_SEED") {
        Ok(s) => vec![s.parse().unwrap()],
        Err(_) => {
            let mut rng = SimRng::new(0xF11E);
            (0..cases).map(|_| rng.next_u64()).collect()
        }
    };
    // The cases share nothing, so they run side by side, on at most half
    // the cores (other tests run at the same time).
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let workers = (cores / 2).clamp(1, 8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..workers.min(seeds.len()) {
            s.spawn(|| {
                while let Some(seed) =
                    seeds.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    bad_network(*seed);
                }
            });
        }
    });
}

fn bad_network(seed: u64) {
    let mut rng = SimRng::new(seed);
    let mut t = town(seed);
    let general = t.general;
    let people = ["owner", "bob", "carl"];
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let check = |t: &mut Town, files: &[(String, Vec<u8>)], who: &str, must: bool| {
        for (text, b) in files {
            let shown = t.find(who, general, text);
            assert!(shown.is_some() || !must, "seed {seed}: {text} is missing");
            let Some(id) = shown else { continue };
            let a = t.files_of(who, id).remove(0);
            assert!(
                t.host_has(&a.id),
                "seed {seed}: {text} is shown, and the server lacks its file"
            );
            if t.core(who).file_store().complete(&a.id) {
                let m = Target::Entry(id);
                let mut r = t.core(who).open_file(m, 0, Which::File).unwrap();
                assert_eq!(&r.read_all(u64::MAX).unwrap(), b, "seed {seed}: {text}");
            }
        }
    };
    for _ in 0..30 {
        let who = people[rng.index(3)];
        match rng.below(10) {
            0..=2 => {
                let text = format!("f{}", files.len());
                let n = rng.range(1, CHUNK as u64 * 12) as usize;
                let b = noise(n, rng.next_u64());
                t.queue(who, general, &text, &[&b]);
                files.push((text, b));
            }
            3 => {
                if t.c.is_cut(who) {
                    t.c.reconnect(who);
                } else {
                    t.c.cut(who).unwrap();
                }
            }
            4 => t.c.restart(who).unwrap(),
            5 if rng.chance(400) => t.c.restart_host().unwrap(),
            6 => t.c.net.set_faults(Faults {
                drop_per_mille: rng.range(0, 60) as u32,
                dup_per_mille: rng.range(0, 60) as u32,
                min_delay: 1,
                max_delay: rng.range(1, 6),
            }),
            7 => {
                // Open something at random, and maybe not wait for it.
                let shown: Vec<EntryId> = files
                    .iter()
                    .filter_map(|(text, _)| t.find(who, general, text))
                    .collect();
                if !shown.is_empty() {
                    let m = Target::Entry(shown[rng.index(shown.len())]);
                    let _ = t.core(who).fetch(m, 0, Which::File);
                }
            }
            _ => {
                for _ in 0..rng.range(1, 60) {
                    t.c.step().unwrap();
                }
                check(&mut t, &files, who, false);
            }
        }
    }
    t.c.net.set_faults(Faults::NONE);
    for who in people {
        // A sign-in frame lost to the faults isn't sent again by itself:
        // start from a fresh connection.
        t.c.restart(who).unwrap();
        t.c.reconnect(who);
    }
    let calm = t.c.run_until(4 * MAX, |c| {
        people.iter().all(|w| c.nodes[*w].core.outbox().is_empty())
    });
    if let Err(e) = calm {
        for who in people {
            let core = t.core(who);
            let left: Vec<_> = core
                .outbox()
                .items()
                .map(|i| (i.id, &i.state, i.attempt_seq, core.outbox().waiting(i.id)))
                .collect();
            eprintln!(
                "{who}: {:?} synced {} can post {:?} uploads {:?} left {left:?}",
                core.auth(),
                core.synced(),
                core.can_post(&general),
                core.files.upload_states(),
            );
            let node = core.node();
            let server = core.server_peer();
            let latest = node.statements().max_by_key(|s| s.seq);
            let gaps: Vec<_> = latest
                .iter()
                .flat_map(|s| s.logs.iter().flat_map(|l| l.heads.clone()))
                .filter(|h| !node.store().contains(h))
                .collect();
            eprintln!(
                "  heard {} ready {} idle {} missing {} parked {} inflight {} latest {:?} gaps {gaps:?} stats {:?}",
                node.heard_statement_from(&server),
                node.is_ready(&server),
                node.is_idle(),
                node.missing_count(),
                node.parked_count(),
                node.inflight_count(),
                latest.map(|s| s.seq),
                node.stats(),
            );
        }
        let h = t.c.host.node();
        eprintln!(
            "host: idle {} seq {} last {:?} missing {} ready {:?} rejected {:?} stats {:?}",
            h.is_idle(),
            h.statement_seq(),
            h.last_statement().map(|s| s.seq),
            h.missing_count(),
            h.ready_peers().len(),
            h.rejected(),
            h.stats(),
        );
        panic!("seed {seed}: {e}");
    }
    t.c.settle(MAX)
        .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    for who in people {
        check(&mut t, &files, who, true);
        for (text, b) in &files {
            let id = t.find(who, general, text).unwrap();
            let got = t.open(who, id, 0);
            assert_eq!(got.as_ref(), Ok(b), "seed {seed}: {who} opens {text}");
        }
    }
}

// -------------------------------------------------------- hostile files

#[test]
fn a_preview_that_isnt_a_small_file_is_not_downloaded() {
    let mut t = town(981);
    let general = t.general;
    // A modified app names a large file as the preview.
    let big = t.send("bob", general, "big", &[&noise(CHUNK * 20, 1)]);
    let big = t.files_of("bob", big).remove(0);
    let mut a = big.clone();
    a.kind = "image/png".into();
    a.thumb = Some(pooch_wire::file::Thumb {
        key: big.key.clone(),
        id: big.id,
        width: 10,
        height: 10,
    });
    let m = t
        .core("bob")
        .post_attachments_unchecked(general, vec![a])
        .unwrap();
    t.c.settle(MAX).unwrap();
    let e = t.open_which("carl", m, 0, Which::Preview).unwrap_err();
    assert!(e.contains("didn't arrive as it was sent"), "{e}");
    assert!(t.core("carl").file_store().info(&big.id).is_none());
}

#[test]
fn a_file_with_a_false_size_is_not_opened() {
    let mut t = town(982);
    let general = t.general;
    let id = t.send("bob", general, "real", &[&noise(CHUNK * 2, 1)]);
    let mut a = t.files_of("bob", id).remove(0);
    a.size += 1;
    let m = t
        .core("bob")
        .post_attachments_unchecked(general, vec![a])
        .unwrap();
    t.c.settle(MAX).unwrap();
    let e = t.open("carl", m, 0).unwrap_err();
    assert!(e.contains("didn't arrive as it was sent"), "{e}");
}

#[test]
fn a_message_whose_file_was_never_uploaded_says_so() {
    let mut t = town(983);
    let general = t.general;
    let ready = t.prepare("bob", "ghost.bin", &noise(100, 1));
    let m = t
        .core("bob")
        .post_attachments_unchecked(general, vec![ready.attachment])
        .unwrap();
    t.c.settle(MAX).unwrap();
    let e = t.open("carl", m, 0).unwrap_err();
    assert!(e.contains("isn't available"), "{e}");
}

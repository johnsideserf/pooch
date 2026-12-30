//! Junk where people talk: loose ends, floods and any number of threads.
//! The junk in the membership log is in `junk`. Again it is Carl who has
//! the modified app.

use pooch_wire::body::{Message, ThreadOpen};

use super::*;

/// What every test ends with ([`Town::life_goes_on`]), and how long it took.
fn goes_on(t: &mut Town, what: &str) {
    let start = std::time::Instant::now();
    assert_eq!(t.life_goes_on(), Ok(()), "{what}");
    println!("{what}: life goes on, {:?}", start.elapsed());
}

impl Town {
    /// A real message of `who`'s, to make others of. Nobody can open those,
    /// but that they are real is all that anybody else can see.
    pub(super) fn stencil(&mut self, who: &str) -> Entry {
        let general = self.general;
        self.c.wait_can_post(who, &general, MAX).unwrap();
        let id = self.core(who).say(general, "hi").unwrap();
        self.settle();
        self.core(who).store().get(&id).unwrap().entry().clone()
    }

    /// Carl's app has `many` messages that all build on the same old one.
    /// `past`: the server has them already, whoever let them in.
    pub(super) fn scatter(&mut self, many: u64, past: bool) {
        let real = self.stencil("carl");
        let key = self.device_of("carl");
        for n in 0..many {
            let seq = 50_000 + n;
            let e = Entry {
                seq,
                ..real.clone()
            }
            .sign(&key);
            if past {
                self.c.host.store_past_the_door(e.bytes());
            } else {
                self.core("carl").receive_unanchored(e.bytes());
            }
        }
    }

    pub(super) fn on_the_server(&self, who: &str) -> usize {
        let key = self.key(who);
        let s = self.c.host.store();
        let general = s.display_order(&self.general).unwrap();
        let by = |id: &&EntryId| s.get(id).unwrap().entry().device == key;
        general.iter().filter(by).count()
    }
}

/// Before: the server's list of all ends didn't fit one message, nobody got
/// it, and whoever connected afterwards couldn't write.
#[test]
fn j6_loose_ends_in_a_channel_stop_nobody() {
    let mut t = town(3917);
    t.scatter(1000, false);
    t.steps_of(300);
    let ends = t.c.host.store().heads(&t.general).len();
    // What a person's devices may leave, and the first one of each person.
    assert!(ends < pooch_sync::LOOSE_ENDS + 10, "{ends}");
    goes_on(&mut t, "1,000 loose ends");
    assert_eq!(t.c.host.node().rejected().len(), 0, "nor is Carl put out");
}

/// The same with a server that has them all.
#[test]
fn j6_nor_do_any_that_a_server_took() {
    let mut t = town(3918);
    t.scatter(1500, true);
    t.steps_of(300);
    assert!(t.c.host.store().heads(&t.general).len() > 1000);
    goes_on(&mut t, "1,500 loose ends past the door");
}

/// 5,000 messages, one after the other: nothing to refuse.
#[test]
fn j6_five_thousand_messages_stop_nobody() {
    let mut t = town(3930);
    let real = t.stencil("carl");
    let key = t.device_of("carl");
    let general = t.general;
    let mut on = t.core("carl").store().heads(&general);
    let start = std::time::Instant::now();
    for n in 0..5000 {
        let e = Entry {
            seq: 50_000 + n,
            parents: on,
            ..real.clone()
        };
        let e = e.sign(&key);
        on = vec![e.id()];
        t.core("carl").receive_unanchored(e.bytes());
    }
    t.steps_of(300);
    assert!(t.on_the_server("carl") > 5000);
    println!("5,000 messages on the server: {:?}", start.elapsed());
    goes_on(&mut t, "5,000 messages");
}

/// Keys made up for it don't get any in, in whoever's name.
#[test]
fn j6_made_up_devices_write_nothing() {
    let mut t = town(3931);
    let real = t.stencil("carl");
    let (bob, len) = (t.id("bob"), t.c.host.store().len());
    for n in 0..300u64 {
        let mut seed = [7; 32];
        seed[..8].copy_from_slice(&n.to_be_bytes());
        let e = Entry {
            seq: n,
            author: if n % 2 == 0 { bob } else { real.author },
            ..real.clone()
        };
        let e = e.sign(&SigningKey::from_seed(seed));
        t.core("carl").receive_unanchored(e.bytes());
    }
    t.steps_of(200);
    assert_eq!(t.c.host.store().len(), len);
    goes_on(&mut t, "300 made-up devices");
}

/// Honest threads, and enough of them that no list of all fits a message.
#[test]
fn j6_a_thousand_threads_stop_nobody() {
    let mut t = town(3932);
    let general = t.general;
    let start = std::time::Instant::now();
    for n in 0..1000 {
        let who = ["bob", "carl", "owner"][n % 3];
        t.c.wait_can_post(who, &general, MAX).unwrap();
        let core = t.core(who);
        let root = core.say(general, &format!("message {n}")).unwrap();
        let title = format!("Thread {n}");
        let open = Body::ThreadOpen(ThreadOpen { root, title });
        let thread = core.sign_and_add(Some(general), &open).unwrap();
        let text = "a reply".into();
        let reply = Body::Message(Message {
            text,
            ..Message::default()
        });
        core.sign_and_add(Some(thread), &reply).unwrap();
        if n % 20 == 0 {
            t.c.step().unwrap();
        }
    }
    t.c.settle(20_000).unwrap();
    println!("1,000 threads: {:?}", start.elapsed());
    let s = t.c.host.node().last_statement().unwrap();
    assert!(s.logs.len() > 1000);
    assert!(s.encode().len() > 2 * pooch_transport::MAX_FRAME);
    goes_on(&mut t, "1,000 threads");
    // Those that Bob started on the computer he recovered from are the last
    // to show: the server's word that they came before that has to arrive.
    let mut steps = 0;
    while t.core("new").threads(&general).len() < 1000 {
        t.c.step().unwrap();
        steps += 1;
        assert!(steps < 200, "{}", t.core("new").threads(&general).len());
    }
    println!("all threads after {steps} more steps");
}

/// Whoever writes more than anybody can waits, and nothing is lost. The
/// others go on.
#[test]
fn j6_a_person_who_writes_without_end_waits() {
    let mut t = town(3933);
    let mut time = 1_000_000;
    t.c.host.time_is(time);
    let real = t.stencil("carl");
    let key = t.device_of("carl");
    let general = t.general;
    let mut on = t.core("carl").store().heads(&general);
    // As large as messages get, so that it doesn't take 12,500 of them: one
    // device can use up half of what a person may.
    let mut body = pooch_wire::envelope::Sealed::decode(&real.body).unwrap();
    body.ciphertext = vec![7; 25 * 1024];
    let body = body.encode();
    let points = 1 + 25;
    let many = (pooch_sync::WRITE_BURST / 2 / points) as usize + 100;
    for n in 0..many as u64 {
        let e = Entry {
            seq: 50_000 + n,
            parents: on,
            body: body.clone(),
            ..real.clone()
        };
        let e = e.sign(&key);
        on = vec![e.id()];
        t.core("carl").receive_unanchored(e.bytes());
    }
    let general = t.general;
    let last = t.core("carl").say(general, "and that's it").unwrap();
    t.steps_of(400);
    let taken = t.on_the_server("carl");
    assert!(
        (many - 110..many - 90).contains(&taken),
        "{taken} of {many}"
    );
    assert!(
        !t.core("carl").acked(&last),
        "his app still says \"sending\""
    );
    t.writes("bob", "hello").unwrap();
    for _ in 0..200 {
        if t.c.host.store().contains(&last) {
            break;
        }
        time += 100 * pooch_sync::WRITE_EVERY;
        t.c.host.time_is(time);
        t.steps_of(20);
    }
    assert!(t.c.host.store().contains(&last));
    t.owner_reads("and that's it").unwrap();
    assert_eq!(t.c.host.node().rejected().len(), 0);
}

/// An agent that posts a line of a build log every second stays below what
/// comes back.
#[test]
fn j6_a_line_per_second_is_no_flood() {
    let mut t = town(3934);
    let general = t.general;
    let line = "   Compiling pooch-sync v0.1.0 (/home/me/src/pooch/crates/pooch-sync) ".repeat(3);
    let id = t.say("bob", &line);
    let e = t.c.host.store().get(&id).unwrap();
    assert!(e.bytes().len() < 1024, "{} bytes", e.bytes().len());
    assert_eq!(e.entry().log, general);
    // One device gets one of a person's two.
    let per_second = 1000 / crate::net::TICK.as_millis() as u64;
    assert!(
        per_second / (2 * pooch_sync::WRITE_EVERY) >= 1,
        "one point each"
    );
}

/// Bob puts an old backup of his whole folder back. His app gets what it
/// had written since from the server before it writes anything, so nothing
/// of it is cut off.
#[test]
fn j6_a_backup_put_back_can_still_write() {
    let mut t = town(3935);
    let old = tempfile::tempdir().unwrap();
    t.say("bob", "before");
    let dir = t.c.nodes["bob"].dir.clone();
    copy(&dir, old.path());
    for n in 0..5 {
        t.say("bob", &format!("since {n}"));
    }
    // As a new start does, with the old files.
    drop(t.c.take_core("bob").unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
    copy(old.path(), &dir);
    t.c.reopen("bob", &dir).unwrap();
    let general = t.general;
    t.c.wait_can_post("bob", &general, MAX).unwrap();
    let id = t.core("bob").say(general, "after").unwrap();
    t.settle();
    assert!(t.c.host.store().contains(&id));
    assert_eq!(t.c.host.node().rejected().len(), 0);
    assert!(t.sees("owner", "after"), "not only stored");
    t.say("bob", "and again");
    let mine = |h: &&EntryId| {
        let s = t.c.host.store();
        s.get(h).unwrap().entry().device == t.key("bob")
    };
    let ends = t.c.host.store().heads(&general);
    assert_eq!(ends.iter().filter(mine).count(), 1, "one line");
}

/// Copies a profile, but for the file that says it is open.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap();
        let to = to.join(f.file_name());
        if f.file_type().unwrap().is_dir() {
            copy(&f.path(), &to);
        } else if f.file_name() != "lock" {
            std::fs::copy(f.path(), to).unwrap();
        }
    }
}

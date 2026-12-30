//! Threads and tasks end to end (spike 12), on the in-memory network with
//! real profiles on disk. Inside the crate, so that a test can play a
//! modified app: one that signs and sends what the public API refuses.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use pooch_log::EntryStatus;
use pooch_wire::body::{
    AgentCaps, Body, ChannelScope, Message, Role, TaskSet, TaskStatus, ThreadOpen,
};
use pooch_wire::{EntryId, Hash, IdentityId, LogId};

use crate::due::Day;
use crate::error::CoreError;
use crate::group::Kill;
use crate::member::{AuthState, MemberCore};
use crate::memnet::MemCommunity;
use crate::outbox::{OutboxState, Waiting};
use crate::profile::Settings;
use crate::send::{Draft, Target};
use crate::threads::{MAX_TITLE_CHARS, Task, Thread, check_title, safe_title, suggest_title};

const MAX: u32 = 4000;

struct Town {
    _dir: tempfile::TempDir,
    c: MemCommunity,
    general: LogId,
}

/// owner, and `who` as ordinary members, except that "mo" is a moderator
/// and "ann" an admin.
fn town(seed: u64, who: &[&str]) -> Town {
    town_with(seed, who, Settings::default())
}

fn town_with(seed: u64, who: &[&str], settings: Settings) -> Town {
    let dir = tempfile::tempdir().unwrap();
    let mut c = MemCommunity::with_settings(dir.path(), "pack", seed, settings).unwrap();
    let general = c.nodes["owner"].core.channel("general").unwrap();
    let mut t = Town {
        _dir: dir,
        c: {
            let link = c.invite(None).unwrap();
            for w in who {
                c.join(w, &link, None).unwrap();
            }
            c
        },
        general,
    };
    t.settle();
    for w in who {
        let role = match *w {
            "ann" => Role::Admin,
            "mo" => Role::Mod,
            _ => continue,
        };
        let id = t.id(w);
        t.core("owner").set_role(id, role).unwrap();
        t.settle();
    }
    for w in std::iter::once(&"owner").chain(who) {
        t.c.wait_can_post(w, &general, MAX).unwrap();
    }
    t
}

fn message(text: &str) -> Draft {
    Draft::Message {
        text: text.into(),
        reply_to: None,
        mentions: Vec::new(),
    }
}

fn status(s: TaskStatus) -> TaskSet {
    TaskSet {
        status: Some(s),
        ..TaskSet::default()
    }
}

fn assign(who: Option<IdentityId>) -> TaskSet {
    TaskSet {
        assignee: Some(who),
        ..TaskSet::default()
    }
}

fn due(day: &str) -> TaskSet {
    TaskSet {
        due: Some(Some(Day::parse(day).unwrap().to_wire())),
        ..TaskSet::default()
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

    fn say(&mut self, who: &str, log: LogId, text: &str) -> EntryId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let id = self.core(who).say(log, text).unwrap();
        self.settle();
        id
    }

    /// A thread started by `who` on a new message of theirs.
    fn thread(&mut self, who: &str, log: LogId, title: &str) -> (EntryId, LogId) {
        let root = self.say(who, log, &format!("about {title}"));
        let t = self.on(who, log, root, title);
        (root, t)
    }

    fn on(&mut self, who: &str, log: LogId, root: EntryId, title: &str) -> LogId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let (_, t) = self
            .core(who)
            .start_thread(log, Target::Entry(root), title)
            .unwrap();
        self.sent(who);
        t
    }

    fn change(&mut self, who: &str, thread: LogId, t: TaskSet) {
        self.core(who).queue(thread, Draft::Task(t)).unwrap();
        self.sent(who);
    }

    fn sent(&mut self, who: &str) {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
        self.settle();
    }

    /// Cuts `who` off, and waits until they notice: until then a post goes
    /// straight out.
    fn cut(&mut self, who: &str) {
        self.c.cut(who).unwrap();
        self.c
            .run_until(MAX, |c| *c.nodes[who].core.auth() == AuthState::Offline)
            .unwrap();
    }

    fn info(&mut self, who: &str, thread: LogId) -> Thread {
        self.core(who).thread_info(&thread).unwrap()
    }

    fn task(&mut self, who: &str, thread: LogId) -> Task {
        self.info(who, thread).task.unwrap()
    }

    fn texts(&mut self, who: &str, log: LogId) -> Vec<String> {
        let Some(v) = self.core(who).view(&log) else {
            return Vec::new();
        };
        let shown = v.messages.into_iter().filter(|m| !m.deleted);
        shown.map(|m| m.text).collect()
    }

    /// A modified app: signs and sends without asking its own core.
    fn forge(&mut self, who: &str, log: LogId, body: &Body) -> EntryId {
        self.core(who).sign_and_add(Some(log), body).unwrap()
    }

    /// How the server and each of `who` judge an entry.
    fn judged(&mut self, id: EntryId, who: &[&str]) -> Vec<Option<EntryStatus>> {
        let mut out = vec![self.c.host.store().status(&id)];
        for w in who {
            out.push(self.core(w).store().status(&id));
        }
        out
    }
}

fn refused(r: Result<impl std::fmt::Debug, CoreError>) -> String {
    r.unwrap_err().to_string()
}

#[test]
fn a_thread_is_plain_until_someone_gives_it_a_status() {
    let mut t = town(1201, &["bob"]);
    let (root, thread) = t.thread("bob", t.general, "Garden party");
    t.say("owner", thread, "I'll bring cake");
    for who in ["owner", "bob"] {
        let i = t.info(who, thread);
        assert_eq!(i.task, None, "{who}");
        assert_eq!((i.replies, i.root), (1, Target::Entry(root)));
        assert_eq!(i.title, "Garden party");
        assert_eq!(i.last.unwrap().0, t.id("owner"));
    }
    // Not a task: who does it and until when can't be said yet.
    let bob = t.id("bob");
    for change in [assign(Some(bob)), due("2027-01-05")] {
        let e = refused(t.core("bob").queue(thread, Draft::Task(change)));
        assert_eq!(e, "That thread isn't a task.");
    }
    t.change("bob", thread, status(TaskStatus::Open));
    let mut both = assign(Some(bob));
    both.due = due("2027-01-05").due;
    t.change("owner", thread, both);
    for who in ["owner", "bob"] {
        let task = t.task(who, thread);
        assert_eq!(task.status, TaskStatus::Open);
        assert_eq!(task.assignee, Some(bob));
        assert_eq!(task.due, Day::parse("2027-01-05"));
        assert!(!task.waiting);
        let changes = t.core(who).view(&thread).unwrap().task_changes;
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[1].by, t.c.identity("owner").unwrap());
        assert_eq!(task.assigned_in, Some(changes[1].id));
    }
    // An empty change makes nothing a task, also from a modified app.
    let (_, plain) = t.thread("bob", t.general, "Just talk");
    t.forge("bob", plain, &Body::TaskSet(TaskSet::default()));
    t.settle();
    assert_eq!(t.info("owner", plain).task, None);
}

#[test]
fn changes_to_a_task_on_two_disconnected_devices_converge() {
    let mut t = town(1202, &["bob", "carl"]);
    let (_, thread) = t.thread("owner", t.general, "Paint the shed");
    t.change("owner", thread, status(TaskStatus::Open));
    t.cut("bob");
    t.cut("carl");
    let bob = t.id("bob");

    // Bob: started, and his. Carl: blocked, and due on Friday.
    let mut b = status(TaskStatus::InProgress);
    b.assignee = Some(Some(bob));
    t.core("bob").queue(thread, Draft::Task(b)).unwrap();
    t.core("carl")
        .queue(thread, Draft::Task(status(TaskStatus::Blocked)))
        .unwrap();
    t.core("carl")
        .queue(thread, Draft::Task(due("2027-01-08")))
        .unwrap();
    // Each sees their own at once, marked as waiting.
    let mine = t.task("bob", thread);
    assert_eq!(
        (mine.status, mine.assignee, mine.due, mine.waiting),
        (TaskStatus::InProgress, Some(bob), None, true)
    );
    let mine = t.task("carl", thread);
    assert_eq!(
        (mine.status, mine.assignee, mine.due),
        (TaskStatus::Blocked, None, Day::parse("2027-01-08"))
    );

    t.c.reconnect("bob");
    t.c.reconnect("carl");
    t.sent("bob");
    t.sent("carl");
    let all: Vec<Task> = ["owner", "bob", "carl"]
        .iter()
        .map(|w| t.task(w, thread))
        .collect();
    assert_eq!(all[0], all[1]);
    assert_eq!(all[1], all[2]);
    // Nobody's assignee or date was lost over the status.
    assert_eq!(all[0].assignee, Some(bob));
    assert_eq!(all[0].due, Day::parse("2027-01-08"));
    assert!(matches!(
        all[0].status,
        TaskStatus::InProgress | TaskStatus::Blocked
    ));
    // Clearing one field leaves the others alone.
    t.change("carl", thread, assign(None));
    let now = t.task("bob", thread);
    assert_eq!((now.assignee, now.due), (None, all[0].due));
    assert_eq!(now.status, all[0].status);
}

/// The same with entries that really don't know of each other: both are
/// signed before either has seen the other's.
#[test]
fn truly_concurrent_task_changes_converge_field_by_field() {
    for seed in 1210..1214 {
        let mut t = town(seed, &["bob", "carl"]);
        let (_, thread) = t.thread("owner", t.general, "Paint the shed");
        t.change("owner", thread, status(TaskStatus::Open));
        let bob = t.id("bob");
        t.cut("bob");
        t.cut("carl");
        let mut b = status(TaskStatus::Done);
        b.assignee = Some(Some(bob));
        let x = t.forge("bob", thread, &Body::TaskSet(b));
        let mut c = status(TaskStatus::Blocked);
        c.due = due("2027-02-28").due;
        let y = t.forge("carl", thread, &Body::TaskSet(c));
        t.c.reconnect("bob");
        t.c.reconnect("carl");
        t.settle();
        let want = if x > y {
            TaskStatus::Done
        } else {
            TaskStatus::Blocked
        };
        for who in ["owner", "bob", "carl"] {
            let task = t.task(who, thread);
            assert_eq!(task.status, want, "{who}");
            assert_eq!(task.assignee, Some(bob), "{who}");
            assert_eq!(task.due, Day::parse("2027-02-28"), "{who}");
        }
    }
}

#[test]
fn a_thread_started_offline_is_written_in_before_it_is_sent() {
    let mut t = town(1203, &["bob"]);
    let root = t.say("owner", t.general, "Shall we meet on Sunday?");
    let general = t.general;
    t.cut("bob");
    let (p, stand_in) = t
        .core("bob")
        .start_thread(general, Target::Entry(root), "Sunday")
        .unwrap();
    assert_eq!(p.entry, None);
    let first = t.core("bob").queue(stand_in, message("Yes!")).unwrap();
    assert_eq!(first.entry, None);
    t.core("bob")
        .queue(
            stand_in,
            Draft::React {
                target: Target::Queued(first.item),
                emoji: "🎉".into(),
                on: true,
            },
        )
        .unwrap();
    t.core("bob")
        .queue(stand_in, Draft::Task(status(TaskStatus::InProgress)))
        .unwrap();
    let i = t.info("bob", stand_in);
    assert!(i.waiting);
    assert_eq!((i.log, i.channel), (stand_in, general));
    assert_eq!(i.task.unwrap().status, TaskStatus::InProgress);
    assert_eq!(t.core("bob").threads(&general).len(), 1);
    assert_eq!(t.core("bob").thread("Sunday").unwrap(), (general, stand_in));

    // On disk: a restart keeps the thread and what is in it.
    t.c.restart("bob").unwrap();
    assert_eq!(t.info("bob", stand_in).title, "Sunday");
    let more = t.core("bob").queue(stand_in, message("At ten?")).unwrap();
    assert_eq!(more.entry, None);

    t.c.reconnect("bob");
    t.sent("bob");
    let (_, real) = t.core("owner").thread("Sunday").unwrap();
    assert_ne!(real, stand_in);
    for who in ["owner", "bob"] {
        assert_eq!(t.texts(who, real), ["Yes!", "At ten?"], "{who}");
        let v = t.core(who).view(&real).unwrap();
        assert_eq!(
            v.messages[0].reactions["🎉"],
            [t.c.identity("bob").unwrap()]
        );
        assert_eq!(t.task(who, real).status, TaskStatus::InProgress);
        assert_eq!(t.core(who).threads(&general).len(), 1);
    }
    // Whoever still has the stand-in ends up in the thread.
    let i = t.info("bob", stand_in);
    assert_eq!((i.log, i.was, i.waiting), (real, Some(stand_in), false));
    t.core("bob").queue(stand_in, message("Late")).unwrap();
    t.sent("bob");
    assert_eq!(t.texts("owner", real), ["Yes!", "At ten?", "Late"]);
}

#[test]
fn a_message_a_thread_on_it_and_a_reply_all_queued_offline() {
    let mut t = town(1204, &["bob"]);
    let general = t.general;
    t.cut("bob");
    let m = t.core("bob").queue(general, message("New idea")).unwrap();
    let (_, thread) = t
        .core("bob")
        .start_thread(general, Target::Queued(m.item), "The idea")
        .unwrap();
    let inside = t.core("bob").queue(thread, message("Details")).unwrap();
    t.core("bob").queue(general, message("Later")).unwrap();
    assert_eq!(t.info("bob", thread).root, Target::Queued(m.item));
    t.c.reconnect("bob");
    t.c.run_until(MAX, |c| {
        let ob = c.nodes["bob"].core.outbox();
        assert_ne!(ob.waiting(inside.item), Some(&Waiting::Earlier));
        ob.is_empty()
    })
    .unwrap();
    t.settle();
    let (_, real) = t.core("owner").thread("The idea").unwrap();
    assert_eq!(t.texts("owner", real), ["Details"]);
    let all = t.texts("owner", general);
    assert_eq!(all[all.len() - 2..], ["New idea", "Later"]);
}

#[test]
fn a_crash_while_a_thread_is_sent_loses_and_repeats_nothing() {
    for (i, kill) in [Kill::BeforeSeal, Kill::BeforeOutboxDone]
        .into_iter()
        .enumerate()
    {
        let mut t = town(1220 + i as u64, &["bob"]);
        let general = t.general;
        let root = t.say("owner", general, "Hello");
        t.cut("bob");
        let (_, thread) = t
            .core("bob")
            .start_thread(general, Target::Entry(root), "Hi")
            .unwrap();
        t.core("bob").queue(thread, message("inside")).unwrap();
        t.core("bob").groups_mut().kill_at(Some(kill));
        t.c.reconnect("bob");
        let mut crashed = false;
        for _ in 0..MAX {
            if let Err(e) = t.c.step() {
                assert_eq!(e.code(), "test.crash", "{kill:?}: {e}");
                crashed = true;
                break;
            }
        }
        assert!(crashed, "{kill:?}");
        t.c.restart("bob").unwrap();
        t.sent("bob");
        assert_eq!(t.core("owner").threads(&general).len(), 1, "{kill:?}");
        let (_, real) = t.core("owner").thread("Hi").unwrap();
        assert_eq!(t.texts("owner", real), ["inside"], "{kill:?}");
    }
}

#[test]
fn a_thread_that_is_not_sent_takes_what_is_in_it_along() {
    let mut t = town(1205, &["bob"]);
    let general = t.general;
    let root = t.say("owner", general, "Hello");
    t.cut("bob");
    let start = |t: &mut Town, title: &str| {
        let (p, thread) = t
            .core("bob")
            .start_thread(general, Target::Entry(root), title)
            .unwrap();
        let m = t.core("bob").queue(thread, message("inside")).unwrap();
        (p.item, thread, m.item)
    };
    // Discarded: both go.
    let (open, _, inside) = start(&mut t, "Never mind");
    t.core("bob").discard(open).unwrap();
    assert!(t.core("bob").outbox().get(inside).is_none());
    // Too late: both say so, and retrying either sends both.
    let (open, thread, inside) = start(&mut t, "Too late");
    t.core("bob").set_outbox_limit(0);
    t.c.step().unwrap();
    for item in [open, inside] {
        let state = &t.core("bob").outbox().get(item).unwrap().state;
        assert!(matches!(state, OutboxState::NotSent(_)), "{state:?}");
    }
    assert!(t.info("bob", thread).waiting);
    t.core("bob")
        .set_outbox_limit(crate::outbox::DEFAULT_LIMIT_MS);
    t.core("bob").retry(inside).unwrap();
    t.c.reconnect("bob");
    t.sent("bob");
    let (_, real) = t.core("owner").thread("Too late").unwrap();
    assert_eq!(t.texts("owner", real), ["inside"]);
    assert!(t.core("owner").thread("Never mind").is_err());
}

#[test]
fn a_task_opened_offline_goes_out_as_one() {
    let mut t = town(1206, &["bob"]);
    let general = t.general;
    t.cut("bob");
    let (p, thread) = t
        .core("bob")
        .queue_task(general, "  Write   notes ")
        .unwrap();
    assert_eq!(p.entry, None);
    assert_eq!(t.task("bob", thread).status, TaskStatus::Open);
    t.c.reconnect("bob");
    t.sent("bob");
    let (_, real) = t.core("owner").thread("Write notes").unwrap();
    assert_eq!(t.task("owner", real).status, TaskStatus::Open);
    let all = t.texts("owner", general);
    assert_eq!(all.last().unwrap(), "Task: Write notes");
    assert_eq!(all.iter().filter(|x| x.starts_with("Task")).count(), 1);
    // Refused before anything is queued.
    assert!(t.core("bob").queue_task(general, "  ").is_err());
    assert!(t.core("bob").queue_task(real, "Inside").is_err());
    assert!(t.core("bob").outbox().is_empty());
}

#[test]
fn two_threads_on_one_message_are_two_threads() {
    let mut t = town(1207, &["bob"]);
    let general = t.general;
    let root = t.say("owner", general, "Two things to sort out");
    t.cut("bob");
    // At the same time, neither knowing of the other.
    t.core("bob")
        .start_thread(general, Target::Entry(root), "First")
        .unwrap();
    let one = t
        .core("owner")
        .start_thread(general, Target::Entry(root), "Second")
        .unwrap()
        .1;
    t.c.reconnect("bob");
    t.sent("bob");
    t.say("bob", one, "only in the second");
    for who in ["owner", "bob"] {
        let all = t.core(who).threads(&general);
        assert_eq!(all.len(), 2, "{who}");
        assert!(all.iter().all(|x| x.root == Target::Entry(root)));
        let count = |title: &str| all.iter().find(|x| x.title == title).unwrap().replies;
        assert_eq!((count("First"), count("Second")), (0, 1), "{who}");
        // The one where something happened last comes first.
        assert_eq!(all[0].title, "Second");
    }
}

#[test]
fn a_title_two_threads_have_is_never_guessed() {
    let mut t = town(1208, &["bob"]);
    let general = t.general;
    let (_, a) = t.thread("owner", general, "Fix the sink");
    let (_, b) = t.thread("bob", general, "Fix the sink");
    let e = t.core("bob").thread("Fix the sink").unwrap_err();
    assert_eq!(e.code(), "name.ambiguous");
    let words = e.to_string();
    for id in [a, b] {
        let short = &id.to_hex()[..8];
        assert!(words.contains(short), "{words}");
        assert_eq!(t.core("bob").thread(short).unwrap(), (general, id));
        assert_eq!(t.core("bob").find_log(short).unwrap(), id);
    }
    assert!(words.contains("in #general, started by you"), "{words}");
    // Also where a channel or person could have been meant.
    let e = t.core("bob").find_log("Fix the sink").unwrap_err();
    assert_eq!(e.code(), "name.ambiguous");
    assert!(!e.action().is_empty());
    // A start of an ID that is too short, or a title in part, is nobody's.
    assert!(t.core("bob").thread(&a.to_hex()[..5]).is_err());
    assert!(t.core("bob").thread("Fix the").is_err());
}

#[test]
fn only_readers_of_a_restricted_channel_have_its_threads() {
    let mut t = town(1209, &["bob", "carl", "ann"]);
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.settle();
    let (bob, carl) = (t.id("bob"), t.id("carl"));
    t.core("owner")
        .set_channel_members(ops, &[bob, carl], &[])
        .unwrap();
    t.settle();
    let (_, thread) = t.thread("bob", ops, "Deploy");
    t.change("carl", thread, status(TaskStatus::Open));
    // An admin who isn't in it: not even its title.
    assert!(t.core("ann").threads(&ops).is_empty());
    assert!(t.core("ann").thread("Deploy").is_err());
    assert!(t.core("ann").thread_info(&thread).is_none());
    assert!(t.core("ann").thread(&thread.to_hex()[..12]).is_err());
    assert_eq!(t.texts("ann", thread), Vec::<String>::new());
    let e = refused(t.core("ann").queue(thread, message("let me in")));
    assert_eq!(e, "You can't post in #ops: you're not in it.");
    let e = t
        .core("ann")
        .queue(thread, Draft::Task(status(TaskStatus::Done)));
    assert!(refused(e).contains("you're not in it"));
    // Nobody can be given a task they can't read.
    let ann = t.id("ann");
    let e = refused(t.core("bob").queue(thread, Draft::Task(assign(Some(ann)))));
    assert!(e.contains("can't read #ops"), "{e}");

    // Carl is taken out: the thread goes with the channel.
    let before = t.core("carl").store().membership().heads();
    t.core("owner")
        .set_channel_members(ops, &[], &[carl])
        .unwrap();
    t.settle();
    assert!(t.core("carl").threads(&ops).is_empty());
    assert!(t.core("carl").thread_info(&thread).is_none());
    let done = Draft::Task(status(TaskStatus::Done));
    assert!(t.core("carl").queue(thread, done).is_err());
    assert_ne!(before, t.core("carl").store().membership().heads());
    t.c.wait_can_post("bob", &thread, MAX).unwrap();
    let secret = t.say("bob", thread, "after carl left");
    assert!(t.core("carl").open_entry(&secret).is_none());
}

#[test]
fn in_a_dm_its_people_have_threads_and_nobody_else() {
    let mut t = town(1230, &["bob", "mo"]);
    let bob = t.id("bob");
    let (dm, _) = t.core("owner").open_dm(&[bob]).unwrap();
    t.settle();
    let (_, thread) = t.thread("bob", dm, "Surprise");
    t.change("owner", thread, status(TaskStatus::Open));
    assert_eq!(t.task("bob", thread).status, TaskStatus::Open);
    assert!(t.core("mo").thread("Surprise").is_err());
    assert!(t.core("mo").thread_info(&thread).is_none());
    let mo = t.id("mo");
    assert!(
        t.core("bob")
            .queue(thread, Draft::Task(assign(Some(mo))))
            .is_err()
    );
    // Not even the owner of the community deletes there.
    let m = t.say("bob", thread, "between us");
    let del = Draft::Delete {
        target: Target::Entry(m),
    };
    assert!(t.core("owner").queue(thread, del.clone()).is_err());
    let body = Body::Delete(pooch_wire::body::Delete { target: m });
    t.forge("owner", thread, &body);
    t.settle();
    assert_eq!(t.texts("bob", thread), ["between us"]);
    // In a channel's thread a moderator does.
    let (_, open) = t.thread("bob", t.general, "In the open");
    let m = t.say("bob", open, "rude");
    let del = Draft::Delete {
        target: Target::Entry(m),
    };
    t.core("mo").queue(open, del).unwrap();
    t.sent("mo");
    assert!(t.texts("bob", open).is_empty());
    assert_eq!(t.info("bob", open).replies, 0);
}

#[test]
fn every_role_that_can_write_can_change_a_task() {
    let mut t = town(1231, &["bob", "mo", "ann"]);
    let (_, thread) = t.thread("bob", t.general, "Shared work");
    t.change("bob", thread, status(TaskStatus::Open));
    let steps = [
        ("bob", TaskStatus::InProgress),
        ("mo", TaskStatus::Blocked),
        ("ann", TaskStatus::Done),
        ("owner", TaskStatus::Open),
    ];
    for (who, s) in steps {
        t.change(who, thread, status(s));
        for reader in ["bob", "mo", "ann", "owner"] {
            assert_eq!(t.task(reader, thread).status, s, "{who} → {reader}");
        }
    }
}

#[test]
fn a_removed_person_starts_no_threads_and_changes_no_tasks() {
    let mut t = town(1232, &["bob", "carl"]);
    let general = t.general;
    let (root, thread) = t.thread("bob", general, "Work");
    t.change("bob", thread, status(TaskStatus::Open));
    let bob = t.id("bob");
    t.core("owner").remove_member(bob, false).unwrap();
    t.c.run_until(MAX, |c| c.nodes["bob"].core.ended().is_some())
        .unwrap();
    let start = t
        .core("bob")
        .start_thread(general, Target::Entry(root), "More");
    assert_eq!(start.unwrap_err().code(), "member.removed");
    let done = Draft::Task(status(TaskStatus::Done));
    assert!(t.core("bob").queue(thread, done).is_err());
    // A modified app that signs anyway, not having heard of the removal,
    // and gets it to the others: neither the server nor they take it.
    t.settle();
    let raw = [
        (thread, Body::TaskSet(status(TaskStatus::Done))),
        (
            general,
            Body::ThreadOpen(ThreadOpen {
                root,
                title: "More".into(),
            }),
        ),
    ];
    let mut forged = Vec::new();
    for (log, body) in raw {
        let id = t.core("bob").sign_and_add(Some(log), &body).unwrap();
        forged.push(t.core("bob").store().get(&id).unwrap().clone());
    }
    t.c.go_offline("bob").unwrap();
    for e in &forged {
        t.c.host.store_past_the_door(e.bytes());
        t.core("carl").receive_unanchored(e.bytes());
    }
    t.c.run_until(MAX, |c| {
        let no = |s: Option<EntryStatus>| matches!(s, Some(EntryStatus::Invalid(_)));
        let carl = c.nodes["carl"].core.store();
        let mut all = forged.iter().map(pooch_wire::SignedEntry::id);
        all.all(|id| no(carl.status(&id)) && no(c.host.store().status(&id)))
    })
    .unwrap();
    assert_eq!(t.task("carl", thread).status, TaskStatus::Open);
    assert_eq!(t.core("carl").threads(&general).len(), 1);
    // They can't be given the task any more either.
    let e = refused(t.core("carl").queue(thread, Draft::Task(assign(Some(bob)))));
    assert!(e.contains("can't read #general"), "{e}");
}

#[test]
fn forged_task_changes_and_threads_are_refused() {
    let mut t = town(1233, &["bob", "carl"]);
    let general = t.general;
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.settle();
    let (_, hidden) = t.thread("owner", ops, "Secret");
    t.change("owner", hidden, status(TaskStatus::Open));

    // Task fields on a channel: the server sees the kind, and refuses.
    let on_channel = Body::TaskSet(status(TaskStatus::Done));
    let e = t.core("bob").sign_and_add(Some(general), &on_channel);
    assert!(refused(e).contains("NotAThread"));

    // Into the thread of a channel bob isn't in: his core has no keys, so
    // he takes another's sealed entry as a stencil.
    let stolen = {
        let core = t.core("bob");
        let v = core.store().display_order(&hidden).unwrap();
        let e = core.store().get(v.last().unwrap()).unwrap().clone();
        let mut f = e.entry().clone();
        f.author = core.identity();
        f.device = core.profile().device.public();
        f.seq = core.store().max_seq(&f.device) + 1;
        f.parents = core.store().heads(&hidden);
        f.sign(&core.profile().device)
    };
    let id = stolen.id();
    assert!(t.core("bob").node.add_local(stolen.bytes()).is_err());
    assert!(
        t.core("bob").node.take_in(stolen.bytes()).is_ok(),
        "a modified app"
    );
    for _ in 0..40 {
        t.c.step().unwrap();
    }
    for s in t.judged(id, &["owner", "carl"]) {
        let accepted = s.as_ref().is_some_and(EntryStatus::is_accepted);
        assert!(!accepted, "{s:?}");
    }
    assert_eq!(t.task("owner", hidden).status, TaskStatus::Open);
}

/// What the server can't judge, because it is sealed: it passes these on,
/// and every member's app leaves them out.
#[test]
fn forged_entries_the_server_cannot_see_into_count_for_nobody() {
    let mut t = town(1235, &["bob", "carl"]);
    let general = t.general;
    let (root, thread) = t.thread("owner", general, "Work");
    t.change("owner", thread, status(TaskStatus::Open));

    // Assigned to someone who isn't a member.
    let nobody = assign(Some(Hash([9; 32])));
    let nobody = t.forge("bob", thread, &Body::TaskSet(nobody));
    // A thread on a message that doesn't exist, and one inside a thread.
    let open = |root, title: &str| {
        Body::ThreadOpen(ThreadOpen {
            root,
            title: title.into(),
        })
    };
    let nothing = t.forge("bob", general, &open(Hash([7; 32]), "On nothing"));
    let inside = t.say("bob", thread, "hello");
    let nested = t.forge("bob", thread, &open(inside, "Inside"));
    t.settle();
    // They did arrive: it is the readers who leave them out.
    for id in [nobody, nothing, nested] {
        for s in t.judged(id, &["owner", "carl", "bob"]) {
            assert!(s.as_ref().is_some_and(EntryStatus::is_accepted), "{s:?}");
        }
    }
    assert!(t.core("bob").say(nested, "deep").is_err());
    for who in ["owner", "carl", "bob"] {
        assert_eq!(t.task(who, thread).assignee, None, "{who}");
        assert!(t.core(who).view(&thread).unwrap().threads.is_empty());
        let titles: Vec<String> = t
            .core(who)
            .threads(&general)
            .into_iter()
            .map(|x| x.title)
            .collect();
        assert_eq!(titles, ["Work"], "{who}");
    }
    // The public API says so before signing.
    let e = t
        .core("bob")
        .start_thread(thread, Target::Entry(inside), "Inside");
    assert_eq!(
        refused(e),
        "A thread can't be started inside another thread."
    );
    let e = t
        .core("bob")
        .start_thread(general, Target::Entry(Hash([7; 32])), "Nothing");
    assert_eq!(refused(e), "That message isn't there any more.");
    assert_eq!(t.info("carl", thread).root, Target::Entry(root));
}

#[test]
fn a_task_is_given_only_to_agents_that_may_read_there() {
    let mut t = town(1234, &["bob"]);
    let general = t.general;
    let random = t.core("owner").create_channel("random", false).unwrap();
    t.settle();
    let owner = t.id("owner");
    let link = t.c.invite(None).unwrap();
    t.c.join("helper", &link, Some(owner)).unwrap();
    let helper = t.id("helper");
    t.core("owner").certify_agent(helper, "helper").unwrap();
    let caps = AgentCaps {
        channels: ChannelScope::Only(vec![general]),
        can_post: true,
        can_read_history: false,
        can_dm: false,
        can_read_attachments: false,
        rate_limit_per_min: 10,
    };
    t.core("owner").cap_agent(helper, caps).unwrap();
    t.settle();
    t.c.wait_can_post("helper", &general, MAX).unwrap();
    let (_, here) = t.thread("bob", general, "Here");
    let (_, there) = t.thread("bob", random, "There");
    t.change("bob", here, status(TaskStatus::Open));
    t.change("bob", there, status(TaskStatus::Open));
    // Bob isn't its owner. He may still assign it.
    t.change("bob", here, assign(Some(helper)));
    assert_eq!(t.task("helper", here).assignee, Some(helper));
    let e = refused(
        t.core("bob")
            .queue(there, Draft::Task(assign(Some(helper)))),
    );
    assert!(e.contains("can't read #random"), "{e}");
    assert!(t.core("helper").threads(&random).is_empty() || t.texts("helper", there).is_empty());
}

#[test]
fn a_thread_outlives_the_message_it_was_started_on() {
    let mut t = town(1235, &["bob", "mo"]);
    let general = t.general;
    for (who, title) in [("bob", "Own"), ("mo", "Moderated")] {
        let (root, thread) = t.thread("bob", general, title);
        t.say("owner", thread, "a reply");
        let del = Draft::Delete {
            target: Target::Entry(root),
        };
        t.core(who).queue(general, del).unwrap();
        t.sent(who);
        for reader in ["owner", "bob", "mo"] {
            let i = t.info(reader, thread);
            assert_eq!((i.title.as_str(), i.replies), (title, 1), "{reader}");
        }
        t.say("bob", thread, "still here");
        t.change("bob", thread, status(TaskStatus::Done));
        assert_eq!(t.info("owner", thread).replies, 2);
        // But no new one on it.
        let e = t
            .core("owner")
            .start_thread(general, Target::Entry(root), "Again");
        assert_eq!(refused(e), "That message isn't there any more.");
    }
}

#[test]
fn a_thread_on_a_message_from_before_you_joined_is_still_a_thread() {
    let settings = Settings {
        history: "from_join".into(),
        ..Settings::default()
    };
    let mut t = town_with(1236, &["bob"], settings);
    let general = t.general;
    let root = t.say("owner", general, "before carl");
    let link = t.c.invite(None).unwrap();
    t.c.join("carl", &link, None).unwrap();
    t.settle();
    t.c.wait_can_post("carl", &general, MAX).unwrap();
    t.c.wait_can_post("owner", &general, MAX).unwrap();
    let hidden = t.core("carl").view(&general).unwrap().hidden_messages;
    assert_eq!(hidden, 1, "carl must not be able to read the first message");
    let thread = t.on("owner", general, root, "Old news");
    t.say("owner", thread, "for everyone");
    assert_eq!(t.texts("carl", thread), ["for everyone"]);
    assert_eq!(t.info("carl", thread).title, "Old news");
    t.say("carl", thread, "thanks");
    assert_eq!(t.texts("bob", thread), ["for everyone", "thanks"]);
}

#[test]
fn unread_marks_come_from_other_people() {
    let mut t = town(1237, &["bob"]);
    let (_, thread) = t.thread("bob", t.general, "Chat");
    t.say("bob", thread, "mine");
    let i = t.info("bob", thread);
    assert_eq!((i.others_ts, i.mention_ts), (None, None));
    assert!(t.info("owner", thread).others_ts.is_some());
    let bob = t.id("bob");
    t.core("owner")
        .queue(
            thread,
            Draft::Message {
                text: "@bob look".into(),
                reply_to: None,
                mentions: vec![bob],
            },
        )
        .unwrap();
    t.sent("owner");
    let i = t.info("bob", thread);
    assert!(i.mention_ts.is_some() && i.mention_ts == i.others_ts);
}

/// A reply the community hasn't confirmed may still be thrown out: until
/// then it must not mark a thread as unread, call you, or move it up.
#[test]
fn a_pending_reply_counts_for_nothing_in_the_list_until_it_is_confirmed() {
    let mut t = town(1240, &["bob", "carl"]);
    let general = t.general;
    let (_, thread) = t.thread("owner", general, "Chat");
    t.say("carl", thread, "confirmed");
    let before = t.info("owner", thread);
    assert_eq!(before.replies, 1);

    // Bob writes while the owner, who can't know, is banning him.
    t.cut("owner");
    let owner = t.id("owner");
    let calls = Draft::Message {
        text: "@owner look here".into(),
        reply_to: None,
        mentions: vec![owner],
    };
    let late = t.core("bob").queue(thread, calls).unwrap().entry.unwrap();
    let bob = t.id("bob");
    let ban = crate::moderation::BanWith {
        delete: None,
        links_off: false,
    };
    t.core("owner").ban_member(bob, ban).unwrap();
    assert!(t.c.hand_over("bob", "owner", &late).unwrap());
    let status = t.core("owner").store().status(&late);
    assert_eq!(status, Some(EntryStatus::Pending));
    let held = t.info("owner", thread);
    assert_eq!(held.replies, before.replies);
    assert_eq!(held.last, before.last);
    assert_eq!(held.others_ts, before.others_ts);
    assert_eq!(held.mention_ts, None);

    // The community had it before the ban, so in the end it counts.
    t.c.reconnect("owner");
    t.c.run_until(MAX, |c| {
        let status = c.nodes["owner"].core.store().status(&late);
        status.is_some_and(|s| s.is_accepted())
    })
    .unwrap();
    let after = t.info("owner", thread);
    assert_eq!(after.replies, 2);
    assert!(after.mention_ts.is_some());
}

#[test]
fn titles_are_one_clean_line() {
    assert_eq!(check_title("  Fix \n the  sink ").unwrap(), "Fix the sink");
    assert_eq!(check_title("ab\u{202E}cd\u{200B}").unwrap(), "abcd");
    for bad in ["", " \n ", "\u{200B}\u{202E}", "\u{200D}"] {
        assert!(check_title(bad).is_err(), "{bad:?}");
    }
    assert!(check_title(&"x".repeat(MAX_TITLE_CHARS)).is_ok());
    assert!(check_title(&"x".repeat(MAX_TITLE_CHARS + 1)).is_err());
    // Someone else's, whatever their app let through.
    assert_eq!(safe_title("a\u{202E}\nb\u{7}"), "a b");
    assert_eq!(safe_title(""), "Untitled thread");
    assert_eq!(safe_title(&"y".repeat(500)).len(), MAX_TITLE_CHARS);

    assert_eq!(
        suggest_title("**Shall** we meet?\nOn Sunday"),
        "Shall we meet?"
    );
    assert_eq!(suggest_title("  \n"), "New thread");
    let long = suggest_title(&"many words here ".repeat(20));
    assert!(long.ends_with("words…") || long.ends_with("here…") || long.ends_with("many…"));
    assert!(long.chars().count() <= 61);
    assert!(check_title(&suggest_title(&"z".repeat(900))).is_ok());
    assert!(!suggest_title("the ending: ||he dies||").contains("dies"));
}

/// Not a benchmark: it fails if a list of threads stops being kept and is
/// made again from all messages each time.
#[test]
fn a_channel_with_500_threads_stays_quick() {
    let mut t = town(1238, &["bob"]);
    let general = t.general;
    let mut some = general;
    for n in 0..500 {
        let core = t.core("owner");
        let root = core.say(general, &format!("message {n}")).unwrap();
        let body = Body::ThreadOpen(ThreadOpen {
            root,
            title: format!("Thread {n}"),
        });
        some = core.sign_and_add(Some(general), &body).unwrap();
        core.sign_and_add(
            Some(some),
            &Body::Message(Message {
                text: "a reply".into(),
                ..Message::default()
            }),
        )
        .unwrap();
        let s = Body::TaskSet(status(TaskStatus::Open));
        core.sign_and_add(Some(some), &s).unwrap();
        if n % 50 == 0 {
            t.c.step().unwrap();
        }
    }
    t.c.settle(20_000).unwrap();
    // The server's list of all of them doesn't fit one frame.
    let s = t.c.host.node().last_statement().unwrap();
    assert!(s.encode().len() > pooch_transport::MAX_FRAME);
    assert!(t.core("bob").caught_up());
    let bob = t.core("bob");
    let start = Instant::now();
    assert_eq!(bob.threads(&general).len(), 500);
    let first = start.elapsed();
    let start = Instant::now();
    for _ in 0..10 {
        assert_eq!(bob.threads(&general).len(), 500);
    }
    let again = start.elapsed() / 10;
    t.say("owner", some, "one more");
    let bob = t.core("bob");
    let start = Instant::now();
    assert_eq!(bob.thread_info(&some).unwrap().replies, 2);
    let one = start.elapsed();
    let start = Instant::now();
    assert_eq!(bob.threads(&general)[0].replies, 2);
    let changed = start.elapsed();
    println!(
        "500 threads: first {first:?}, again {again:?}, one {one:?}, after a reply {changed:?}"
    );
    assert!(again < first, "nothing is kept");
    assert!(changed.as_secs() < 5, "{changed:?}");
}

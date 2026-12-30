//! Searching on the in-memory network, with real profiles on disk. Inside
//! the crate, so that a test can hand over entries past the server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use pooch_files::stage::{Options, prepare};
use pooch_log::EntryStatus;
use pooch_wire::body::{Ban, Body};
use pooch_wire::{EntryId, IdentityId, LogId};

use super::filter::{Found, apply, parse};
use super::text::Piece;
use super::{Page, Place, Query};
use crate::Core;
use crate::entries::now_ms;
use crate::member::MemberCore;
use crate::memnet::MemCommunity;
use crate::moderation::BanWith;
use crate::outbox::OutboxState;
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
    t.join("bob");
    t.join("carl");
    t
}

fn query(core: &mut MemberCore, text: &str) -> Query {
    core.search(&Query::default(), None, 1);
    let p = parse(text);
    let filters = core.read_filters(&p.filters);
    let q = Query {
        terms: p.terms,
        ..Query::default()
    };
    apply(q, &filters).expect("clear filters")
}

fn plain(p: &[Piece]) -> String {
    p.iter().map(|p| p.text.as_str()).collect()
}

fn texts(p: &Page) -> Vec<String> {
    p.hits.iter().map(|h| plain(&h.text)).collect()
}

/// What `core` finds, newest first.
fn find(core: &mut MemberCore, text: &str) -> Vec<String> {
    let q = query(core, text);
    texts(&core.search(&q, None, 100))
}

impl Town {
    fn join(&mut self, who: &str) {
        let link = self.c.invite(None).unwrap();
        self.c.join(who, &link, None).unwrap();
        self.c.settle(MAX).unwrap();
        let general = self.general;
        self.c.wait_can_post(who, &general, MAX).unwrap();
    }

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

    fn say_with_file(&mut self, who: &str, log: LogId, text: &str, name: &str) -> EntryId {
        self.c.wait_can_post(who, &log, MAX).unwrap();
        let path = self.dir.path().join("to-send.bin");
        std::fs::write(&path, b"some bytes").unwrap();
        let core = self.core(who);
        let max = core.max_file();
        let ready = prepare(core.files_dir(), &path, name, max, &Options::default()).unwrap();
        let draft = Draft::Message {
            text: text.into(),
            reply_to: None,
            mentions: Vec::new(),
        };
        core.queue_with_files(log, draft, vec![ready]).unwrap();
        self.sent(who);
        let v = self.core(who).view(&log).unwrap();
        v.messages.iter().find(|m| m.text == text).unwrap().id
    }

    fn sent(&mut self, who: &str) {
        self.c
            .run_until(MAX, |c| c.nodes[who].core.outbox().is_empty())
            .unwrap();
        self.settle();
    }

    fn edit(&mut self, who: &str, log: LogId, m: EntryId, text: &str) {
        let target = Target::Entry(m);
        let draft = Draft::Edit {
            target,
            text: text.into(),
        };
        self.core(who).queue(log, draft).unwrap();
    }

    fn delete(&mut self, who: &str, log: LogId, m: EntryId) {
        let target = Target::Entry(m);
        self.core(who).queue(log, Draft::Delete { target }).unwrap();
    }

    fn find(&mut self, who: &str, text: &str) -> Vec<String> {
        find(self.core(who), text)
    }

    fn everyone_finds(&mut self, text: &str, want: &[&str]) {
        for who in ["owner", "bob", "carl"] {
            assert_eq!(self.find(who, text), want, "{who}: {text}");
        }
    }
}

// ------------------------------------------------- what may be found

#[test]
fn edited_messages_match_only_their_current_text() {
    let mut t = town(1101);
    let general = t.general;
    let m = t.say("bob", general, "bring the red kite");
    t.everyone_finds("red", &["bring the red kite"]);
    t.edit("bob", general, m, "bring the blue kite");
    // Bob's own screen shows it before anyone confirmed it.
    assert_eq!(t.find("bob", "blue"), ["bring the blue kite"]);
    assert!(t.find("bob", "red").is_empty());
    t.sent("bob");
    t.everyone_finds("red", &[]);
    t.everyone_finds("blue kite", &["bring the blue kite"]);
    let core = t.core("carl");
    let q = query(core, "blue");
    assert!(core.search(&q, None, 10).hits[0].edited);
}

#[test]
fn messages_deleted_by_their_author_are_not_found() {
    let mut t = town(1102);
    let general = t.general;
    let m = t.say("bob", general, "my secret recipe");
    t.everyone_finds("recipe", &["my secret recipe"]);
    t.delete("bob", general, m);
    assert!(t.find("bob", "recipe").is_empty(), "gone from his at once");
    t.sent("bob");
    t.everyone_finds("recipe", &[]);
    // Its empty place in the channel isn't a result either.
    t.everyone_finds("in:general", &["Welcome to pack!"]);
    assert!(t.find("bob", "from:me").is_empty());
}

#[test]
fn changes_made_offline_count_as_they_do_on_screen() {
    let mut t = town(1119);
    let general = t.general;
    let gone = t.say("bob", general, "my recipe");
    let changed = t.say("bob", general, "a red kite");
    t.c.cut("bob").unwrap();
    t.c.run_until(MAX, |c| {
        *c.nodes["bob"].core.auth() == crate::member::AuthState::Offline
    })
    .unwrap();
    t.delete("bob", general, gone);
    t.edit("bob", general, changed, "a blue kite");
    let outbox = t.core("bob").outbox();
    assert!(outbox.items().all(|i| i.state == OutboxState::Queued));
    assert_eq!(outbox.items().count(), 2, "both really wait");
    assert!(t.find("bob", "recipe").is_empty());
    assert!(t.find("bob", "red").is_empty());
    assert_eq!(t.find("bob", "blue"), ["a blue kite"]);
    assert_eq!(t.find("bob", "from:me"), ["a blue kite"]);
    // The others know nothing of it yet.
    assert_eq!(t.find("carl", "recipe"), ["my recipe"]);
    assert_eq!(t.find("carl", "red"), ["a red kite"]);
    t.c.reconnect("bob");
    t.sent("bob");
    t.everyone_finds("in:general", &["a blue kite", "Welcome to pack!"]);
}

#[test]
fn messages_removed_by_a_moderator_are_not_found() {
    let mut t = town(1103);
    let general = t.general;
    let m = t.say("bob", general, "buy cheap pills");
    let f = t.say_with_file("bob", general, "see this", "pills.txt");
    t.everyone_finds("pills", &["see this", "buy cheap pills"]);
    t.delete("owner", general, m);
    t.delete("owner", general, f);
    t.sent("owner");
    t.everyone_finds("pills", &[]);
    t.everyone_finds("has:file", &[]);
}

#[test]
fn a_restricted_channel_is_searched_only_while_in_it() {
    let mut t = town(1104);
    let bob = t.id("bob");
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.core("owner")
        .set_channel_members(ops, &[bob], &[])
        .unwrap();
    t.settle();
    t.say("owner", ops, "the plan is on");
    assert_eq!(t.find("bob", "plan"), ["the plan is on"]);
    assert_eq!(t.find("bob", "plan in:ops"), ["the plan is on"]);
    assert!(t.find("carl", "plan").is_empty(), "never in it");
    let core = t.core("carl");
    let typed = parse("plan in:ops").filters;
    assert_eq!(core.read_filters(&typed)[0].found, Found::Channels(vec![]));
    t.core("owner")
        .set_channel_members(ops, &[], &[bob])
        .unwrap();
    t.settle();
    // His device still has the message, but he can't see the channel.
    assert!(t.core("bob").view(&ops).is_some());
    assert!(t.find("bob", "plan").is_empty(), "taken out");
    let core = t.core("bob");
    let q = Query {
        terms: parse("plan").terms,
        channels: vec![ops],
        ..Query::default()
    };
    assert!(
        core.search(&q, None, 10).hits.is_empty(),
        "not by ID either"
    );
    assert!(!core.search.logs.contains_key(&ops), "nor kept in memory");
    assert_eq!(t.find("owner", "plan"), ["the plan is on"]);
}

#[test]
fn dms_are_searched_by_the_people_in_them_only() {
    let mut t = town(1105);
    let carl = t.id("carl");
    let (dm, _) = t.core("bob").open_dm(&[carl]).unwrap();
    t.settle();
    t.say("bob", dm, "surprise party on friday");
    for who in ["bob", "carl"] {
        assert_eq!(t.find(who, "party"), ["surprise party on friday"], "{who}");
    }
    assert!(t.find("owner", "party").is_empty(), "not even the owner");
}

#[test]
fn messages_in_tasks_are_found_with_their_task() {
    let mut t = town(1106);
    let general = t.general;
    let task = t.core("owner").open_task(general, "Fix the sink").unwrap();
    t.settle();
    t.say("bob", task, "the tap leaks");
    let core = t.core("carl");
    let q = query(core, "leaks in:general");
    let page = core.search(&q, None, 10);
    assert_eq!(texts(&page), ["the tap leaks"]);
    let hit = &page.hits[0];
    assert_eq!((hit.log, hit.channel), (task, general));
    assert_eq!(hit.task.as_deref(), Some("Fix the sink"));
}

#[test]
fn a_pending_message_is_found_as_shown_and_its_files_are_not() {
    let mut t = town(1107);
    let general = t.general;
    // The owner bans bob while cut off, not knowing of bob's message.
    // Bob has seen something the owner hasn't: that makes it "around" his
    // removal rather than simply before it.
    t.c.cut("owner").unwrap();
    let e = t.core("carl").set_profile("Carla", None).unwrap();
    t.c.run_until(MAX, |c| c.nodes["bob"].core.store().contains(&e))
        .unwrap();
    let id = {
        let core = t.core("bob");
        let path = core.files_dir().join("x.txt");
        std::fs::write(&path, b"x").unwrap();
        let o = Options::default();
        let ready = prepare(core.files_dir(), &path, "farewell.txt", 1 << 20, &o).unwrap();
        let draft = Draft::Message {
            text: "last words".into(),
            reply_to: None,
            mentions: Vec::new(),
        };
        core.queue_with_files(general, draft, vec![ready]).unwrap();
        t.c.run_until(MAX, |c| c.nodes["bob"].core.outbox().is_empty())
            .unwrap();
        let v = t.core("bob").view(&general).unwrap();
        v.messages
            .iter()
            .find(|m| m.text == "last words")
            .unwrap()
            .id
    };
    let bob = t.id("bob");
    t.core("owner")
        .sign_and_add(
            None,
            &Body::Ban(Ban {
                target: bob,
                reason: None,
            }),
        )
        .unwrap();
    for id in [e, id] {
        let entry = t.c.host.store().get(&id).unwrap().bytes().to_vec();
        t.core("owner").receive_unanchored(&entry);
    }
    let core = t.core("owner");
    let q = query(core, "last words");
    let hit = core.search(&q, None, 10).hits.remove(0);
    assert!(hit.pending && hit.files.is_empty());
    assert!(find(core, "farewell").is_empty(), "the file's name");
    assert!(find(core, "has:file").is_empty());
    // Once the community has said that it came first, it is folded away on
    // screen: found, without giving away what it says.
    t.c.reconnect("owner");
    t.c.run_until(MAX, |c| {
        let v = c.nodes["owner"].core.view(&general).unwrap();
        v.messages.iter().any(|m| m.id == id && !m.pending)
    })
    .unwrap();
    let core = t.core("owner");
    let q = query(core, "farewell");
    let hit = core.search(&q, None, 10).hits.remove(0);
    let v = core.view(&general).unwrap();
    let shown = v.messages.iter().find(|m| m.id == id).unwrap();
    assert_eq!(hit.flagged, shown.flagged.is_some());
    assert!(hit.flagged);
    assert!(hit.text.is_empty() && hit.files.is_empty());
}

#[test]
fn a_rejected_message_is_not_found() {
    let mut t = town(1108);
    let general = t.general;
    let bob = t.id("bob");
    t.c.cut("bob").unwrap();
    t.core("owner")
        .ban_member(
            bob,
            BanWith {
                delete: None,
                links_off: false,
            },
        )
        .unwrap();
    t.c.run_until(MAX, |c| {
        let out = |n: &str| !c.nodes[n].core.state().is_member(&bob);
        out("carl") && !c.host.store().membership().state().is_member(&bob)
    })
    .unwrap();
    // Bob goes on writing, and carl's device gets to see it.
    let id = t.core("bob").say(general, "still around").unwrap();
    let entry = t.core("bob").store().get(&id).unwrap().bytes().to_vec();
    t.c.go_offline("bob").unwrap();
    t.c.host.store_past_the_door(&entry);
    t.core("carl").receive_unanchored(&entry);
    t.settle();
    t.c.run_until(MAX, |c| {
        let status = c.nodes["carl"].core.store().status(&id);
        matches!(status, Some(EntryStatus::Invalid(_)))
    })
    .unwrap();
    assert!(t.find("carl", "around").is_empty());
}

#[test]
fn a_removed_person_still_searches_what_is_on_their_device() {
    let mut t = town(1109);
    let general = t.general;
    t.say("carl", general, "the old days");
    let bob = t.id("bob");
    t.core("owner").remove_member(bob, false).unwrap();
    t.c.run_until(MAX, |c| c.nodes["bob"].core.ended().is_some())
        .unwrap();
    t.settle();
    t.say("carl", general, "the new days");
    assert_eq!(t.find("bob", "days"), ["the old days"]);
    assert_eq!(t.find("owner", "days"), ["the new days", "the old days"]);
    // Also after starting again.
    t.c.restart("bob").unwrap();
    assert_eq!(t.find("bob", "days"), ["the old days"]);
}

#[test]
fn messages_this_device_cant_read_are_counted_not_shown() {
    let settings = Settings {
        history: "from_join".into(),
        ..Settings::default()
    };
    let mut t = town_with(1110, settings);
    let carl = t.id("carl");
    let plans = t.core("owner").create_channel("plans", false).unwrap();
    t.settle();
    t.say("owner", plans, "fish today");
    // Restricted for a while, without bob, then open again.
    t.core("owner")
        .set_restricted(plans, Some(vec![carl]))
        .unwrap();
    t.settle();
    t.say("owner", plans, "fish in secret");
    t.core("owner").set_restricted(plans, None).unwrap();
    t.settle();
    t.c.wait_can_post("bob", &plans, MAX).unwrap();
    t.say("owner", plans, "fish for all");
    let mut look = |who: &str, text: &str| {
        let core = t.core(who);
        let q = query(core, text);
        let page = core.search(&q, None, 10);
        (texts(&page), page.unreadable)
    };
    let (found, unreadable) = look("bob", "fish");
    assert_eq!(found, ["fish for all", "fish today"]);
    assert!(unreadable > 0);
    // Not where this one looked.
    assert_eq!(look("bob", "fish in:general").1, 0);
    let (found, unreadable) = look("carl", "fish in:plans");
    assert_eq!((found.len(), unreadable), (3, 0));
}

#[test]
fn being_let_in_and_getting_new_messages_shows_at_once() {
    let mut t = town(1111);
    let bob = t.id("bob");
    let ops = t.core("owner").create_channel("ops", true).unwrap();
    t.settle();
    t.say("owner", ops, "kettle one");
    assert!(t.find("bob", "kettle").is_empty());
    t.core("owner")
        .set_channel_members(ops, &[bob], &[])
        .unwrap();
    // He keeps searching meanwhile: first the message can't be read yet,
    // and the keys for it come without anything new being written.
    let mut unreadable = 0;
    for _ in 0..400 {
        let core = t.core("bob");
        let q = query(core, "kettle");
        unreadable = unreadable.max(core.search(&q, None, 10).unreadable);
        t.c.step().unwrap();
    }
    assert!(unreadable > 0, "he had it before its keys");
    assert_eq!(t.find("bob", "kettle"), ["kettle one"]);
    t.say("owner", ops, "kettle two");
    assert_eq!(t.find("bob", "kettle"), ["kettle two", "kettle one"]);
}

// ---------------------------------------------------------- privacy

#[test]
fn a_search_sends_nothing_and_writes_nothing() {
    let mut t = town(1112);
    let general = t.general;
    t.say("bob", general, "needle in the hay");
    let dir = t.c.nodes["carl"].dir.clone();
    let core = t.core("carl");
    core.drain().unwrap();
    let before = files_in(&dir);
    for text in ["needle", "nothing like it", "from:me hay", "has:file"] {
        find(core, text);
        core.messages_missing();
        assert!(core.drain().unwrap().is_empty(), "{text}: sent something");
    }
    assert_eq!(files_in(&dir), before, "changed something on disk");
}

/// Every file under `dir`, with its content.
fn files_in(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        if path.is_dir() {
            out.extend(files_in(&path));
        } else {
            // Windows doesn't let anyone read a locked file.
            let content = std::fs::read(&path).ok();
            out.push((path, content));
        }
    }
    out.sort();
    out
}

#[test]
fn nothing_is_kept_in_memory_before_the_first_search_or_after_closing() {
    let mut t = town(1113);
    let general = t.general;
    t.say("bob", general, "hello");
    assert_eq!(t.core("carl").search_docs(), 0);
    t.find("carl", "hello");
    assert!(t.core("carl").search_docs() > 0);
    t.c.restart("carl").unwrap();
    assert_eq!(t.core("carl").search_docs(), 0);
}

// ---------------------------------------------------------- matching

#[test]
fn words_accents_phrases_other_scripts_and_file_names() {
    let mut t = town(1114);
    let general = t.general;
    for text in [
        "Crème brûlée at the Café",
        "the quick brown fox",
        "brown is the quick one",
        "Привет, как дела",
        "明日は東京で会いましょう",
        "party 🎉 tonight",
        "it was ||the butler|| all along",
    ] {
        t.say("bob", general, text);
    }
    t.say_with_file("bob", general, "here you go", "Été à Paris.txt");
    for (search, want) in [
        ("creme", "Crème brûlée at the Café"),
        ("CAFE brul", "Crème brûlée at the Café"),
        ("\"quick brown\"", "the quick brown fox"),
        ("привет", "Привет, как дела"),
        ("東京", "明日は東京で会いましょう"),
        ("🎉", "party 🎉 tonight"),
        ("ete paris", "here you go"),
        ("butler", "it was ▒▒▒ all along"),
        ("has:file", "here you go"),
    ] {
        assert_eq!(t.find("carl", search), [want], "{search}");
    }
    assert_eq!(t.find("carl", "brown quick").len(), 2, "in any order");
    assert!(t.find("carl", "uick").is_empty(), "not inside a word");
    assert!(t.find("carl", "quick zebra").is_empty(), "all words");
}

#[test]
fn a_name_that_two_people_have_isnt_guessed() {
    let mut t = town(1115);
    let general = t.general;
    t.core("bob").set_profile("Ana", None).unwrap();
    // A Cyrillic А.
    t.core("carl").set_profile("Аna", None).unwrap();
    t.core("owner").set_profile("Dora", None).unwrap();
    t.settle();
    for who in ["bob", "carl", "owner"] {
        t.say(who, general, "hi all");
    }
    let mut both = vec![t.id("bob"), t.id("carl")];
    let (bob, dora) = (t.id("bob"), t.id("owner"));
    both.sort();
    let core = t.core("owner");
    core.search(&Query::default(), None, 1);
    let who = |s: &str| match core.read_filters(&parse(s).filters).remove(0).found {
        Found::People(mut p) => {
            p.sort();
            p
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(who("from:ana"), both);
    assert_eq!(who("from:\u{410}NA"), both, "typed with the other letter");
    assert_eq!(who("from:dor"), [dora], "the start of a name");
    assert_eq!(who("from:me"), [dora]);
    assert_eq!(who("from:nobody"), []);
    assert_eq!(who(&format!("from:member-{}", &bob.to_hex()[..8])), [bob]);
    let f = core.read_filters(&parse("hi from:ana").filters);
    assert_eq!(apply(Query::default(), &f), None);
    assert_eq!(find(core, "hi from:dora"), ["hi all"]);
    // A private nickname is a name too, for whoever gave it.
    core.set_nickname(bob, Some("Bobby")).unwrap();
    assert_eq!(find(core, "from:bobby hi").len(), 1);
}

// ------------------------------------------------------------ paging

#[test]
fn pages_stay_put_while_new_messages_arrive() {
    let mut t = town(1116);
    let general = t.general;
    for i in 0..25 {
        t.core("bob").say(general, &format!("note {i}")).unwrap();
    }
    t.settle();
    let mut seen: Vec<String> = Vec::new();
    let mut before: Option<Place> = None;
    for round in 0.. {
        let core = t.core("carl");
        let q = query(core, "note");
        let page = core.search(&q, before, 10);
        assert_eq!(page.found, 25 + 3 * round);
        seen.extend(texts(&page));
        before = page.hits.last().map(|h| (h.ts, h.id));
        if !page.more {
            break;
        }
        for i in 0..3 {
            t.core("bob")
                .say(general, &format!("note new {round} {i}"))
                .unwrap();
        }
        t.settle();
    }
    // Every old one once, whatever came in between. Messages of the same
    // millisecond are ordered by ID.
    assert_eq!(seen.len(), 25);
    let mut sorted = seen.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 25);
    assert!(!seen.iter().any(|s| s.contains("new")));
}

#[test]
fn newest_first_by_time_then_id() {
    let mut t = town(1117);
    let general = t.general;
    t.core("bob").set_clock(|| 1_000);
    t.say("bob", general, "same one");
    t.say("bob", general, "same two");
    t.core("bob").set_clock(now_ms);
    t.say("bob", general, "same three");
    let core = t.core("carl");
    let q = query(core, "same");
    let all = core.search(&q, None, 10).hits;
    assert_eq!(plain(&all[0].text), "same three");
    assert!(
        all.windows(2)
            .all(|w| (w[0].ts, w[0].id) > (w[1].ts, w[1].id))
    );
    // One at a time gives the same.
    let mut before = None;
    for want in &all {
        let page = core.search(&q, before, 1);
        assert_eq!(page.hits, std::slice::from_ref(want));
        before = Some((want.ts, want.id));
    }
}

// ------------------------------------------------------- performance

#[cfg(target_os = "linux")]
fn memory_kb() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|l| l.trim().split(' ').next()?.parse().ok())
        .unwrap_or(0)
}

#[cfg(not(target_os = "linux"))]
fn memory_kb() -> u64 {
    0
}

const WORDS: [&str; 16] = [
    "garden", "deploy", "coffee", "tonight", "Straße", "map", "server", "picnic", "blue", "ladder",
    "crème", "music", "train", "window", "paper", "river",
];

/// 20,000 messages: `--nocapture` prints the measurements. The bounds are
/// far above what any machine should need.
#[test]
fn twenty_thousand_messages() {
    let n = 20_000;
    let mut t = town(1118);
    let general = t.general;
    let mut core = t.c.take_core("owner").unwrap();
    core.drain().unwrap();
    let start = Instant::now();
    for i in 0..n {
        let w = |k: usize| WORDS[(i / k + i * k) % WORDS.len()];
        let text = format!(
            "{} {} {} and {} for number{i}, then {} {}",
            w(1),
            w(3),
            w(5),
            w(7),
            w(11),
            w(13)
        );
        // `say` without saving the profile each time.
        let body = Body::Message(pooch_wire::body::Message {
            text,
            ..Default::default()
        });
        let seq = core.profile.config.next_seq;
        core.profile.config.next_seq += 1;
        core.groups
            .post_with_seq(&mut core.node, &core.profile, general, &body, now_ms(), seq)
            .unwrap();
    }
    core.drain().unwrap();
    println!("writing them: {:?}", start.elapsed());

    let start = Instant::now();
    core.view(&general).unwrap();
    println!("one look at the channel: {:?}", start.elapsed());

    let before = memory_kb();
    let (start, mut steps, mut longest) = (Instant::now(), 0, Duration::ZERO);
    loop {
        let step = Instant::now();
        let ready = core.search_ready(Duration::from_millis(12));
        longest = longest.max(step.elapsed());
        steps += 1;
        if ready {
            break;
        }
    }
    let ready = start.elapsed();
    println!(
        "getting ready: {ready:?} in {steps} steps, the longest {longest:?}, {} KB",
        memory_kb().saturating_sub(before)
    );
    assert!(steps > 1, "in one go");
    assert!(ready < Duration::from_secs(120), "{ready:?}");

    for (text, want) in [
        ("number19999", 1),
        ("creme", 0),
        ("number1", 11_111),
        ("zebra", 0),
    ] {
        let q = query(&mut core, text);
        let start = Instant::now();
        let page = core.search(&q, None, 25);
        let took = start.elapsed();
        println!("{text:?}: {} found in {took:?}", page.found);
        assert!(page.found == want || text == "creme" && page.found > 0);
        assert!(took < Duration::from_secs(10), "{took:?}");
    }
    core.say(general, "one more zebra").unwrap();
    let start = Instant::now();
    assert_eq!(find(&mut core, "zebra"), ["one more zebra"]);
    let took = start.elapsed();
    println!("after a new message: {took:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

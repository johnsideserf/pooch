//! The `pooch` commands for keeping order (spike 10), run for real: a
//! community hosted on this computer only, its owner and one guest, each
//! command its own process.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

struct Town {
    dir: PathBuf,
    host: Child,
    link: String,
}

impl Drop for Town {
    fn drop(&mut self) {
        let _ = self.host.kill();
        let _ = self.host.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `pooch`, with as little stack for its main thread as Windows gives it
/// (1 MB), so that running out of it shows on every system.
fn command() -> Command {
    let bin = env!("CARGO_BIN_EXE_pooch");
    if cfg!(unix) {
        let mut c = Command::new("sh");
        c.args(["-c", "ulimit -s 1024 && exec \"$0\" \"$@\"", bin]);
        c
    } else {
        Command::new(bin)
    }
}

fn pooch(data: &Path) -> Command {
    let mut c = command();
    c.arg("--data-dir").arg(data).stdin(Stdio::null());
    c
}

fn a_link(s: &str) -> Option<String> {
    s.split_whitespace()
        .find(|w| w.starts_with("https://pooch.chat/"))
        .map(str::to_string)
}

impl Town {
    fn start(name: &str) -> Town {
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut host = pooch(&dir.join("ana"))
            .args(["host", "--yes", "--local", "--name", "pack"])
            .args(["--your-name", "Ana", "--run-for", "300"])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(host.stdout.take().unwrap()).lines();
        // Nobody can be invited before Ana has saved her recovery code.
        out.by_ref()
            .map_while(Result::ok)
            .find(|l| l.contains("`pooch recovery save`"))
            .expect("the host says what to do first");
        let link = std::thread::scope(|s| {
            let saved = s.spawn(|| {
                let mut save = pooch(&dir.join("ana"));
                common::type_code(save.args(["recovery", "save"]), "")
            });
            let link = out.by_ref().map_while(Result::ok).find_map(|l| a_link(&l));
            let saved = saved.join().unwrap();
            assert!(saved.ok, "{}", saved.said);
            link.expect("the host prints an invite link")
        });
        // Keep reading, or the host blocks on a full pipe.
        std::thread::spawn(move || for _ in out {});
        Town { dir, host, link }
    }

    fn run(&self, who: &str, args: &[&str]) -> (bool, String) {
        let o = pooch(&self.dir.join(who)).args(args).output().unwrap();
        let text = [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
        (o.status.success(), text.concat())
    }

    /// Runs a command that must work, and returns what it said.
    fn ok(&self, who: &str, args: &[&str]) -> String {
        let (ok, text) = self.run(who, args);
        assert!(ok, "{who}: pooch {args:?} failed:\n{text}");
        text
    }

    /// Reads #general until it says `text`: someone else's message, and
    /// the key for it, may still be on their way.
    fn read_until(&self, who: &str, text: &str) -> String {
        let mut said = String::new();
        for _ in 0..20 {
            said = self.ok(who, &["read", "general", "--ids"]);
            if said.contains(text) {
                return said;
            }
        }
        panic!("{who} never saw \"{text}\":\n{said}");
    }

    /// Runs a command that must fail, saying `why`.
    fn refused(&self, who: &str, args: &[&str], why: &str) {
        let (ok, text) = self.run(who, args);
        assert!(!ok, "{who}: pooch {args:?} worked:\n{text}");
        assert!(text.contains(why), "{who}: pooch {args:?} said:\n{text}");
    }
}

/// The ID `pooch read --ids` shows for the message with `text`.
fn id_of(read: &str, text: &str) -> String {
    read.lines()
        .find(|l| l.contains(text))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or_else(|| panic!("no \"{text}\" in:\n{read}"))
        .to_string()
}

#[test]
fn checking_people_from_the_command_line() {
    let t = Town::start("checking");
    t.ok("ben", &["join", &t.link, "--name", "Ben"]);
    t.ok("eve", &["join", &t.link, "--name", "Eve"]);
    for (who, hello) in [("ben", "ben is here"), ("eve", "eve is here")] {
        t.ok(who, &["say", "general", hello]);
        t.read_until("ana", hello);
    }
    t.ok("ana", &["channel", "create", "plans", "--restricted"]);

    // Both see the same number.
    let digits = |s: &str| -> Vec<String> {
        s.split_whitespace()
            .filter(|w| w.len() == 5 && w.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_string)
            .collect()
    };
    let anas = t.ok("ana", &["member", "check", "Ben"]);
    assert_eq!(digits(&anas).len(), 12, "{anas}");
    assert!(anas.contains("--match") && anas.contains("in person or on a call"));
    assert_eq!(
        digits(&anas),
        digits(&t.ok("ben", &["member", "check", "Ana"]))
    );
    // `pooch verify` still shows it.
    assert_eq!(digits(&anas), digits(&t.ok("ana", &["verify", "Ben"])));

    let line = |who: &str| -> String {
        let all = t.ok("ana", &["members"]);
        let l = all.lines().find(|l| l.contains(who));
        l.unwrap_or_else(|| panic!("no {who} in:\n{all}")).into()
    };
    let checked = "you compared numbers on";
    assert!(!line("Ben").contains(checked));
    let said = t.ok("ana", &["member", "check", "Ben", "--match"]);
    assert!(said.contains("Only this computer knows"), "{said}");
    assert!(line("Ben").contains(checked) && !line("Eve").contains(checked));
    let bens = t.ok("ben", &["members"]);
    assert!(!bens.contains(checked), "that is Ana's alone:\n{bens}");

    // Eve takes Ben's name, with a Cyrillic е.
    t.ok("eve", &["profile", "--name", "B\u{435}n"]);
    let this_is_not = "This is not the Ben you checked.";
    let mut eve = String::new();
    for _ in 0..20 {
        eve = line("B\u{435}n");
        if eve.contains(this_is_not) {
            break;
        }
    }
    assert!(eve.contains(this_is_not), "{eve}");
    // A name that could be either is never guessed: the answer has IDs.
    let (ok, text) = t.run("ana", &["member", "check", "Ben", "--match"]);
    assert!(!ok && text.matches("(member-").count() == 2, "{text}");
    let id = eve
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .find(|w| w.starts_with("member-"))
        .unwrap_or_else(|| panic!("no ID in {eve}"));
    assert_eq!(id.len(), "member-".len() + 16, "{id}");

    // Before a role or a restricted channel, Pooch asks.
    t.refused("ana", &["member", "role", id, "moderator"], this_is_not);
    t.refused("ana", &["channel", "add", "plans", id], this_is_not);
    t.refused("ana", &["channel", "restrict", "general", id], this_is_not);
    assert!(line("B\u{435}n").contains(" member "), "still a member");
    let dm = t.ok("ana", &["dm", id]);
    assert!(dm.contains(this_is_not), "{dm}");
    t.ok("ana", &["channel", "add", "plans", id, "--yes"]);

    let said = t.ok("ana", &["member", "check", id, "--no-match"]);
    assert!(said.contains("don't share anything private"), "{said}");
    assert!(line("B\u{435}n").contains("didn't match"));
    t.ok("ana", &["member", "check", id, "--undo"]);
    assert!(!line("B\u{435}n").contains("didn't match"));
    let (ok, text) = t.run("ana", &["member", "check", "Eve", "--match", "--undo"]);
    assert!(!ok && text.contains("cannot be used with"), "{text}");
}

#[test]
fn keeping_order_from_the_command_line() {
    let t = Town::start("keeping-order");
    t.ok("ben", &["join", &t.link, "--name", "Ben"]);
    t.ok("ben", &["say", "general", "buy my thing"]);
    t.ok("ana", &["say", "general", "welcome all"]);

    // Ben is an ordinary member.
    let anas = id_of(&t.read_until("ben", "welcome all"), "welcome all");
    let only = "Only moderators, admins and the owner";
    t.refused(
        "ben",
        &["message", "delete", "general", &anas, "--yes"],
        only,
    );
    t.refused("ben", &["member", "remove", "Ana", "--yes"], "owner");
    t.refused("ben", &["member", "links-off"], only);
    t.refused("ben", &["moderation", "log"], "The moderation log is for");

    // Without a terminal, nothing that can't be taken back happens by
    // itself.
    let bens = id_of(&t.read_until("ana", "buy my thing"), "buy my thing");
    t.refused("ana", &["message", "delete", "general", &bens], "--yes");
    t.refused("ana", &["member", "ban", "Ben"], "--yes");
    let said = t.ok("ana", &["message", "delete", "general", &bens, "--yes"]);
    assert!(said.contains("Deleted."), "{said}");
    let read = t.read_until("ben", "you: (removed by a moderator)");
    assert!(!read.contains("buy my thing"), "{read}");

    // The community's own server stays, also by way of "undo".
    let list = t.ok("ana", &["recovery", "review", "--all"]);
    let lines: Vec<&str> = list.lines().collect();
    for what in ["added the server", "made the server an admin"] {
        let at = lines.iter().position(|l| l.contains(what));
        let at = at.unwrap_or_else(|| panic!("no \"{what}\" in:\n{list}"));
        assert!(lines[at + 1].contains("you can't undo this"), "{list}");
        let id = lines[at].split_whitespace().next().unwrap();
        t.refused("ana", &["recovery", "review", "--undo", id], "own server");
    }

    let said = t.ok("ana", &["member", "role", "Ben", "moderator"]);
    assert!(said.contains("Ben is now a moderator."), "{said}");
    t.ok("ana", &["member", "role", "Ben", "member"]);

    // Removed: told so, and back with a new link only.
    let said = t.ok("ana", &["member", "remove", "Ben", "--yes"]);
    assert!(said.contains("Removed Ben."), "{said}");
    let said = t.ok("ben", &["read", "general"]);
    assert!(
        said.contains("You've been removed from this community."),
        "{said}"
    );
    assert!(said.contains("welcome all"), "history stays: {said}");
    t.refused("ben", &["say", "general", "hello?"], "You've been removed");
    t.refused("ben", &["join", &t.link], "after this invite link was made");

    // Banned after all, though he's out already: by name, then by ID.
    let said = t.ok("ana", &["member", "ban", "Ben", "--keep-links", "--yes"]);
    assert!(said.contains("They aren't in the community now."), "{said}");
    assert!(said.contains("Banned Ben."), "{said}");
    let said = t.ok("ana", &["member", "banned"]);
    let id = said
        .split(['[', ']'])
        .nth(1)
        .expect("the key name")
        .to_string();
    t.ok("ana", &["member", "unban", "Ben"]);
    t.ok("ana", &["member", "ban", &id, "--keep-links", "--yes"]);
    t.refused("ana", &["member", "ban", &id, "--yes"], "already banned");
    t.ok("ana", &["member", "unban", &id]);

    let new = a_link(&t.ok("ana", &["invite"])).unwrap();
    t.ok("ben", &["join", &new]);
    t.ok("ben", &["say", "general", "one more thing"]);

    // Banned, with a clean-up; the links go too.
    let said = t.ok(
        "ana",
        &["member", "ban", "Ben", "--delete", "hour", "--yes"],
    );
    for want in ["Banned Ben.", "Turned off 2 open", "Deleted 1 message(s)."] {
        assert!(said.contains(want), "no \"{want}\" in:\n{said}");
    }
    let said = t.ok("ana", &["member", "banned"]);
    assert!(
        said.contains("Ben [member-") && said.contains("banned by you"),
        "{said}"
    );
    let new = a_link(&t.ok("ana", &["invite"])).unwrap();
    t.refused("ben", &["join", &new], "banned");
    let said = t.ok("ana", &["member", "unban", "Ben"]);
    assert!(said.contains("They aren't back by that"), "{said}");
    t.refused("ana", &["member", "unban", "Ben"], "Nobody banned matches");
    let said = t.ok("ana", &["member", "review"]);
    assert!(said.contains("Nothing is waiting"), "{said}");

    let log = t.ok("ana", &["moderation", "log"]);
    let at: Vec<usize> = [
        "you deleted a message by Ben in #general",
        "you made Ben a moderator (before: member)",
        "you made Ben an ordinary member (before: moderator)",
        "you removed Ben",
        "you banned Ben",
        "you lifted the ban on Ben",
    ]
    .iter()
    .map(|l| {
        log.find(l)
            .unwrap_or_else(|| panic!("no \"{l}\" in:\n{log}"))
    })
    .collect();
    assert!(at.is_sorted(), "oldest first:\n{log}");
}

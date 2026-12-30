//! `pooch device list` and `pooch device remove` (spike 15), run for real:
//! a community hosted on this computer only, Ben's laptop, and the devices
//! he links to it, each command its own process.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::{BufRead, BufReader, Write};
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

impl Town {
    fn start(name: &str) -> Town {
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut host = pooch(&dir.join("ana"))
            .args(["host", "--yes", "--local", "--name", name])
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
        let a_link = |l: String| {
            l.split_whitespace()
                .find(|w| w.starts_with("https://pooch.chat/"))
                .map(str::to_string)
        };
        let link = std::thread::scope(|s| {
            let saved = s.spawn(|| {
                let mut save = pooch(&dir.join("ana"));
                common::type_code(save.args(["recovery", "save"]), "")
            });
            let link = out.by_ref().map_while(Result::ok).find_map(a_link);
            let saved = saved.join().unwrap();
            assert!(saved.ok, "{}", saved.said);
            link.expect("the host prints an invite link")
        });
        // Keep reading, or the host blocks on a full pipe.
        std::thread::spawn(move || for _ in out {});
        Town { dir, host, link }
    }

    fn run(&self, who: &str, args: &[&str]) -> (bool, String) {
        let r = self.apart(who, args);
        (r.code == Some(0), r.out + &r.err)
    }

    /// What a script sees, and what a person sees besides.
    fn apart(&self, who: &str, args: &[&str]) -> Ran {
        let o = pooch(&self.dir.join(who)).args(args).output().unwrap();
        let [out, err] = [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
        Ran {
            code: o.status.code(),
            out,
            err,
        }
    }

    /// Runs a command that must work, and returns what it said.
    fn ok(&self, who: &str, args: &[&str]) -> String {
        let (ok, text) = self.run(who, args);
        assert!(ok, "{who}: pooch {args:?} failed:\n{text}");
        text
    }

    /// Runs a command that must fail, saying `why`.
    fn refused(&self, who: &str, args: &[&str], why: &str) {
        let (ok, text) = self.run(who, args);
        assert!(!ok, "{who}: pooch {args:?} worked:\n{text}");
        assert!(text.contains(why), "{who}: pooch {args:?} said:\n{text}");
    }

    /// Links the data folder `new` as another device of the one at `old`,
    /// with both commands running side by side as two people-sized steps.
    fn link_device(&self, old: &str, new: &str, name: &str) {
        let mut add = pooch(&self.dir.join(old))
            .args(["device", "add"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut stdin = add.stdin.take().unwrap();
        stdin.write_all(b"y\n").unwrap();
        let mut out = BufReader::new(add.stdout.take().unwrap()).lines();
        let code = out
            .by_ref()
            .map_while(Result::ok)
            .find_map(|l| {
                l.trim()
                    .strip_prefix("pooch device link ")
                    .map(str::to_string)
            })
            .expect("it shows a code");
        let rest = std::thread::spawn(move || {
            let lines: Vec<String> = out.map_while(Result::ok).collect();
            lines.join("\n")
        });
        self.ok(new, &["device", "link", &code, "--device-name", name]);
        let status = add.wait().unwrap();
        let said = rest.join().unwrap();
        assert!(status.success() && said.contains(name), "{said}");
    }

    /// Reads #general until it says `text`: someone else's message, and
    /// the key for it, may still be on their way.
    fn read_until(&self, who: &str, text: &str) {
        let mut said = String::new();
        for _ in 0..20 {
            said = self.ok(who, &["read", "general"]);
            if said.contains(text) {
                return;
            }
        }
        panic!("{who} never saw \"{text}\":\n{said}");
    }

    /// The devices `who` lists, one line each.
    fn devices(&self, who: &str) -> Vec<String> {
        let all = self.ok(who, &["device", "list"]);
        let lines = all.lines().map(str::trim);
        lines
            // Those that aren't theirs any more come after this (spike 16).
            .take_while(|l| !l.starts_with("No longer yours"))
            .filter(|l| l.starts_with("device-"))
            .map(str::to_string)
            .collect()
    }
}

struct Ran {
    code: Option<i32>,
    out: String,
    err: String,
}

const OUT: &str = "This device was removed from your account";

const CHANGED: &str = "changed since you last looked";

/// Spike 16. Ben is in two communities with a laptop ("ben") and a phone,
/// and the phone adds a tablet to both.
#[test]
fn a_command_says_once_you_look_that_your_devices_changed() {
    fn within<'a>(args: &[&'a str], community: &'a str) -> Vec<&'a str> {
        [args, &["--community", community]].concat()
    }
    let t = Town::start("pack");
    let other = Town::start("club");
    t.ok("ben", &["join", &t.link, "--name", "Ben"]);
    t.ok("ben", &["join", &other.link, "--name", "Ben"]);
    let say = ["say", "general", "from the laptop"];
    t.ok("ben", &within(&say, "pack"));
    t.link_device("ben", "phone", "Pixel");
    let read = within(&["read", "general"], "pack");
    // It did that itself.
    assert_eq!(t.apart("ben", &read).err, "");
    t.link_device("phone", "tablet", "Slate");

    // Until you look, every command says so, and only on stderr.
    let mut told = Vec::new();
    for _ in 0..2 {
        let r = t.apart("ben", &read);
        assert_eq!(r.code, Some(0));
        assert_eq!(r.err.lines().count(), 1, "one line: {}", r.err);
        assert!(r.err.contains("in pack") && r.err.contains(CHANGED));
        assert!(r.err.contains("1 added"), "{}", r.err);
        assert!(!r.out.contains(CHANGED), "{}", r.out);
        told.push(r.out);
    }
    // A command that fails, fails in the same way.
    let wrong = within(&["read", "nowhere"], "pack");
    let failed = t.apart("ben", &wrong);
    assert!(failed.err.contains(CHANGED), "{}", failed.err);

    // Looking: marked in the list, which needs no line of its own.
    let look = within(&["device", "list"], "pack");
    let r = t.apart("ben", &look);
    assert_eq!((r.code, r.err.as_str()), (Some(0), ""));
    let new: Vec<&str> = r.out.lines().filter(|l| l.contains("← new")).collect();
    assert_eq!(new.len(), 1, "{}", r.out);
    assert!(new[0].trim().starts_with("device-"), "{}", new[0]);

    let r = t.apart("ben", &read);
    assert_eq!(r.err, "", "you looked");
    assert!(told.iter().all(|out| *out == r.out), "stdout is the same");
    let r = t.apart("ben", &wrong);
    assert_eq!((r.code, r.out), (failed.code, failed.out));
    assert!(!r.err.contains(CHANGED));
    let list = t.ok("ben", &look);
    assert!(!list.contains("← new"), "{list}");

    // The other community has its own news, and still has them.
    let r = t.apart("ben", &within(&["read", "general"], "club"));
    assert!(r.err.contains("in club") && r.err.contains("1 added"));

    // Neither the phone, which did it, nor the tablet, to which it is
    // history.
    for who in ["phone", "tablet"] {
        assert_eq!(t.apart(who, &read).err, "", "{who}");
    }

    // Gone again, in one of them.
    let tablet = new[0].split_whitespace().next().unwrap();
    let remove = ["device", "remove", tablet, "--yes"];
    t.ok("phone", &within(&remove, "pack"));
    let r = t.apart("ben", &read);
    assert!(r.err.contains("1 removed"), "{}", r.err);
    let list = t.ok("ben", &look);
    let line = format!("{tablet}  removed ");
    assert!(list.contains("No longer yours") && list.contains(&line));
    assert_eq!(t.apart("ben", &read).err, "");
}

/// Spike 17, third review, note b: removed while the community can't be
/// reached, the phone is still in the list, and it says why.
#[test]
fn a_device_that_is_being_removed_says_so_in_the_list() {
    let mut t = Town::start("leaving");
    t.ok("ben", &["join", &t.link, "--name", "Ben"]);
    t.link_device("ben", "phone", "Pixel");
    t.host.kill().unwrap();
    t.host.wait().unwrap();
    t.ok("ben", &["device", "remove", "pixel", "--yes"]);
    let all = t.devices("ben");
    let is = |l: &&String| l.contains("being removed");
    assert_eq!(all.iter().filter(is).count(), 1, "{all:?}");
    assert!(all.iter().any(|l| is(&l) && l.contains("Pixel")), "{all:?}");
}

#[test]
fn listing_and_removing_devices_from_the_command_line() {
    let t = Town::start("devices");
    t.ok("ben", &["join", &t.link, "--name", "Ben"]);
    t.ok("ben", &["say", "general", "from the laptop"]);
    t.refused("ben", &["device", "remove", "nothing"], "None of your");

    // The last one, by mistake.
    let only = t.devices("ben");
    assert_eq!(only.len(), 1, "{only:?}");
    assert!(only[0].contains("your first device (you're using this one)"));
    let laptop = only[0].split_whitespace().next().unwrap().to_string();
    let last = "your only device";
    t.refused("ben", &["device", "remove", &laptop, "--yes"], last);
    let this = ["device", "remove", &laptop, "--this-device", "--yes"];
    t.refused("ben", &this, last);

    t.link_device("ben", "phone", "Pixel");
    t.link_device("ben", "tablet", "Pixel");
    for who in ["phone", "tablet"] {
        t.read_until(who, "from the laptop");
    }
    let all = t.devices("ben");
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all[1].contains("\"Pixel\"") && all[1].contains(&format!("by {laptop}")));
    let phone = all[1].split_whitespace().next().unwrap().to_string();
    let tablet = all[2].split_whitespace().next().unwrap().to_string();

    // Never a guess, never without asking, and not the one in use.
    t.refused("ben", &["device", "remove", "pixel"], "More than one");
    let (ok, said) = t.run("ben", &["device", "remove", &phone]);
    assert!(!ok && said.contains("Add --yes"), "{said}");
    for honest in [
        "can't be undone",
        "keeps what it already has",
        "can still try to remove your other devices",
    ] {
        assert!(said.contains(honest), "no \"{honest}\" in:\n{said}");
    }
    t.refused("ben", &["device", "remove", &laptop, "--yes"], "using now");
    assert_eq!(t.devices("ben").len(), 3, "nothing was removed yet");

    let said = t.ok("ben", &["device", "remove", &phone, "--yes"]);
    assert!(said.contains("Removed") && !said.contains("Saved on this computer"));
    assert_eq!(t.devices("ben").len(), 2);

    // The phone says so, keeps its history, and gets nothing new.
    t.ok("ben", &["say", "general", "after the phone"]);
    t.read_until("tablet", "after the phone");
    for _ in 0..2 {
        let said = t.ok("phone", &["read", "general"]);
        assert!(said.contains(OUT), "{said}");
        assert!(said.contains("from the laptop"), "{said}");
        assert!(!said.contains("after the phone"), "{said}");
    }
    t.refused("phone", &["say", "general", "still here"], OUT);
    t.refused("phone", &["device", "remove", &tablet, "--yes"], OUT);
    assert_eq!(t.devices("ben").len(), 2);

    // The one in use, on purpose.
    let bye = ["device", "remove", &tablet, "--this-device", "--yes"];
    let said = t.ok("tablet", &bye);
    assert!(said.contains(OUT), "{said}");
    assert!(t.ok("tablet", &["read", "general"]).contains(OUT));
    t.ok("ben", &["say", "general", "alone again"]);
    let left = t.devices("ben");
    assert_eq!(left.len(), 1, "{left:?}");
    t.read_until("ana", "alone again");
}

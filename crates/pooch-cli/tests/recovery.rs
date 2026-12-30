//! `pooch recovery` (spike 17), run for real: a community hosted on this
//! computer only, and each command its own process. Every code is typed on
//! stdin.

#![allow(clippy::unwrap_used)]

mod common;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use common::{Typed, type_code};

/// `pooch`, with as little stack for its main thread as Windows gives it.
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

struct Town {
    dir: PathBuf,
    host: Child,
    out: Option<std::io::Lines<BufReader<std::process::ChildStdout>>>,
}

impl Drop for Town {
    fn drop(&mut self) {
        let _ = self.host.kill();
        let _ = self.host.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Town {
    /// Ana hosts, and hasn't saved her code.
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
        out.by_ref()
            .map_while(Result::ok)
            .find(|l| l.contains("`pooch recovery save`"))
            .expect("the host says what to do first");
        let out = Some(out);
        Town { dir, host, out }
    }

    /// Ana saves her code, and the host prints an invite link.
    fn save_and_invite(&mut self) -> (Typed, String) {
        let mut out = self.out.take().unwrap();
        // The rest of the output is read all the time, or the host blocks
        // on a full pipe.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for l in out.by_ref().map_while(Result::ok) {
                let link = l
                    .split_whitespace()
                    .find(|w| w.starts_with("https://pooch.chat/"));
                if let Some(link) = link {
                    let _ = tx.send(link.to_string());
                }
            }
        });
        let saved = self.typed("ana", &["recovery", "save"], "");
        assert!(saved.ok, "{}", saved.said);
        let wait = std::time::Duration::from_secs(60);
        let link = rx.recv_timeout(wait);
        let link = link.unwrap_or_else(|_| panic!("no link; saving said:\n{}", saved.said));
        (saved, link)
    }

    fn typed(&self, who: &str, args: &[&str], first: &str) -> Typed {
        type_code(pooch(&self.dir.join(who)).args(args), first)
    }

    fn run(&self, who: &str, args: &[&str]) -> (bool, String) {
        let o = pooch(&self.dir.join(who)).args(args).output().unwrap();
        let text = [o.stdout, o.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
        (o.status.success(), text.concat())
    }

    fn ok(&self, who: &str, args: &[&str]) -> String {
        let (ok, text) = self.run(who, args);
        assert!(ok, "{who}: pooch {args:?} failed:\n{text}");
        text
    }

    fn refused(&self, who: &str, args: &[&str], why: &str) -> String {
        let (ok, text) = self.run(who, args);
        assert!(!ok, "{who}: pooch {args:?} worked:\n{text}");
        assert!(text.contains(why), "{who}: pooch {args:?} said:\n{text}");
        text
    }

    fn read_until(&self, who: &str, text: &str) -> String {
        let mut said = String::new();
        for _ in 0..20 {
            said = self.ok(who, &["read", "general"]);
            if said.contains(text) {
                return said;
            }
        }
        panic!("{who} never saw \"{text}\":\n{said}");
    }

    fn link_device(&self, old: &str, new: &str) {
        use std::io::Write;
        let mut add = pooch(&self.dir.join(old))
            .args(["device", "add"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        add.stdin.take().unwrap().write_all(b"y\n").unwrap();
        let mut out = BufReader::new(add.stdout.take().unwrap()).lines();
        let code = out
            .by_ref()
            .map_while(Result::ok)
            .find_map(|l| Some(l.trim().strip_prefix("pooch device link ")?.to_string()))
            .expect("it shows a code");
        let rest = std::thread::spawn(move || out.map_while(Result::ok).count());
        self.ok(new, &["device", "link", &code, "--device-name", new]);
        assert!(add.wait().unwrap().success());
        rest.join().unwrap();
    }

    fn files_with(&self, code: &str) -> Vec<String> {
        let plain = code.replace('-', "");
        let forms = [code.to_string(), plain.to_lowercase(), plain];
        let (mut open, mut hits, mut seen) = (vec![self.dir.clone()], Vec::new(), 0);
        while let Some(d) = open.pop() {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    open.push(p);
                    continue;
                }
                seen += 1;
                // A file that is locked can't be read on Windows.
                let b = std::fs::read(&p).unwrap_or_default();
                let has = |f: &String| b.windows(f.len()).any(|w| w == f.as_bytes());
                if forms.iter().any(has) {
                    hits.push(p.display().to_string());
                }
                if p.file_name().is_some_and(|n| n == "recovery-code.waiting") {
                    hits.push(p.display().to_string());
                }
                // What a join keeps until it is over has a code in it.
                if p.parent().is_some_and(|d| d.ends_with("joining")) {
                    hits.push(p.display().to_string());
                }
            }
        }
        assert!(seen > 5);
        hits
    }
}

/// The owner's rule, and that everybody else may do without.
#[test]
fn the_owner_saves_a_code_before_inviting_and_others_may_skip_it() {
    let mut t = Town::start("owner-code");
    let why = "has to save their recovery code first";
    let said = t.refused("ana", &["invite"], why);
    assert!(said.contains("pooch recovery save"), "{said}");
    t.refused("ana", &["recovery", "skip", "--yes"], "You're the owner");
    let said = t.ok("ana", &["recovery", "status"]);
    assert!(said.contains("waits to be saved") && said.contains("nobody can be invited"));
    // Shown, but not given back: it isn't saved.
    let (ok, said) = t.run("ana", &["recovery", "save"]);
    assert!(!ok && said.contains("still waits on this device"), "{said}");
    t.refused("ana", &["invite"], why);

    let (saved, link) = t.save_and_invite();
    assert!(saved.address.starts_with("pooch-at:"), "{}", saved.said);
    assert!(saved.said.contains("isn't on this device any more"));
    t.ok("ana", &["invite"]);
    let said = t.ok("ana", &["recovery", "status"]);
    assert!(said.contains("You saved your recovery code"), "{said}");
    t.refused(
        "ana",
        &["recovery", "save"],
        "saved your recovery code already",
    );

    let said = t.ok("ben", &["join", &link, "--name", "Ben"]);
    assert!(said.contains("pooch recovery save"), "{said}");
    t.refused("ben", &["recovery", "skip"], "--yes");
    t.ok("ben", &["recovery", "skip", "--yes"]);
    let said = t.ok("ben", &["recovery", "status"]);
    assert!(said.contains("chose to go without"), "{said}");
    t.refused("ben", &["recovery", "save"], "chose to go without");
}

/// The whole story: Ben's phone is stolen, the thief throws his laptop out,
/// and Ben gets back in with a sheet of paper on a computer that never saw
/// the community.
#[test]
fn ben_gets_his_account_back_with_what_he_wrote_down() {
    let mut t = Town::start("lockout");
    let (_, link) = t.save_and_invite();
    t.ok("ben", &["join", &link, "--name", "Ben"]);
    t.ok("ben", &["say", "general", "from the laptop"]);
    let paper = t.typed("ben", &["recovery", "save"], "");
    assert!(paper.ok, "{}", paper.said);
    assert_eq!(t.files_with(&paper.code), [""; 0]);
    t.link_device("ben", "phone");
    t.read_until("phone", "from the laptop");
    let list = t.ok("phone", &["device", "list"]);
    let laptop = list
        .lines()
        .find(|l| l.contains("your first device"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .to_string();
    t.ok("phone", &["device", "remove", &laptop, "--yes"]);
    t.ok("phone", &["profile", "--name", "Ben the fool"]);
    t.read_until("ana", "Ben the fool");
    let out = "This device was removed from your account";
    assert!(t.ok("ben", &["read", "general"]).contains(out));

    let use_it = ["recovery", "use", &paper.address, "--yes"];
    // Nothing he typed wrong is said back, or sent.
    let mut typo = paper.code.clone().into_bytes();
    typo[0] = if typo[0] == b'7' { b'8' } else { b'7' };
    let typo = String::from_utf8(typo).unwrap();
    let r = t.typed("new", &use_it, &format!("{typo}\n"));
    assert!(!r.ok && r.said.contains("typing mistake"), "{}", r.said);
    assert!(!r.said.contains(&typo) && !r.said.contains("Asking"));
    // Without --yes there is nobody to ask here: it says what would happen.
    let look = &use_it[..3];
    let r = t.typed("new", look, &format!("{}\n", paper.code));
    assert!(
        !r.ok && r.said.contains("you're Ben the fool, a member"),
        "{}",
        r.said
    );
    assert!(r.said.contains("won't be your devices"), "{}", r.said);
    assert!(r.said.contains("All of it stays"), "{}", r.said);
    assert!(r.said.contains("Ben the fool\n"), "{}", r.said);
    assert!(
        t.ok("phone", &["read", "general"])
            .contains("from the laptop")
    );

    let r = t.typed("new", &use_it, &format!("{}\n", paper.code.to_lowercase()));
    assert!(r.ok, "{}", r.said);
    assert!(r.said.contains("You're back in lockout"), "{}", r.said);
    assert!(!r.said.contains(&paper.code), "never printed back");
    assert!(!r.code.is_empty() && r.code != paper.code, "{}", r.said);
    let next = r.code;
    for code in [&paper.code, &next] {
        assert_eq!(t.files_with(code), [""; 0]);
    }

    t.read_until("new", "from the laptop");
    // What the thief changed is still there, and Ben undoes it himself.
    let list = t.ok("new", &["recovery", "review"]);
    assert!(list.contains("can be wrong or made up"), "{list}");
    let line = list.lines().find(|l| l.contains("Ben the fool"));
    let line = line.unwrap_or_else(|| panic!("{list}"));
    let id = line.split_whitespace().next().unwrap();
    t.refused("new", &["recovery", "review", "--undo", "00"], "called");
    let undone = t.ok("new", &["recovery", "review", "--undo", id]);
    assert!(undone.contains("Undone: "), "{undone}");
    let list = t.ok("new", &["recovery", "review"]);
    assert!(list.contains("not so any more"), "{list}");
    t.ok("new", &["say", "general", "it's me, really"]);
    let list = t.ok("new", &["device", "list"]);
    assert!(list.contains("from your recovery code"), "{list}");
    let seen = t.read_until("ana", "it's me, really");
    assert!(seen.contains("Ben: it's me, really"), "{seen}");
    // The laptop knew already that it was out, and doesn't ask again.
    for (old, why) in [("ben", out), ("phone", "Your recovery code was used")] {
        let said = t.ok(old, &["read", "general"]);
        assert!(said.contains(why), "{said}");
        assert!(!said.contains("it's me, really"), "{old}: {said}");
        t.refused(old, &["say", "general", "me too"], why);
    }

    // The old code is worth nothing, to anybody.
    let r = t.typed("thief", &use_it, &format!("{}\n", paper.code));
    assert!(!r.ok && r.said.contains("used or replaced already"));
    // Replacing one: with the wrong one, then with the right one.
    let replace = ["recovery", "replace"];
    let r = t.typed("new", &replace, &format!("{}\n", paper.code));
    assert!(!r.ok && r.said.contains("isn't your current"), "{}", r.said);
    let r = t.typed("new", &replace, &format!("{next}\n"));
    assert!(r.ok && r.code != next, "{}", r.said);
    assert_eq!(t.files_with(&r.code), [""; 0]);

    // On a computer that knows the community there's no address to type.
    let back = ["recovery", "use", "--yes"];
    let r = t.typed("ben", &back, &format!("{}\n", r.code));
    assert!(r.ok, "{}", r.said);
    t.read_until("ben", "it's me, really");
    let gone = t.ok("new", &["read", "general"]);
    assert!(gone.contains("Your recovery code was used"), "{gone}");
}

/// There is no way to put a code on the command line, where other programs
/// can see it.
#[test]
fn a_code_cant_be_an_argument() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-argument");
    for args in [
        &["recovery", "use", "--help"][..],
        &["recovery", "save", "--help"],
        &["recovery", "replace", "--help"],
    ] {
        let o = pooch(&dir).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&o.stdout).to_lowercase();
        assert!(
            !said.contains("--code") && !said.contains("<code"),
            "{said}"
        );
    }
    let code = "0000-0000-0000-0000-0000-0000-0000-0000";
    let o = pooch(&dir).args(["recovery", "replace", code]).output();
    assert!(!o.unwrap().status.success());
    // In the place of the address it isn't taken either, nor repeated.
    let o = pooch(&dir)
        .args(["recovery", "use", code])
        .output()
        .unwrap();
    assert!(!o.status.success());
    let said = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
    assert!(!said.contains("0000-0000"), "{said}");
}

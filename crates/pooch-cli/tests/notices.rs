//! The licences: what `pooch licences` prints, and that
//! THIRD-PARTY-NOTICES.txt still names every crate that Pooch ships.
//! docs/licences.md says how the file is made.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The crates whose programs ship, and the systems they are built for. The
/// same lists are in apps/desktop/scripts/notices/make.ts.
const PRODUCTS: [(&str, &str); 2] = [("app", "pooch-desktop"), ("command", "pooch-cli")];
const SYSTEMS: [(&str, &str); 5] = [
    ("Linux", "x86_64-unknown-linux-gnu"),
    ("Linux", "aarch64-unknown-linux-gnu"),
    ("Windows", "x86_64-pc-windows-msvc"),
    ("macOS", "aarch64-apple-darwin"),
    ("macOS", "x86_64-apple-darwin"),
];
const HOW: &str = "The licence notices are out of date. To make them again, run:\n\n    \
                   pnpm --dir apps/desktop install\n    pnpm --dir apps/desktop notices\n";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path))
        .unwrap()
        .replace("\r\n", "\n")
}

/// Whether a licence expression can be met with allowed licences alone.
fn fits(expression: &str, allowed: &BTreeSet<String>) -> bool {
    // Older crates write "MIT/Apache-2.0" for "MIT OR Apache-2.0".
    let spaced = expression
        .replace('/', " OR ")
        .replace('(', " ( ")
        .replace(')', " ) ");
    let mut words = spaced.split_whitespace().peekable();
    either(&mut words, allowed) && words.next().is_none()
}

type Words<'a> = std::iter::Peekable<std::str::SplitWhitespace<'a>>;

fn either(words: &mut Words, allowed: &BTreeSet<String>) -> bool {
    let mut yes = both(words, allowed);
    while words.next_if_eq(&"OR").is_some() {
        yes |= both(words, allowed);
    }
    yes
}

fn both(words: &mut Words, allowed: &BTreeSet<String>) -> bool {
    let mut yes = one(words, allowed);
    while words.next_if_eq(&"AND").is_some() {
        yes &= one(words, allowed);
    }
    yes
}

fn one(words: &mut Words, allowed: &BTreeSet<String>) -> bool {
    if words.next_if_eq(&"(").is_some() {
        let yes = either(words, allowed);
        return words.next() == Some(")") && yes;
    }
    let mut name = words.next().unwrap_or_default().to_string();
    if words.next_if_eq(&"WITH").is_some() {
        name = format!("{name} WITH {}", words.next().unwrap_or_default());
    }
    allowed.contains(&name)
}

fn allowed() -> BTreeSet<String> {
    read("licences/allowed.txt")
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// What cargo builds into `package` for `target`: name, version, licence.
fn tree(package: &str, target: &str) -> Vec<(String, String, String)> {
    let run = |offline: &[&str]| {
        Command::new(env!("CARGO"))
            .current_dir(root())
            // (Somebody may have set CARGO_TERM_COLOR, as our CI does.)
            .args(["tree", "--color", "never"])
            .args(["--locked", "-p", package, "--target", target])
            .args(["-e", "normal", "--prefix", "none", "--format", "{p}|{l}"])
            .args(offline)
            .output()
            .unwrap()
    };
    // Crates for other systems may not be on this computer yet.
    let mut o = run(&["--offline"]);
    if !o.status.success() {
        o = run(&[]);
    }
    assert!(
        o.status.success(),
        "cargo tree: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .filter_map(|l| {
            let (what, licence) = l.split_once('|').unwrap();
            let mut words = what.split(' ');
            let (name, version) = (words.next().unwrap(), words.next().unwrap());
            // Our own crates are in this folder.
            let ours = name.starts_with("pooch-") && words.any(|w| w.starts_with('('));
            (!ours).then(|| {
                (
                    name.to_string(),
                    version[1..].to_string(),
                    licence.trim_end_matches(" (*)").to_string(),
                )
            })
        })
        .collect()
}

/// "app on Linux and macOS" for every product and system a part is used in.
fn used(line: &str) -> BTreeSet<(&'static str, &'static str)> {
    let mut all = BTreeSet::new();
    for half in line.split("; ") {
        for (product, _) in PRODUCTS {
            for (system, _) in SYSTEMS {
                if half.starts_with(product) && half.contains(system) {
                    all.insert((product, system));
                }
            }
        }
    }
    all
}

#[test]
fn the_notices_name_every_crate_that_ships() {
    let mut ships = BTreeSet::new();
    for (product, package) in PRODUCTS {
        for (system, target) in SYSTEMS {
            for (name, version, licence) in tree(package, target) {
                ships.insert(format!(
                    "{name} {version}, {licence}, {product} on {system}"
                ));
            }
        }
    }
    assert!(ships.len() > 1000, "cargo tree listed {}", ships.len());

    let notices = read("THIRD-PARTY-NOTICES.txt");
    let (parts, _) = notices.split_once("\nTEXTS\n=====\n").expect(HOW);
    let mut named = BTreeSet::new();
    for part in parts.split("\n\n") {
        if !part.contains("\n  Kind: Rust crate\n") {
            continue;
        }
        let line = |label: &str| {
            part.lines()
                .find_map(|l| l.strip_prefix(label))
                .unwrap_or_default()
        };
        let what = part.trim_start().lines().next().unwrap();
        for (product, system) in used(line("  Used by: ")) {
            named.insert(format!(
                "{what}, {}, {product} on {system}",
                line("  Licence: ")
            ));
        }
    }
    let new: Vec<_> = ships.difference(&named).collect();
    let gone: Vec<_> = named.difference(&ships).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "{HOW}\nPooch ships these, and the notices don't say so: {new:#?}\n\
         The notices name these, and Pooch doesn't ship them: {gone:#?}"
    );
}

#[test]
fn every_crate_has_an_allowed_licence() {
    let allowed = allowed();
    let mut others = BTreeSet::new();
    for (_, package) in PRODUCTS {
        for (_, target) in SYSTEMS {
            for (name, version, licence) in tree(package, target) {
                if !fits(&licence, &allowed) {
                    others.insert(format!("{name} {version}: {licence:?}"));
                }
            }
        }
    }
    assert!(
        others.is_empty(),
        "These licences aren't in licences/allowed.txt. Please read docs/licences.md before \
         you add one or look for another crate: {others:#?}"
    );
}

#[test]
fn licence_expressions_are_read_correctly() {
    let allowed = ["MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception"]
        .map(String::from)
        .into();
    for yes in [
        "MIT",
        "MIT/GPL-2.0",
        "GPL-2.0 OR MIT",
        "(MIT OR GPL-2.0) AND Apache-2.0",
        "Apache-2.0 WITH LLVM-exception",
    ] {
        assert!(fits(yes, &allowed), "{yes}");
    }
    for no in [
        "",
        "GPL-2.0",
        "MIT AND GPL-2.0",
        "(MIT OR Apache-2.0) AND GPL-2.0",
        "MIT WITH LLVM-exception",
        "MIT MIT",
    ] {
        assert!(!fits(no, &allowed), "{no}");
    }
}

#[test]
fn pooch_licences_prints_them_all() {
    let nowhere = Path::new(env!("CARGO_TARGET_TMPDIR")).join("licences-need-no-folder");
    for word in ["licences", "licenses"] {
        let o = Command::new(env!("CARGO_BIN_EXE_pooch"))
            .arg("--data-dir")
            .arg(&nowhere)
            .arg(word)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let text = String::from_utf8(o.stdout).unwrap();
        // Pooch's own first, as the AGPL asks: who has the copyright, no
        // warranty, what you may do, and where the source code is.
        let start = &text[..text.find("GNU AFFERO GENERAL PUBLIC LICENSE").unwrap()];
        let start = start.split_whitespace().collect::<Vec<_>>().join(" ");
        for part in [
            "Copyright (C) 2026 John Sideserf and contributors",
            "without any warranty",
            "use, change and share",
            "https://github.com/johnsideserf/pooch",
        ] {
            assert!(start.contains(part), "{part:?} in: {start}");
        }
        let mut at = 0;
        for file in [
            "LICENSE",
            "LICENSE-ADDITIONAL-TERMS.md",
            "THIRD-PARTY-NOTICES.txt",
        ] {
            let found = text[at..].find(read(file).trim());
            at += found.unwrap_or_else(|| panic!("{file} is missing, or not in its place"));
        }
    }
    assert!(!nowhere.exists(), "it needs no data folder");
}

/// `pooch licences | head` closes the pipe long before the end.
#[test]
fn pooch_licences_can_be_cut_short() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pooch"))
        .arg("licences")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = child.stdout.take().unwrap();
    out.read_exact(&mut [0; 64]).unwrap();
    drop(out);
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stderr), "");
}

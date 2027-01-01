//! The licences: what `pooch licences` prints, and that
//! THIRD-PARTY-NOTICES.txt still names every crate that Pooch ships.
//! docs/licences.md says how the file is made.

#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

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

/// What cargo prints. Offline if it can be.
fn cargo(args: &[&str]) -> String {
    let run = |offline: &[&str]| {
        Command::new(env!("CARGO"))
            .current_dir(root())
            // (Somebody may have set CARGO_TERM_COLOR, as our CI does.)
            .args(["--color", "never"])
            .args(args)
            .arg("--locked")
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
        "cargo {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

/// What one crate uses on every system, as "user 1.0.0 > used 1.0.0".
fn everywhere() -> BTreeSet<String> {
    let all: Value = serde_json::from_str(&cargo(&["metadata", "--format-version", "1"])).unwrap();
    let list = |v: &Value| v.as_array().unwrap().clone();
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let names: BTreeMap<String, String> = list(&all["packages"])
        .iter()
        .map(|p| {
            let name = format!("{} {}", text(&p["name"]), text(&p["version"]));
            (text(&p["id"]), name)
        })
        .collect();
    let mut always = BTreeSet::new();
    for user in list(&all["resolve"]["nodes"]) {
        for used in list(&user["deps"]) {
            let kinds = list(&used["dep_kinds"]);
            if kinds
                .iter()
                .any(|k| k["kind"].is_null() && k["target"].is_null())
            {
                let (user, used) = (&names[&text(&user["id"])], &names[&text(&used["pkg"])]);
                always.insert(format!("{user} > {used}"));
            }
        }
    }
    always
}

/// The crates by others that end up in `package` for `target`: name and
/// version, and licence.
fn tree(package: &str, target: &str, always: &BTreeSet<String>) -> BTreeMap<String, String> {
    let mut args = vec!["tree", "-p", package, "--target", target, "-e", "normal"];
    args.extend(["--prefix", "depth", "--format", "{p}|{l}"]);
    ships(&cargo(&args), always)
}

/// Rust's macros run while Pooch is built. So cargo chooses what they use for
/// the computer that builds, whatever `--target` says. Nothing of what they
/// use on one system only gets into Pooch, and the notices have to be the same
/// wherever they are made: below a macro, only what is used on every system
/// counts. (apps/desktop/scripts/notices/tree.ts does the same.)
fn ships(tree: &str, always: &BTreeSet<String>) -> BTreeMap<String, String> {
    let mut above: Vec<(String, bool)> = Vec::new();
    let mut uses: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut licences = BTreeMap::new();
    for line in tree.lines().filter(|l| !l.is_empty()) {
        let (what, licence) = line.split_once('|').unwrap();
        let name = what.trim_start_matches(|c: char| c.is_ascii_digit());
        let depth: usize = what[..what.len() - name.len()].parse().unwrap();
        let mut words = name.splitn(3, ' ');
        let (name, version) = (words.next().unwrap(), words.next().unwrap());
        let rest = words.next().unwrap_or_default();
        let id = format!("{name} {}", &version[1..]);
        above.truncate(depth);
        let mut in_macro = false;
        if let Some((user, a_macro)) = above.last() {
            in_macro = *a_macro;
            if !in_macro || always.contains(&format!("{user} > {id}")) {
                uses.entry(user.clone()).or_default().insert(id.clone());
            }
        }
        above.push((id.clone(), in_macro || rest.contains("(proc-macro)")));
        // Our own crates are in this folder.
        let ours = name.starts_with("pooch-") && rest.starts_with('(');
        let licence = licence.trim_end_matches(" (*)").to_string();
        licences.insert(id, (!ours).then_some(licence));
    }
    // cargo writes down what a crate uses only once, so follow it from the top.
    let mut seen = BTreeSet::new();
    let mut next: Vec<String> = above.into_iter().take(1).map(|a| a.0).collect();
    while let Some(id) = next.pop() {
        if seen.insert(id.clone()) {
            next.extend(uses.get(&id).into_iter().flatten().cloned());
        }
    }
    seen.into_iter()
        .filter_map(|id| licences[&id].clone().map(|licence| (id, licence)))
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
    let always = everywhere();
    let mut ships = BTreeSet::new();
    for (product, package) in PRODUCTS {
        for (system, target) in SYSTEMS {
            for (what, licence) in tree(package, target, &always) {
                ships.insert(format!("{what}, {licence}, {product} on {system}"));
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
    let (allowed, always) = (allowed(), everywhere());
    let mut others = BTreeSet::new();
    for (_, package) in PRODUCTS {
        for (_, target) in SYSTEMS {
            for (what, licence) in tree(package, target, &always) {
                if !fits(&licence, &allowed) {
                    others.insert(format!("{what}: {licence:?}"));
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
fn what_a_macro_uses_only_on_the_computer_that_builds_doesnt_ship() {
    let always = ["derive 1.0.0 > files 1.0.0", "derive 1.0.0 > quote 1.0.0"]
        .map(String::from)
        .into();
    let names = |tree: &str| {
        let all = ships(tree, &always);
        assert!(all.values().all(|l| l == "MIT"), "{all:?}");
        all.into_keys().collect::<Vec<_>>()
    };
    let top = "0pooch-app v0.1.0 (/src/app)|AGPL-3.0-only\n1derive v1.0.0 (proc-macro)|MIT\n";
    let linux = "2files v1.0.0|MIT\n2quote v1.0.0|MIT\n1files v1.0.0|MIT\n";
    let windows = "2files v1.0.0|MIT\n3windows v1.0.0|MIT\n2quote v1.0.0|MIT\n1files v1.0.0|MIT\n";
    // quote's own line comes below something that is left out.
    let mac = "2swift v1.0.0|MIT\n3quote v1.0.0|MIT\n2files v1.0.0|MIT\n2quote v1.0.0|MIT (*)\n\
               1files v1.0.0|MIT\n";
    for host in [linux, windows, mac] {
        let names = names(&format!("{top}{host}"));
        assert_eq!(names, ["derive 1.0.0", "files 1.0.0", "quote 1.0.0"]);
    }
    // But what the program itself uses on one system does.
    let names = names(&format!("{top}{linux}2windows v1.0.0|MIT\n"));
    assert!(names.contains(&"windows 1.0.0".to_string()), "{names:?}");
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

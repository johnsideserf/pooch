//! For tests that run `pooch recovery` (spike 17): a person who reads the
//! screen and types.

#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

/// What came of it.
#[allow(dead_code, reason = "each test file uses its own part")]
pub struct Typed {
    /// It ended well.
    pub ok: bool,
    /// All it printed, stdout and then stderr.
    pub said: String,
    /// The last code it showed.
    pub code: String,
    /// The community's address, if it showed one.
    pub address: String,
}

fn is_code(l: &str) -> bool {
    l.len() == 39 && l.split('-').count() == 8 && l.split('-').all(|g| g.len() == 4)
}

/// Runs `command`, types `first` straight away, and gives back the two
/// groups it asks for of the code it shows.
pub fn type_code(command: &mut Command, first: &str) -> Typed {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(first.as_bytes());
    let mut err = child.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = err.read_to_string(&mut s);
        s
    });
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let (mut said, mut code, mut address) = (String::new(), String::new(), String::new());
    let mut line = Vec::new();
    let mut one = [0u8; 1];
    // Questions don't end their line, so byte by byte.
    while out.read(&mut one).unwrap_or(0) == 1 {
        line.push(one[0]);
        let text = String::from_utf8_lossy(&line).into_owned();
        if one[0] == b'\n' {
            let t = text.trim();
            if is_code(t) {
                code = t.to_string();
            }
            if t.starts_with("pooch-at:") {
                address = t.to_string();
            }
            said.push_str(&text);
            line.clear();
        } else if let Some(n) = asked(&text) {
            let group = code.split('-').nth(n - 1).unwrap();
            // Typed as people do.
            let _ = writeln!(stdin, " {} ", group.to_lowercase());
            let _ = stdin.flush();
            said.push_str(&text);
            said.push('\n');
            line.clear();
        }
    }
    said.push_str(&String::from_utf8_lossy(&line));
    drop(stdin);
    let ok = child.wait().unwrap().success();
    said.push_str(&err.join().unwrap());
    let _ = out.fill_buf();
    Typed {
        ok,
        said,
        code,
        address,
    }
}

/// `  Group 3 of 8: `
fn asked(text: &str) -> Option<usize> {
    let (n, _) = text.strip_prefix("  Group ")?.split_once(" of 8: ")?;
    n.parse().ok()
}

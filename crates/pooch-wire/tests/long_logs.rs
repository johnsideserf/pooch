//! What long logs cost: memory, the time to add an entry, and the time to
//! ask what came before what. A process per case, so that the memory of one
//! doesn't hide that of the next:
//!
//! ```text
//! POOCH_SHAPE=line POOCH_LEN=100000 cargo test -p pooch-wire --release \
//!     --locked --test long_logs -- --ignored --nocapture
//! ```

#![allow(clippy::unwrap_used)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use pooch_wire::Hash;
use pooch_wire::dag::CausalGraph;
use pooch_wire::dag::LogGraph as Graph;

/// How the entries of a log cite each other.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// Everybody has seen everything.
    Line,
    /// 100 authors write at once, again and again: each cites what all of
    /// them wrote the time before.
    Crowd,
    /// Every other entry is in a line of its author's own that never cites
    /// anybody else's. The rest are honest and cite it.
    Beside,
    /// The same with two such lines, and every fourth entry ties a
    /// different place of one to a different place of the other.
    Knotted,
}

const SHAPES: [Shape; 4] = [Shape::Line, Shape::Crowd, Shape::Beside, Shape::Knotted];

/// The parents of entry `i`.
fn parents(shape: Shape, i: usize) -> Vec<usize> {
    if i == 0 {
        return Vec::new();
    }
    let back = |n: usize| i.saturating_sub(n);
    match shape {
        Shape::Line => vec![i - 1],
        Shape::Crowd if i <= 100 => vec![0],
        Shape::Crowd => {
            let round = (i - 1) / 100;
            ((round - 1) * 100 + 1..=round * 100).collect()
        }
        Shape::Beside if i % 2 == 1 => vec![back(2)],
        Shape::Beside => vec![i - 2, i - 1],
        Shape::Knotted => match i % 4 {
            0 => vec![i - 4, i - 3, i - 2, i - 1],
            1 | 2 => vec![back(4)],
            // (Places spread over the second half of each line.)
            _ => {
                let turns = i / 4 + 1;
                let place = |by: usize| (turns / 2 + turns * by % turns.div_ceil(2)) * 4;
                let (a, b) = (place(i * 7919 % 1009), place(i * 104_729 % 997));
                vec![(a + 1).min(i - 2), (b + 2).min(i - 1)]
            }
        },
    }
}

fn id(i: usize) -> Hash {
    let mut h = [0; 32];
    // (Not in order, as with real hashes.)
    let mixed = (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h[..8].copy_from_slice(&mixed.to_be_bytes());
    h[8..16].copy_from_slice(&(i as u64).to_be_bytes());
    Hash(h)
}

/// The log, and the longest that adding an entry took.
fn build(shape: Shape, len: usize) -> (Graph, Duration) {
    let mut g = Graph::new();
    let mut longest = Duration::ZERO;
    for i in 0..len {
        let ps: Vec<Hash> = parents(shape, i).into_iter().map(id).collect();
        let start = Instant::now();
        g.insert(id(i), &ps).unwrap();
        // As the app does before it writes, and the server at its door.
        black_box(g.heads());
        longest = longest.max(start.elapsed());
    }
    (g, longest)
}

/// Memory of this process in MB, where the system says.
fn memory() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

#[test]
#[ignore = "measures; run it in a release build"]
fn what_a_long_log_costs() {
    let wanted = std::env::var("POOCH_SHAPE").unwrap_or_else(|_| "line".into());
    let named = |s: &&Shape| format!("{s:?}").eq_ignore_ascii_case(&wanted);
    let shape = *SHAPES.iter().find(named).unwrap();
    let len = std::env::var("POOCH_LEN").map_or(10_000, |l| l.parse().unwrap());

    let before = memory().unwrap_or(0);
    let start = Instant::now();
    let (g, longest) = build(shape, len);
    let load = start.elapsed();
    let grown = memory().unwrap_or(0).saturating_sub(before);

    // Entries that ask about one long ago, and about one just before.
    let ask = |far: bool| {
        let (mut most, start) = (Duration::ZERO, Instant::now());
        for n in 1..=1000 {
            let of = len - 1 - n * (len / 2) / 1001;
            let about = if far { of / (n + 1) } else { of - 1 - n % 100 };
            let one = Instant::now();
            black_box(g.before(about, of));
            most = most.max(one.elapsed());
        }
        (start.elapsed() / 1000, most)
    };
    let (far, near) = (ask(true), ask(false));
    let start = Instant::now();
    black_box(g.topo_order_by(|i| g.id(i)));
    let order = start.elapsed();
    let start = Instant::now();
    black_box(g.closure_of_ids(&g.heads()));
    let closure = start.elapsed();
    println!(
        "{shape:?} {len}: {grown} MB, load {load:.1?}, slowest add {longest:.1?}, \
         far question {:.2?} (slowest {:.1?}), near {:.2?} (slowest {:.1?}), \
         order {order:.1?}, closure {closure:.1?}",
        far.0, far.1, near.0, near.1
    );
}

/// So many lines side by side, tied together now and then or never.
fn lines(lines: usize, n: usize, ties: bool) -> CausalGraph {
    let mut g = CausalGraph::new();
    g.insert(id(0), &[]).unwrap();
    for i in 1..n {
        let mut on = vec![id(i.saturating_sub(lines))];
        if ties && i % 50 == 0 {
            on.push(id(i - 1));
        }
        on.sort();
        on.dedup();
        g.insert(id(i), &on).unwrap();
    }
    g
}

/// The membership log keeps what was before each of its entries. That grows
/// with the entries and not with their square, also if somebody writes many
/// lines that don't know of each other.
#[test]
fn what_was_before_takes_little_room() {
    let shapes = [1, 2, 30].map(|n| [(n, false), (n, true)]);
    for (side_by_side, ties) in shapes.into_iter().flatten() {
        let each = |n: usize| lines(side_by_side, n, ties).bytes() / n;
        let (half, whole) = (each(10_000), each(20_000));
        println!("{side_by_side} lines, tied: {ties}: {half} and {whole} bytes for each");
        assert!(whole < 700, "{whole} bytes for each entry");
        assert!(
            whole < half + half / 2 + 20,
            "{half}, then {whole} for each"
        );
    }
}

/// The worst that a member can do within the limits: a line that cites as
/// many of its own entries as it may, and never the very first of the log.
/// Then entries that cite that first one and a place of the line, so that
/// each closes the gap of all before it. Now and then one ties the loose
/// ends together.
fn tied(line: usize, cites: usize, ties: usize) -> Graph {
    let mut g = Graph::new();
    let mut add = |i: usize, ps: Vec<usize>| {
        let ps: Vec<Hash> = ps.into_iter().map(id).collect();
        g.insert(id(i), &ps).unwrap();
    };
    add(0, Vec::new());
    for i in 1..=line {
        add(i, (i.saturating_sub(cites).max(1)..i).collect());
    }
    let mut loose = Vec::new();
    for n in 0..ties {
        let i = line + 1 + n;
        if loose.len() == 199 {
            add(i, std::mem::take(&mut loose));
        } else {
            add(i, vec![0, line - n * line / ties / 8]);
        }
        loose.push(i);
    }
    g
}

/// What a member can do within a day and a week, at the limits of the
/// server: one point for each entry, for each KiB and for each four cited,
/// 25,000 at once and two a second. Half goes into the line, and half into
/// ties that each react to another place of it. The line cites as much as it
/// may, or only the entry before.
#[test]
#[ignore = "measures; run it in a release build"]
fn what_a_hostile_member_costs() {
    let spans = [
        ("at once", 25_000),
        ("a day", 197_800),
        ("a week", 1_234_600),
    ];
    for ((name, points), cites) in spans.into_iter().flat_map(|s| [(s, 249), (s, 1)]) {
        let (line, ties) = (points / 2 / (1 + cites / 32 + cites / 4), points / 2);
        let start = Instant::now();
        let g = tied(line, cites, ties);
        let load = start.elapsed();
        let asks: Vec<(usize, usize)> = (line + 1..g.len())
            .map(|n| (1 + n * 7919 % (line * 7 / 8), n))
            .collect();
        let start = Instant::now();
        black_box(g.in_order(&asks));
        let asked = start.elapsed();
        let start = Instant::now();
        black_box(g.topo_order_by(|i| g.id(i)));
        let order = start.elapsed();
        println!(
            "{name}, citing {cites}: {} entries, load {load:.1?}, {} reactions {asked:.1?}, order {order:.1?}",
            g.len(),
            asks.len()
        );
    }
}

/// What it costs everybody who has the channel open when somebody edits one
/// message without end and never cites the others: all that one device may
/// write at once, then an edit a second, and the app asks about all of them
/// again after each. The edits are in a line, or all side by side.
/// `POOCH_LOOKS`: how many seconds.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "measures; run it in a release build"]
fn what_editing_without_end_costs() {
    let looks = std::env::var("POOCH_LOOKS").map_or(3600, |l| l.parse().unwrap());
    for line in [true, false] {
        let mut g = Graph::new();
        g.insert(id(0), &[]).unwrap();
        g.insert(id(1), &[]).unwrap();
        let mut edits = Vec::new();
        let mut edit = |g: &mut Graph| {
            let cites = if line { g.len() - 1 } else { 1 };
            edits.push(g.insert(id(g.len()), &[id(cites)]).unwrap());
            edits.clone()
        };
        for _ in 0..12_500 {
            edit(&mut g);
        }
        let (before, start) = (memory().unwrap(), Instant::now());
        let mut longest = Duration::ZERO;
        for _ in 0..looks {
            let all = edit(&mut g);
            let look = Instant::now();
            black_box(g.latest(vec![all]));
            longest = longest.max(look.elapsed());
        }
        println!(
            "{looks} edits, in a line {line}: {} MB more, {:.1?} for each on average, {longest:.1?} at most",
            memory().unwrap().saturating_sub(before),
            start.elapsed() / looks
        );
    }
}

/// Opening the app adds every entry again, so what an entry costs then may
/// not grow with what is before it.
#[test]
fn a_log_full_of_ties_opens_quickly() {
    let start = Instant::now();
    let g = tied(10_000, 249, 10_000);
    let took = start.elapsed();
    println!("{} entries: {took:.1?}", g.len());
    assert!(took < Duration::from_secs(5), "{took:.1?}");
}

/// Less than 1 kB for each entry: 200 MB for 200,000 messages in a channel,
/// also with somebody in it who makes it as awkward as they can.
#[test]
#[cfg(target_os = "linux")]
fn a_long_log_stays_small() {
    let start = memory().unwrap();
    for shape in SHAPES {
        // (Tying knots takes time, so fewer of them.)
        let thousands = match shape {
            Shape::Knotted => 50,
            _ => 200,
        };
        let (g, _) = build(shape, thousands * 1000);
        let grown = memory().unwrap() - start;
        println!("{shape:?}: {grown} MB");
        assert!(
            grown < thousands as u64,
            "{shape:?}: {grown} MB for {} entries",
            g.len()
        );
    }
}

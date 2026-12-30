//! Answers of [`LogGraph::latest`](super::LogGraph::latest) that took a
//! walk, for as long as there is room.
//!
//! An answer never changes, so it can be kept, and thrown away at any time.
//! All logs of the program share one limit in bytes. When it is reached, the
//! log with by far the most makes room: whoever fills a channel with
//! awkward entries slows down that one, not the others.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use super::small;

/// Room for two million answers about two nodes. Somebody with two devices
/// who never stops writing can fill it in about four days.
const MOST: usize = 64 << 20;

/// At most what one about two nodes takes: 13 bytes in a table that may be
/// less than half full.
const PAIR: usize = 32;

/// The same for one about more of them, beside four bytes for each.
const GROUP: usize = 160;

/// The answers about one log.
#[derive(Default)]
struct Answers {
    /// About two nodes: whether the first one stays, and the second.
    pairs: HashMap<(u32, u32), (bool, bool)>,
    /// About more than two, by the lowest: what was asked, and what stays.
    /// One for each lowest node: when somebody edits a message once more, the
    /// answer about all its edits replaces the one before.
    groups: HashMap<u32, Group>,
    bytes: usize,
}

struct Group {
    asked: Box<[u32]>,
    latest: Box<[u32]>,
}

impl Group {
    fn new(asked: &[usize], latest: &[usize]) -> Group {
        let short = |all: &[usize]| all.iter().map(|&n| small(n)).collect();
        Group {
            asked: short(asked),
            latest: short(latest),
        }
    }

    fn bytes(&self) -> usize {
        GROUP + 4 * (self.asked.len() + self.latest.len())
    }
}

impl Answers {
    /// Throws every other one away, and says how many bytes that makes free.
    fn drop_half(&mut self) -> usize {
        let before = self.bytes;
        let mut stays = true;
        let mut other = || {
            stays = !stays;
            stays
        };
        self.pairs.retain(|_, _| other());
        self.groups.retain(|_, _| other());
        self.pairs.shrink_to_fit();
        self.groups.shrink_to_fit();
        let groups = self.groups.values().map(Group::bytes);
        self.bytes = PAIR * self.pairs.len() + groups.sum::<usize>();
        before - self.bytes
    }
}

#[derive(Default)]
struct Table {
    logs: HashMap<u64, Answers>,
    /// What all of them take.
    bytes: usize,
}

/// The answers about all logs.
pub(super) struct Kept {
    table: Mutex<Table>,
    next: AtomicU64,
    most: usize,
}

static KEPT: LazyLock<Kept> = LazyLock::new(|| Kept::new(MOST));

impl Kept {
    pub(super) fn new(most: usize) -> Kept {
        Kept {
            table: Mutex::default(),
            next: AtomicU64::new(0),
            most,
        }
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.table().bytes
    }
}

/// One log's place among them.
pub(super) struct Told {
    kept: &'static Kept,
    log: u64,
}

impl Told {
    pub(super) fn new(kept: &'static Kept) -> Told {
        let log = kept.next.fetch_add(1, Ordering::Relaxed);
        Told { kept, log }
    }

    /// Answers those of `groups` that are known, and leaves the others.
    pub(super) fn answer(&self, groups: &mut Vec<&mut Vec<usize>>) {
        let table = self.kept.table();
        let Some(mine) = table.logs.get(&self.log) else {
            return;
        };
        groups.retain_mut(|g| match g[..] {
            [a, b] => {
                let Some(&stays) = mine.pairs.get(&(small(a), small(b))) else {
                    return true;
                };
                let mut stays = [stays.0, stays.1].into_iter();
                g.retain(|_| stays.next() == Some(true));
                false
            }
            _ => {
                let known = lowest(g).and_then(|l| mine.groups.get(&l));
                let same = |asked: &[u32]| {
                    asked.len() == g.len() && asked.iter().zip(&**g).all(|(a, b)| *a as usize == *b)
                };
                let Some(known) = known.filter(|k| same(&k.asked)) else {
                    return true;
                };
                **g = known.latest.iter().map(|&n| n as usize).collect();
                false
            }
        });
    }

    /// Keeps as many of these as there is room for: what was asked, and
    /// what stays.
    pub(super) fn keep<'a>(&self, all: impl Iterator<Item = (Vec<usize>, &'a [usize])>) {
        let mut table = self.kept.table();
        let mut mine = table.logs.remove(&self.log).unwrap_or_default();
        let (before, mut full) = (mine.bytes, false);
        table.bytes -= before;
        for (asked, latest) in all {
            let group = (asked.len() != 2).then(|| Group::new(&asked, latest));
            let cost = group.as_ref().map_or(PAIR, Group::bytes);
            let lowest = lowest(&asked).unwrap_or(0);
            if group.is_some()
                && let Some(old) = mine.groups.remove(&lowest)
            {
                mine.bytes -= old.bytes();
            }
            while !full && table.bytes + mine.bytes + cost > self.kept.most {
                // (Only one with far more than this one, or two of them would
                // take it from each other in turn.)
                let most = table.logs.values_mut().max_by_key(|a| a.bytes);
                match most.filter(|a| a.bytes > 2 * (mine.bytes + cost)) {
                    Some(a) => {
                        let gone = a.drop_half();
                        table.bytes -= gone;
                    }
                    None => full = true,
                }
            }
            if table.bytes + mine.bytes + cost > self.kept.most {
                continue;
            }
            let known = if let Some(group) = group {
                mine.groups.insert(lowest, group).is_some()
            } else {
                let stays = [asked[0], asked[1]].map(|n| latest.contains(&n));
                let pair = (small(asked[0]), small(asked[1]));
                mine.pairs.insert(pair, stays.into()).is_some()
            };
            if !known {
                mine.bytes += cost;
            }
        }
        table.bytes += mine.bytes;
        table.logs.insert(self.log, mine);
    }

    /// What is kept for this log takes so many bytes.
    pub(super) fn bytes(&self) -> usize {
        self.kept.table().logs.get(&self.log).map_or(0, |a| a.bytes)
    }
}

fn lowest(group: &[usize]) -> Option<u32> {
    group.iter().min().map(|&n| small(n))
}

impl Default for Told {
    fn default() -> Told {
        Told::new(&KEPT)
    }
}

/// A copy of a log starts without any.
impl Clone for Told {
    fn clone(&self) -> Told {
        Told::new(self.kept)
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        let mut table = self.kept.table();
        let mine = table.logs.remove(&self.log);
        table.bytes -= mine.as_ref().map_or(0, |a| a.bytes);
        drop(table);
        drop(mine); // (Can take a moment, so nobody has to wait for it.)
    }
}

impl std::fmt::Debug for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Told")
    }
}

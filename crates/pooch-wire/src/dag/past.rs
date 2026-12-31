//! What was before each entry of the membership log, kept so that it takes
//! little room.
//!
//! The past of an entry is mostly that of the entry it builds on, and the
//! pasts of two entries that aren't far apart are the same nearly
//! everywhere. So a set is cut into pieces of [`LEAF`] nodes, and equal pieces
//! are kept once, whoever they belong to; the same for groups of
//! [`GROUP`] pieces. What lies below the first gap isn't written down at all.
//!
//! In logs as honest apps write them, and with any number of lines side by
//! side, that grows with the entries. Somebody who ties entries together at
//! random on purpose can still make every piece different. Then it is what
//! plain sets take, an eighth of a byte for each pair of entries: no way to
//! answer "was this before that" at once is known that needs less for every
//! graph.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash};

use super::BitSet;

/// Words in a piece. (Few in tests, so that small logs have many pieces.)
const WORDS: usize = if cfg!(test) { 1 } else { 8 };
/// Nodes in a piece.
pub(super) const LEAF: usize = 64 * WORDS;
/// Pieces in a group.
const GROUP: usize = if cfg!(test) { 4 } else { 16 };

/// The words of one piece: node `i` of it is bit `i % 64` of word `i / 64`.
pub type Words = [u64; WORDS];
type Leaves = [u32; GROUP];

const NONE: Words = [0; WORDS];
const ALL: Words = [u64::MAX; WORDS];

/// Equal things kept once, by number.
#[derive(Clone, Debug)]
struct Pool<T> {
    items: Vec<T>,
    /// Where one with this hash is. Of two with the same one, the later: then
    /// the other may be kept twice, which is no harm.
    place: HashMap<u64, u32>,
    hasher: RandomState,
}

impl<T: Copy + Eq + Hash> Pool<T> {
    fn new(first: &[T]) -> Pool<T> {
        let mut pool = Pool {
            items: Vec::new(),
            place: HashMap::new(),
            hasher: RandomState::new(),
        };
        first.iter().for_each(|t| {
            pool.number(*t);
        });
        pool
    }

    fn number(&mut self, item: T) -> u32 {
        let hash = self.hasher.hash_one(item);
        if let Some(&n) = self.place.get(&hash)
            && self.items[n as usize] == item
        {
            return n;
        }
        let n = super::small(self.items.len());
        self.items.push(item);
        self.place.insert(hash, n);
        n
    }

    fn bytes(&self) -> usize {
        // (A table is at most seven eighths full, and has a byte beside
        // each place.)
        self.items.capacity() * size_of::<T>() + self.place.capacity() * 8 / 7 * 17
    }
}

/// One set: every node below `full`, and what the groups say from the one on
/// that `full` is in. (The pieces of that group below `full` are complete.)
#[derive(Clone, Copy, Debug)]
struct Row {
    full: u32,
    groups: u32,
    /// Where the numbers of its groups start.
    start: usize,
}

/// The past of every entry.
#[derive(Clone, Debug)]
pub(super) struct Pasts {
    leaves: Pool<Words>,
    groups: Pool<Leaves>,
    lists: Vec<u32>,
    rows: Vec<Row>,
    /// Room to work in.
    work: Vec<Words>,
}

impl Default for Pasts {
    fn default() -> Pasts {
        Pasts {
            // Numbers 0 and 1 are none and all of it.
            leaves: Pool::new(&[NONE, ALL]),
            groups: Pool::new(&[[0; GROUP], [1; GROUP]]),
            lists: Vec::new(),
            rows: Vec::new(),
            work: Vec::new(),
        }
    }
}

fn set_bit(words: &mut [Words], i: usize) {
    words[i / LEAF][i % LEAF / 64] |= 1 << (i % 64);
}

fn has_bit(words: &[Words], i: usize) -> bool {
    let piece = words.get(i / LEAF);
    piece.is_some_and(|w| w[i % LEAF / 64] & (1 << (i % 64)) != 0)
}

impl Pasts {
    /// Adds an entry on top of these. Returns the first node that isn't in
    /// its past.
    pub(super) fn push(&mut self, parents: &[usize]) -> usize {
        let full = parents.iter().map(|&p| self.rows[p].full).max();
        let from = full.unwrap_or(0) as usize;
        let end = parents.iter().max().map_or(0, |p| p + 1);
        // Everything below this piece is there.
        let base = from / LEAF;
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        work.resize(end.div_ceil(LEAF).saturating_sub(base), NONE);
        for i in base * LEAF..from.min(end) {
            set_bit(&mut work, i - base * LEAF);
        }
        // The latest first: what it has seen needn't be added again.
        let mut parents = parents.to_vec();
        parents.sort_unstable_by(|a, b| b.cmp(a));
        for p in parents {
            if p < from || has_bit(&work, p - base * LEAF) {
                continue;
            }
            set_bit(&mut work, p - base * LEAF);
            for piece in base..=p / LEAF {
                let theirs = self.piece(p, piece);
                let mine = &mut work[piece - base];
                mine.iter_mut().zip(theirs).for_each(|(a, b)| *a |= b);
            }
        }
        let gap = work.iter().position(|w| *w != ALL);
        let full = gap.map_or(base * LEAF + work.len() * LEAF, |piece| {
            let word = work[piece].iter().position(|w| *w != u64::MAX);
            let word = word.unwrap_or(0);
            (base + piece) * LEAF + word * 64 + (!work[piece][word]).trailing_zeros() as usize
        });
        let first = full / LEAF / GROUP;
        let last = work.iter().rposition(|w| *w != NONE).map(|n| base + n);
        let last = last.filter(|_| full < end).map(|n| n / GROUP);
        let start = self.lists.len();
        for group in first..last.map_or(first, |l| l + 1) {
            let mut leaves = [0; GROUP];
            for (n, leaf) in leaves.iter_mut().enumerate() {
                let piece = group * GROUP + n;
                *leaf = match piece.checked_sub(base).map(|at| work.get(at)) {
                    None => 1,
                    Some(words) => self.leaves.number(*words.unwrap_or(&NONE)),
                };
            }
            let number = self.groups.number(leaves);
            self.lists.push(number);
        }
        let groups = super::small(self.lists.len() - start);
        // The same list as the one before has needn't be kept again.
        let mut row = Row {
            full: super::small(full),
            groups,
            start,
        };
        if let Some(before) = self.rows.last()
            && self.list(before) == &self.lists[start..]
        {
            row.start = before.start;
            self.lists.truncate(start);
        }
        self.rows.push(row);
        self.work = work;
        full
    }

    fn list(&self, row: &Row) -> &[u32] {
        &self.lists[row.start..row.start + row.groups as usize]
    }

    /// The nodes from `piece * LEAF` on that are before `n`.
    fn piece(&self, n: usize, piece: usize) -> Words {
        let row = &self.rows[n];
        let full = row.full as usize;
        if (piece + 1) * LEAF <= full {
            return ALL;
        }
        let group = piece / GROUP - full / LEAF / GROUP;
        if group < row.groups as usize {
            let leaves = &self.groups.items[self.lists[row.start + group] as usize];
            return self.leaves.items[leaves[piece % GROUP] as usize];
        }
        let mut words = NONE;
        if piece == full / LEAF {
            let rest = full % LEAF;
            words[..rest / 64].fill(u64::MAX);
            words[rest / 64] = (1 << (rest % 64)) - 1;
        }
        words
    }

    pub(super) fn of(&self, n: usize) -> Past<'_> {
        Past { all: self, n }
    }

    /// How much memory it takes.
    pub(super) fn bytes(&self) -> usize {
        self.leaves.bytes()
            + self.groups.bytes()
            + self.lists.capacity() * size_of::<u32>()
            + self.rows.capacity() * size_of::<Row>()
    }
}

/// Everything before one entry of the membership log.
#[derive(Clone, Copy, Debug)]
pub struct Past<'a> {
    all: &'a Pasts,
    n: usize,
}

impl<'a> Past<'a> {
    /// True if `i` is in it.
    pub fn contains(&self, i: usize) -> bool {
        let row = &self.all.rows[self.n];
        // (Nothing is before what came in earlier.)
        i < row.full as usize
            || (i < self.n && {
                let words = self.all.piece(self.n, i / LEAF);
                words[i % LEAF / 64] & (1 << (i % 64)) != 0
            })
    }

    /// Every node below this one is in it.
    pub fn full(&self) -> usize {
        self.all.rows[self.n].full as usize
    }

    /// Members in ascending index order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + use<'a> {
        let (all, n) = (self.all, self.n);
        (0..n.div_ceil(LEAF)).flat_map(move |piece| {
            let words = all.piece(n, piece);
            let bits = move |i: &usize| words[i / 64] & (1 << (i % 64)) != 0;
            (0..LEAF).filter(bits).map(move |i| piece * LEAF + i)
        })
    }

    /// Adds all of it to `set`.
    pub fn add_to(&self, set: &mut BitSet) {
        let full = self.full();
        set.insert_below(full);
        for piece in full / LEAF..self.n.div_ceil(LEAF) {
            for (i, w) in self.all.piece(self.n, piece).into_iter().enumerate() {
                set.add_word(piece * WORDS + i, w);
            }
        }
    }

    /// The highest node below `end` that all of `sets` have and this past
    /// too, or with `inside` false, that this past hasn't.
    pub fn last_of(&self, sets: &[&BitSet], end: usize, inside: bool) -> Option<usize> {
        let (full, end) = (self.full(), sets.iter().fold(end, |e, s| e.min(s.end())));
        let end = if inside { end.min(self.n) } else { end };
        for piece in (0..end.div_ceil(LEAF)).rev() {
            if !inside && (piece + 1) * LEAF <= full {
                return None;
            }
            let words = common(sets, piece);
            if words == NONE {
                continue;
            }
            let mine = if piece * LEAF < self.n {
                self.all.piece(self.n, piece)
            } else {
                NONE
            };
            for i in (0..WORDS).rev() {
                let mine = if inside { mine[i] } else { !mine[i] };
                let at = (piece * WORDS + i) * 64;
                let below = match end.saturating_sub(at) {
                    0 => 0,
                    n if n < 64 => (1 << n) - 1,
                    _ => u64::MAX,
                };
                let all = words[i] & mine & below;
                if all != 0 {
                    return Some(at + all.ilog2() as usize);
                }
            }
        }
        None
    }

    /// Leaves only what is in this past in `set`, of what is below `end`.
    /// The rest stays as it is.
    pub fn keep_below(&self, set: &mut BitSet, end: usize) {
        let pieces = end.min(set.end()).div_ceil(LEAF);
        for piece in self.full() / LEAF..pieces {
            let mine = if piece * LEAF < self.n {
                self.all.piece(self.n, piece)
            } else {
                NONE
            };
            for (i, w) in mine.into_iter().enumerate() {
                let at = (piece * WORDS + i) * 64;
                let above = match end.saturating_sub(at) {
                    0 => u64::MAX,
                    n if n < 64 => !((1 << n) - 1),
                    _ => 0,
                };
                set.mask_word(piece * WORDS + i, w | above);
            }
        }
    }

    /// Leaves only what is in this past in `set`.
    pub fn keep_in(&self, set: &mut BitSet) {
        self.keep_below(set, usize::MAX);
    }

    /// Takes everything in this past out of `set`.
    pub fn take_from(&self, set: &mut BitSet) {
        for piece in 0..self.n.min(set.end()).div_ceil(LEAF) {
            if set.lacks(piece * WORDS, WORDS) {
                continue;
            }
            for (i, w) in self.all.piece(self.n, piece).into_iter().enumerate() {
                set.mask_word(piece * WORDS + i, !w);
            }
        }
    }
}

/// What all of `sets` have of one piece. (A block at a time: these are
/// asked for every entry.)
fn common(sets: &[&BitSet], piece: usize) -> Words {
    let mut out = ALL;
    let from = piece * WORDS;
    for set in sets {
        match set.words.get(from..from + WORDS) {
            Some(theirs) => out.iter_mut().zip(theirs).for_each(|(a, b)| *a &= b),
            None => {
                let theirs = (from..).map(|i| set.word(i));
                out.iter_mut().zip(theirs).for_each(|(a, b)| *a &= b);
            }
        }
    }
    out
}

/// The highest node below `end` that all of `sets` have.
pub(super) fn last_common(sets: &[&BitSet], end: usize) -> Option<usize> {
    let end = sets.iter().fold(end, |e, s| e.min(s.end()));
    for piece in (0..end.div_ceil(LEAF)).rev() {
        let words = common(sets, piece);
        if words == NONE {
            continue;
        }
        for i in (0..WORDS).rev() {
            let at = (piece * WORDS + i) * 64;
            let below = match end.saturating_sub(at) {
                0 => 0,
                n if n < 64 => (1 << n) - 1,
                _ => u64::MAX,
            };
            let all = words[i] & below;
            if all != 0 {
                return Some(at + all.ilog2() as usize);
            }
        }
    }
    None
}

/// A set of nodes that can be asked about some of them.
pub trait Nodes {
    /// True if `i` is in it.
    fn has(&self, i: usize) -> bool;

    /// The highest node that all of `sets` have and this one too.
    fn last_with(&self, sets: &[&BitSet]) -> Option<usize>;

    /// Leaves only what is in this one in `set`.
    fn narrow(&self, set: &mut BitSet);

    /// The node whose past this is, if it is one's.
    fn node(&self) -> Option<usize> {
        None
    }
}

impl Nodes for BitSet {
    fn has(&self, i: usize) -> bool {
        self.contains(i)
    }

    fn last_with(&self, sets: &[&BitSet]) -> Option<usize> {
        let mut all = vec![self];
        all.extend(sets);
        last_common(&all, usize::MAX)
    }

    fn narrow(&self, set: &mut BitSet) {
        set.keep_in(self);
    }
}

impl Nodes for Past<'_> {
    fn has(&self, i: usize) -> bool {
        self.contains(i)
    }

    fn last_with(&self, sets: &[&BitSet]) -> Option<usize> {
        self.last_of(sets, usize::MAX, true)
    }

    fn narrow(&self, set: &mut BitSet) {
        self.keep_in(set);
    }

    fn node(&self) -> Option<usize> {
        Some(self.n)
    }
}

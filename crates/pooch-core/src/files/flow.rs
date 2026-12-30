//! How many pieces may be on their way at once.
//!
//! Everything to one peer goes through one queue, so a chat message waits
//! behind the file pieces already in it. [`Flow`] keeps that queue short
//! by watching **delay**: the shortest answer time seen is the path
//! itself; when answers take more than [`SLACK`] ticks longer, a queue is
//! building, and the window is halved. Otherwise it grows by one per
//! round. (The idea of LEDBAT, RFC 6817, in the simplest form that works
//! with a 50 ms tick.)

use std::collections::BTreeMap;

/// Extra delay, in ticks, that means a queue is building (150 ms).
pub(crate) const SLACK: u64 = 3;
/// Most pieces on their way at once (under 1 MiB).
pub(crate) const MAX_WINDOW: usize = 32;
const START_WINDOW: usize = 4;
/// Shortest wait, in ticks, before a piece counts as lost (3 s).
const MIN_RTO: u64 = 60;
/// Longest (30 s).
const MAX_RTO: u64 = 600;
/// How long a shortest answer time is believed (a minute): the path may
/// have changed.
const BASE_LIFE: u64 = 1200;

/// The pieces on their way in one direction.
#[derive(Debug)]
pub(crate) struct Flow<K: Ord + Copy> {
    window: usize,
    on_the_way: BTreeMap<K, u64>,
    base: Option<(u64, u64)>,
    acked: usize,
    cut_at: Option<u64>,
    rto: u64,
}

impl<K: Ord + Copy> Flow<K> {
    pub(crate) fn new() -> Flow<K> {
        Flow {
            window: START_WINDOW,
            on_the_way: BTreeMap::new(),
            base: None,
            acked: 0,
            cut_at: None,
            rto: MIN_RTO,
        }
    }

    /// How many more pieces may be sent now.
    pub(crate) fn room(&self) -> usize {
        self.window.saturating_sub(self.on_the_way.len())
    }

    pub(crate) fn has(&self, k: &K) -> bool {
        self.on_the_way.contains_key(k)
    }

    pub(crate) fn any(&self, mut f: impl FnMut(&K) -> bool) -> bool {
        self.on_the_way.keys().any(&mut f)
    }

    pub(crate) fn sent(&mut self, k: K, tick: u64) {
        self.on_the_way.insert(k, tick);
    }

    /// Forgets pieces without drawing conclusions (a cancelled transfer).
    pub(crate) fn forget(&mut self, mut f: impl FnMut(&K) -> bool) {
        self.on_the_way.retain(|k, _| !f(k));
    }

    /// The answer for `k` came. False if it wasn't on its way (any more).
    pub(crate) fn answered(&mut self, k: &K, tick: u64) -> bool {
        let Some(at) = self.on_the_way.remove(k) else {
            return false;
        };
        let took = tick.saturating_sub(at);
        match self.base {
            Some((b, seen)) if took > b && tick < seen + BASE_LIFE => {}
            _ => self.base = Some((took, tick)),
        }
        let base = self.base.map_or(took, |(b, _)| b);
        self.rto = (took * 4).clamp(MIN_RTO, MAX_RTO);
        if took > base + SLACK {
            // Once per round: the pieces sent before the cut say nothing
            // about it.
            if self.cut_at.is_none_or(|c| at >= c) {
                self.cut(tick);
            }
        } else {
            self.acked += 1;
            if self.acked >= self.window {
                self.acked = 0;
                self.window = (self.window + 1).min(MAX_WINDOW);
            }
        }
        true
    }

    fn cut(&mut self, tick: u64) {
        self.window = (self.window / 2).max(1);
        self.acked = 0;
        self.cut_at = Some(tick);
    }

    /// Takes the pieces that count as lost.
    pub(crate) fn lost(&mut self, tick: u64) -> Vec<K> {
        let rto = self.rto;
        let gone: Vec<K> = self
            .on_the_way
            .iter()
            .filter(|(_, at)| tick.saturating_sub(**at) >= rto)
            .map(|(k, _)| *k)
            .collect();
        for k in &gone {
            self.on_the_way.remove(k);
        }
        if !gone.is_empty() {
            self.cut(tick);
            self.rto = (rto * 2).min(MAX_RTO);
        }
        gone
    }

    #[cfg(test)]
    pub(crate) fn window(&self) -> usize {
        self.window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A link that carries `rate` pieces a tick, answering `delay` ticks
    /// after a piece got through. Returns the longest queue seen once the
    /// flow has settled, and the pieces carried.
    fn run(rate: usize, delay: u64, ticks: u64) -> (usize, usize) {
        let mut f: Flow<u64> = Flow::new();
        let mut queue: std::collections::VecDeque<u64> = Default::default();
        let mut answers: Vec<(u64, u64)> = Vec::new();
        let (mut next, mut worst, mut carried) = (0, 0, 0);
        for t in 0..ticks {
            for (_, k) in answers.iter().filter(|(at, _)| *at == t) {
                f.answered(k, t);
            }
            for _ in 0..f.room() {
                f.sent(next, t);
                queue.push_back(next);
                next += 1;
            }
            for _ in 0..rate {
                if let Some(k) = queue.pop_front() {
                    answers.push((t + delay, k));
                    carried += 1;
                }
            }
            if t > ticks / 2 {
                worst = worst.max(queue.len());
            }
        }
        (worst, carried)
    }

    #[test]
    fn a_fast_link_is_used_fully() {
        let (_, carried) = run(100, 1, 1000);
        assert!(carried > 25_000, "{carried}");
    }

    #[test]
    fn a_slow_link_keeps_a_short_queue() {
        // Two pieces a tick is about 9 Mbit/s.
        for rate in [1, 2, 4] {
            let (worst, carried) = run(rate, 2, 2000);
            assert!(worst <= rate * (SLACK as usize + 3), "{rate}: {worst}");
            assert!(carried * 10 > rate * 2000 * 7, "{rate}: {carried}");
        }
    }

    #[test]
    fn lost_pieces_come_back_and_waiting_grows() {
        let mut f: Flow<u8> = Flow::new();
        f.sent(1, 0);
        assert!(f.lost(MIN_RTO - 1).is_empty());
        assert_eq!(f.lost(MIN_RTO), [1]);
        assert_eq!(f.window(), START_WINDOW / 2);
        assert!(!f.answered(&1, 70), "a late answer isn't measured");
        f.sent(1, 100);
        assert!(f.lost(100 + MIN_RTO).is_empty());
        assert_eq!(f.lost(100 + 2 * MIN_RTO), [1]);
    }
}

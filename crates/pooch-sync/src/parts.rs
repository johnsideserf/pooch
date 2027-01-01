//! Messages that don't fit one frame: a statement with its whole list in a
//! community with hundreds of logs, and a fork proof, which holds two.
//!
//! The sender cuts the encoded message into [`Message::Part`]s that name its
//! hash. The receiver puts them together in whatever order they come, and
//! looks at nothing before everything is there and has that hash. A part that
//! was lost isn't asked for: whoever still needs the message asks for the
//! message, as for one that was lost whole.

use std::collections::{BTreeMap, VecDeque};

use pooch_crypto::hash_blake3;
use pooch_wire::Hash;

use crate::msg::Message;

/// Bytes a `Part` adds around its bytes, rounded up.
const PART_OVERHEAD: usize = 64;
/// Unfinished messages kept per peer.
const UNFINISHED: usize = 4;
/// Most bytes in unfinished messages from anybody but the server: the list
/// of about 60,000 logs.
pub(crate) const FROM_ANYBODY: usize = 4 << 20;
/// The same for what the community's server sends. Its list has to arrive
/// even if it is too long to be kept: whoever hasn't heard it can't write.
/// So this is far more than people can make it ([`pooch_log::LogLimits`]),
/// also while a server takes its lost history back.
pub(crate) const FROM_THE_SERVER: usize = 64 << 20;

/// `bytes`, an encoded message, as parts that each fit `max_frame`.
pub(crate) fn split(bytes: &[u8], max_frame: usize) -> Vec<Message> {
    let of = hash_blake3(bytes);
    let pieces: Vec<&[u8]> = bytes
        .chunks(max_frame.saturating_sub(PART_OVERHEAD).max(1))
        .collect();
    let count = pieces.len() as u32;
    let part = |(at, bytes): (usize, &&[u8])| Message::Part {
        of,
        at: at as u32,
        count,
        bytes: bytes.to_vec(),
    };
    pieces.iter().enumerate().map(part).collect()
}

/// What a part counts for the limits. Not only its bytes: somebody could
/// send millions of parts of one byte.
fn room(bytes: &[u8]) -> usize {
    bytes.len() + PART_OVERHEAD
}

#[derive(Debug)]
struct Unfinished {
    of: Hash,
    count: u32,
    parts: BTreeMap<u32, Vec<u8>>,
}

/// One peer's unfinished messages.
#[derive(Debug, Default)]
pub(crate) struct Parts {
    open: VecDeque<Unfinished>,
    bytes: usize,
}

impl Parts {
    /// Takes in a part. Returns the whole message once it is complete.
    /// `Err` for what no honest peer sends.
    pub(crate) fn add(
        &mut self,
        most: usize,
        (of, at, count): (Hash, u32, u32),
        bytes: Vec<u8>,
    ) -> Result<Option<Vec<u8>>, ()> {
        if at >= count || bytes.is_empty() {
            return Err(());
        }
        let i = match self.open.iter().position(|u| u.of == of) {
            Some(i) if self.open[i].count != count => return Err(()),
            Some(i) => i,
            None => {
                self.open.push_back(Unfinished {
                    of,
                    count,
                    parts: BTreeMap::new(),
                });
                self.open.len() - 1
            }
        };
        if self.open[i].parts.contains_key(&at) {
            return Ok(None); // came twice
        }
        self.bytes += room(&bytes);
        self.open[i].parts.insert(at, bytes);
        if self.open[i].parts.len() == count as usize {
            let whole = self.drop_at(i).into_values().flatten().collect::<Vec<u8>>();
            return (hash_blake3(&whole) == of).then_some(Some(whole)).ok_or(());
        }
        while self.open.len() > UNFINISHED || self.bytes > most {
            self.drop_at(0);
        }
        Ok(None)
    }

    fn drop_at(&mut self, i: usize) -> BTreeMap<u32, Vec<u8>> {
        let parts = self.open.remove(i).map(|u| u.parts).unwrap_or_default();
        self.bytes -= parts.values().map(|b| room(b)).sum::<usize>();
        parts
    }

    #[cfg(test)]
    fn held(&self) -> (usize, usize) {
        (self.open.len(), self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type P = ((Hash, u32, u32), Vec<u8>);

    fn cut(bytes: &[u8], max: usize) -> Vec<P> {
        let parts = split(bytes, max).into_iter();
        let one = |m| match m {
            Message::Part {
                of,
                at,
                count,
                bytes,
            } => ((of, at, count), bytes),
            m => panic!("{m:?}"),
        };
        parts.map(one).collect()
    }

    #[test]
    fn a_message_in_parts_comes_out_whole_in_any_order() {
        let whole: Vec<u8> = (0..10_000u32).map(|n| (n % 251) as u8).collect();
        for max in [100, 1000, 9_999, 30 * 1024] {
            for m in split(&whole, max) {
                assert!(m.encode().len() <= max);
                assert_eq!(Message::decode(&m.encode()), Ok(m));
            }
            let mut parts = cut(&whole, max);
            let n = parts.len();
            parts.rotate_left(n / 3);
            parts.reverse();
            let mut p = Parts::default();
            for (i, (k, b)) in parts.into_iter().enumerate() {
                let done = p.add(FROM_ANYBODY, k, b.clone()).unwrap();
                assert_eq!(done.is_some(), i + 1 == n);
                assert!(done.is_none_or(|d| d == whole));
                // The same one again changes nothing.
                if i + 1 < n {
                    assert_eq!(p.add(FROM_ANYBODY, k, b), Ok(None));
                }
            }
            assert_eq!(p.held(), (0, 0));
        }
    }

    /// Whoever doesn't get the server's list whole can't write.
    #[test]
    fn a_list_longer_than_anybody_keeps_arrives_whole() {
        let whole: Vec<u8> = (0..20u32 << 20).map(|n| (n % 251) as u8).collect();
        let (mut p, mut done) = (Parts::default(), None);
        for (k, b) in cut(&whole, 30 * 1024) {
            let most = crate::Limits::default().from_server;
            done = p.add(most, k, b).unwrap().or(done);
        }
        assert!(done == Some(whole));
    }

    #[test]
    fn what_was_changed_on_the_way_is_refused() {
        let whole = vec![7; 1000];
        let mut parts = cut(&whole, 400);
        parts[1].1[5] ^= 1;
        let mut p = Parts::default();
        let last = parts.pop().unwrap();
        for (k, b) in parts {
            assert_eq!(p.add(FROM_ANYBODY, k, b), Ok(None));
        }
        assert_eq!(p.add(FROM_ANYBODY, last.0, last.1), Err(()));
        assert_eq!(p.held(), (0, 0));
    }

    /// Whoever never finishes anything takes up no more than the limits.
    #[test]
    fn unfinished_messages_are_bounded() {
        let mut p = Parts::default();
        for n in 0..100u8 {
            let key = (Hash([n; 32]), 0, 2);
            assert_eq!(p.add(1000, key, vec![1; 100]), Ok(None));
            assert!(p.held().0 <= UNFINISHED);
        }
        for at in 0..100 {
            let key = (Hash([200; 32]), at, 1000);
            assert_eq!(p.add(1000, key, vec![1; 100]), Ok(None));
            assert!(p.held().1 <= 1000, "{:?}", p.held());
        }
        let mut most = 0;
        for at in 0..100 {
            let key = (Hash([201; 32]), at, 1000);
            assert_eq!(p.add(1000, key, vec![1]), Ok(None));
            most = most.max(p.open.iter().map(|u| u.parts.len()).sum());
        }
        assert!(most < 20, "{most} parts of one byte");
        let nonsense = [(2, 2, vec![1]), (0, 0, vec![1]), (0, 2, vec![])];
        for (at, count, bytes) in nonsense {
            assert_eq!(p.add(1000, (Hash::ZERO, at, count), bytes), Err(()));
        }
    }
}

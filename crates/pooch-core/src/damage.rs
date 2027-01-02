//! Files with records (`outbox.kv`, `mls.kv`) that are damaged in the
//! middle, or of which a part can't be read.
//!
//! **In plain words.** A computer that stops while it writes leaves half a
//! record at the end of a file. Nobody was told that this one was saved, so
//! it is cut off, and that is all. Anything else is damage: a disk that
//! fails, a program that wrote into the file, half of an old copy. Then
//! nothing is destroyed. The file is put aside under another name, a good
//! one with everything that can still be used takes its place, and people
//! are told what that means for them ([`Damage`]).
//!
//! What is put aside can hold keys that were to be deleted. So it goes
//! after [`KEEP_MS`], while Pooch runs or at its next start. Until the good
//! file is in its place, the damaged one is there: if it stops halfway, the
//! next start does the same again.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use pooch_store::files::{make_private, read_what_can, sync_dir};
use pooch_store::{End, KvOp, KvStore, StoreError, Value, goes_on, salvage_each};

use crate::error::CoreError;

/// How long a damaged file is kept: as long as the group engine keeps the
/// keys of a branch that lost.
pub const KEEP_MS: u64 = 72 * 3_600_000;

/// So much goes into one record when the file is written anew: one wrong byte
/// costs that much at most, or one larger value.
const PIECE: usize = 4 << 10;

/// What is in the name of a file that was put aside, in front of when.
const ASIDE: &str = ".damaged-";

/// What people have to know after a file was damaged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Damage {
    /// The messages that waited to be sent: some may be gone. So many are
    /// still there and were marked "not sent".
    Waiting {
        /// How many.
        kept: usize,
    },
    /// This device has lost its keys for at least one conversation, and
    /// can't get them back by itself ([`pooch_group::Engine::lost`]).
    Keys,
}

/// What could still be read of a damaged file.
#[derive(Debug, Default)]
pub(crate) struct Left {
    /// As it was before the first bad record, if that is a whole state.
    pub(crate) before: BTreeMap<Vec<u8>, Value>,
    /// Every good record, also those behind the damage: each name with its
    /// last value. What a lost record has changed isn't, and nothing was
    /// removed because of how its name begins.
    pub(crate) all: BTreeMap<Vec<u8>, Value>,
}

fn io(path: &Path, doing: &'static str) -> impl FnOnce(std::io::Error) -> CoreError {
    move |source| {
        let path = path.to_path_buf();
        StoreError::Io {
            path,
            doing,
            source,
        }
        .into()
    }
}

/// Opens (or creates) the file `name` in `dir`. If it is damaged, it is put
/// aside, and the new one has what `keep` makes of what is left.
pub(crate) fn open(
    dir: &Path,
    name: &str,
    now: u64,
    keep: impl FnOnce(Left) -> Result<Vec<KvOp>, CoreError>,
) -> Result<(KvStore, bool), CoreError> {
    tidy(dir, now);
    let path = dir.join(name);
    #[cfg(test)]
    let unreadable = tests::UNREADABLE.take();
    let in_pieces = |mut kv: KvStore| {
        kv.in_pieces_of(PIECE);
        kv
    };
    let mut before = None;
    let good = KvStore::open_if(&path, |map, end| {
        // (With nothing in front of it, nobody can tell an interrupted
        // first record from a damaged one. To say so for nothing does less
        // harm than to say nothing.)
        if matches!(end, End::Damaged | End::InPart)
            || (end == End::Interrupted && (map.is_empty() || goes_on(&read_what_can(&path)?.0)))
        {
            before = Some(match end {
                End::InPart => BTreeMap::new(),
                _ => map.clone(),
            });
            return Err(StoreError::NotAPoochLog(path.clone()));
        }
        Ok(())
    });
    #[cfg(test)]
    let good = match &unreadable {
        Some(_) => {
            before = None;
            Err(tests::cant(&path, "read"))
        }
        None => good,
    };
    match good {
        Ok((kv, _)) => return Ok((in_pieces(kv), false)),
        // Not one of ours, damaged, or a part can't be read.
        Err(StoreError::NotAPoochLog(_) | StoreError::Io { doing: "read", .. }) => {}
        Err(e) => return Err(e.into()),
    }
    #[allow(unused_mut)]
    let (mut data, mut unread) = read_what_can(&path)?;
    #[cfg(test)]
    if let Some(r) = unreadable {
        unread += usize::from(!r.is_empty());
        data[r].fill(0);
    }
    if before.is_none() && unread == 0 && data.starts_with(b"POOCHKV1") {
        // It works now.
        return Ok((in_pieces(KvStore::open(&path)?.0), false));
    }
    let left = Left {
        before: before.unwrap_or_default(),
        all: salvage_each(&data),
    };
    drop(data);
    let ops = keep(left)?;
    let aside = put_aside(dir, name, now)?;
    let mut replaced = false;
    let new = (|| {
        step(0, &path)?;
        let half = dir.join(format!("{}{name}", half_of(name)));
        let _ = std::fs::remove_file(&half);
        let mut kv = in_pieces(KvStore::open(&half)?.0);
        kv.commit_and_compact(ops)?;
        drop(kv);
        step(1, &path)?;
        std::fs::rename(&half, &path).map_err(io(&path, "replace"))?;
        replaced = true;
        sync_dir(dir)?;
        Ok(in_pieces(KvStore::open(&path)?.0))
    })();
    if new.is_err() {
        // If the damaged one is still in its place, the next try puts it
        // aside again. (A good one is never in two places.)
        let _ = std::fs::remove_file(dir.join(format!("{}{name}", half_of(name))));
        if !replaced {
            let _ = std::fs::remove_file(aside);
        }
    }
    new.map(|kv| (kv, true))
}

/// Fails here if a test wants that.
fn step(_n: u8, _path: &Path) -> Result<(), CoreError> {
    #[cfg(test)]
    if tests::STEP.get() == Some(_n) {
        tests::STEP.set(None);
        return Err(tests::cant(_path, "write").into());
    }
    Ok(())
}

/// How files begin that only exist while `name` is written anew.
pub(crate) fn half_of(name: &str) -> String {
    format!(".{name}.tmp-")
}

/// Gives the file a second name, or copies it where that can't be done.
fn put_aside(dir: &Path, name: &str, now: u64) -> Result<PathBuf, CoreError> {
    let path = dir.join(name);
    make_private(&path)?;
    let mut at = now;
    let aside = loop {
        let aside = dir.join(format!("{name}{ASIDE}{at}"));
        if !aside.try_exists().map_err(io(&aside, "look for"))? {
            break aside;
        }
        at += 1;
    };
    if std::fs::hard_link(&path, &aside).is_err() {
        let (data, _) = read_what_can(&path)?;
        let copied =
            pooch_store::files::write_atomic(&aside, &data, pooch_store::files::Privacy::OwnerOnly);
        copied?;
        File::open(&aside)
            .and_then(|f| f.sync_all())
            .map_err(io(&aside, "flush"))?;
    }
    sync_dir(dir)?;
    Ok(aside)
}

/// Deletes what was put aside three days ago. Also what seems to come from
/// the future: the clock was wrong then, and nobody knows how old it is.
pub(crate) fn tidy(dir: &Path, now: u64) {
    for (f, at) in put_aside_in(dir) {
        if now.abs_diff(at) >= KEEP_MS {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// The files in `dir` that were put aside, and when.
pub fn put_aside_in(dir: &Path) -> Vec<(PathBuf, u64)> {
    let all = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let aside = all.filter_map(|f| {
        let name = f.file_name().into_string().ok()?;
        let (of, at) = name.rsplit_once(ASIDE)?;
        let ours = [crate::group::STATE_FILE, crate::outbox::FILE].contains(&of);
        Some((f.path(), at.parse().ok().filter(|_| ours)?))
    });
    aside.collect()
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeSet;
    use std::ops::Range;

    use pooch_transport_mem::SimRng;

    use super::*;
    use crate::outbox::FILE;

    thread_local! {
        /// The next file that is opened can't be read there.
        pub(super) static UNREADABLE: RefCell<Option<Range<usize>>> = const { RefCell::new(None) };
        /// It fails once before this step.
        pub(super) static STEP: Cell<Option<u8>> = const { Cell::new(None) };
    }

    pub(super) fn cant(path: &Path, doing: &'static str) -> StoreError {
        StoreError::Io {
            path: path.to_path_buf(),
            doing,
            source: std::io::ErrorKind::Other.into(),
        }
    }

    type All = BTreeMap<Vec<u8>, Value>;

    fn keep_all(left: Left) -> Result<Vec<KvOp>, CoreError> {
        Ok(left.all.into_iter().map(|(k, v)| KvOp::Put(k, v)).collect())
    }

    fn put(k: &str, v: &str) -> KvOp {
        KvOp::Put(k.into(), v.as_bytes().into())
    }

    /// One bad block, and the file was just written anew: what is in other
    /// pieces is there.
    #[test]
    fn a_bad_block_costs_little() {
        for block in [0..4096, 8192..12288] {
            let d = tempfile::tempdir().unwrap();
            let (mut kv, damaged) = open(d.path(), FILE, 5, keep_all).unwrap();
            assert!(!damaged);
            let text = "x".repeat(80);
            let all = (0..1000).map(|n| put(&format!("{n:04}"), &text));
            kv.commit_and_compact(all.collect()).unwrap();
            drop(kv);
            let was = std::fs::read(d.path().join(FILE)).unwrap();
            UNREADABLE.set(Some(block));
            let (kv, damaged) = open(d.path(), FILE, 5, keep_all).unwrap();
            assert!(damaged && kv.map().len() > 850, "{}", kv.map().len());
            // The disk may read it again tomorrow, so the original is kept.
            let aside = put_aside_in(d.path());
            assert_eq!(aside.len(), 1);
            assert!(std::fs::read(&aside[0].0).unwrap() == was);
        }
    }

    /// What is damaged is how long a record is, so that it seems to go on
    /// beyond the end of the file. That looks like an interrupted write, but
    /// there are good ones behind it.
    #[test]
    fn a_wrong_length_hides_nothing() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join(FILE);
        let (mut kv, _) = open(d.path(), FILE, 5, keep_all).unwrap();
        let mut ends = Vec::new();
        for k in ["a", "b", "c", "d"] {
            kv.commit(vec![put(k, k)]).unwrap();
            ends.push(kv.file_len() as usize);
        }
        drop(kv);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[ends[0] + 1] ^= 0x40;
        std::fs::write(&path, bytes).unwrap();
        let (kv, damaged) = open(d.path(), FILE, 5, keep_all).unwrap();
        let there: Vec<&[u8]> = kv.map().keys().map(|k| &k[..]).collect();
        assert!(damaged);
        assert_eq!(there, [b"a", b"c", b"d"]);
    }

    /// It couldn't be read, and then it can: nothing was wrong.
    #[test]
    fn a_disk_that_reads_at_the_second_try_did_no_damage() {
        let d = tempfile::tempdir().unwrap();
        let (mut kv, _) = open(d.path(), FILE, 5, keep_all).unwrap();
        kv.commit(vec![put("a", "1")]).unwrap();
        drop(kv);
        UNREADABLE.set(Some(0..0));
        let (kv, damaged) = open(d.path(), FILE, 5, keep_all).unwrap();
        assert!(!damaged && kv.map().len() == 1);
        assert_eq!(put_aside_in(d.path()), []);
    }

    /// Any records, written anew or not, then anything that can happen to
    /// the file, and a first try that fails. What comes out was there at some
    /// moment, what was there is put aside, and nobody is told of damage for
    /// a write that was interrupted.
    #[test]
    fn whatever_happens_to_it_nothing_is_destroyed() {
        let cases = std::env::var("PROPTEST_CASES").ok();
        let cases = cases.and_then(|c| c.parse().ok()).unwrap_or(300);
        let (mut bad, mut good, mut again) = (0, 0, 0);
        for seed in 0..cases {
            let mut rng = SimRng::new(seed);
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join(FILE);
            let (mut kv, _) = open(d.path(), FILE, 5, keep_all).unwrap();
            kv.in_pieces_of(rng.range(60, 400) as usize);
            let mut states: Vec<All> = vec![All::new()];
            let mut ever: BTreeSet<(Vec<u8>, Vec<u8>)> = BTreeSet::new();
            for n in 0..rng.range(1, 20) {
                let mut ops = Vec::new();
                for _ in 0..rng.range(1, 4) {
                    let k = format!("{}", rng.below(8));
                    if rng.below(4) == 0 {
                        ops.push(KvOp::Delete(k.into()));
                    } else {
                        let v = format!("{n}{}", "x".repeat(rng.index(200)));
                        ever.insert((k.clone().into(), v.clone().into()));
                        ops.push(put(&k, &v));
                    }
                }
                if rng.below(5) == 0 {
                    kv.commit_and_compact(ops).unwrap();
                } else {
                    kv.commit(ops).unwrap();
                }
                states.push(kv.map().clone());
            }
            drop(kv);
            let mut bytes = std::fs::read(&path).unwrap();
            let what = rng.below(5);
            match what {
                0 => {
                    let at = rng.index(bytes.len());
                    bytes[at] ^= 1 << rng.below(8);
                }
                1 => bytes.truncate(rng.index(bytes.len())),
                2 => {
                    let at = rng.index(bytes.len());
                    let end = bytes.len().min(at + rng.range(1, 300) as usize);
                    bytes[at..end].fill(0);
                }
                3 => {
                    let at = rng.index(bytes.len());
                    UNREADABLE.set(Some(at..bytes.len().min(at + 200)));
                }
                _ => {}
            }
            std::fs::write(&path, &bytes).unwrap();
            let mut left = None;
            let mut keep = |l: Left| {
                left = Some((l.before.clone(), l.all.clone()));
                keep_all(l)
            };
            let fails = rng.below(3) == 0;
            if fails {
                STEP.set(Some(rng.below(2) as u8));
            }
            let mut r = open(d.path(), FILE, 5, &mut keep);
            if fails && STEP.take().is_none() {
                assert!(r.is_err());
                assert!(std::fs::read(&path).unwrap() == bytes, "{seed}: changed");
                let names = std::fs::read_dir(d.path()).unwrap().count();
                assert_eq!(names, 1, "{seed}: something stayed");
                again += 1;
                r = open(d.path(), FILE, 5, &mut keep);
            }
            let (kv, damaged) = r.unwrap();
            let now = kv.map().clone();
            drop(kv);
            let aside = put_aside_in(d.path());
            if damaged {
                bad += 1;
                // (With a part that can't be read, only once.)
                assert_eq!(aside.len(), 1, "{seed}");
                assert!(std::fs::read(&aside[0].0).unwrap() == bytes);
                let (before, all) = left.unwrap();
                assert!(states.contains(&before), "{seed}: never was");
                assert!(all == now);
                for (k, v) in all {
                    assert!(ever.contains(&(k, v.to_vec())), "{seed}");
                }
            } else {
                good += 1;
                assert_eq!(aside, []);
                // (A cut can be at the end of a record, and zeros up to the
                // end look like one.)
                let cut = what == 1 || (what == 2 && bytes.last() == Some(&0));
                let recent = if cut { 0 } else { states.len() - 2 };
                assert!(states[recent..].contains(&now), "{seed}: {what}");
            }
            assert!(what != 4 || (!damaged && now == *states.last().unwrap()));
            let (kv, damaged) = open(d.path(), FILE, 5, keep_all).unwrap();
            assert!(!damaged && *kv.map() == now, "{seed}: again");
        }
        println!("{bad} damaged, {good} not, {again} tried again");
        assert!(cases < 300 || (bad > 50 && good > 50 && again > 20));
    }
}

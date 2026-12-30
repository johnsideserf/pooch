//! Spike 16: what a long history of devices costs whoever receives it. The
//! entries come one at a time, and the store works everything out again
//! for each. Not part of a normal run:
//!
//! ```text
//! cargo test -p pooch-log --release --locked --test speed -- --ignored --nocapture
//! ```

#![allow(clippy::unwrap_used)]

mod common;

use std::time::Instant;

use common::World;
use pooch_auth::MembershipView;
use pooch_crypto::SigningKey;
use pooch_log::CommunityStore;
use pooch_wire::body::{Body, DeviceChange};

fn device(n: u32) -> SigningKey {
    let mut seed = [77; 32];
    seed[..4].copy_from_slice(&n.to_le_bytes());
    SigningKey::from_seed(seed)
}

#[test]
#[ignore = "measures how long it takes; run it in a release build"]
fn how_long_receiving_many_device_entries_takes() {
    for entries in [250, 500, 1000, 2000] {
        let (mut w, owner) = World::new();
        let log = w.community;
        let mut seen = w.genesis();
        for n in 0..entries / 2 {
            let device = device(n).public();
            for body in [
                Body::DeviceAdd(DeviceChange { device }),
                Body::DeviceRemove(DeviceChange { device }),
            ] {
                let e = w.sign(&owner.key, owner.id, log, &body, &[seen], &[], None, None);
                seen = e.id();
            }
        }
        let start = Instant::now();
        let view = MembershipView::build(w.entries.clone()).unwrap();
        let once = start.elapsed();
        assert_eq!(view.devices_of(&owner.id).len(), 1);

        let start = Instant::now();
        let mut store = CommunityStore::new(w.entries[0].bytes()).unwrap();
        for e in &w.entries[1..] {
            store.insert(e.bytes()).unwrap();
        }
        let all = start.elapsed();
        assert_eq!(store.len(), w.entries.len());
        println!(
            "{entries:>5} entries: worked out once {once:>9.1?}, received one by one {all:>9.1?}"
        );
    }
}

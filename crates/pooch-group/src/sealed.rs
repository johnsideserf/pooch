//! Sealing something to one device alone, for the mailbox in `pooch-core`.

use openmls::prelude::LeafNodeLifetimePolicy;

use crate::chain::KeyLog;
use crate::engine::{Engine, MyKp};
use crate::mls;
use crate::roster::Leaf;

impl Engine {
    /// HPKE-seals `plain` to a device, with the newest of its key packages
    /// that is valid now. If none is, because it was away for months, with
    /// the newest: it still has the key for that one longest. Returns the
    /// KEM output and the ciphertext, or `None` if it has published none.
    /// It says nothing about who sealed it.
    pub fn seal_to(
        &self,
        log: &KeyLog,
        to: &Leaf,
        now: u64,
        info: &[u8],
        plain: &[u8],
    ) -> Option<(Vec<u8>, Vec<u8>)> {
        let mut newest = None;
        for r in log.kps.get(&to.device)?.iter().rev() {
            let p = mls::Package::read(&self.crypto, &self.community, &r.bytes);
            let Some(p) = p.filter(|p| r.identity == to.identity && p.leaf == Some(*to)) else {
                continue;
            };
            newest = newest.or(Some(r));
            if p.valid_at(now) {
                newest = Some(r);
                break;
            }
        }
        let bytes = &newest?.bytes;
        let kp = mls::parse_under(&self.crypto, bytes, LeafNodeLifetimePolicy::Skip).ok()?;
        mls::hpke_seal(&self.crypto, &kp, info, b"", plain).ok()
    }

    /// Opens what was sealed to this device, with whichever of its key
    /// packages it was.
    pub fn open_sealed(&self, info: &[u8], kem: &[u8], ciphertext: &[u8]) -> Option<Vec<u8>> {
        let open =
            |k: &MyKp| mls::hpke_open(&self.crypto, &k.private, info, b"", kem, ciphertext).ok();
        self.kps.iter().rev().find_map(open)
    }
}

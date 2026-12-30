//! Tells the community's relay who the members are.
//!
//! The relay knows endpoints, the membership log knows people and their
//! devices. The two meet when a device signs in to the server. From then
//! on its endpoint counts as a member's, also while it isn't signed in
//! (its connection may have to come back through the relay), until the
//! person or the device is no longer in the community. One endpoint per
//! device: the one it signed in with last.

use std::collections::{BTreeMap, HashSet};

use pooch_crypto::PublicKey;
use pooch_transport::PeerId;
use pooch_wire::{EntryId, IdentityId};

use crate::host::HostCore;

/// See the module's words.
#[derive(Debug, Default)]
pub(crate) struct RelayMembers {
    /// By device key.
    known: BTreeMap<[u8; 32], (PeerId, IdentityId, PublicKey)>,
    checked_at: Vec<EntryId>,
}

impl RelayMembers {
    /// The members' endpoints, if they changed since the last look.
    pub(crate) fn changed(&mut self, core: &HostCore) -> Option<HashSet<PeerId>> {
        let mut changed = false;
        for (peer, who, device) in core.signed_in() {
            let is = (peer, who, device);
            // (Somebody just removed can still be signed in for a moment.)
            if self.known.get(&device.0) != Some(&is) && core.is_in(&who, &device) {
                self.known.insert(device.0, is);
                changed = true;
            }
        }
        let heads = core.store().membership().heads();
        if heads != self.checked_at {
            self.checked_at = heads;
            let before = self.known.len();
            self.known
                .retain(|_, (_, who, device)| core.is_in(who, device));
            changed |= self.known.len() != before;
        }
        changed.then(|| self.known.values().map(|(p, _, _)| *p).collect())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use pooch_transport::Transport as _;

    use super::*;
    use crate::devices::OnPurpose;
    use crate::member::AuthState;
    use crate::memnet::MemCommunity;
    use crate::moderation::BanWith;

    const MAX: u32 = 4000;

    /// Who is a member on the relay now, by the names of their devices.
    fn members(r: &mut RelayMembers, last: &mut HashSet<PeerId>, c: &MemCommunity) -> Vec<String> {
        if let Some(now) = r.changed(&c.host) {
            *last = now;
        }
        let is_in = |n: &str| last.contains(&c.nodes[n].net.local_peer());
        let names = c.nodes.keys().filter(|n| is_in(n));
        names.cloned().collect()
    }

    #[test]
    fn the_relay_is_for_members_devices_until_they_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = MemCommunity::new(dir.path(), "pack", 41).unwrap();
        let link = c.invite(None).unwrap();
        c.join("bob", &link, None).unwrap();
        c.join("carl", &link, None).unwrap();
        c.link_device("phone", "bob").unwrap();
        c.settle(MAX).unwrap();
        let (mut r, mut last) = (RelayMembers::default(), HashSet::new());
        let all = ["bob", "carl", "owner", "phone"];
        assert_eq!(members(&mut r, &mut last, &c), all);
        assert!(r.changed(&c.host).is_none(), "nothing changed");

        // Away isn't out.
        c.cut("bob").unwrap();
        c.run_until(MAX, |c| *c.nodes["bob"].core.auth() == AuthState::Offline)
            .unwrap();
        assert_eq!(members(&mut r, &mut last, &c), all);
        c.reconnect("bob");
        c.run_until(MAX, |c| c.ready("bob")).unwrap();

        // A device that was removed is, and the person's other one isn't.
        let phone = c.nodes["phone"].core.profile().device.public();
        let plain = OnPurpose {
            this_device: false,
            last_device: false,
        };
        let bob = &mut c.node("bob").unwrap().core;
        bob.remove_device(&phone, plain).unwrap();
        let gone = |c: &MemCommunity| crate::devices::removal_of(c.host.store(), &phone).is_some();
        c.run_until(MAX, gone).unwrap();
        assert_eq!(members(&mut r, &mut last, &c), ["bob", "carl", "owner"]);

        // Banned: out at once, and not back at the next look.
        let carl = c.identity("carl").unwrap();
        let owner = &mut c.node("owner").unwrap().core;
        let ban = owner.ban_member(carl, BanWith::default()).unwrap();
        c.run_until(MAX, |c| c.host.store().contains(&ban)).unwrap();
        for _ in 0..3 {
            assert_eq!(members(&mut r, &mut last, &c), ["bob", "owner"]);
        }
    }

    /// Spike 17: whoever comes back with a recovery code has the relay as a
    /// member the moment they are in, and the old devices lose it with that.
    #[test]
    fn a_recovered_device_is_a_member_at_once_and_the_old_ones_are_guests() {
        let (dir, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut c = MemCommunity::new(dir.path(), "pack", 42).unwrap();
        let link = c.invite(None).unwrap();
        c.join("bob", &link, None).unwrap();
        c.link_device("phone", "bob").unwrap();
        c.settle(MAX).unwrap();
        let code = c.node("bob").unwrap().core.code_to_save().unwrap();
        // One is there and the other away: that makes no difference.
        let (mut r, mut last) = (RelayMembers::default(), HashSet::new());
        assert_eq!(members(&mut r, &mut last, &c), ["bob", "owner", "phone"]);
        c.cut("phone").unwrap();
        c.run_until(MAX, |c| *c.nodes["phone"].core.auth() == AuthState::Offline)
            .unwrap();
        c.recover("new", new.path(), &code, |_| ()).unwrap();
        // The very next look.
        assert_eq!(members(&mut r, &mut last, &c), ["new", "owner"]);
        c.reconnect("phone");
        for _ in 0..200 {
            c.step().unwrap();
            assert_eq!(members(&mut r, &mut last, &c), ["new", "owner"]);
        }
    }
}

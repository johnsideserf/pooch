//! # pooch-sim
//!
//! A deterministic, seeded simulator for the sync layer: one community
//! server, members and agents (and optionally malicious peers), each
//! running a [`pooch_sync::SyncNode`] over the in-memory transport, with
//! scripted or random partitions, heals, frame loss, reordering,
//! duplication, and crashes with or without state.
//!
//! - [`Sim`] / [`SimBuilder`]: build a community and drive it tick by tick.
//! - [`scenario`]: random scenarios from a seed, and [`SeedGuard`], which
//!   prints the seed when a test panics.
//! - [`adversary`]: malicious peers.
//! - [`author`]: signing entries as a device.
//!
//! **Determinism.** Nothing reads a clock or an unseeded random source and
//! every iterated map is ordered: the same seed gives the same run, frame
//! for frame. To replay a failure, set `POOCH_SIM_SEED` to the printed
//! seed and run the failing test again.

pub mod adversary;
pub mod author;
pub mod scenario;
mod sim;

pub use adversary::{Adversary, Attack};
pub use author::{Author, key_from};
pub use scenario::{SeedGuard, cases, seeds};
pub use sim::{NodeKind, Sim, SimBuilder, SimError, SimNode, Snapshot, T0, diff};

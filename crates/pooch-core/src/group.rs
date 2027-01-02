//! Running a [`pooch_group::Engine`] inside a host or member core
//! (spike 4): stepping it after sync, signing and storing the key-log
//! entries it asks for, saving its state, and sealing and opening content.
//!
//! The engine's state is saved in `mls.kv` in the profile, a `pooch-store`
//! [`KvStore`] (owner-only, like the device key: it holds MLS private
//! keys and period keys). Spike 5 made the save incremental: after every
//! engine round, only what changed is committed, as **one** transaction,
//! **before** the entries the round produced are handed to sync, so a
//! crash can't leave a published Commit whose private state is lost, and
//! can't leave half a Commit's state on disk either.

use pooch_crypto::SigningKey;
use pooch_group::{Blocked, Config, Engine, HistoryPolicy};
use pooch_log::{ChannelView, CommunityStore, EntryStatus, Invalid};
use pooch_store::KvStore;
use pooch_sync::SyncNode;
use pooch_wire::body::Body;
use pooch_wire::{EntryId, IdentityId, LogId, SignedEntry};

use crate::damage::Left;
use crate::entries::{next_seq, now_ms};
use crate::error::CoreError;
use crate::profile::Profile;

/// File name of the engine state in a profile.
pub const STATE_FILE: &str = "mls.kv";

/// Where a test can make the next step stop as if the process died.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kill {
    /// After the MLS state is committed, before its entries are stored.
    AfterMlsSave,
    /// After the group engine is through and its last state is committed,
    /// before the host saves the entries.
    BeforeLogSave,
    /// After a queued message's `seq` is saved, before it is sealed.
    BeforeSeal,
    /// After the sealed entry is stored and sent, before the outbox
    /// records it as sent.
    BeforeOutboxDone,
    /// After a private letter is signed and saved, before it is handed over
    /// ([`crate::mail`]).
    BeforeDrop,
    /// After private letters came, before they are saved.
    BeforeMailKept,
    /// After they are saved, before the server hears it.
    BeforeGot,
}

/// How often it looks for damaged files that have been there long enough.
const TIDY_MS: u64 = 3_600_000;

/// Rounds per [`Groups::step`]: a Commit, its order and the follow-up
/// fit in three; the rest is slack.
const ROUNDS: usize = 6;

/// The engine settings for a profile: a host grants history under its
/// community's setting.
pub fn config_for(profile: &Profile) -> Config {
    let history =
        profile.config.host.as_ref().map(|h| {
            HistoryPolicy::parse(&h.settings.history).unwrap_or(HistoryPolicy::Everything)
        });
    Config {
        history,
        ..Config::default()
    }
}

fn group_err(e: pooch_group::GroupError) -> CoreError {
    CoreError::Corrupt {
        what: STATE_FILE.into(),
        detail: e.to_string(),
    }
}

/// Opens the profile's state store. If it was damaged, it goes on with what
/// was in front of that, if that is a whole state: the Commits since then
/// are in the log. Is one of this device's among them, or is nothing left,
/// the engine notices ([`Engine::lost`]). Records from behind the damage
/// belong to another moment, and together with the others would be a group
/// that never was; only keys that stand for themselves are taken from there
/// ([`Engine::rescue`]).
fn open_store(profile: &Profile) -> Result<KvStore, CoreError> {
    // Written anew, the file is a second one for a moment. If Pooch was
    // stopped in just that moment, that one is still there, with keys that
    // are deleted since. (Nobody else is writing one: the profile is
    // locked.)
    let half = crate::damage::half_of(STATE_FILE);
    for f in std::fs::read_dir(profile.dir()).into_iter().flatten() {
        if let Ok(f) = f
            && f.file_name().to_string_lossy().starts_with(&half)
        {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let keep = |left: Left| {
        let before = Engine::from_records(&left.before, config_for(profile));
        let mut engine = match before.ok().flatten() {
            Some(e) => e,
            None => new_engine(profile)?,
        };
        engine.rescue(&left.all);
        // (All of it: this is a new file.)
        engine.save_failed();
        Ok(engine.take_changes())
    };
    let (kv, _) = crate::damage::open(profile.dir(), STATE_FILE, now_ms(), keep)?;
    Ok(kv)
}

fn new_engine(profile: &Profile) -> Result<Engine, CoreError> {
    let community = profile.config.community_id()?;
    let me = profile.config.identity_id()?;
    Engine::new(community, me, &profile.device, config_for(profile)).map_err(group_err)
}

/// Saves the state an [`crate::member::Enroll`] built (an encoded
/// engine) into a new profile.
pub fn write_enrolled_state(profile: &Profile, encoded: &[u8]) -> Result<(), CoreError> {
    let engine = Engine::decode(encoded, config_for(profile)).map_err(group_err)?;
    let mut g = Groups {
        engine,
        kv: open_store(profile)?,
        compact: false,
        kill: None,
        tidied: 0,
    };
    g.save()
}

/// A profile's group engine.
#[derive(Debug)]
pub struct Groups {
    engine: Engine,
    kv: KvStore,
    /// A private key was deleted, and the file may still hold it.
    compact: bool,
    kill: Option<Kill>,
    /// When it last looked for files that were put aside long ago.
    tidied: u64,
}

impl Groups {
    /// Nothing may be judged again to say who was shut out when.
    #[cfg(test)]
    pub(crate) fn judge_nothing_again(&mut self, profile: &Profile) {
        self.engine.set_config(Config {
            most_judged: 0,
            ..config_for(profile)
        });
    }

    /// Loads the profile's engine, or starts one.
    pub fn load(profile: &Profile) -> Result<Groups, CoreError> {
        let cfg = config_for(profile);
        let kv = open_store(profile)?;
        let engine = match Engine::from_records(kv.map(), cfg).map_err(group_err)? {
            Some(e) => e,
            None => new_engine(profile)?,
        };
        Ok(Groups {
            engine,
            kv,
            compact: false,
            kill: None,
            tidied: 0,
        })
    }

    /// The engine.
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The same, to borrow its key log
    /// ([`Engine::lend_key_log`]).
    pub(crate) fn engine_mut(&mut self) -> &mut Engine {
        &mut self.engine
    }

    /// Makes the next step stop at `k` as if the process died (tests).
    #[doc(hidden)]
    pub fn kill_at(&mut self, k: Option<Kill>) {
        self.kill = k;
    }

    /// True while a kill point is set and hasn't fired.
    #[doc(hidden)]
    pub fn kill_armed(&self) -> bool {
        self.kill.is_some()
    }

    /// Stops here if a test asked to.
    pub(crate) fn maybe_kill(&mut self, at: Kill) -> Result<(), CoreError> {
        if self.kill == Some(at) {
            self.kill = None;
            return Err(CoreError::SimulatedCrash(match at {
                Kill::AfterMlsSave => "after the MLS state was saved",
                Kill::BeforeLogSave => "before the log was saved",
                Kill::BeforeSeal => "before sealing a queued message",
                Kill::BeforeOutboxDone => "before the outbox noted a sent message",
                Kill::BeforeDrop => "before a private letter was handed over",
                Kill::BeforeMailKept => "before private letters were saved",
                Kill::BeforeGot => "before the server heard that they are",
            }));
        }
        Ok(())
    }

    /// Commits what changed in the engine, as one transaction. If that
    /// deletes a private key, nothing of it stays in the file.
    fn save(&mut self) -> Result<(), CoreError> {
        let ops = self.engine.take_changes();
        self.compact |= self.engine.take_forgot_key();
        if ops.is_empty() {
            return Ok(());
        }
        let saved = if self.compact {
            self.kv.commit_and_compact(ops)
        } else {
            self.kv.commit(ops)
        };
        if let Err(e) = saved {
            self.engine.save_failed();
            return Err(e.into());
        }
        self.compact = false;
        Ok(())
    }

    /// Steps the engine until it has nothing more to say, inserting the
    /// key-log entries it returns. Returns how many it inserted. `whole`:
    /// see [`Engine::nothing_missing`].
    pub fn step(
        &mut self,
        node: &mut SyncNode,
        profile: &mut Profile,
        whole: bool,
        now: u64,
    ) -> Result<usize, CoreError> {
        let identity = profile.config.identity_id()?;
        if now.abs_diff(self.tidied) >= TIDY_MS {
            self.tidied = now;
            crate::damage::tidy(profile.dir(), now);
        }
        self.engine.nothing_missing(whole, now);
        let mut inserted = 0;
        for _ in 0..ROUNDS {
            let bodies = self.engine.step(node.store(), &profile.device, now);
            // (To find out what there is to save takes a look at everything
            // too.)
            if self.engine.was_left_out() {
                break;
            }
            // State first: a Commit's private half must survive a crash
            // before the Commit can leave this machine.
            self.save()?;
            if bodies.is_empty() {
                break;
            }
            self.maybe_kill(Kill::AfterMlsSave)?;
            for b in bodies {
                let seq = next_seq(
                    node.store(),
                    &profile.device.public(),
                    profile.config.next_seq,
                );
                let e =
                    pooch_group::key_entry(node.store(), &profile.device, identity, seq, &b, now);
                profile.config.next_seq = seq + 1;
                profile.save_config()?;
                if node.add_local(e.bytes()).is_ok() {
                    inserted += 1;
                }
            }
        }
        inserted += self.repost(node, profile, now)?;
        if inserted > 0 {
            self.maybe_kill(Kill::BeforeLogSave)?;
        }
        Ok(inserted)
    }

    /// Seals again, on the current branch, this device's entries that were
    /// sealed on the losing side of a split brain (decided 21 Dec
    /// 2026). Readers show each message once. Returns how many it stored.
    fn repost(
        &mut self,
        node: &mut SyncNode,
        profile: &mut Profile,
        now: u64,
    ) -> Result<usize, CoreError> {
        let mut n = 0;
        for r in self.engine.reposts_due(node.store()) {
            let seq = next_seq(
                node.store(),
                &profile.device.public(),
                profile.config.next_seq,
            );
            // Not sendable yet (still catching up): try on a later step.
            let Ok(e) = self
                .engine
                .seal_repost(node.store(), &profile.device, seq, &r, now)
            else {
                continue;
            };
            profile.config.next_seq = seq + 1;
            profile.save_config()?;
            if node.add_local(e.bytes()).is_ok() {
                n += 1;
            }
        }
        Ok(n)
    }

    /// Whether this device can seal to `log` now, and why not.
    pub fn can_post(&self, store: &CommunityStore, log: &LogId) -> Result<(), Blocked> {
        self.engine.sendable(store, log).map(|_| ())
    }

    /// Whether this device can seal `body` to `log` now, and why not.
    pub(crate) fn can_send(
        &self,
        store: &CommunityStore,
        log: &LogId,
        body: &Body,
    ) -> Result<(), Blocked> {
        self.engine.sendable_body(store, log, body).map(|_| ())
    }

    /// The epoch this device would seal to in `log` now, if it can post.
    pub fn post_epoch(&self, store: &CommunityStore, log: &LogId) -> Option<u64> {
        self.engine.sendable(store, log).ok().map(|(_, e)| e)
    }

    /// Seals and stores a content entry.
    pub fn post(
        &mut self,
        node: &mut SyncNode,
        profile: &mut Profile,
        log: LogId,
        body: &Body,
        now: u64,
    ) -> Result<EntryId, CoreError> {
        let seq = next_seq(
            node.store(),
            &profile.device.public(),
            profile.config.next_seq,
        );
        // Check first, so a refusal doesn't burn a seq.
        self.engine
            .sendable_body(node.store(), &log, body)
            .map_err(not_ready)?;
        profile.config.next_seq = seq + 1;
        profile.save_config()?;
        self.post_with_seq(node, profile, log, body, now, seq)
    }

    /// Seals and stores a content entry with a `seq` the caller already
    /// reserved (saved as used).
    pub(crate) fn post_with_seq(
        &mut self,
        node: &mut SyncNode,
        profile: &Profile,
        log: LogId,
        body: &Body,
        now: u64,
        seq: u64,
    ) -> Result<EntryId, CoreError> {
        let identity = profile.config.identity_id()?;
        let e = self
            .engine
            .seal_entry(node.store(), &profile.device, identity, seq, log, body, now)
            .map_err(not_ready)?;
        // Asked before it is stored: a server refuses it for good, and
        // everything that this device wrote there afterwards with it.
        if let Some(why) = node.store().never_allowed(&e) {
            let why = Invalid::Content(why);
            return Err(CoreError::NotAllowed(format!(
                "The community's rules don't allow that ({why:?})."
            )));
        }
        let r = node
            .add_local(e.bytes())
            .map_err(|err| CoreError::Rejected(format!("{err:?}")))?;
        match r.status {
            s if s.is_accepted() => Ok(e.id()),
            EntryStatus::Invalid(why) => Err(CoreError::NotAllowed(format!(
                "The community's rules don't allow that ({why:?})."
            ))),
            other => Err(CoreError::Rejected(format!("{other:?}"))),
        }
    }

    /// Opens a sealed entry's body, if this device has the key.
    pub fn open(&self, store: &CommunityStore, e: &SignedEntry) -> Option<Body> {
        self.engine.open(store, e).map(|o| o.body)
    }

    /// A channel or thread with the bodies this device can open.
    pub fn view(&self, store: &CommunityStore, log: &LogId) -> Option<ChannelView> {
        store.channel_view_with(log, &|e| self.engine.open(store, e))
    }

    /// Whether this device holds the key of a sealed entry.
    pub fn has_key(&self, store: &CommunityStore, e: &SignedEntry) -> bool {
        self.engine.key_for(store, e).is_some()
    }

    /// The Welcome for a joiner's key package, if one is already proposed.
    pub fn welcome_for(&self, store: &CommunityStore, key_package: &[u8]) -> Option<Vec<u8>> {
        self.engine.welcome_for(store, key_package)
    }

    /// The identity the engine runs as.
    pub fn identity(&self) -> IdentityId {
        self.engine.identity()
    }

    /// A one-line account of `log`'s group (for doctor and test failures).
    pub fn describe(&self, store: &CommunityStore, log: &LogId) -> String {
        match pooch_group::group_of(store, &store.membership().state(), log) {
            Some(kind) => self.engine.describe(store, kind),
            None => "not a channel, thread or DM".into(),
        }
    }
}

/// What somebody reads whose device has lost its keys.
pub(crate) const KEYS_LOST: &str =
    "This device has lost its encryption keys for this conversation.";

/// A plain-language error for a message that can't be sealed yet.
pub fn not_ready(b: Blocked) -> CoreError {
    let msg = match b {
        Blocked::UnknownLog => "There's no such channel here.",
        Blocked::NotAllowed => "You can't read that channel, so you can't post in it.",
        Blocked::NotInGroup => {
            "Your encryption keys for this channel aren't ready yet. Stay connected a moment and try again."
        }
        Blocked::NotCurrent => {
            "Your encryption keys are catching up with the community. Stay connected a moment and try again."
        }
        Blocked::KeysLost => KEYS_LOST,
        Blocked::PendingRemoval => {
            "Someone was just removed; waiting for the community to rotate keys before sending."
        }
        Blocked::NeedsUpdate => {
            "This community needs a newer version of Pooch. Update it, and what you wrote goes out."
        }
        Blocked::AgentsInARow => {
            "Agents have written several times in a row here. The next one can go out once a person has written."
        }
    };
    if matches!(b, Blocked::UnknownLog | Blocked::NotAllowed) {
        CoreError::NotAllowed(msg.into())
    } else {
        CoreError::NotReady(msg.into())
    }
}

/// A key-log entry for a joiner's key package, signed before it is a
/// member (seq 2, after its `identity_genesis`).
pub fn joiner_key_package(
    engine: &mut Engine,
    key: &SigningKey,
    genesis: &SignedEntry,
    ts: u64,
) -> Result<SignedEntry, CoreError> {
    let body = engine.key_package(key).map_err(group_err)?;
    let f = genesis.entry();
    Ok(pooch_group::key_entry_raw(
        f.community,
        key,
        genesis.id(),
        2,
        Vec::new(),
        vec![genesis.id()],
        &body,
        ts,
    ))
}

//! Pooch's implementation of openmls's [`StorageProvider`] (spike 5),
//! replacing `openmls_memory_storage`.
//!
//! **Design: write-back with an atomic flush.** openmls calls the storage
//! many times while it processes one Commit (tree, context, secrets, key
//! pairs, …). Writing each call to disk on its own would leave a group
//! half-updated after a crash, which openmls cannot load. So every
//! `MlsStorage` keeps its values in memory and remembers which keys
//! changed; the engine collects those changes from every group
//! ([`crate::Engine::take_changes`]) and the caller commits them to disk as
//! **one** `pooch-store` [`KvStore`](pooch_store::KvStore) transaction,
//! before any entry the step produced leaves the device. A crash before
//! that commit loses the whole step (nothing was sent); a crash after it
//! keeps the whole step. Only changed keys are written, so a save is
//! incremental.
//!
//! Keys and values follow the reference in-memory store, so the stored
//! entities are what openmls's own storage tests expect. Only the lists of
//! bytes in a value, mostly keys, are kept as bytes ([`crate::pack`]):
//!
//! ```text
//! key   = label || serde_json(key parts) || u16be(storage version)
//! value = pack(serde_json(entity))
//! list  = pack(serde_json([serde_json(item), ...]))
//! ```
//!
//! **What is on the disk is in memory once**: this storage, a copy of it,
//! the transaction that saves it and the `KvStore` share the values
//! ([`Value`]). A value never changes; a new one takes its place.
//!
//! A storage can also be copied whole (`MlsStorage::snapshot`) and
//! restored (`MlsStorage::restored`): the engine does that to roll back a
//! group whose branch lost a fork. A restored storage is marked **reset**,
//! so the next flush replaces the group's stored keys wholesale rather
//! than diffing.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, MutexGuard, PoisonError};

use openmls_traits::storage::{CURRENT_VERSION, Entity, StorageProvider, traits};
use pooch_store::Value;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::pack::{pack, unpack};

/// A storage map's contents.
pub(crate) type StoreMap = HashMap<Vec<u8>, Value>;

/// What changed in one storage since the last flush.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    /// Replace everything stored for this storage with `puts`.
    pub(crate) reset: bool,
    /// Keys to set.
    pub(crate) puts: Vec<(Vec<u8>, Value)>,
    /// Keys to remove.
    pub(crate) deletes: Vec<Vec<u8>>,
}

#[derive(Debug, Default)]
struct Inner {
    values: StoreMap,
    touched: BTreeSet<Vec<u8>>,
    reset: bool,
}

/// One openmls storage: a group's, or the device's key-package store.
#[derive(Debug, Default)]
pub(crate) struct MlsStorage {
    inner: Mutex<Inner>,
}

/// A storage error: a stored value could not be read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MlsStorageError;

impl std::fmt::Display for MlsStorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a stored MLS value could not be read")
    }
}

impl std::error::Error for MlsStorageError {}

impl From<serde_json::Error> for MlsStorageError {
    fn from(_: serde_json::Error) -> Self {
        MlsStorageError
    }
}

type R<T> = Result<T, MlsStorageError>;

const KEY_PACKAGE: &[u8] = b"KeyPackage";
const PSK: &[u8] = b"Psk";
const ENCRYPTION_KEY_PAIR: &[u8] = b"EncryptionKeyPair";
const SIGNATURE_KEY_PAIR: &[u8] = b"SignatureKeyPair";
const EPOCH_KEY_PAIRS: &[u8] = b"EpochKeyPairs";
const TREE: &[u8] = b"Tree";
const GROUP_CONTEXT: &[u8] = b"GroupContext";
const INTERIM_TRANSCRIPT_HASH: &[u8] = b"InterimTranscriptHash";
const CONFIRMATION_TAG: &[u8] = b"ConfirmationTag";
const JOIN_CONFIG: &[u8] = b"MlsGroupJoinConfig";
const OWN_LEAF_NODES: &[u8] = b"OwnLeafNodes";
const GROUP_STATE: &[u8] = b"GroupState";
const QUEUED_PROPOSAL: &[u8] = b"QueuedProposal";
const PROPOSAL_QUEUE_REFS: &[u8] = b"ProposalQueueRefs";
const OWN_LEAF_NODE_INDEX: &[u8] = b"OwnLeafNodeIndex";
const EPOCH_SECRETS: &[u8] = b"EpochSecrets";
const RESUMPTION_PSK_STORE: &[u8] = b"ResumptionPsk";
const MESSAGE_SECRETS: &[u8] = b"MessageSecrets";

fn storage_key(label: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(label.len() + key.len() + 2);
    out.extend_from_slice(label);
    out.extend_from_slice(key);
    out.extend_from_slice(&CURRENT_VERSION.to_be_bytes());
    out
}

fn json<T: Serialize + ?Sized>(v: &T) -> R<Vec<u8>> {
    Ok(serde_json::to_vec(v)?)
}

/// What a stored value says.
fn read<V: DeserializeOwned>(stored: &[u8]) -> R<V> {
    Ok(serde_json::from_slice(
        &unpack(stored).ok_or(MlsStorageError)?,
    )?)
}

fn epoch_key_pairs_id(
    group_id: &impl traits::GroupId<CURRENT_VERSION>,
    epoch: &impl traits::EpochKey<CURRENT_VERSION>,
    leaf_index: u32,
) -> R<Vec<u8>> {
    let mut key = json(group_id)?;
    key.extend_from_slice(&json(epoch)?);
    key.extend_from_slice(&json(&leaf_index)?);
    Ok(key)
}

impl MlsStorage {
    /// An empty storage (a new group, or a new device).
    pub(crate) fn new() -> MlsStorage {
        MlsStorage {
            inner: Mutex::new(Inner {
                reset: true,
                ..Inner::default()
            }),
        }
    }

    /// A storage holding `values` exactly as they are on disk.
    pub(crate) fn loaded(values: StoreMap) -> MlsStorage {
        MlsStorage {
            inner: Mutex::new(Inner {
                values,
                ..Inner::default()
            }),
        }
    }

    /// A storage holding a copy taken earlier (a rollback, or a join
    /// that starts from the key-package store): saved whole next flush.
    pub(crate) fn restored(values: StoreMap) -> MlsStorage {
        MlsStorage {
            inner: Mutex::new(Inner {
                values,
                touched: BTreeSet::new(),
                reset: true,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Nothing panics while the lock is held, so poisoning can't carry
        // a half-done write; take the data either way.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every value as it is now. (Shared, not copied.)
    pub(crate) fn snapshot(&self) -> StoreMap {
        self.lock().values.clone()
    }

    /// The changes since the last call (or since load), clearing them.
    pub(crate) fn take_changes(&self) -> Changes {
        let mut g = self.lock();
        let touched = std::mem::take(&mut g.touched);
        if std::mem::take(&mut g.reset) {
            return Changes {
                reset: true,
                puts: g
                    .values
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                deletes: Vec::new(),
            };
        }
        let mut c = Changes::default();
        for k in touched {
            match g.values.get(&k) {
                Some(v) => c.puts.push((k, v.clone())),
                None => c.deletes.push(k),
            }
        }
        c
    }

    /// Deletes every key package with its private keys, for the storage of
    /// a group that was just joined: it began as a copy of the key-package
    /// store. openmls leaves last-resort ones there, and has put what the
    /// group does need, the private key of its own leaf, with the group's
    /// keys.
    pub(crate) fn forget_key_packages(&self) {
        let mut g = self.lock();
        let all = g.values.keys().filter(|k| k.starts_with(KEY_PACKAGE));
        for k in all.cloned().collect::<Vec<_>>() {
            g.values.remove(&k);
            g.touched.insert(k);
        }
    }

    /// Makes the next [`MlsStorage::take_changes`] return everything (after
    /// a failed flush).
    pub(crate) fn mark_reset(&self) {
        self.lock().reset = true;
    }

    fn put(&self, label: &[u8], key: &[u8], value: Vec<u8>) -> R<()> {
        let k = storage_key(label, key);
        let value = pack(&value).into();
        let mut g = self.lock();
        g.values.insert(k.clone(), value);
        g.touched.insert(k);
        Ok(())
    }

    fn get<V: DeserializeOwned>(&self, label: &[u8], key: &[u8]) -> R<Option<V>> {
        let g = self.lock();
        let v = g.values.get(&storage_key(label, key));
        v.map(|v| read(v)).transpose()
    }

    fn del(&self, label: &[u8], key: &[u8]) -> R<()> {
        let k = storage_key(label, key);
        let mut g = self.lock();
        g.values.remove(&k);
        g.touched.insert(k);
        Ok(())
    }

    fn get_list<V: DeserializeOwned>(&self, label: &[u8], key: &[u8]) -> R<Vec<V>> {
        let g = self.lock();
        let items: Vec<Vec<u8>> = match g.values.get(&storage_key(label, key)) {
            Some(b) => read(b)?,
            None => Vec::new(),
        };
        items
            .iter()
            .map(|b| serde_json::from_slice(b).map_err(MlsStorageError::from))
            .collect()
    }

    fn edit_list(&self, label: &[u8], key: &[u8], f: impl FnOnce(&mut Vec<Vec<u8>>)) -> R<()> {
        let k = storage_key(label, key);
        let mut g = self.lock();
        let mut list: Vec<Vec<u8>> = match g.values.get(&k) {
            Some(b) => read(b)?,
            None => Vec::new(),
        };
        f(&mut list);
        g.values.insert(k.clone(), pack(&json(&list)?).into());
        g.touched.insert(k);
        Ok(())
    }

    fn put_entity<K: Serialize, V: Serialize>(&self, label: &[u8], key: &K, value: &V) -> R<()> {
        self.put(label, &json(key)?, json(value)?)
    }

    fn get_entity<K: Serialize, V: Entity<CURRENT_VERSION>>(
        &self,
        label: &[u8],
        key: &K,
    ) -> R<Option<V>> {
        self.get(label, &json(key)?)
    }

    fn del_entity<K: Serialize>(&self, label: &[u8], key: &K) -> R<()> {
        self.del(label, &json(key)?)
    }
}

impl StorageProvider<CURRENT_VERSION> for MlsStorage {
    type Error = MlsStorageError;

    fn write_mls_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        config: &MlsGroupJoinConfig,
    ) -> R<()> {
        self.put_entity(JOIN_CONFIG, group_id, config)
    }

    fn append_own_leaf_node<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        leaf_node: &LeafNode,
    ) -> R<()> {
        let item = json(leaf_node)?;
        self.edit_list(OWN_LEAF_NODES, &json(group_id)?, |l| l.push(item))
    }

    fn queue_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
        proposal: &QueuedProposal,
    ) -> R<()> {
        self.put_entity(QUEUED_PROPOSAL, &(group_id, proposal_ref), proposal)?;
        let item = json(proposal_ref)?;
        self.edit_list(PROPOSAL_QUEUE_REFS, &json(group_id)?, |l| l.push(item))
    }

    fn write_tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        tree: &TreeSync,
    ) -> R<()> {
        self.put_entity(TREE, group_id, tree)
    }

    fn write_interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        interim_transcript_hash: &InterimTranscriptHash,
    ) -> R<()> {
        self.put_entity(INTERIM_TRANSCRIPT_HASH, group_id, interim_transcript_hash)
    }

    fn write_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_context: &GroupContext,
    ) -> R<()> {
        self.put_entity(GROUP_CONTEXT, group_id, group_context)
    }

    fn write_confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        confirmation_tag: &ConfirmationTag,
    ) -> R<()> {
        self.put_entity(CONFIRMATION_TAG, group_id, confirmation_tag)
    }

    fn write_group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_state: &GroupState,
    ) -> R<()> {
        self.put_entity(GROUP_STATE, group_id, group_state)
    }

    fn write_message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        message_secrets: &MessageSecrets,
    ) -> R<()> {
        self.put_entity(MESSAGE_SECRETS, group_id, message_secrets)
    }

    fn write_resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        resumption_psk_store: &ResumptionPskStore,
    ) -> R<()> {
        self.put_entity(RESUMPTION_PSK_STORE, group_id, resumption_psk_store)
    }

    fn write_own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        own_leaf_index: &LeafNodeIndex,
    ) -> R<()> {
        self.put_entity(OWN_LEAF_NODE_INDEX, group_id, own_leaf_index)
    }

    fn write_group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        group_epoch_secrets: &GroupEpochSecrets,
    ) -> R<()> {
        self.put_entity(EPOCH_SECRETS, group_id, group_epoch_secrets)
    }

    fn write_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
        signature_key_pair: &SignatureKeyPair,
    ) -> R<()> {
        self.put_entity(SIGNATURE_KEY_PAIR, public_key, signature_key_pair)
    }

    fn write_encryption_key_pair<
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
        key_pair: &HpkeKeyPair,
    ) -> R<()> {
        self.put_entity(ENCRYPTION_KEY_PAIR, public_key, key_pair)
    }

    fn write_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
        key_pairs: &[HpkeKeyPair],
    ) -> R<()> {
        let key = epoch_key_pairs_id(group_id, epoch, leaf_index)?;
        self.put(EPOCH_KEY_PAIRS, &key, json(key_pairs)?)
    }

    fn write_key_package<
        HashReference: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &HashReference,
        key_package: &KeyPackage,
    ) -> R<()> {
        self.put_entity(KEY_PACKAGE, hash_ref, key_package)
    }

    fn write_psk<
        PskId: traits::PskId<CURRENT_VERSION>,
        PskBundle: traits::PskBundle<CURRENT_VERSION>,
    >(
        &self,
        psk_id: &PskId,
        psk: &PskBundle,
    ) -> R<()> {
        self.put_entity(PSK, psk_id, psk)
    }

    fn mls_group_join_config<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MlsGroupJoinConfig: traits::MlsGroupJoinConfig<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<MlsGroupJoinConfig>> {
        self.get_entity(JOIN_CONFIG, group_id)
    }

    fn own_leaf_nodes<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNode: traits::LeafNode<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Vec<LeafNode>> {
        self.get_list(OWN_LEAF_NODES, &json(group_id)?)
    }

    fn queued_proposal_refs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Vec<ProposalRef>> {
        self.get_list(PROPOSAL_QUEUE_REFS, &json(group_id)?)
    }

    fn queued_proposals<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
        QueuedProposal: traits::QueuedProposal<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Vec<(ProposalRef, QueuedProposal)>> {
        let refs: Vec<ProposalRef> = self.get_list(PROPOSAL_QUEUE_REFS, &json(group_id)?)?;
        refs.into_iter()
            .map(|r| {
                let p = self
                    .get_entity(QUEUED_PROPOSAL, &(group_id, &r))?
                    .ok_or(MlsStorageError)?;
                Ok((r, p))
            })
            .collect()
    }

    fn tree<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        TreeSync: traits::TreeSync<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<TreeSync>> {
        self.get_entity(TREE, group_id)
    }

    fn group_context<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupContext: traits::GroupContext<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<GroupContext>> {
        self.get_entity(GROUP_CONTEXT, group_id)
    }

    fn interim_transcript_hash<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        InterimTranscriptHash: traits::InterimTranscriptHash<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<InterimTranscriptHash>> {
        self.get_entity(INTERIM_TRANSCRIPT_HASH, group_id)
    }

    fn confirmation_tag<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ConfirmationTag: traits::ConfirmationTag<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<ConfirmationTag>> {
        self.get_entity(CONFIRMATION_TAG, group_id)
    }

    fn group_state<
        GroupState: traits::GroupState<CURRENT_VERSION>,
        GroupId: traits::GroupId<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<GroupState>> {
        self.get_entity(GROUP_STATE, group_id)
    }

    fn message_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        MessageSecrets: traits::MessageSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<MessageSecrets>> {
        self.get_entity(MESSAGE_SECRETS, group_id)
    }

    fn resumption_psk_store<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ResumptionPskStore: traits::ResumptionPskStore<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<ResumptionPskStore>> {
        self.get_entity(RESUMPTION_PSK_STORE, group_id)
    }

    fn own_leaf_index<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        LeafNodeIndex: traits::LeafNodeIndex<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<LeafNodeIndex>> {
        self.get_entity(OWN_LEAF_NODE_INDEX, group_id)
    }

    fn group_epoch_secrets<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        GroupEpochSecrets: traits::GroupEpochSecrets<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<Option<GroupEpochSecrets>> {
        self.get_entity(EPOCH_SECRETS, group_id)
    }

    fn signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
        SignatureKeyPair: traits::SignatureKeyPair<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> R<Option<SignatureKeyPair>> {
        self.get_entity(SIGNATURE_KEY_PAIR, public_key)
    }

    fn encryption_key_pair<
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
        EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &EncryptionKey,
    ) -> R<Option<HpkeKeyPair>> {
        self.get_entity(ENCRYPTION_KEY_PAIR, public_key)
    }

    fn encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
        HpkeKeyPair: traits::HpkeKeyPair<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> R<Vec<HpkeKeyPair>> {
        let key = epoch_key_pairs_id(group_id, epoch, leaf_index)?;
        Ok(self.get(EPOCH_KEY_PAIRS, &key)?.unwrap_or_default())
    }

    fn key_package<
        KeyPackageRef: traits::HashReference<CURRENT_VERSION>,
        KeyPackage: traits::KeyPackage<CURRENT_VERSION>,
    >(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> R<Option<KeyPackage>> {
        self.get_entity(KEY_PACKAGE, hash_ref)
    }

    fn psk<PskBundle: traits::PskBundle<CURRENT_VERSION>, PskId: traits::PskId<CURRENT_VERSION>>(
        &self,
        psk_id: &PskId,
    ) -> R<Option<PskBundle>> {
        self.get_entity(PSK, psk_id)
    }

    fn remove_proposal<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        proposal_ref: &ProposalRef,
    ) -> R<()> {
        let item = json(proposal_ref)?;
        self.edit_list(PROPOSAL_QUEUE_REFS, &json(group_id)?, |l| {
            if let Some(i) = l.iter().position(|x| *x == item) {
                l.remove(i);
            }
        })?;
        self.del_entity(QUEUED_PROPOSAL, &(group_id, proposal_ref))
    }

    fn delete_own_leaf_nodes<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(OWN_LEAF_NODES, group_id)
    }

    fn delete_group_config<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(JOIN_CONFIG, group_id)
    }

    fn delete_tree<GroupId: traits::GroupId<CURRENT_VERSION>>(&self, group_id: &GroupId) -> R<()> {
        self.del_entity(TREE, group_id)
    }

    fn delete_confirmation_tag<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(CONFIRMATION_TAG, group_id)
    }

    fn delete_group_state<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(GROUP_STATE, group_id)
    }

    fn delete_context<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(GROUP_CONTEXT, group_id)
    }

    fn delete_interim_transcript_hash<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(INTERIM_TRANSCRIPT_HASH, group_id)
    }

    fn delete_message_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(MESSAGE_SECRETS, group_id)
    }

    fn delete_all_resumption_psk_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(RESUMPTION_PSK_STORE, group_id)
    }

    fn delete_own_leaf_index<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(OWN_LEAF_NODE_INDEX, group_id)
    }

    fn delete_group_epoch_secrets<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        self.del_entity(EPOCH_SECRETS, group_id)
    }

    fn clear_proposal_queue<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        ProposalRef: traits::ProposalRef<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        let refs: Vec<ProposalRef> = self.get_list(PROPOSAL_QUEUE_REFS, &json(group_id)?)?;
        for r in refs {
            self.del_entity(QUEUED_PROPOSAL, &(group_id, r))?;
        }
        self.del_entity(PROPOSAL_QUEUE_REFS, group_id)
    }

    fn delete_signature_key_pair<
        SignaturePublicKey: traits::SignaturePublicKey<CURRENT_VERSION>,
    >(
        &self,
        public_key: &SignaturePublicKey,
    ) -> R<()> {
        self.del_entity(SIGNATURE_KEY_PAIR, public_key)
    }

    fn delete_encryption_key_pair<EncryptionKey: traits::EncryptionKey<CURRENT_VERSION>>(
        &self,
        public_key: &EncryptionKey,
    ) -> R<()> {
        self.del_entity(ENCRYPTION_KEY_PAIR, public_key)
    }

    fn delete_encryption_epoch_key_pairs<
        GroupId: traits::GroupId<CURRENT_VERSION>,
        EpochKey: traits::EpochKey<CURRENT_VERSION>,
    >(
        &self,
        group_id: &GroupId,
        epoch: &EpochKey,
        leaf_index: u32,
    ) -> R<()> {
        let key = epoch_key_pairs_id(group_id, epoch, leaf_index)?;
        self.del(EPOCH_KEY_PAIRS, &key)
    }

    fn delete_all_encryption_epoch_key_pairs<GroupId: traits::GroupId<CURRENT_VERSION>>(
        &self,
        group_id: &GroupId,
    ) -> R<()> {
        // A serialized GroupId is a JSON object, never a prefix of another
        // group's.
        let mut prefix = EPOCH_KEY_PAIRS.to_vec();
        prefix.extend_from_slice(&json(group_id)?);
        let mut g = self.lock();
        let doomed: Vec<Vec<u8>> = g
            .values
            .keys()
            .filter(|k| k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in doomed {
            g.values.remove(&k);
            g.touched.insert(k);
        }
        Ok(())
    }

    fn delete_key_package<KeyPackageRef: traits::HashReference<CURRENT_VERSION>>(
        &self,
        hash_ref: &KeyPackageRef,
    ) -> R<()> {
        self.del_entity(KEY_PACKAGE, hash_ref)
    }

    fn delete_psk<PskKey: traits::PskId<CURRENT_VERSION>>(&self, psk_id: &PskKey) -> R<()> {
        self.del_entity(PSK, psk_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_are_tracked_and_cleared() {
        let s = MlsStorage::loaded(StoreMap::new());
        s.put(b"L", b"a", b"1".to_vec()).unwrap();
        s.put(b"L", b"b", b"2".to_vec()).unwrap();
        let c = s.take_changes();
        assert!(!c.reset);
        assert_eq!(c.puts.len(), 2);
        assert!(s.take_changes().puts.is_empty());
        s.del(b"L", b"a").unwrap();
        let c = s.take_changes();
        assert_eq!(c.deletes, vec![storage_key(b"L", b"a")]);
        assert!(c.puts.is_empty());
    }

    #[test]
    fn a_restored_storage_is_saved_whole() {
        let mut m = StoreMap::new();
        m.insert(b"k".to_vec(), b"v"[..].into());
        let s = MlsStorage::restored(m.clone());
        let c = s.take_changes();
        assert!(c.reset);
        assert_eq!(c.puts, vec![(b"k".to_vec(), b"v"[..].into())]);
        assert!(!s.take_changes().reset);
        s.mark_reset();
        assert!(s.take_changes().reset);
        assert_eq!(s.snapshot(), m);
    }

    #[test]
    fn lists_append_and_remove() {
        let s = MlsStorage::new();
        s.edit_list(b"Q", b"g", |l| l.push(b"\"a\"".to_vec()))
            .unwrap();
        s.edit_list(b"Q", b"g", |l| l.push(b"\"b\"".to_vec()))
            .unwrap();
        let l: Vec<String> = s.get_list(b"Q", b"g").unwrap();
        assert_eq!(l, vec!["a", "b"]);
        let none: Vec<String> = s.get_list(b"Q", b"other").unwrap();
        assert!(none.is_empty());
    }
}

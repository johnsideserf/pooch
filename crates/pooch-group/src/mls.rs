//! Thin wrappers over openmls: key packages, groups, Commits, Welcomes,
//! and reading leaves back as Pooch identities and devices.
//!
//! Wire format: Commits are sent as MLS `PublicMessage`s
//! (`PURE_PLAINTEXT_WIRE_FORMAT_POLICY`). A Commit's membership changes are
//! already public in the membership log, and a plaintext Commit lets a
//! sequencer that holds no keys check its framing (blind mode, later). No
//! MLS application messages are used: bodies are sealed with period keys.

use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
use openmls::prelude::*;
use openmls_libcrux_crypto::CryptoProvider;
use openmls_traits::storage::StorageProvider as _;
use pooch_crypto::{PublicKey, SigningKey};
use pooch_wire::body::GroupRef;
use pooch_wire::{CommunityId, IdentityId};

use crate::GroupError;
use crate::ids::{credential_identity, parse_credential};
use crate::provider::{DeviceSigner, Prov};
use crate::roster::Leaf;
use crate::storage::MlsStorage;

/// The MLS cipher suite: Pooch `mls = 1` (protocol-outline §7.1, §15).
pub const CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519;

/// How long a key package may be used to add its device to a group: openmls's
/// own 12 weeks.
pub(crate) const PACKAGE_LASTS_MS: u64 = 84 * DAY_MS;
/// After how long a device publishes a new one. That leaves eight weeks in
/// which it can be away without anybody being unable to add it.
pub(crate) const PACKAGE_NEW_MS: u64 = 28 * DAY_MS;
/// How long a device keeps the private keys of one that has expired: whoever
/// had no connection may have added the device just before the expiry, and
/// their Commit comes when they are back.
pub(crate) const PACKAGE_LATE_MS: u64 = 28 * DAY_MS;
/// And how long at least from when the server had the next: a Commit made
/// with it may have waited in the log while the device was away.
pub(crate) const PACKAGE_KEPT_MS: u64 = 7 * DAY_MS;
const DAY_MS: u64 = 24 * 3_600_000;
/// For clocks that are behind.
const MARGIN_S: u64 = 3600;

fn mls_err(e: impl std::fmt::Debug) -> GroupError {
    GroupError::Mls(format!("{e:?}"))
}

pub(crate) fn credential(
    community: &CommunityId,
    me: &IdentityId,
    device: &PublicKey,
) -> CredentialWithKey {
    CredentialWithKey {
        credential: BasicCredential::new(credential_identity(community, me)).into(),
        signature_key: device.0.to_vec().into(),
    }
}

fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .build()
}

/// A last-resort key package made at `now` (ms); its private parts go into
/// `storage`. Returns the KeyPackage (TLS encoding) and the HPKE init
/// private key.
pub(crate) fn new_key_package(
    crypto: &CryptoProvider,
    storage: &MlsStorage,
    key: &SigningKey,
    community: &CommunityId,
    me: &IdentityId,
    now: u64,
) -> Result<(Vec<u8>, Vec<u8>), GroupError> {
    let prov = Prov { crypto, storage };
    let made = now / 1000;
    let until = made + PACKAGE_LASTS_MS / 1000;
    let bundle = KeyPackage::builder()
        .key_package_lifetime(Lifetime::init(made.saturating_sub(MARGIN_S), until))
        .mark_as_last_resort()
        .build(
            CIPHERSUITE,
            &prov,
            &DeviceSigner(key),
            credential(community, me, &key.public()),
        )
        .map_err(mls_err)?;
    let bytes = bundle
        .key_package()
        .tls_serialize_detached()
        .map_err(mls_err)?;
    let private = bundle.init_private_key().to_vec();
    Ok((bytes, private))
}

/// A published key package, checked: signature, suite, and that it hasn't
/// expired by `now` (ms). For adding its device to a group.
pub(crate) fn parse_key_package(
    crypto: &CryptoProvider,
    bytes: &[u8],
    now: u64,
) -> Result<KeyPackage, GroupError> {
    parse_under(crypto, bytes, LeafNodeLifetimePolicy::VerifyAt(now / 1000))
}

fn parse_under(
    crypto: &CryptoProvider,
    bytes: &[u8],
    policy: LeafNodeLifetimePolicy,
) -> Result<KeyPackage, GroupError> {
    let kp = KeyPackageIn::tls_deserialize_exact(bytes).map_err(mls_err)?;
    let kp = kp
        .validate_with_lifetime_policy(crypto, ProtocolVersion::Mls10, policy)
        .map_err(mls_err)?;
    if kp.ciphersuite() != CIPHERSUITE {
        return Err(GroupError::Mls("key package for another suite".into()));
    }
    Ok(kp)
}

/// When a key package was made (ms), by the clock of its device.
pub(crate) fn made_at(crypto: &CryptoProvider, bytes: &[u8]) -> Option<u64> {
    let kp = parse_under(crypto, bytes, LeafNodeLifetimePolicy::Skip).ok()?;
    Some((kp.life_time().not_before() + MARGIN_S) * 1000)
}

/// What a published key package says, once its signatures have been checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Package {
    /// What a Welcome calls it.
    pub(crate) kp_ref: Vec<u8>,
    /// The leaf it makes.
    pub(crate) leaf: Option<Leaf>,
    /// Seconds: the first one it may be used in, and the first it may not.
    valid: (u64, u64),
}

impl Package {
    pub(crate) fn read(
        crypto: &CryptoProvider,
        community: &CommunityId,
        bytes: &[u8],
    ) -> Option<Package> {
        let kp = parse_under(crypto, bytes, LeafNodeLifetimePolicy::Skip).ok()?;
        let ln = kp.leaf_node();
        Some(Package {
            kp_ref: kp.hash_ref(crypto).ok()?.as_slice().to_vec(),
            leaf: leaf_of(community, ln.credential(), ln.signature_key().as_slice()),
            valid: (kp.life_time().not_before(), kp.life_time().not_after()),
        })
    }

    /// Whether [`parse_key_package`] takes it at `now` (ms).
    pub(crate) fn valid_at(&self, now: u64) -> bool {
        (self.valid.0..self.valid.1).contains(&(now / 1000))
    }
}

/// Deletes the private parts of a key package.
pub(crate) fn forget_key_package(crypto: &CryptoProvider, storage: &MlsStorage, bytes: &[u8]) {
    let kp = parse_under(crypto, bytes, LeafNodeLifetimePolicy::Skip);
    if let Ok(r) = kp
        .map_err(drop)
        .and_then(|k| k.hash_ref(crypto).map_err(drop))
    {
        let _ = storage.delete_key_package(&r);
    }
}

/// The Pooch leaf a credential and signature key name, if well formed and
/// in `community`.
pub(crate) fn leaf_of(
    community: &CommunityId,
    credential: &Credential,
    signature_key: &[u8],
) -> Option<Leaf> {
    if credential.credential_type() != CredentialType::Basic {
        return None;
    }
    let (c, identity) = parse_credential(credential.serialized_content())?;
    let device = PublicKey(<[u8; 32]>::try_from(signature_key).ok()?);
    (c == *community).then_some(Leaf { identity, device })
}

/// The group's members as Pooch leaves (`None` for a malformed leaf).
pub(crate) fn members(community: &CommunityId, g: &MlsGroup) -> Vec<(LeafNodeIndex, Option<Leaf>)> {
    g.members()
        .map(|m| (m.index, leaf_of(community, &m.credential, &m.signature_key)))
        .collect()
}

/// A new group with only this device.
pub(crate) fn create_group(
    prov: &Prov<'_>,
    key: &SigningKey,
    community: &CommunityId,
    me: &IdentityId,
    group: &GroupRef,
) -> Result<MlsGroup, GroupError> {
    MlsGroup::builder()
        .ciphersuite(CIPHERSUITE)
        .with_group_id(GroupId::from_slice(&group.0))
        .with_wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .build(
            prov,
            &DeviceSigner(key),
            credential(community, me, &key.public()),
        )
        .map_err(mls_err)
}

/// Builds a Commit (left pending in the group). Returns the Commit and
/// Welcome messages (TLS encoding).
pub(crate) fn commit(
    g: &mut MlsGroup,
    prov: &Prov<'_>,
    key: &SigningKey,
    adds: Vec<KeyPackage>,
    removes: Vec<LeafNodeIndex>,
) -> Result<(Vec<u8>, Option<Vec<u8>>), GroupError> {
    // A path (fresh keys for the committer) whenever there is a removal or
    // nothing else: removals need it for forward secrecy, an empty Commit
    // exists only to refresh keys. Pure adds skip it to stay small.
    let refresh = adds.is_empty() || !removes.is_empty();
    let bundle = g
        .commit_builder()
        // `parse_key_package` has looked at it, by the caller's clock.
        .leaf_node_lifetime_policy(LeafNodeLifetimePolicy::Skip)
        .propose_adds(adds)
        .propose_removals(removes)
        .force_self_update(refresh)
        .load_psks(prov.storage())
        .map_err(mls_err)?
        .build(prov.rand(), prov.crypto(), &DeviceSigner(key), |_| true)
        .map_err(mls_err)?
        .stage_commit(prov)
        .map_err(mls_err)?;
    let (commit, welcome, _) = bundle.into_messages();
    let commit = commit.tls_serialize_detached().map_err(mls_err)?;
    let welcome = match welcome {
        Some(w) => Some(w.tls_serialize_detached().map_err(mls_err)?),
        None => None,
    };
    Ok((commit, welcome))
}

/// Parses a Commit message for `group` at `epoch` (a `PublicMessage`).
pub(crate) fn parse_commit(
    bytes: &[u8],
    group: &GroupRef,
    epoch: u64,
) -> Result<ProtocolMessage, GroupError> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes).map_err(mls_err)?;
    if msg.wire_format() != WireFormat::PublicMessage {
        return Err(GroupError::Mls("commit must be a public message".into()));
    }
    let pm = msg.try_into_protocol_message().map_err(mls_err)?;
    if pm.group_id().as_slice() != group.0.as_slice()
        || pm.epoch().as_u64() != epoch
        || pm.content_type() != ContentType::Commit
    {
        return Err(GroupError::Mls("commit for another group or epoch".into()));
    }
    Ok(pm)
}

/// The key package refs a Welcome carries secrets for.
pub(crate) fn welcome_targets(bytes: &[u8]) -> Vec<Vec<u8>> {
    let Ok(msg) = MlsMessageIn::tls_deserialize_exact(bytes) else {
        return Vec::new();
    };
    match msg.extract() {
        MlsMessageBodyIn::Welcome(w) => w
            .secrets()
            .iter()
            .map(|s| s.new_member().as_slice().to_vec())
            .collect(),
        _ => Vec::new(),
    }
}

/// Joins a group from a Welcome; `prov.storage` must hold the key package.
pub(crate) fn join(prov: &Prov<'_>, bytes: &[u8]) -> Result<MlsGroup, GroupError> {
    let msg = MlsMessageIn::tls_deserialize_exact(bytes).map_err(mls_err)?;
    let MlsMessageBodyIn::Welcome(w) = msg.extract() else {
        return Err(GroupError::Mls("not a welcome".into()));
    };
    // A member's leaf has the lifetime of the key package it was added with
    // until that member makes a Commit, which most never do. So in a group
    // that is older than 12 weeks nearly every leaf has expired, and nobody
    // could join. Who may be in the group is for the membership log to say.
    StagedWelcome::build_from_welcome(prov, &join_config(), w)
        .map_err(mls_err)?
        .skip_lifetime_validation()
        .build()
        .map_err(mls_err)?
        .into_group(prov)
        .map_err(mls_err)
}

/// Processes a Commit. Whether the key packages in it have expired doesn't
/// count: whoever made it checked that, and a device that was away for
/// months must come to the same answer as the others.
pub(crate) fn process(
    g: &mut MlsGroup,
    prov: &Prov<'_>,
    commit: ProtocolMessage,
) -> Result<ProcessedMessage, GroupError> {
    let any = LeafNodeLifetimePolicy::Skip;
    g.process_message_with_lifetime_policy(prov, commit, any)
        .map_err(mls_err)
}

/// The key package ref of an encoded key package, expired or not.
pub(crate) fn kp_ref(crypto: &CryptoProvider, bytes: &[u8]) -> Option<Vec<u8>> {
    let kp = parse_under(crypto, bytes, LeafNodeLifetimePolicy::Skip).ok()?;
    kp.hash_ref(crypto).ok().map(|r| r.as_slice().to_vec())
}

/// The exporter secret for period keys in the group's current epoch.
pub(crate) fn period_secret(
    g: &MlsGroup,
    crypto: &CryptoProvider,
    group: &GroupRef,
) -> Result<[u8; 32], GroupError> {
    let s = g
        .export_secret(crypto, crate::period::EXPORTER_LABEL, &group.0, 32)
        .map_err(mls_err)?;
    <[u8; 32]>::try_from(s.as_slice()).map_err(|_| GroupError::Crypto)
}

/// HPKE-seals `plain` to a published key package, also one that has expired:
/// its device keeps the private key for longer than it lasts.
pub(crate) fn seal_to(
    crypto: &CryptoProvider,
    bytes: &[u8],
    info: &[u8],
    plain: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), GroupError> {
    let kp = parse_under(crypto, bytes, LeafNodeLifetimePolicy::Skip)?;
    hpke_seal(crypto, &kp, info, b"", plain)
}

/// HPKE-seals `plain` to a key package's init key.
pub(crate) fn hpke_seal(
    crypto: &CryptoProvider,
    kp: &KeyPackage,
    info: &[u8],
    aad: &[u8],
    plain: &[u8],
) -> Result<(Vec<u8>, Vec<u8>), GroupError> {
    let ct = crypto
        .hpke_seal(
            CIPHERSUITE.hpke_config(),
            kp.hpke_init_key().as_slice(),
            info,
            aad,
            plain,
        )
        .map_err(mls_err)?;
    Ok((
        ct.kem_output.as_slice().to_vec(),
        ct.ciphertext.as_slice().to_vec(),
    ))
}

/// Opens an HPKE ciphertext with an init private key.
pub(crate) fn hpke_open(
    crypto: &CryptoProvider,
    private: &[u8],
    info: &[u8],
    aad: &[u8],
    kem_output: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, GroupError> {
    let ct = HpkeCiphertext {
        kem_output: kem_output.to_vec().into(),
        ciphertext: ciphertext.to_vec().into(),
    };
    crypto
        .hpke_open(CIPHERSUITE.hpke_config(), &ct, private, info, aad)
        .map_err(mls_err)
}

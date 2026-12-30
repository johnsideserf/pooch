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

/// A fresh last-resort key package; its private parts go into `storage`.
/// Returns the KeyPackage (TLS encoding) and the HPKE init private key.
pub(crate) fn new_key_package(
    crypto: &CryptoProvider,
    storage: &MlsStorage,
    key: &SigningKey,
    community: &CommunityId,
    me: &IdentityId,
) -> Result<(Vec<u8>, Vec<u8>), GroupError> {
    let prov = Prov { crypto, storage };
    let bundle = KeyPackage::builder()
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

/// A published key package, checked: signature, lifetime, suite.
pub(crate) fn parse_key_package(
    crypto: &CryptoProvider,
    bytes: &[u8],
) -> Result<KeyPackage, GroupError> {
    let kp = KeyPackageIn::tls_deserialize_exact(bytes).map_err(mls_err)?;
    let kp = kp
        .validate(crypto, ProtocolVersion::Mls10)
        .map_err(mls_err)?;
    if kp.ciphersuite() != CIPHERSUITE {
        return Err(GroupError::Mls("key package for another suite".into()));
    }
    Ok(kp)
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
    StagedWelcome::new_from_welcome(prov, &join_config(), w, None)
        .map_err(mls_err)?
        .into_group(prov)
        .map_err(mls_err)
}

/// The key package ref of an encoded key package.
pub(crate) fn kp_ref(crypto: &CryptoProvider, bytes: &[u8]) -> Option<Vec<u8>> {
    let kp = KeyPackageIn::tls_deserialize_exact(bytes).ok()?;
    let kp = kp.validate(crypto, ProtocolVersion::Mls10).ok()?;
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

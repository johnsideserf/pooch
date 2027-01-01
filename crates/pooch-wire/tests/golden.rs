//! Golden wire vectors: the exact bytes and entry ID of one entry of every
//! kind, plus edge cases. If the encoding changes in any way, this test
//! fails; that is the point. Change the vectors only together with a
//! protocol version bump (or, before release, a deliberate format change).
//!
//! The vectors live in `tests/vectors/entries.txt` (format described in
//! `tests/vectors/README.md`). On a mismatch the test prints the block it
//! expected to find, for review.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pooch_crypto::{Hash, PublicKey, SigningKey, hash_blake3};
use pooch_wire::body::*;
use pooch_wire::envelope::{Plain, SealHeader, Sealed, aad, key_log_id};
use pooch_wire::file::{Attachment, FileKey, FileMsg, FileRefs, Manifest, Part, Thumb, chunk_aad};
use pooch_wire::statement::{HeadsStatement, LogHeads, StatementDelta};
use pooch_wire::{Entry, Kind, SignedEntry};

const VECTORS: &str = include_str!("vectors/entries.txt");

/// Fixed clock for every vector: 2026-01-01T00:00:00Z.
const TS: u64 = 1_767_225_600_000;

fn seed(n: u8) -> [u8; 32] {
    [n; 32]
}

fn h(n: u8) -> Hash {
    Hash([n; 32])
}

/// One vector: a name, the signing key seed, and the entry.
struct Case {
    name: &'static str,
    seed: [u8; 32],
    entry: Entry,
}

fn entry(kind: Kind, body: Body, community: Hash, log: Hash, author: Hash) -> Entry {
    assert_eq!(body.kind(), kind);
    Entry {
        community,
        log,
        kind,
        author,
        seq: 1,
        ts: TS,
        body: body.encode(),
        ..Entry::default()
    }
}

/// Builds every case. References between entries use real IDs where the
/// protocol requires it (community, channel log) and fixed hashes elsewhere.
fn cases() -> Vec<Case> {
    let owner = seed(1);
    let alice = seed(2);
    let recovery = SigningKey::from_seed(seed(0x51)).public();
    let genesis = entry(
        Kind::COMMUNITY_GENESIS,
        Body::CommunityGenesis(CommunityGenesis {
            name: "The Pack".into(),
            community_kind: CommunityKind::Standard,
            expires_at: None,
            recovery,
        }),
        Hash::ZERO,
        Hash::ZERO,
        Hash::ZERO,
    );
    // Not this genesis's own ID: the other cases then stay the same when
    // it changes, which shows that nothing else did.
    let c = "99923b7a0f21231a6e9d18093eb23cb5541017ad6b81dd76de176ebc032d9a1b";
    let c = Hash(unhex(c).try_into().unwrap());
    let ch = h(0xc1);
    let mem = |kind, body, author, parents: Vec<Hash>| Entry {
        parents,
        ..entry(kind, body, c, c, author)
    };
    let content = |kind, body, author| Entry {
        parents: vec![h(0xa0), h(0x0a)],
        auth_heads: vec![h(0xb0)],
        ..entry(kind, body, c, ch, author)
    };
    let caps = AgentCaps {
        channels: ChannelScope::Only(vec![h(0xc2), ch]),
        can_post: true,
        can_read_history: false,
        can_dm: false,
        can_read_attachments: true,
        rate_limit_per_min: 30,
    };
    let al = h(0x22); // alice's identity ID (fixed for independence)
    let kl = key_log_id(&c);
    let key = |kind, body, author| Entry {
        parents: vec![h(0xe0)],
        auth_heads: vec![h(0xb0)],
        ..entry(kind, body, c, kl, author)
    };
    let case = |name, seed, entry| Case { name, seed, entry };

    vec![
        case("community_genesis", owner, genesis.clone()),
        case(
            "identity_genesis_agent",
            seed(3),
            mem(
                Kind::IDENTITY_GENESIS,
                Body::IdentityGenesis(IdentityGenesis::Agent { of: al }),
                Hash::ZERO,
                vec![c],
            ),
        ),
        case(
            "device_add",
            alice,
            mem(
                Kind::DEVICE_ADD,
                Body::DeviceAdd(DeviceChange {
                    device: SigningKey::from_seed(seed(4)).public(),
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "device_remove",
            alice,
            mem(
                Kind::DEVICE_REMOVE,
                Body::DeviceRemove(DeviceChange {
                    device: PublicKey([4; 32]),
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "member_add",
            owner,
            mem(
                Kind::MEMBER_ADD,
                Body::MemberAdd(MemberAdd { identity: al }),
                c,
                vec![c],
            ),
        ),
        case(
            "role_set",
            owner,
            mem(
                Kind::ROLE_SET,
                Body::RoleSet(RoleSet {
                    target: al,
                    role: Role::Admin,
                }),
                c,
                vec![h(0x10), h(0x01)],
            ),
        ),
        case(
            "ban",
            alice,
            mem(
                Kind::BAN,
                Body::Ban(Ban {
                    target: h(0x33),
                    reason: Some("spam".into()),
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "unban",
            alice,
            mem(
                Kind::UNBAN,
                Body::Unban(Unban { target: h(0x33) }),
                al,
                vec![c],
            ),
        ),
        // Spike 10.
        case(
            "member_remove",
            alice,
            mem(
                Kind::MEMBER_REMOVE,
                Body::MemberRemove(MemberRemove { target: h(0x33) }),
                al,
                vec![c],
            ),
        ),
        case(
            "protocol_level",
            owner,
            mem(
                Kind::PROTOCOL_LEVEL,
                Body::ProtocolLevel(ProtocolLevel { level: 2 }),
                c,
                vec![c],
            ),
        ),
        case(
            "void",
            owner,
            mem(
                Kind::VOID,
                Body::Void(Void {
                    entries: vec![h(0x34), h(0x33)],
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "channel_create",
            owner,
            mem(
                Kind::CHANNEL_CREATE,
                Body::ChannelCreate(ChannelCreate {
                    name: "general".into(),
                    topic: "say hi".into(),
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "channel_set",
            alice,
            mem(
                Kind::CHANNEL_SET,
                Body::ChannelSet(ChannelSet {
                    channel: ch,
                    name: Some("lobby".into()),
                    topic: None,
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "agent_cert",
            alice,
            mem(
                Kind::AGENT_CERT,
                Body::AgentCert(AgentCert {
                    agent: h(0x44),
                    provider: "local".into(),
                    memory: true,
                    requested: AgentCaps::all(),
                    ask: Scope {
                        users: vec![h(0x55), h(0x33)],
                        channels: vec![ch],
                        roles: vec![Role::Admin, Role::Mod],
                        everyone: false,
                    },
                    command: Scope::default(),
                    expires_at: Some(TS + 86_400_000),
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "agent_cap",
            owner,
            mem(
                Kind::AGENT_CAP,
                Body::AgentCap(AgentCap {
                    agent: h(0x44),
                    caps: caps.clone(),
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "message",
            alice,
            content(
                Kind::MESSAGE,
                Body::Message(Message {
                    text: "hello, pack 🐶".into(),
                    mentions: vec![h(0x55), h(0x33)],
                    reply_to: Some(h(0x0a)),
                    ..Message::default()
                }),
                al,
            ),
        ),
        case(
            "edit",
            alice,
            content(
                Kind::EDIT,
                Body::Edit(Edit {
                    target: h(0x0a),
                    text: "hello again".into(),
                }),
                al,
            ),
        ),
        case(
            "delete",
            alice,
            content(Kind::DELETE, Body::Delete(Delete { target: h(0x0a) }), al),
        ),
        case(
            "react",
            alice,
            content(
                Kind::REACT,
                Body::React(React {
                    target: h(0x0a),
                    emoji: "👍".into(),
                    on: true,
                }),
                al,
            ),
        ),
        case(
            "thread_open",
            alice,
            content(
                Kind::THREAD_OPEN,
                Body::ThreadOpen(ThreadOpen {
                    root: h(0x0a),
                    title: "spike 1".into(),
                }),
                al,
            ),
        ),
        case(
            "task_set",
            alice,
            Entry {
                log: h(0xd1), // a thread log
                ..content(
                    Kind::TASK_SET,
                    Body::TaskSet(TaskSet {
                        status: Some(TaskStatus::InProgress),
                        assignee: Some(None),
                        due: Some(Some(TS + 7 * 86_400_000)),
                    }),
                    al,
                )
            },
        ),
        // Spike 4: membership kinds for servers, restricted channels, DMs.
        case(
            "server_list",
            owner,
            mem(
                Kind::SERVER_LIST,
                Body::ServerList(ServerList {
                    servers: vec![h(0x66), h(0x67)],
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "channel_members",
            owner,
            mem(
                Kind::CHANNEL_MEMBERS,
                Body::ChannelMembers(ChannelMembers {
                    channel: ch,
                    members: Some(vec![al, h(0x33)]),
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "channel_members_open",
            owner,
            mem(
                Kind::CHANNEL_MEMBERS,
                Body::ChannelMembers(ChannelMembers {
                    channel: ch,
                    members: None,
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "dm_open",
            alice,
            mem(
                Kind::DM_OPEN,
                Body::DmOpen(DmOpen {
                    members: vec![al, h(0x33)],
                }),
                al,
                vec![c],
            ),
        ),
        // Spike 4: the key log (MLS handshake and period-key grants).
        case(
            "key_package",
            alice,
            key(
                Kind::KEY_PACKAGE,
                Body::KeyPackage(KeyPackageBody {
                    key_package: vec![0x00, 0x01, 0x00, 0x10, 0xaa, 0xbb],
                }),
                al,
            ),
        ),
        case(
            "mls_commit_inline",
            owner,
            key(
                Kind::MLS_COMMIT,
                Body::MlsCommit(MlsCommit {
                    group: h(0x70),
                    epoch: 0,
                    prev: None,
                    commit: Blob::Inline(vec![0x00, 0x01, 0x00, 0x01, 0x02]),
                    welcome: None,
                }),
                c,
            ),
        ),
        case(
            "mls_commit_parts",
            owner,
            key(
                Kind::MLS_COMMIT,
                Body::MlsCommit(MlsCommit {
                    group: h(0x70),
                    epoch: 7,
                    prev: Some(h(0x71)),
                    commit: Blob::Inline(vec![0x00, 0x01, 0x00, 0x01, 0x03]),
                    welcome: Some(Blob::Parts(vec![h(0x72), h(0x73)])),
                }),
                c,
            ),
        ),
        case(
            "mls_order",
            seed(6),
            key(
                Kind::MLS_ORDER,
                Body::MlsOrder(MlsOrder {
                    group: h(0x70),
                    epoch: 7,
                    commit: h(0x74),
                }),
                h(0x66),
            ),
        ),
        case(
            "history_grant",
            seed(6),
            key(
                Kind::HISTORY_GRANT,
                Body::HistoryGrant(HistoryGrant {
                    group: h(0x70),
                    device: PublicKey([4; 32]),
                    key_package: h(0x75),
                    kem_output: vec![0x11; 8],
                    ciphertext: vec![0x22; 12],
                }),
                h(0x66),
            ),
        ),
        case(
            "key_blob",
            owner,
            key(
                Kind::KEY_BLOB,
                Body::KeyBlob(KeyBlob {
                    data: b"a piece of a welcome".to_vec(),
                }),
                c,
            ),
        ),
        // Spike 7: names, agent stops, approvals.
        case(
            "profile_set",
            alice,
            mem(
                Kind::PROFILE_SET,
                Body::ProfileSet(ProfileSet {
                    name: "Alice Ng".into(),
                    avatar: Some("🦊".into()),
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "profile_set_clear",
            alice,
            mem(
                Kind::PROFILE_SET,
                Body::ProfileSet(ProfileSet {
                    name: String::new(),
                    avatar: None,
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "agent_pause",
            alice,
            mem(
                Kind::AGENT_PAUSE,
                Body::AgentPause(AgentFlag {
                    agent: h(0x44),
                    on: true,
                }),
                al,
                vec![c],
            ),
        ),
        case(
            "agent_mute",
            owner,
            mem(
                Kind::AGENT_MUTE,
                Body::AgentMute(AgentFlag {
                    agent: h(0x44),
                    on: false,
                }),
                c,
                vec![c],
            ),
        ),
        case(
            "approval_request",
            seed(4),
            content(
                Kind::APPROVAL_REQUEST,
                Body::ApprovalRequest(ApprovalRequest {
                    action_hash: h(0x78),
                    summary: "Merge PR 12 into main".into(),
                    approvers: vec![al],
                    admin: true,
                    expires_at: TS + 3_600_000,
                }),
                h(0x44),
            ),
        ),
        case(
            "approval_response",
            alice,
            content(
                Kind::APPROVAL_RESPONSE,
                Body::ApprovalResponse(ApprovalResponse {
                    request: h(0x79),
                    action_hash: h(0x78),
                    approve: false,
                }),
                al,
            ),
        ),
        // Spike 4: a really sealed message (fixed key and nonce).
        case("message_sealed", alice, sealed_message(&content, al, None)),
        // Spike 4: the same message sealed again after a lost split brain,
        // naming its first entry (decided 21 Dec 2026).
        case(
            "message_resealed",
            alice,
            sealed_message(&content, al, Some(h(0x77))),
        ),
        // Spike 9: a message with files, in the clear and really sealed (with
        // the readable references), its re-post, and its deletion.
        case(
            "message_files",
            alice,
            content(Kind::MESSAGE, file_message(), al),
        ),
        case(
            "message_files_sealed",
            alice,
            sealed_with_refs(&content, file_message(), al, uses(None)),
        ),
        case(
            "message_files_resealed",
            alice,
            sealed_with_refs(&content, file_message(), al, uses(Some(h(0x77)))),
        ),
        case(
            "delete_files_sealed",
            alice,
            sealed_with_refs(
                &content,
                Body::Delete(Delete { target: h(0x77) }),
                al,
                FileRefs::Deletes(h(0x77)),
            ),
        ),
        // Edge cases: large integers (8-byte forms), an encrypted-style
        // entry (epoch set, aead 1), and an unknown optional kind with an
        // opaque body.
        case(
            "edge_large_ints_and_epoch",
            alice,
            Entry {
                seq: u64::MAX,
                ts: u64::MAX,
                epoch: Some(4_294_967_296),
                alg: pooch_crypto::AlgIds {
                    aead: pooch_crypto::AeadAlg::ChaCha20Poly1305,
                    ..pooch_crypto::AlgIds::SPIKE1
                },
                body: vec![0xde, 0xad, 0xbe, 0xef],
                ..content(Kind::MESSAGE, Body::Message(Message::default()), al)
            },
        ),
        case(
            "edge_unknown_optional_kind",
            alice,
            Entry {
                kind: Kind(1001),
                body: vec![0x81, 0x00],
                ..content(Kind::MESSAGE, Body::Message(Message::default()), al)
            },
        ),
        // Spike 17: whose identity it is, and recovery codes.
        case(
            "identity_genesis_person",
            seed(3),
            mem(
                Kind::IDENTITY_GENESIS,
                Body::IdentityGenesis(IdentityGenesis::Person { recovery }),
                Hash::ZERO,
                vec![c],
            ),
        ),
        case(
            "identity_genesis_server",
            seed(3),
            mem(
                Kind::IDENTITY_GENESIS,
                Body::IdentityGenesis(IdentityGenesis::Server),
                Hash::ZERO,
                vec![c],
            ),
        ),
        // Signed with the recovery key; two devices stay.
        case(
            "identity_recover",
            seed(0x51),
            mem(
                Kind::IDENTITY_RECOVER,
                Body::IdentityRecover(IdentityRecover {
                    next: SigningKey::from_seed(seed(0x52)).public(),
                    devices: Some(vec![PublicKey([9; 32]), PublicKey([4; 32])]),
                }),
                al,
                vec![h(0x10), h(0x01)],
            ),
        ),
        case(
            "identity_recover_replace_code",
            seed(0x51),
            mem(
                Kind::IDENTITY_RECOVER,
                Body::IdentityRecover(IdentityRecover {
                    next: SigningKey::from_seed(seed(0x52)).public(),
                    devices: None,
                }),
                al,
                vec![c],
            ),
        ),
    ]
}

/// Fixed period key and nonce for the sealed vector.
const PERIOD_KEY: [u8; 32] = [0x5a; 32];
const NONCE: [u8; 24] = [0x6b; 24];

/// Two files: a picture with everything set, and one with nothing optional.
fn file_message() -> Body {
    Body::Message(Message {
        text: "from the park".into(),
        files: vec![
            Attachment {
                name: "park.jpg".into(),
                kind: "image/jpeg".into(),
                size: 1_234_567,
                key: FileKey([0x21; 32]),
                id: h(0x22),
                dims: Some((4032, 3024)),
                alt: Some("two dogs by a pond".into()),
                thumb: Some(Thumb {
                    key: FileKey([0x23; 32]),
                    id: h(0x24),
                    width: 480,
                    height: 360,
                }),
            },
            Attachment {
                name: "walk.gpx".into(),
                kind: "application/octet-stream".into(),
                size: 9,
                key: FileKey([0x25; 32]),
                id: h(0x26),
                dims: None,
                alt: None,
                thumb: None,
            },
        ],
        ..Message::default()
    })
}

fn uses(first: Option<Hash>) -> FileRefs {
    let Body::Message(m) = file_message() else {
        unreachable!()
    };
    FileRefs::Uses {
        files: m.files.iter().map(Attachment::file_ref).collect(),
        first,
    }
}

/// `body` sealed like [`sealed_message`], with readable references.
fn sealed_with_refs(
    content: &dyn Fn(Kind, Body, Hash) -> Entry,
    body: Body,
    author: Hash,
    refs: FileRefs,
) -> Entry {
    let origin = match &refs {
        FileRefs::Uses { first, .. } => *first,
        FileRefs::Deletes(_) => None,
    };
    let mut e = Entry {
        epoch: Some(3),
        alg: pooch_crypto::AlgIds {
            aead: pooch_crypto::AeadAlg::XChaCha20Poly1305,
            ..pooch_crypto::AlgIds::SPIKE1
        },
        ..content(body.kind(), body.clone(), author)
    };
    e.device = SigningKey::from_seed(seed(2)).public();
    let header = SealHeader::of(&e).unwrap();
    let inner = Plain {
        origin,
        body: body.encode(),
    }
    .encode();
    let mut key_id = [0; 16];
    key_id.copy_from_slice(&hash_blake3(&PERIOD_KEY).0[..16]);
    e.body = Sealed {
        key_id,
        nonce: NONCE,
        ciphertext: pooch_crypto::aead::seal_x(&PERIOD_KEY, &NONCE, &aad(&header), &inner).unwrap(),
        refs: Some(refs),
    }
    .encode();
    e
}

/// A message sealed as spike 4 does it: aead 2, epoch set, the body the
/// [`Sealed`] envelope of the plaintext body under [`PERIOD_KEY`], with the
/// header-binding AAD.
fn sealed_message(
    content: &dyn Fn(Kind, Body, Hash) -> Entry,
    author: Hash,
    origin: Option<Hash>,
) -> Entry {
    let plain = Body::Message(Message {
        text: "sealed hello".into(),
        ..Message::default()
    });
    let mut e = Entry {
        epoch: Some(3),
        alg: pooch_crypto::AlgIds {
            aead: pooch_crypto::AeadAlg::XChaCha20Poly1305,
            ..pooch_crypto::AlgIds::SPIKE1
        },
        ..content(Kind::MESSAGE, plain.clone(), author)
    };
    e.device = SigningKey::from_seed(seed(2)).public();
    if origin.is_some() {
        e.seq += 1;
    }
    let header = SealHeader::of(&e).unwrap();
    let inner = Plain {
        origin,
        body: plain.encode(),
    }
    .encode();
    let ciphertext =
        pooch_crypto::aead::seal_x(&PERIOD_KEY, &NONCE, &aad(&header), &inner).unwrap();
    let mut key_id = [0; 16];
    key_id.copy_from_slice(&hash_blake3(&PERIOD_KEY).0[..16]);
    e.body = Sealed {
        key_id,
        nonce: NONCE,
        ciphertext,
        refs: None,
    }
    .encode();
    e
}

#[test]
fn sealed_vector_opens_with_the_period_key() {
    let vectors = parse(VECTORS);
    for (name, origin) in [
        ("message_sealed", None),
        ("message_resealed", Some(h(0x77))),
    ] {
        let v = vectors.iter().find(|v| v.name == name).unwrap();
        let e = SignedEntry::decode(&unhex(&v.hex)).unwrap();
        let s = Sealed::decode(&e.entry().body).unwrap();
        let header = SealHeader::of(e.entry()).unwrap();
        let bytes = pooch_crypto::aead::open_x(&PERIOD_KEY, &s.nonce, &aad(&header), &s.ciphertext)
            .unwrap();
        let plain = Plain::decode(&bytes).unwrap();
        assert_eq!(plain.origin, origin, "{name}");
        assert_eq!(
            Body::decode(Kind::MESSAGE, &plain.body).unwrap(),
            Body::Message(Message {
                text: "sealed hello".into(),
                ..Message::default()
            }),
            "{name}"
        );
        // Any header change breaks it.
        let moved = SealHeader {
            seq: header.seq + 7,
            ..header
        };
        assert!(
            pooch_crypto::aead::open_x(&PERIOD_KEY, &s.nonce, &aad(&moved), &s.ciphertext).is_err()
        );
    }
}

/// Derived values other implementations must reproduce: the key log ID
/// and the AAD of a fixed header.
#[test]
fn derived_values_are_pinned() {
    let c = Hash([0x01; 32]);
    assert_eq!(
        key_log_id(&c).to_hex(),
        "f683b3614b79445c66be51c9dcc46287ef1b230f48b67c2a751eaea41ac0c77c",
        "key_log_id"
    );
    let header = SealHeader {
        community: c,
        log: Hash([0x02; 32]),
        kind: Kind::MESSAGE,
        author: Hash([0x03; 32]),
        device: PublicKey([0x04; 32]),
        seq: 5,
        epoch: 6,
    };
    assert_eq!(
        hex(&aad(&header)),
        "8874706f6f6368207365616c656420626f64792076315820010101010101010101010101010101010101010101010101010101010101010158200202020202020202020202020202020202020202020202020202020202020202184058200303030303030303030303030303030303030303030303030303030303030303582004040404040404040404040404040404040404040404040404040404040404040506",
        "aad"
    );
}

/// A parsed vector block.
#[derive(Debug, Default)]
struct Vector {
    name: String,
    seed: String,
    hex: String,
    id: String,
}

/// Parses `entries.txt`: blocks of `key: value` lines separated by blank
/// lines; `#` starts a comment line. Line endings may be LF or CRLF.
fn parse(text: &str) -> Vec<Vector> {
    let mut out = Vec::new();
    let mut cur = Vector::default();
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        if line.is_empty() {
            if !cur.name.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let (k, v) = line.split_once(':').expect("key: value line");
        let v = v.trim().to_string();
        match k.trim() {
            "name" => cur.name = v,
            "seed" => cur.seed = v,
            "hex" => cur.hex = v,
            "id" => cur.id = v,
            other => panic!("unknown vector field {other}"),
        }
    }
    if !cur.name.is_empty() {
        out.push(cur);
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd-length hex");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex digit"))
        .collect()
}

fn block(name: &str, seed: &[u8; 32], e: &SignedEntry) -> String {
    format!(
        "name: {name}\nseed: {}\nhex: {}\nid: {}\n",
        hex(seed),
        hex(e.bytes()),
        e.id().to_hex()
    )
}

#[test]
fn golden_vectors_match() {
    let vectors = parse(VECTORS);
    let mut mismatches = Vec::new();
    for case in cases() {
        let signed = case.entry.clone().sign(&SigningKey::from_seed(case.seed));
        let want = block(case.name, &case.seed, &signed);
        match vectors.iter().find(|v| v.name == case.name) {
            Some(v) if v.hex == hex(signed.bytes()) && v.id == signed.id().to_hex() => {
                assert_eq!(v.seed, hex(&case.seed), "{}: seed", case.name);
            }
            _ => mismatches.push(want),
        }
    }
    // At most a few blocks per failure, so the message stays readable.
    const SHOW: usize = 5;
    assert!(
        mismatches.is_empty(),
        "the wire encoding changed (or vectors are missing). {} vectors differ; expected blocks{}:\n\n{}",
        mismatches.len(),
        if mismatches.len() > SHOW {
            " (first few)"
        } else {
            ""
        },
        mismatches[..mismatches.len().min(SHOW)].join("\n")
    );
    assert_eq!(vectors.len(), cases().len(), "stray vectors in entries.txt");
}

/// Checks the vectors on their own, without the builder: each decodes,
/// verifies, re-encodes to the same bytes, and hashes to its ID. This is
/// what another implementation would do with the file.
#[test]
fn golden_vectors_decode_and_hash() {
    for v in parse(VECTORS) {
        let bytes = unhex(&v.hex);
        assert_eq!(hash_blake3(&bytes).to_hex(), v.id, "{}: id", v.name);
        let e = SignedEntry::decode(&bytes).unwrap_or_else(|err| panic!("{}: {err}", v.name));
        assert_eq!(e.bytes(), &bytes[..]);
        let seed: [u8; 32] = unhex(&v.seed).try_into().unwrap();
        assert_eq!(
            e.entry().device,
            SigningKey::from_seed(seed).public(),
            "{}",
            v.name
        );
        // Bodies of known kinds decode canonically too.
        if pooch_wire::REGISTRY
            .iter()
            .any(|k| k.kind == e.entry().kind)
            && e.entry().epoch.is_none()
        {
            let body = Body::decode(e.entry().kind, &e.entry().body).unwrap();
            assert_eq!(body.encode(), e.entry().body, "{}: body", v.name);
        }
    }
}

const STATEMENT_VECTORS: &str = include_str!("vectors/statements.txt");

/// Spike 8: heads statements, pinned like entries. The second names the
/// first as `prev` (a chain of two).
fn statement_cases() -> Vec<(&'static str, [u8; 32], HeadsStatement)> {
    let key = SigningKey::from_seed(seed(6));
    let first = HeadsStatement::sign(
        &key,
        h(0x01),
        h(0x66),
        1,
        None,
        vec![
            LogHeads {
                log: h(0x01),
                heads: vec![h(0x10)],
            },
            LogHeads {
                log: h(0xc1),
                heads: vec![h(0xa1), h(0xa0)],
            },
        ],
    );
    let second = HeadsStatement::sign_with_mail(
        &key,
        h(0x01),
        h(0x66),
        (2, Some(first.id()), Some(first.id())),
        h(0x77),
        vec![
            LogHeads {
                log: h(0x01),
                heads: vec![h(0x11)],
            },
            LogHeads {
                log: h(0xc1),
                heads: vec![h(0xa2)],
            },
        ],
    );
    vec![
        ("statement_first", seed(6), first),
        ("statement_next", seed(6), second),
    ]
}

/// The bytes of each: whole, and the second as it is usually sent and
/// stored, as what differs from the first.
fn statement_bytes() -> Vec<(&'static str, [u8; 32], Vec<u8>, Hash)> {
    let cases = statement_cases();
    let whole = |(name, seed, s): &(&'static str, [u8; 32], HeadsStatement)| {
        (*name, *seed, s.encode(), s.id())
    };
    let mut out: Vec<_> = cases.iter().map(whole).collect();
    let d = StatementDelta::new(&cases[1].2, Some(&cases[0].2));
    out.push(("statement_next_delta", cases[1].1, d.encode(), d.id()));
    out
}

fn statement_block(name: &str, seed: &[u8; 32], bytes: &[u8], id: &Hash) -> String {
    let (seed, bytes) = (hex(seed), hex(bytes));
    format!(
        "name: {name}\nseed: {seed}\nhex: {bytes}\nid: {}\n",
        id.to_hex()
    )
}

#[test]
fn statement_vectors_match() {
    let vectors = parse(STATEMENT_VECTORS);
    let mut mismatches = Vec::new();
    for (name, seed, bytes, id) in statement_bytes() {
        match vectors.iter().find(|v| v.name == name) {
            Some(v) if v.hex == hex(&bytes) && v.id == id.to_hex() => {
                assert_eq!(v.seed, hex(&seed), "{name}: seed");
            }
            _ => mismatches.push(statement_block(name, &seed, &bytes, &id)),
        }
    }
    assert!(
        mismatches.is_empty(),
        "the statement encoding changed (or vectors are missing); expected blocks:\n\n{}",
        mismatches.join("\n")
    );
    assert_eq!(vectors.len(), statement_bytes().len(), "stray vectors");
}

#[test]
fn statement_vectors_decode_verify_and_chain() {
    let vectors = parse(STATEMENT_VECTORS);
    let mut decoded: Vec<HeadsStatement> = Vec::new();
    for v in &vectors {
        let bytes = unhex(&v.hex);
        let d = StatementDelta::decode(&bytes).unwrap_or_else(|e| panic!("{}: {e}", v.name));
        assert_eq!(d.encode(), bytes, "{}", v.name);
        let base = d.base().map(|b| {
            let base = decoded.iter().find(|s| s.id() == b);
            base.unwrap_or_else(|| panic!("{}: no base", v.name))
        });
        let s = d.on(base).expect("the list that was signed");
        assert_eq!(s.id().to_hex(), v.id, "{}: id", v.name);
        assert!(s.verify(), "{}: signature", v.name);
        let seed: [u8; 32] = unhex(&v.seed).try_into().unwrap();
        assert_eq!(s.device, SigningKey::from_seed(seed).public(), "{}", v.name);
        decoded.push(s);
    }
    assert_eq!(decoded[1].prev, Some(decoded[0].id()));
    assert_eq!(decoded[1], decoded[2]);
}

const FILE_VECTORS: &str = include_str!("vectors/files.txt");

/// Spike 9: a manifest, a sealed chunk's associated data and every file
/// channel message, pinned. `seed` is unused (zero); `id` is BLAKE3-256 of
/// the bytes (for the manifest: the file's ID).
fn file_cases() -> Vec<(&'static str, Vec<u8>)> {
    let manifest = Manifest {
        size: 28 * 1024 * 896 + 1,
        pages: vec![h(0x31), h(0x32)],
    };
    let id = manifest.id();
    let msgs: Vec<(&'static str, FileMsg)> = vec![
        (
            "begin",
            FileMsg::Begin {
                id,
                manifest: manifest.encode(),
            },
        ),
        (
            "state",
            FileMsg::State {
                id,
                pages: vec![(1, 1)],
                chunks: vec![(0, 3), (10, 887)],
            },
        ),
        (
            "state_complete",
            FileMsg::State {
                id,
                pages: Vec::new(),
                chunks: Vec::new(),
            },
        ),
        (
            "put",
            FileMsg::Put {
                id,
                part: Part::Page(1),
                bytes: vec![0x33; 32],
            },
        ),
        (
            "got",
            FileMsg::Got {
                id,
                part: Part::Chunk(896),
            },
        ),
        (
            "get",
            FileMsg::Get {
                id,
                part: Part::Manifest,
            },
        ),
        (
            "data",
            FileMsg::Data {
                id,
                part: Part::Chunk(0),
                bytes: vec![0x34; 17],
            },
        ),
        (
            "refused",
            FileMsg::Refused {
                id,
                code: "file.unavailable".into(),
                message: "This file isn't available to you.".into(),
            },
        ),
        ("drop", FileMsg::Drop { id }),
        (
            "limits",
            FileMsg::Limits {
                max_file: 104_857_600,
            },
        ),
    ];
    let mut out = vec![
        ("manifest", manifest.encode()),
        (
            "chunk_aad",
            chunk_aad(896, manifest.chunk_count(), manifest.size),
        ),
    ];
    out.extend(msgs.into_iter().map(|(n, m)| (n, m.encode())));
    out
}

#[test]
fn file_vectors_match() {
    let vectors = parse(FILE_VECTORS);
    let mut mismatches = Vec::new();
    for (name, bytes) in file_cases() {
        match vectors.iter().find(|v| v.name == name) {
            Some(v) if v.hex == hex(&bytes) && v.id == hash_blake3(&bytes).to_hex() => {}
            _ => mismatches.push(format!(
                "name: {name}\nhex: {}\nid: {}\n",
                hex(&bytes),
                hash_blake3(&bytes).to_hex()
            )),
        }
    }
    assert!(
        mismatches.is_empty(),
        "the file encoding changed (or vectors are missing); expected blocks:\n\n{}",
        mismatches.join("\n")
    );
    assert_eq!(vectors.len(), file_cases().len(), "stray vectors");
}

/// Writes `files.txt` afresh and adds missing blocks to `entries.txt`
/// (existing blocks are never changed). Only on purpose:
/// `cargo test -p pooch-wire --test golden -- --ignored write_missing`.
#[test]
#[ignore = "writes the vector files"]
fn write_missing_vectors() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let mut files = String::from("# Files (spike 9): see README.md.\n");
    for (name, bytes) in file_cases() {
        files.push_str(&format!(
            "\nname: {name}\nhex: {}\nid: {}\n",
            hex(&bytes),
            hash_blake3(&bytes).to_hex()
        ));
    }
    std::fs::write(dir.join("files.txt"), files).unwrap();
    // The comments above the first vector stay.
    let old = STATEMENT_VECTORS.replace("\r\n", "\n");
    let mut statements = old.split("\nname: ").next().unwrap_or_default().to_string();
    for (name, seed, bytes, id) in statement_bytes() {
        statements.push('\n');
        statements.push_str(&statement_block(name, &seed, &bytes, &id));
    }
    std::fs::write(dir.join("statements.txt"), statements).unwrap();
    let have = parse(VECTORS);
    let mut entries = VECTORS.replace("\r\n", "\n");
    for case in cases() {
        if !have.iter().any(|v| v.name == case.name) {
            let signed = case.entry.clone().sign(&SigningKey::from_seed(case.seed));
            entries.push('\n');
            entries.push_str(&block(case.name, &case.seed, &signed));
        }
    }
    std::fs::write(dir.join("entries.txt"), entries).unwrap();
}

#[test]
fn file_vectors_decode() {
    for v in parse(FILE_VECTORS) {
        let bytes = unhex(&v.hex);
        assert_eq!(hash_blake3(&bytes).to_hex(), v.id, "{}: id", v.name);
        match v.name.as_str() {
            "manifest" => assert_eq!(Manifest::decode(&bytes).unwrap().encode(), bytes),
            "chunk_aad" => {}
            name => assert_eq!(FileMsg::decode(&bytes).unwrap().encode(), bytes, "{name}"),
        }
    }
    // A sealed entry's readable references agree with its body.
    let vectors = parse(VECTORS);
    let v = vectors
        .iter()
        .find(|v| v.name == "message_files_resealed")
        .unwrap();
    let e = SignedEntry::decode(&unhex(&v.hex)).unwrap();
    let s = Sealed::decode(&e.entry().body).unwrap();
    assert_eq!(s.refs, Some(uses(Some(h(0x77)))));
}

#[test]
fn every_known_kind_has_a_vector() {
    let kinds: Vec<Kind> = cases().iter().map(|c| c.entry.kind).collect();
    for info in pooch_wire::REGISTRY {
        assert!(
            kinds.contains(&info.kind),
            "no golden vector for {}",
            info.name
        );
    }
}

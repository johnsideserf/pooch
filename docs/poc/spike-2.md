# POC spike 2: sync, partitions and adversarial tests

Status: proof of concept. Not a product, not audited, not stable.

Spike 2 puts spike 1's logs on a network. Nodes exchange heads, fetch what
they miss in batches that fit one frame, validate everything with
`pooch-log`, and catch a server that shows different members different
views. A deterministic simulator partitions, heals, drops, delays,
duplicates and crashes nodes, and adversarial tests check that every honest
node ends up in the same state. The same sync code also runs over real Iroh
QUIC on localhost, through a relay we run ourselves. Message bodies are
still plaintext.

**Two things to know today:** the apps connect only to the server and never
to each other, so catching a server that shows different views works in the
simulator and protects nobody yet. And the server still hands every log to
every member's device, now with sealed bodies
([threat model 4.4a](../threat-model.md)).

Sources: `docs/protocol-outline.md` §2, §3, §5.3–5.5, §6, §12, §13, §18
("Spike 2"); `docs/threat-model.md` §6; `docs/poc/spike-1.md`.

## Day-one checks

Done before building, from the source of the exact crate versions in the
local Cargo registry (`~/.cargo/registry/src/index.crates.io-*/`). Paths
below are relative to each crate's root. Anything not read in source is
marked **unverified**.

### 1. Iroh 1.7.0: default relays and discovery, and how to turn them off

Pinned: `iroh = "=1.7.0"`, `iroh-relay = "=1.7.0"` (both need Rust 1.91,
`Cargo.toml` `rust-version`; only `pooch-transport-iroh` declares 1.91, the
rest of the workspace stays at 1.88).

What is on by default, and where:

| thing | where it comes from | in our build |
|---|---|---|
| n0 public relays (`use1-1`, `usw1-1`, `euc1-1`, `aps1-1.relay.n0.iroh.link`; staging relays if `IROH_FORCE_STAGING_RELAYS` is set) | `src/defaults.rs:27-33, 94-96`; `default_relay_mode()` at `src/endpoint.rs:2127-2141`; added only by `presets::N0` (`src/endpoint/presets.rs:100-123`) | **off**: we start from `presets::Minimal` and set `RelayMode::Custom` with only the community relay |
| pkarr publishing and resolving, DNS address lookup (n0 DNS servers) | `presets::N0`, `src/endpoint/presets.rs:112-120` | **off**: not in `Minimal`, and we call `clear_address_lookup()` anyway |
| mDNS and Mainline DHT lookup | not in iroh 1.7 at all; separate crates `iroh-mdns-address-lookup` and `iroh-mainline-address-lookup` (`src/address_lookup.rs:46-50`) | **not compiled in** |
| `Builder::empty()` | no address lookup and `RelayMode::Disabled` (`src/endpoint.rs:193-224`); `presets::Minimal` adds only a crypto provider (`src/endpoint/presets.rs:57-66`) | our starting point |
| portmapper (UPnP, PCP, NAT-PMP to the local router) | default cargo feature `portmapper` (`Cargo.toml` `[features] default`) | **compiled out** (`default-features = false`). It talks only to the local router, not a third party; see the open question below |
| net report: HTTPS latency probes and captive-portal check | `NetReportConfig` (`src/net_report.rs:82-121`); probes only target relays in the relay map (`src/net_report/probes.rs:102-109`); the captive-portal check fetches `http://<relay>/generate_204` (`src/net_report/reportgen.rs:623`) | captive-portal check **off**; latency probe **on**, see below |
| DNS fallback to public resolvers | the default resolver is built with system defaults (`src/endpoint.rs:266-271`); `iroh-dns-1.7.0/src/dns.rs:224-252, 534-539`: unless `FallbackMode::Never`, a tier of default public resolvers answers when the system's nameservers fail. That tier is Cloudflare (1.1.1.1), Google (8.8.8.8) and Quad9 (9.9.9.9) (`n0-dns-resolver-0.1.2/src/builder.rs:135-139`, `src/public_resolvers.rs:42-62`) | **off**: we pass our own resolver, system nameservers only, `FallbackMode::Never` |

Two surprises:

- **The latency probe is needed.** With the probes off and relay QUIC off,
  the endpoint never measures any relay, never picks a home relay, and never
  comes "online". Our first e2e run timed out on exactly this. The probe is
  a plain `GET <relay-url>/ping` (`src/net_report/reportgen.rs:817-856`)
  and goes only to relays in our map, so it stays on.
- **The DNS fallback.** It only matters if a relay URL names a host
  (an IP-literal URL needs no DNS at all), but it would send lookups to a
  third party, so it is off.

What the build does, in `pooch-transport-iroh`:
`Endpoint::builder(presets::Minimal)` → `clear_address_lookup()` →
`dns_resolver(system only, FallbackMode::Never)` →
`net_report_config(minimal + latency probe)` →
`relay_mode(RelayMode::Custom(<community relay>))`, or
`RelayMode::Disabled` without one.

**Not verified:** that nothing else in iroh's dependency tree opens a
connection. The tests run offline on localhost and pass. The
allow-list CI test from threat-model §6.17 (fail if a build contacts any
host not on a list) is not built yet.

### 2. Running our own relay inside the community server

`iroh-relay` 1.7.0 with the `server` feature runs in-process:
`Server::spawn(ServerConfig { relay: Some(RelayConfig), .. })`
(`src/server.rs:107-214, 780`). `RelayConfig::from_http_listener` takes a
pre-bound TCP listener, so we learn the port before spawning. With
`tls: None` it serves `/relay`, `/ping` and `/generate_204` over plain
HTTP (`src/server.rs:135-142`). `relay_urls` must list the URL clients use
to offer relay protocol v3 (`src/server.rs:155-158`,
`src/protos/handshake.rs:721-743`). Clients accept `http://` relay URLs
and switch to `ws://` for the WebSocket (`src/client.rs:341-346`,
`src/client/tls.rs:102-103`).

`CommunityRelay::spawn(addr, rules)` wraps this. Relay QUIC (address
discovery) is off. (Since the [first test round](test-round-1.md) the relay
listens on this computer only, and a gate in front of it decides who may use
it and for how much. Before, anybody who found the address could send any
traffic through it.)

### 3. Pointing a client at it with zero config

The invite carries the community server's dial info: its endpoint ID
(the `PeerId`) plus `DialAddr { relay: Some(url), direct: [addrs] }`,
encoded as deterministic CBOR `[1, url / null, [addr, ...]]`. The member's
endpoint uses that URL as its only relay and dials the server's endpoint ID
with the direct addresses as hints. Nothing is looked up anywhere. Each
community gets its own endpoint (and endpoint key), which also keeps a
member's communities unlinkable at this layer.

The e2e test does exactly this on localhost, with one member relay-only
(no UDP socket at all) to prove the relay path.

### Open question: a relay behind NAT is unreachable

Protocol outline §2 says no port forwarding, and §12 says "NAT traversal
goes through the community server as relay". These only fit together when
the server is reachable: on a VPS, on a public IP, or on the same LAN.
A host at home behind NAT without port forwarding runs a relay nobody
outside can reach, and Iroh hole punching needs a reachable relay to
coordinate through. The portmapper could open the server's UDP port
automatically on routers that allow UPnP/PCP/NAT-PMP, but it does not map
the relay's TCP port, and many routers refuse anyway.

This does not block spike 2 (localhost), but it does block "host from home
in one click" over Iroh. Options to decide later: turn the portmapper on
for the server (no third party; helps on many home routers); accept that
home hosts need Private mode (Veilid) or a member's public server for
reachability; or treat this like decision item 10 (one-click tunnel).
Related: the relay speaks plain HTTP, because §2 rules out certificates.
The QUIC traffic it carries is end-to-end encrypted between endpoints, but
a network observer between a member and the relay sees endpoint IDs in the
relay handshake. A self-signed relay certificate pinned in the invite would
fix that without a CA or domain (**unverified**: iroh's `ca_tls_config`
looks like the hook).

### 4. iroh-docs: fit and maintenance

`iroh-docs` 0.101.0, released 2026-06-15 (`CHANGELOG.md`: "Update iroh to
1.0, iroh-blobs to 0.103, iroh-gossip to 0.101"), depends on `iroh = "1"`
and needs Rust 1.91 (`Cargo.toml`). So it does track iroh 1.x, but it is
still 0.x, with breaking releases about monthly (0.99.1 and 0.100.0 in May
2026, 0.101.0 in June).

Fit: it is a key-value store per (namespace, author, key). A value is a
BLAKE3 hash plus size and timestamp, and the newest timestamp wins. It
rejects entries more than 10 minutes in the future
(`src/sync.rs:46-48`). Write access is the namespace key. Sync is
range-based set reconciliation. It pulls in `iroh-blobs`, `iroh-gossip` and
`redb`. It has no causal parents, no auth rules, and works only over Iroh.

**Conclusion: don't depend on it.** It contradicts the core of spike 1
(authority never depends on timestamps; causal parents decide), it would
tie sync to one transport when Veilid and I2P must carry the same frames,
and it is not stable. Its set-reconciliation idea is worth borrowing later,
when heads exchange gets too chatty (see gaps).

## What was built

Five new crates, plus a small change to one spike-1 crate:

| crate | what it does |
|---|---|
| `pooch-transport` | The transport trait (§12): `connect(dial info)`, `send(frame)`, `disconnect`, `poll_event` (peer up, frame, peer gone), `max_frame`, `capabilities`, `dial_info`. `MAX_FRAME` = 30 KiB, enforced by `Frame` construction. Poll-based, so the simulator can drive it deterministically. |
| `pooch-transport-mem` | A deterministic in-memory network: seeded drop, duplicate, delay and reorder; partitions and heals; crash and restart; raw-frame injection for attackers. Frames from an earlier connection never reach a later one. |
| `pooch-transport-iroh` | The trait over Iroh QUIC with the settings above; `CommunityRelay`; `DialAddr`. One QUIC uni-stream per direction carries length-prefixed frames, and a declared length over the limit closes the connection before any of the frame is read. |
| `pooch-sync` | The sans-IO sync node (`SyncNode`), the messages (`msg`), limits (`Limits`), and `pump`/`flush` to drive a node over any transport. |
| `pooch-sim` | The simulator (`Sim`, `SimBuilder`), random scenarios, adversaries, `SeedGuard`, and `Author` for signing entries. |

`pooch-wire`: the deterministic-CBOR helpers (`codec`: `Enc`, `Dec`,
`decode_canonical`) are now public, so sync messages use exactly the same
encoding rules as entries. Nothing else in spike 1 changed.

## The sync protocol in plain words

Every message is deterministic CBOR `[version, kind, ...]`, and the version
(1) is checked first. A peer on another version is disconnected, not
punished.

1. **Hello.** On connect both sides send `Hello` (community ID, role, Direct
   flag). The server must be the peer the member's config names. Two
   members sync only if both chose Direct. `Hello` is resent every few ticks
   until the other side has sent anything else, because nodes only send
   other messages after they have received a `Hello`.
2. **Heads.** Both sides send their heads for every log, split across as
   many frames as needed.
3. **Want.** Heads we don't have become *missing*. Missing entries are
   requested by hash in batches: `Want { req, ids, have, max_entries }`.
   `have` is our heads for the logs involved, so the responder can skip
   what we already have. We ask the server if it advertised the entry,
   otherwise whoever advertised it, otherwise anyone.
4. **Entries + Done.** The responder sends the wanted entries plus their
   ancestors that are not in the causal past of `have`, dependencies first,
   at most `max_entries`, packed into as many `Entries` frames as needed,
   each within the frame budget. Then `Done { sent, not_found }`.
5. **Validate.** Each entry is checked by `pooch-log` (signature, community,
   structure, then permissions). An entry we already hold is recognised by
   its hash and skipped before the signature check. An entry with missing
   parents is *parked*, and its missing parents become missing in turn
   ("fetch ancestors"). When they arrive, parked entries are retried.
6. **Keep going.** When our heads change we announce the changed logs. Every
   25 ticks we resend all heads, which also repairs anything lost. Requests
   time out and are retried, then tried elsewhere, then given up.

**Resume** needs nothing special. The store survives an interruption, so on
reconnect the heads exchange only fetches what is still missing; the test
cuts a 400-entry backfill twice and checks each entry crossed the wire
about once.

**Large entries.** An entry must fit in one frame with the `Entries`
overhead (`max_entry_bytes`: 30,691 bytes at the default 30,720-byte
limit). A
larger local entry is refused (`LocalError::TooLarge`). Large content
belongs in blobs (§9). Remote entries are batched greedily and never put a
frame over the limit.

## Fork detection

Checkpoints (§6) are not built yet, so the server signs a stand-in: a
**heads statement** (`HeadsStatement`: community, increasing `seq`, its
heads for every log, Ed25519 signature with a domain-separation context).
It signs one whenever its heads change (at most every 3 ticks) and sends it
to members. Members:

- keep recent statements (64) and gossip new ones to the Direct members they
  are connected to;
- check each statement against its neighbours in `seq` order:
  - two different statements with the same `seq` → proof `SameSeq`;
  - a later statement whose heads do not include an earlier head in their
    causal past (within that log) → proof `Rollback`. This needs the later
    statement's entries, so the check waits until they have arrived.
- send any proof to every peer. A receiver re-checks a proof before
  accepting it (and rejects the sender of a false one).

An honest server never rolls back: its logs only grow, so each statement's
heads include all earlier heads in their causal past. The
`honest_server_is_never_accused` test checks this through crashes.

## Limits and malicious peers

All limits live in `Limits` (defaults in brackets). A peer is **rejected**
(disconnected, then refused for the rest of the node's life) for: a
frame that is not a valid message; an oversized frame (the transport
reports it); a `Hello` for another community or a false claim to be the
server; a structurally invalid entry; saying "not found" for an entry it
advertised or built on; more parked entries than allowed (2048 per peer);
a statement or fork proof that does not verify. Entries it fed us that are
still parked are dropped.

Minor misbehaviour costs **strikes**: messages beyond the token bucket (16
per tick, burst 256), unsolicited or late answers, more than 16 `Want`s per
tick. Above 32 strikes the peer is rejected; one strike is forgiven every
10 ticks, so rare honest noise (duplicated frames) never adds up.

Memory is bounded by: missing entries (8192), parked entries (8192 total,
2048 per peer), requests in flight per peer (4), statements (64), proofs
(16) and pending proofs (16). The malicious-peer tests check the bounds
on every tick.

## The simulator

`pooch-sim` runs one community: a server, members and agents (and
optionally attackers), each with a `SyncNode` over its own `MemTransport`
on one `MemNetwork`. Each tick the network delivers what is due, then every
node, in a fixed order, redials missing links, handles its events, ticks its
sync node and sends its output. There are no clocks, no unseeded randomness
and no unordered maps on any path that affects the run: **the same seed
gives the same run**, frame for frame (`same_seed_same_run` checks traces,
network statistics, every store and every node's counters).

```rust
let mut sim = SimBuilder::new(seed)
    .member("alice", Role::Admin)
    .member("bob", Role::Member)
    .agent("bot", "owner")
    .channel("general")
    .build();
sim.partition(&[&["server", "owner", "alice"], &["bob", "bot"]])?;
sim.post("bob", "general", "anyone?")?;
sim.ban("alice", "bob")?;
sim.set_faults(Faults { drop_per_mille: 50, dup_per_mille: 20, min_delay: 1, max_delay: 3 });
sim.crash("alice", false)?; // false: loses her store, keeps her key and seq counter
sim.heal();
sim.restart("alice")?;
sim.run_until_quiet(4000)?;
sim.check_converged()?;     // same entries, statuses, membership, equivocations
```

Other scripted actions: `set_role`, `unban`, `add_member`, `rename`,
`inject` (hand-crafted entries, e.g. backdated or equivocating),
`fork_server` (the server keeps one view per group of members), and
attackers via `SimBuilder::adversary`.

**Random runs.** `scenario::random_run(seed, steps)` builds a community of
random size and plays random posts, bans, unbans, role changes, renames,
partitions, heals, faults (up to 15% loss, 10% duplication, delays of 1–4
ticks), crashes with and without state, and restarts. Then it heals
everything and runs until quiet. Runs are cheap: about 0.15 s each in a
debug build.

**Replaying a failure.** A failing seeded test prints:

```
*** convergence::random_scenarios_converge failed with seed 0x84ff8a8b1c9c7a1e. Replay:
    POOCH_SIM_SEED=0x84ff8a8b1c9c7a1e cargo test -p pooch-sim --test convergence random_scenarios_converge
```

`POOCH_SIM_SEED` (decimal or `0x` hex) makes the random tests run only
that seed. `PROPTEST_CASES` sets how many seeds they run (default 24).
Failure messages also describe every node: entries, missing, parked,
requests in flight, peers, and whom it rejected and why. (That example is
real: it was the first bug the simulator found. A dropped `Hello` left a
session half-open forever; `Hello` is now resent until answered.)

## What is tested

`cargo test --workspace` runs everything; the spike-2 suites take a few
seconds.

| test | checks |
|---|---|
| `pooch-sim/tests/convergence.rs` `random_scenarios_converge` | `PROPTEST_CASES` (default 24) random communities and scripts converge after healing; also asserts that the runs together really did partition, crash (with and without state), drop, duplicate and write entries |
| `same_seed_same_run` | determinism |
| `backfill_from_server` | fresh members backfill the setup in one frame-sized exchange |
| `adversarial.rs` `removed_admin_backdating_is_rejected_everywhere_after_heal` | §6.1: an admin removed in one partition bans someone in the other; after the heal she also forges a ban citing pre-removal heads. Both are `Invalid(ConcurrentRemoval(demote))` on every node; the targets stay members |
| `mutual_bans_in_two_partitions_leave_both_pending_everywhere` | §6.2: equal-rank admins ban each other in two partitions; after the heal both bans are `Contested`, both lose admin, both bans wait for the owner, and a third action by one of them is void, on every node. The owner's later resolution reaches everyone |
| `rejoin_after_ban` | a banned member keeps posting in her partition (old auth heads: kept valid, a spike-1 known gap; citing a membership entry the ban hadn't seen: kept but flagged); posts after the ban are invalid; unban plus re-add brings her back everywhere |
| `split_brain_merge_is_deterministic` | §6.3: two halves run their own community for a while under loss and duplication (role changes, renames, a ban, posts); after the heal all nodes agree, and a fresh store fed every entry in reverse order reaches the identical state |
| `equivocation_proof_reaches_everyone` | a device signs two entries with one `seq` and shows one to each side; every node ends up with the equivocation proof and both entries |
| `server_signing_two_views_with_one_seq_is_caught` | §6.7: the server forks into two views; every member gets a `SameSeq` proof that verifies |
| `server_hiding_entries_behind_a_higher_seq_is_caught` | the forked server numbers one view far ahead; every member gets a `Rollback` proof |
| `honest_server_is_never_accused` | same traffic, honest server, crashes: no proofs anywhere |
| `malicious.rs` (5 tests) | oversized frames, garbage, missing parents forever, duplicate floods, a peer claiming to be the server. Each target never exceeds its memory limits on any tick, rejects the attacker with the expected reason, keeps nothing it sent, and still converges with everyone else. (Missing parents: rejected for `TooManyParked` at tick 24, with parked entries capped at exactly 2048) |
| `sync.rs` `batches_of_large_entries_never_exceed_the_frame_limit` | at 30 KiB and at 4 KiB limits, a backfill of near-limit entries splits across frames; no frame over the limit is ever sent or delivered |
| `an_entry_too_large_for_a_frame_is_refused_locally` | `LocalError::TooLarge` |
| `interrupted_backfill_resumes_without_starting_over` | a 400-entry backfill is cut by a partition and then a crash; each entry crosses the wire about once |
| `backfill_prefers_the_server_and_direct_members_also_sync_directly` | a member that lost everything refetches at least 90% from the server even though a Direct peer has it all; with the server unreachable, Direct members sync with each other; a non-Direct member doesn't |
| `pooch-transport-iroh/tests/e2e.rs` `relay_server_and_two_members_sync_a_channel` | real Iroh QUIC on 127.0.0.1: an in-process community relay, a server node and two members (one relay-only). Both backfill from the genesis and exchange messages (one near the frame limit) through the server; all agree on display order; members received and checked statements; nobody rejected anybody |
| `a_declared_frame_over_the_limit_drops_the_connection_unread` | a raw Iroh peer declares a frame of `MAX_FRAME + 1` bytes: the transport reports `OversizedFrame` and delivers nothing |
| unit tests | message round trips, canonical encoding, version check, size estimates, heads chunking, statement signatures, mem-network behaviour, dial-address encoding |

The Iroh e2e tests are **not** `#[ignore]`d. They need no network beyond
localhost and take about half a second. They pass locally on Linux; the
macOS and Windows CI runners are **unverified** until CI runs. If a runner's
firewall blocks localhost UDP, mark them `#[ignore]` with that reason.

## Choices the docs did not settle

- **Poll-based transport trait.** §12 lists `request`, streams and the
  `publish`/`lookup` mailbox. Sync needs only frames, so the trait has
  `connect`, `send`, `disconnect` and `poll_event`; the rest waits for the
  transports that need it (Veilid). Polling, not async, so the simulator
  needs no runtime.
- **Sans-IO sync node.** One state machine, driven by the simulator's
  logical ticks and, over Iroh, by a 20 ms tick loop.
- **Heads statements stand in for checkpoints** in fork detection (above).
  They are not entries and are not stored in logs.
- **Statement gossip goes only between Direct members,** because only they
  talk to each other (DD §4). A community with no Direct members gets no
  fork detection until checkpoints travel some other way.
- **The server's state always survives a crash** in the simulator. An
  honest server persists its store and statement counter; one that forgot
  them would roll back and be (rightly) flagged.
- **A device's `seq` counter survives losing the store.** It is device
  state kept with the key, so a restored device never equivocates by
  accident.
- **Sync sessions are not bound to Pooch identities.** Any peer that can
  reach a node can sync, and the server serves everything (bodies are
  plaintext anyway). Access control comes with invites and MLS.
- **Oversized frames are a transport event**, not something the sync layer
  ever sees: the mem network cuts the link; Iroh reads the 4-byte length,
  closes the connection and never reads the body.
- **Duplicate connections over Iroh** (both sides dial at once): the one
  dialled by the lower endpoint ID wins on both ends.
- **Rejected means rejected for the node's lifetime.** No expiry and no
  persistence across restarts.
- **Content concurrent with a ban** follows spike 1 exactly: flagged only
  with evidence (its `auth_heads` include a membership entry the ban hadn't
  seen); otherwise valid. The multi-node test now exercises both cases.

## Known gaps (spikes 3–4 and later)

- **Relay reachability behind NAT** (open question above), and plain-HTTP
  relay metadata.
- **No allow-list network test** (threat-model §6.17) proving no other host
  is ever contacted.
- **Heads exchange is plain.** Every 25 ticks each node resends all heads;
  with many channels that is chatty. Range-based set reconciliation (the
  idea in iroh-docs) or head digests would fix it.
- **Serving a `Want` walks the causal past of `have`** to decide what to
  skip: O(history) per request. Fine at POC sizes; needs generation numbers
  or a cache at real sizes. It is rate-limited (16 per peer per tick) but is
  a cheap CPU attack today.
- **The rejected-peer map has no bound.** An attacker with endless endpoint
  keys can grow it. Needs expiry or a bound.
- **Statements must fit one frame.** *(Solved since: a statement is sent as
  what differs from the one before, and in parts if that doesn't fit, see
  [spike 8](spike-8.md).)*
- **No padding to size buckets** (§12 "uniform wire", threat-model §6.18).
- **Ordering over Iroh** is one stream per direction; a slow large frame
  delays the ones behind it (head-of-line blocking), by design for now.
- **No persistence**: the simulator's "kept state" is in memory.
- **Not done from §18:** the stretch goal (a server-sequenced openmls
  Commit flow) is spike 4, per decision item 8.
- **Spike 3** (invite links, join flow, `pooch host`/`doctor`, `pooch-mcp`)
  builds the invite payload around `DialAddr`.

## Running the checks

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo doc --workspace --no-deps
```

More random seeds: `PROPTEST_CASES=1000 cargo test --workspace --locked`.
One seed: `POOCH_SIM_SEED=0x... cargo test -p pooch-sim --test convergence`.
Built and tested locally with rustc 1.100.1 on Linux.

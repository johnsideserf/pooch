# POC spike 1: identities, devices and logs

Status: proof of concept. Not a product, not audited, not stable.

Spike 1 checks that the core of the protocol holds together before any
encryption or networking: signed entries in hash-linked logs, per-community
identity chains with multiple devices, and a permission resolver that gives
every replica the same answer whatever order entries arrive in. Message
bodies are plaintext. Nothing is stored on disk or sent over a network.

Sources: `docs/protocol-outline.md` §2–5, §10–11, §15–16, §18;
`docs/threat-model.md` §6.1–6.6; `docs/design-decisions.md`.

## What was built

A Cargo workspace with five crates:

| crate | what it does |
|---|---|
| `pooch-crypto` | Thin wrappers over `ed25519-dalek` (signatures, strict verification) and `blake3` (hashes), and the algorithm ID registry. No hand-rolled crypto. |
| `pooch-wire` | The entry format and its deterministic CBOR encoding (`cddl/entry.cddl`), the kind registry, every body type, a causal-graph helper (`dag`) and a generic, order-independent labelling engine (`label`) used by both resolvers. Golden vectors in `tests/vectors/`. |
| `pooch-identity` | Per-community identity chains: `identity_genesis`, `device_add`, `device_remove`. Answers "was device D valid in identity I at these chain heads?". |
| `pooch-auth` | The membership and permission state, and the §5.4 resolver behind a `Resolver` trait. Also content-entry checks, agent caps and the trust-tag function. |
| `pooch-log` | An in-memory entry store for one community: validation steps 1–5 of §5.3, equivocation detection, display order, and simple channel and thread views. |

### The entry

Every entry has exactly the fields `v, community, log, kind, author, device,
seq, parents, auth_heads, epoch, ts, body, alg, sig`, encoded as a CBOR map
with integer keys 0–13 in that order. Encoding is canonical (shortest
integers, definite lengths, sorted sets, `null` for absent values) and the
decoder rejects anything that does not re-encode to the same bytes.

- **Entry ID** = BLAKE3 of the full encoding.
- **Signature** covers the encoding of every field except `sig`: the same
  map with 13 pairs instead of 14. Because `sig` is the last key, the
  verifier cuts the signed bytes out of the received bytes; nothing is
  re-encoded to verify.
- **Kinds** are numbers. Even numbers are critical (an app that does not
  know the kind must stop processing that log), odd numbers optional
  (store, sync, ignore). The parity is what lets an old app classify a kind
  it has never seen.

### Logs and identities

- Each community has a **membership log**. Its first entry is the community
  genesis; the community ID is that entry's ID.
- The membership log also holds every member's **identity chain** for this
  community. An identity ID is the ID of its `identity_genesis`. The
  community genesis doubles as the founder's identity genesis, so the
  founder's identity ID equals the community ID.
- Any currently valid device of an identity can add or revoke devices.
- Each channel and thread has its own **content log**. Content entries cite
  their log's heads in `parents` and the membership heads they had seen in
  `auth_heads`; permission is checked at those `auth_heads`.

## The resolver in plain words

Membership entries are checked against the state built from their own
causal past: "did the author have the right to do this, given what they had
seen?". That alone is not enough, because a removed admin can keep signing
entries that pretend not to have seen their removal. So entries that happen
*concurrently* (neither has seen the other) can knock each other out. The
six rules:

1. **Rank first.** Owner > admin > mod > member. If two people concurrently
   set different values for the same member (a role, a ban), the higher
   rank wins and the lower one's entry becomes invalid ("outranked").
2. **Strong removal.** A ban, or a role change that lowers someone's rank,
   knocks out every authority action by that person that is concurrent
   with it, as long as the remover's rank is at least the target's. A
   backdated action cites old parents, so it is concurrent with the
   removal and dies. The timestamp is never looked at.
3. **Mutual removal.** If two equal-rank admins remove each other at the
   same time, both removals are marked *contested*. Both lose their admin
   role, neither is banned outright: the bans wait as *pending owner
   review*. Their other concurrent admin actions are void. The owner later
   upholds a pending ban with `ban`, dismisses it with `unban`, or restores
   a role with `role_set`.
4. **Transitive invalidation.** Everything that relied on an invalid entry
   fails its own check (for example, members added by a promotion that was
   knocked out).
5. **Settings are last-writer-wins.** Channel names and topics are not
   fights: the causally latest write wins, and between concurrent writes the
   higher entry ID wins.
6. **The owner always exists.** The owner cannot be banned or demoted, so
   nothing can remove them.

How it is computed: each entry is first checked against its causal past.
Entries that pass can *attack* concurrent entries (rules 1–3). The
labelling engine (`pooch_wire::label`) settles the attack graph: an entry
is valid when nothing effective attacks it, invalid when something
effective does. When entries wait on each other in a cycle, a pure cycle of
removals is labelled *contested* (rule 3) and any other cycle is invalid.
(Spike 10: in such a cycle only the entries of the lowest rank fall.)
The result depends only on the set of entries, never on arrival order or
timestamps, which the property tests check.

Device revocation used the same engine in `pooch-identity` until
[spike 15](spike-15.md), which gave it a simpler rule: every removal stands.
Before and since, two devices
revoking each other concurrently are both revoked, and a device's actions
concurrent with its own revocation are invalid (membership, except removals
of devices since spike 15) or kept but
flagged (chat, Decisions item 10).

## What is tested

Run with `cargo test --workspace`.

- **Unit tests** in every crate (encoding, codec rules, body round trips,
  kind parity, causal graph, labelling engine, identity chains, permission
  table, resolver rules, state fold, content checks, trust tags).
- **Golden wire vectors** (`crates/pooch-wire/tests/golden.rs`): one entry
  of every kind plus edge cases, pinned as hex and entry ID. The test fails
  if the encoding changes in any way, and every vector is also checked on
  its own (decode, verify, re-encode, hash).
- **Property tests**:
  - resolver verdicts and membership state are identical under random
    delivery permutations (`pooch-auth`);
  - whole replicas (statuses, state, display orders, channel views)
    converge for random concurrent histories delivered in random,
    non-topological orders (`pooch-log`);
  - display order is deterministic and a linear extension of the DAG;
  - replaying a history with random timestamps changes no verdict and no
    membership state;
  - the generator is checked to actually reach contested, outranked,
    concurrent-removal and flagged cases;
  - random entries round trip; decoding random, mutated or truncated bytes
    never panics and never accepts (`pooch-wire`).

  Failing cases are saved in each crate's `proptest-regressions/` folder
  and replayed first on every run; commit them. `PROPTEST_CASES=N` raises
  the number of cases for every property.
- **Named adversarial tests** (`crates/pooch-log/tests/adversarial.rs`):
  - removed admin backdates a ban, and a role change: rejected, in either
    arrival order;
  - removed admin backdates with a forged early `ts`: still rejected;
  - two equal-rank admins ban each other concurrently: both lose admin,
    both bans pending owner review, the owner resolves them;
  - higher rank beats a concurrent lower-rank action;
  - revoked device signs afterwards: rejected; stolen device backdates:
    rejected (membership) or flagged (chat);
  - concurrent mutual device revocation: both revoked;
  - equivocation (same device and `seq`, two entries): detected with a
    verifiable proof, by any replica in any order;
  - agent trust tags: `owner (verified)` for the owner, `untrusted` for
    others and for other agents, `delegated: ask` / `delegated: command`
    only when scoped; expired cert and flagged messages are `untrusted`;
  - concurrent channel renames converge (last-writer-wins plus entry-ID
    tiebreak), and a split-brain merge settles identically everywhere.
- **Store tests** (`crates/pooch-log/tests/store.rs`): missing parents are
  reported for fetching, structural rejections, tampered and non-canonical
  bytes, encrypted bodies refused, unknown optional kinds ignored, unknown
  critical kinds block the log, display-order ties, edits, deletes,
  reactions, threads and tasks.

## Choices the docs did not settle

These are spike 1 decisions, open to review:

- Identity chains live in the membership log. The founder's identity is the
  community genesis. Genesis entries use the zero hash as a sentinel for
  fields that would have to contain their own ID.
- Criticality is encoded in kind parity (even = critical).
- Protocol version must be exactly 1, and a v1 entry has exactly the 14
  fields: unknown fields are rejected, not ignored.
- `alg` is `[sig, hash, aead]`, with aead `0` meaning "none" (plaintext).
  The spike store refuses anything but plaintext.
- `seq` is per device across the whole community (not per log), so any two
  entries with the same device and `seq` are an equivocation. Both entries
  are kept so every replica holds the same set.
- A revoked device key can never be re-added, and a device key belongs to
  one identity only.
- One immutable owner per community; no ownership transfer.
- Permission table: `member_add` mod+; `role_set` admin+ (cannot touch
  higher ranks or grant above own rank; nobody can grant owner); `ban` /
  `unban` mod+ on lower-or-equal ranks; `channel_create` / `channel_set`
  admin+; `agent_cert` only by the agent's owner; `agent_cap` admin+.
- Any rank decrease counts as a removal. Strong removal applies to every
  authority kind, including `channel_set`.
- Equal-rank concurrent writes to the same member resolve to the most
  restrictive value, then the lowest entry ID. Concurrent agent caps
  intersect.
- While a ban on someone is pending, only the owner may act on them.
- An agent identity names its owner in its `identity_genesis`
  (`agent_of`); `agent_cert` is only accepted from that owner. Agents can
  only hold the member role. Without an `agent_cap`, an agent may post in
  every channel at 10 posts a minute and nothing else.
- Cert expiry is checked against the evaluating device's clock, and only
  for trust tags.
- A chat entry is flagged (kept, marked) when it is concurrent with its
  author's removal or device revocation: the removal is not in the closure
  of its `auth_heads`, and those heads contain something the removal had
  not seen.
- Reactions carry an on/off flag instead of a separate "unreact" kind.
- No `member_remove` / kick kind (ban covers it in spike 1).

## Known gaps (left for spike 2 and later)

- **No encryption.** No MLS, no epochs, no period keys, no access envelope.
  `epoch` and `alg.aead` exist on the wire but the store refuses them.
- **No networking or sync**, no relay, no storage on disk. The store is in
  memory, and it rebuilds the membership view on every membership insert
  (fine for tests, quadratic in practice).
- **No ownership transfer, no recovery**, no key backup, no account-level
  identity linking communities.
- **Rate limits** are recorded in agent caps but not enforced (a server
  job).
- **DMs, attachments and history-reading permissions** are modelled in
  caps but nothing enforces them.
- **Ephemeral communities** (`community_kind`, `expires_at`) are a field
  only.
- **Equivocation** is detected but has no consequence beyond the proof.
- **MSRV**: `rust-version = 1.88` is declared but CI only tests stable.
- **Scale and performance** are not measured; resolution is recomputed
  from scratch.
- The trust tag only covers messages; tags for edits and reactions, and
  showing flags in a UI, are open.

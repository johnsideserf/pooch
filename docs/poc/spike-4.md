# POC spike 4: MLS end-to-end encryption and period keys

Spikes 1 to 3 stored message bodies in plaintext. Spike 4 encrypts every
content body. Keys come from real MLS groups (openmls), fitted to Pooch's
peer-to-peer model:

- The membership log is the authority (protocol-outline §7.4).
- A sequencer puts MLS Commits in order.
- Channel **period keys** (§8) carry history.

Everything here runs in the deterministic simulator (`pooch-sim`), in the
in-memory community (`pooch-core::memnet`) and over real Iroh (the spike-3
checkpoint).

## What was built

- **`pooch-group`** (new crate): the group engine. There is one per device per community, and it is sans-IO: it reads the store and returns key-log entry bodies for the caller to sign and insert.
  - `ids`: group IDs and leaf credentials.
  - `roster`: who should be a leaf where; sequencer and committer priority.
  - `chain`: reading the key log, and picking one Commit per epoch.
  - `kept`: the key log as it was read, kept from step to step.
  - `mls`: openmls calls.
  - `period`: period keys and sealing.
  - `history`: history grants.
  - `blob`: splitting large MLS messages.
  - `persist`: saved state.
  - `engine`: ties the modules together.
- **Wire** (`pooch-wire`):
  - New membership kinds: `server_list` (24), `channel_members` (26), `dm_open` (28).
  - A new **key log**, one per community with a fixed derived ID, holding `key_package` (128), `mls_commit` (130), `mls_order` (132), `history_grant` (134) and `key_blob` (136).
  - The sealed-body envelope (`envelope.rs`).
  - aead 2 = XChaCha20-Poly1305.
  - Golden vectors for all of these (`tests/vectors/entries.txt`, `golden.rs`), plus pinned derivations (`pooch-group/tests/vectors.rs`).
- **Log and auth:**
  - Stores can require sealed content (`require_sealed`), which every real profile and the MLS-mode simulator do.
  - `channel_view_with` folds a channel with a caller-supplied opener and counts what it couldn't open (`hidden`).
  - The key log has its own validity rules. `check_key_entry`:
    - only members' valid devices may write;
    - a joiner may publish its own key package;
    - an `mls_order` from a member who is not a sequencer at that point is stored, but ignored when the chain is read.
- **Core:**
  - The host and every member run the engine (`pooch-core::group`). Its state is saved in `mls.cbor` (owner-only) **before** any entry it produced leaves the machine.
  - Join, agent join and device add use real KeyPackages and Welcomes in place of spike 3's placeholders (see "Joining" below).
  - Posting goes through the engine. When a message can't be sealed yet, the error says why in plain words (`keys.not_ready`).
  - The CLI waits for current keys before it posts.
- **Simulator:** an MLS mode in which every node runs a real engine with real openmls. Posts queue while a removal is pending.
- **Three decisions of 21 Dec 2026**, built after the first version:
  - **Losing-branch messages are re-posted.** After a split brain settles, the sender's device seals its own losing-branch entries again on the winning branch, naming the first entry as `origin` inside the sealed plaintext. Readers show each message once. See "Re-posts after a split brain".
  - **One MLS group per channel**, open channels included, so an agent scoped to some open channels is a leaf of exactly those. See "Groups and leaves".
  - **Every joiner gets the current period** from the server, agents included; older periods still follow the history setting and the agent's history permission. Adds still don't hold back senders. See "Period keys and history".

## Ordering, in plain words

Every change to a group goes through the community's log first. MLS
follows it.

1. Someone is added, removed, banned, has a device revoked, or loses access to a channel. That is an ordinary signed entry in the membership log, valid as soon as it is there.
2. Each device's engine compares each group's MLS leaves with what the log says they should be.
3. When they differ, a **committer** proposes an MLS Commit that adds and removes the right leaves. The Commit is an `mls_commit` entry in the key log.
   - Committers are the servers in `server_list` order, then admins by rank and seniority.
   - Each waits `position × 5 s`, so the first one online usually acts alone.
4. A **sequencer** picks exactly one Commit for each `(group, epoch, previous Commit)` slot and signs an `mls_order` entry naming it.
   - Priority is the primary server, then the next server, then the highest-ranked admin device that is online (ties by seniority).
   - Each waits `position × 5 s` before acting, so a sequencer that is online and ahead of it goes first.
   - A sequencer needs no keys to do this: it checks the Commit's structure and the membership log only.
5. Every member applies the ordered Commit and moves to the next epoch.
6. **Split brain:** during a partition, two sequencers may each order a different Commit for the same slot. After the heal everyone sees both orders. Members pick the same winner by a fixed rule:
   - the Commit ordered by the higher-priority sequencer wins;
   - between equals, the lower Commit hash wins.

   A server that follows a Commit which no server before it on the list has ordered orders it as well, in the same step, once per slot. It works out from the key log what is missing, for the whole chain and at every step, so a crash loses nothing. From then on nobody's order can win against it: what reaches the server first counts. That holds for the order of key changes only; a ban stands in the membership log, and the next Commit carries it out.

   Devices that applied the loser roll back to a saved snapshot and apply the winner. The engine then proposes again whatever the losing Commit was for.
7. Secrets of a losing branch, and rollback snapshots, are kept 72 hours, then deleted. One snapshot per group stays longer: the one from before the first Commit on the device's chain that the first server on the list hasn't ordered, and with it those from before later slots for which the device had proposed a Commit itself, 26 at most (protocol-outline §7.4). An app that made a group whose first Commit lost keeps a copy of that for the usual time as well: nobody else could let it in there. And the secrets stay for up to 28 days while the device has messages there that it couldn't seal again yet. While its device still holds them, each sender seals its own losing-branch messages again on the winning branch, so everyone reads them, once (Decided 21 Dec 2026; see "Re-posts after a split brain").
8. **An own Commit that wins after all.** A device may go back past a slot for which it has already published a Commit, and that Commit may still win: another sequencer's order counts for more only until the first server's is there, and that may put the old chain back. openmls can apply a device's own Commit only with the state it was prepared with. So the device sets that state aside when it goes back, and takes it up again if its Commit is proposed or ordered at the slot where the group is then. It does the same when it gives a Commit up because its own log, damaged or lost, lacks the change that the Commit was for. Set aside are at most four per group, those for the earliest slots if there are more, for 72 hours from that moment. Then they are gone, from the state file as well. The app deletes them, and old snapshots and secrets, when it runs: a closed one ten minutes after the next start, one on a device that was removed, or that needs an update, not before it is back. If a device comes back to such a Commit and has to leave it once more, its 72 hours start again. A clock that is wrong for a while changes little: see point 9.
   - *Why not simply wait for the first server before going back?* Then two apps that meet without that server would stay on different chains, and couldn't read each other until it is back, or never.
   - *Why not make the Commit anew?* The first one is published. A server may have ordered it already, others have followed it, and nothing takes it back.
9. **A clock that is wrong for a while.** A computer may start years behind, or ahead, and be put right a little later. So the app doesn't measure how old something is with the clock itself, but with a count of the time that passed (`pooch-group/src/clock.rs`). If the clock goes back, the count goes on from where it was, and when the clock comes to where it had been, the count is what it would have been without that. If the clock leaps ahead by more than ten minutes, as after sleep, nothing is deleted because of that until it has kept to it for ten minutes; if it goes back before, the leap is forgotten. So what is kept goes neither too early nor much later, also if the clock jumps to and fro. What is left: a clock that stays ahead for more than ten minutes, or leaps ahead twice in a row, is believed, and things go too early. So does what is made in the first ten minutes after a sleep of days, if the clock goes back within those minutes and is put right again. If it was ahead by some hours and is put right while the app is closed, things may stay for those hours longer. On the very first start there is nothing to compare the clock with. An app that is open for less than ten minutes at a time deletes the next time it is opened. The waits before somebody orders or proposes a Commit, and the weekly renewal, go by the same count; key packages go by the clock, since others judge them by theirs.
10. **A long key log.** It only grows, and an app takes up to 20 steps a second. So each entry is read once, when it comes in (`pooch-group/src/kept.rs`), and a step that finds nothing to do is followed by none for a second, unless something new is in the membership log or the key log. (Another store, other settings, a clock that goes back, a save that failed, and whether anything is missing here count as new too.) What is kept is the same as a fresh reading at all times. It is thrown away whenever the membership log grows or the store is another one, since either can change what every entry is worth. A new order, a late piece of a large Commit, and what the device has applied change single Commits, and only those are looked at again. Tests, and every debug build, read the whole log as well at each step and stop if the two differ. What depends on time alone, or on a statement or a message, is seen up to a second later than before.

A Commit is checked against the membership state at the Commit entry's own
`auth_heads`, so the verdict never changes later. A Commit is rejected if
any of these hold:

- it is not a `PublicMessage` Commit for that group and epoch;
- openmls refuses it (signatures, tree, confirmation tag);
- the MLS sender is not the entry's own identity and device;
- its author has no say in the group by what they cite themselves;
- its author cites less of the membership log than the Commit before it in the chain does (otherwise somebody could go back to a state of long ago and put out everybody who joined since);
- it carries anything but Add and Remove proposals;
- it adds a leaf the log doesn't allow, or keeps one the log removed.

Whether an entry with a Commit counts at all goes by what its author knew,
too. If it turns out later that the author never was a member (whoever let
them in was banned, as if before), the Commit stays in the chain, because
others have built on it. The next one takes the author out.

Whoever isn't in the group, such as the server in a direct message, can
check only that the bytes are a Commit for the slot and the two rules about
the author. That is enough to refuse everything by people who aren't in the
conversation, whoever ordered it. The answer is remembered for each Commit, on
the disk too, and a device works out at most eight old states of the
community for this in one step.

An ordered Commit whose author doesn't count any more is judged in the same
way when a device comes to its slot, and not before: a member checks it like
any other, somebody outside goes by the two rules, or by the server's order,
since a server looks before it orders. All of that depends on the Commit and
its past alone, so every device gets the same answer, whenever it asks.
Ordered Commits that turn out to be wrong are looked at in turns as well.

Ordered or not, such a Commit is skipped. A device whose log was lost
publishes its waiting Commit again only if it still fits: the ban that it
carries out may be lost too. A Commit that a device followed and that nobody
has any more is given up. A member's app concludes that when it has had, for
ten seconds, all that the server stated on this connection; the server when
it has all that it ever stated itself.

A Commit without a sequencer's `mls_order` is never applied. An
`mls_order` signed by anyone but a sequencer counts for nothing: the log
stores it like any member's key-log entry, and the chain reader skips it.
Who is a sequencer is judged by
today's list, so an admin's order stops counting when they are no admin any
more. That is one reason why the server orders what it follows. Where there
is no server, the next sequencer orders the Commit again.

**Queue on removal:** a client won't seal to an epoch that still contains
a leaf the log says is gone. It queues the message until the removal Commit
lands. In the simulator the queue is per node. In `pooch-core` the caller
gets `keys.not_ready` and waits. The CLI waits up to 20 s. A persistent
outbox is a known gap.

## The ciphersuite, checked in the source

Pinned exactly in the workspace `Cargo.toml`:

- `openmls = "=0.10.0-rc.3"` (default features off, feature `draft-ietf-mls-pq-ciphersuites`);
- `openmls_libcrux_crypto = "=0.5.0-rc.3"`;
- `openmls_traits = "=0.7.0-rc.3"`;
- `openmls_memory_storage = "=0.7.0-rc.3"`.

Suite: `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`, code point
**0x0010**. Path references are in `~/.cargo/registry/src/*/`:

- `openmls_traits-0.7.0-rc.3/src/types.rs`:
  - line 488: `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519 = 0x0010`;
  - line 706: its components are `(XWingKemDraft6, HkdfSha256, Aes128Gcm, Sha2_256, ED25519)`;
  - line 235: `XWingKemDraft6 = 0x647a`;
  - line 800: `hpke_config()` gives that KEM, KDF and AEAD to HPKE.
- `openmls_libcrux_crypto-0.5.0-rc.3/src/crypto.rs` (around lines 107–138): the provider maps `XWingKemDraft6` to `hpke_rs` `KemAlgorithm::XWingDraft06`. Signatures are Ed25519 through `libcrux_ed25519`.
- `hpke-rs-libcrux-0.8.3/src/lib.rs` (around lines 268 and 664): maps that to `libcrux_kem::Algorithm::XWingKemDraft06`.
- `libcrux-kem-0.0.12/src/kem.rs`:
  - `mod xwing` (line 927) builds X-Wing from **ML-KEM-768** and **X25519**;
  - `expand_decap_key` (line 1066) derives both private keys from a 32-byte seed with SHAKE256;
  - the combiner (line 1079) is SHA3-256(ss_mlkem ‖ ss_x25519 ‖ ct_x25519 ‖ pk_x25519 ‖ label);
  - the ciphertext is the ML-KEM ciphertext plus 32 bytes (line 746).

**About the name "X-Wing" in this doc.** X-Wing (draft-connolly-cfrg-xwing-kem-06, KEM id 0x647a) is the construction that combines ML-KEM-768 with X25519. In openmls it is the KEM of suite 0x0010 itself. Line 482 of `types.rs` documents 0x0010 as "ML-KEM768 + X25519 (XWing)".

It is not a different suite. Pooch uses **0x0010** (`pooch-group/src/mls.rs`, `CIPHERSUITE`). It does **not** use 0x004D (`MLS_256_XWING_CHACHA20POLY1305_SHA256_Ed25519`, line 476), openmls's older code point for an X-Wing suite with ChaCha20-Poly1305. The two share the KEM but differ in AEAD and code point.

So HPKE (Welcomes, path secrets and Pooch's history grants) is
X25519 + ML-KEM-768 hybrid. Signatures are Ed25519, made with the same
device keys as the identity chain. Records:

- **Registry:** `mls 1` = this suite, code point 0x0010; `aead 2` = XChaCha20-Poly1305 for content bodies (`pooch-crypto/src/alg.rs`). Entries never store the raw MLS code point.
- **Rust version:** openmls 0.10.0-rc.3 needs Rust 1.94. `pooch-group` and the crates above it (`pooch-core`, `pooch-mcp`, `pooch-cli`, `pooch-sim`) set `rust-version = "1.94"`. The rest of the workspace keeps its MSRV.

### RC and stability notes

- These are release candidates. The API changed between 0.6 and 0.10 (storage traits, the provider split), and may change again before 0.10.0.
- `openmls_memory_storage` is documented as "for testing and prototyping only". Pooch keeps its key-value map in memory and saves it in `mls.cbor`. Its `Clone` and serialization sit behind `test-utils`, so Pooch copies the map through the public `values` lock. A production build wants a real storage backend.
- `Cargo.lock` lists optional openmls dependencies (sqlite storage, etc.) that are not compiled.
- The PQ suite in leaf capabilities works. openmls accepted it with no extra capability settings.
- openmls's own RNG comes from the OS. MLS bytes therefore differ run to run, even in the deterministic simulator. Every *decision* (who commits, which Commit wins) is still deterministic, so runs replay. Byte-level replay is not available.

### A finding: post-quantum keys are big

An X-Wing public key is 1216 bytes and a ciphertext 1120 bytes, so a
Welcome carrying the ratchet tree grows about 1.2 KB per member. Pooch's
frame and entry budget is about 30 KiB, which a Welcome for about 5–10
members already exceeds. MLS messages over 12 KiB are therefore split:

- the pieces go into content-addressed `key_blob` entries of up to 20 KiB;
- the `mls_commit` lists their hashes (`Blob::Parts`);
- a Commit counts only once all its pieces are present;
- a Commit and its Welcome may have 16 MiB together once put together
  (`MOST_BYTES`). A larger one is none, on every device alike. Without a
  limit a few kB that name one piece again and again could have any size.

Nobody puts one together before looking at it: what an app keeps of the key
log says only where the bytes are, and putting 1 MB together counts as one
of the few looks of a step. A piece may be named twice. To forbid it would
help an attacker: with key packages filled in the right way an honest
Welcome has the same 20 KiB twice, and nobody could be let in any more.

| Devices | All let in at once: Commit, Welcome | One more | New keys |
|---|---|---|---|
| 200 | 0.54 MB, 0.53 MB | 2 kB, 0.29 MB | 0.25 MB |
| 1,000 | 2.7 MB, 2.6 MB | 2 kB, 1.4 MB | 1.2 MB |
| 2,000 | 5.5 MB, 5.3 MB | 2 kB, 2.9 MB | 2.4 MB |

(New keys: the worst case, when nobody else in the group has made a Commit
yet.) About 3,000 devices can be let in at once. If there are more, the app
that lets them in takes several Commits. If there is no room for even one
more, it tries again after an hour, and removals and new keys go on. An app
lets nobody in with a key package of more than 8 kB (a real one has
2.7 kB): what somebody fills it with would be in every later Welcome.

The test `large_welcome_is_split_into_blobs` covers this. The control
channel's inline Welcome is sent only if it is 16 KiB or less; otherwise
the joiner picks it up from the key log through sync.

## Groups and leaves

- **One group per channel**, open or restricted, and one per DM or group DM (`dm_open`). (Decided 21 Dec 2026. The first cut shared one group among all open channels.)
  - **Why always, not only once a narrow agent shows up:** a switch-over would be a moment every member has to agree on. A member who hadn't synced the agent's arrival would keep sealing to the shared group: the same race as an add that hasn't been seen yet, but permanent. With a group per channel there is one rule, no migration, and an open channel that becomes restricted keeps its group and just loses leaves.
  - **The cost:** a membership change touches every channel's group, so a join is one Commit and one Welcome per channel the joiner may read. In the post-quantum suite that is about 1.2 KB per member per channel (see "post-quantum keys are big"). For Pooch's small communities (tens of channels) this is acceptable for the POC; it is the main price of the decision.
- Group IDs are a fixed derivation, `derive_key("pooch group id v1", community ‖ tag ‖ id)`, so nobody has to create them by an entry. Tag 1 is a channel (`id` = its log ID), tag 2 a DM; tag 0 (the first cut's shared open group) is reserved.
- **Leaf = device.** Each valid device of a member is its own leaf, a linked phone included.
- **The credential is bound to the identity chain.**
  - The credential identity is `["pooch leaf v1", community, identity]`, and its signature key is the device key.
  - Members accept a leaf only if that key is a valid device of that identity in the log. The leaf node, and every Commit from it, is signed with that key, so a leaf can't claim another device.
- **Agents** are leaves only where their caps (`agent_cap`) and the owner's scope (`agent_cert.requested`) both allow reading, channel by channel.
  - An agent scoped to `#general` only is a leaf of `#general`'s group and of no other. It never holds an exporter secret, a period key or a grant for another open channel.
  - If its scope later shrinks, the next Commit in the channels it lost removes its leaf, like any removal.
- **Servers** are leaves of every channel's group (default mode serves them). They are not leaves of DMs.
  - A server still sequences DM Commits, using structural checks and the membership log, without keys.

## Encrypted bodies

Every content entry (channel and thread kinds) has:

- `alg.aead = 2`;
- `epoch = Some(n)`, the MLS epoch the key comes from;
- `body = [1, key_id(16), nonce(24), ciphertext]`, where the ciphertext is XChaCha20-Poly1305 of `plain = [origin, body]`: `origin` is null, or for a re-post the message's first entry; `body` is the kind's body encoding.

The AEAD's associated data binds `community, log, kind, author, device,
seq, epoch`, so a ciphertext can't be lifted into someone else's entry.
Authority metadata stays signed and readable: author, device, seq,
parents, auth_heads, kind, ts. So the permission resolver, sync and
the trust tags work exactly as before, with no keys.

### How the period key is distributed: MLS exporter

```text
period_secret = MLS-Exporter("pooch period v1", group_id, 32)     per epoch
period_key    = derive_key("pooch period key v1", period_secret ‖ channel ‖ week)
week          = entry.ts / 604 800 000
```

Why the exporter, not a key sent as an MLS application message:

- every member derives the same key with no extra message;
- no two members can race to generate different keys;
- the sequencer has nothing extra to order;
- anyone who can process an epoch's Commit has its key.

Application messages would add a message per rotation and a "which key
wins" problem on top of the Commit-ordering one.

## Re-posts after a split brain

(Decided 21 Dec 2026.) When two partitions each order a Commit for
the same slot, the losing side's messages were sealed with keys the
winning side never had. So:

- **The sender re-posts.** After the rollback, the sender's device (the one that signed the entry, and only it) finds its own content entries whose key comes only from a losing-branch secret. Once the log is sendable on the winning branch, it seals each one again, same kind and body, with `origin` = the message's first entry. Everything is re-posted that way, edits, reactions and task changes included, not just messages. It needs the losing secret, which the device keeps for 72 hours from the rollback, and it re-posts at its next step, so the window is ample.
- **The dedup key is the first entry's ID**, carried inside the ciphertext. A re-post of a re-post names the same first entry. It is stable, already unique, and readers learn it from the re-post alone, even if they can never open the first copy (the winning side can't).
- **Readers fold** every entry of one `(author, origin)`:
  - the first re-post in display order is shown;
  - the first copy and any later re-posts are **superseded**: kept in the log, not shown, not counted as `hidden`;
  - anything that targeted a superseded entry (an edit, reaction, reply or thread) is read as targeting the shown one.
- **Soundness:** an `origin` counts only if the first copy, when present, has the same author identity, and, when the reader can open both, the same body. So nobody can hide someone else's message by "re-posting" it. A mismatched re-post is shown as a message of its own.
- **What it costs:** the message moves to where the re-post lands in display order (after the heal). An author can replace one of their own losing-branch messages with a re-post without an "edited" mark, which they could do with an edit anyway.
- **Before and after 72 hours** the result is the same for every reader: one copy of each message. Before the cutoff the losing side could also open the first copies; after it, nobody can, and they are superseded either way.

## Period keys and history (§8)

- **Rotation:**
  - Every membership change is a new epoch, so a new key. Every removal is a Commit with an update path, so the removed device learns nothing new.
  - If an epoch is a week old, a committer makes an empty self-update Commit, so the key rotates at least weekly.
  - Inside an epoch the week also enters the key, but that only bounds what one *key* (and so one history grant) opens. Anyone with the epoch's exporter secret can derive every week of that epoch.
- **History grants:**
  - When a device joins a group, the server (default mode) sends it a `history_grant` right after the Welcome, through the key log.
  - The grant holds *period keys* (never exporter secrets), HPKE-sealed with the suite's X-Wing KEM to the init key of the device's KeyPackage.
  - **Every joiner, agents included, gets the current period** (Decided 21 Dec 2026): the channel's key for this week in the epoch just before the Commit that added it.
    - Why: adds don't hold back senders. A member who hasn't synced the add yet still seals to that epoch, and with this key the joiner reads it.
    - What it also opens: whatever was sent in that epoch earlier the same week. A new epoch starts at every membership change and at least weekly, so that is at most a week, back to the last change in that channel.
  - **Older periods** follow the community's setting:
    - `everything`: all periods the server holds;
    - `from_join`: none;
    - `last N days`: periods overlapping the last N days, rounded to weeks.

    `HistoryPolicy` supports all three. The profile setting exposes `everything` and `from_join` (spike 3's options). `last_days:N` parses but has no UI yet.
  - **One grant per joining**: a server skips a device it (or another server) already granted *after* the Commit on its chain that added the device. A grant made on the losing branch of a split brain doesn't count, because it holds that branch's keys.
- **Agents** get older periods only if their cap has `can_read_history` and the owner's request allows it. Otherwise they read the current period and what is sealed after they joined.
- **DMs** get no grants: no server is in the group.
- **Linked devices:** a new device is a new leaf and gets a grant like a joiner. With `from_join` it sees nothing older, which is also true for a person's own second device. See "Behaviour choices".

## Joining, adding agents and devices

- **Join (person or agent):**
  1. `Enroll` makes an engine and a real KeyPackage. It signs it as a `key_package` key-log entry (seq 2, after its `identity_genesis`) and puts its bytes in the join transcript, so the invite proof covers the key package.
  2. The host checks the entry (kind, community, key log, author and device match the joiner).
  3. The host writes `member_add`, stores the key package, runs its engine at once (it is the first committer and sequencer), and returns the resulting MLS Welcome in the control `Welcome` if it fits in 16 KiB.
  4. The joiner checks that the Welcome names its key package. Its engine state goes into the new profile's `mls.cbor`.
  5. The history grant follows through sync.
- **Device add:** the linked device signs in, its engine publishes a KeyPackage through sync, and a committer adds it as its own leaf.
- **Founding:**
  - The community starts with no content: there are no keys yet.
  - The server creates the groups at its first run and posts the "Welcome to …!" message, sealed, from its own identity. That way a joiner has something to read even if the owner's device is offline.
  - The owner is added to the groups by the server's first Commits.

## Who can see what

| Who | Can read message bodies | Can see |
| --- | --- | --- |
| A member | Channels it may read, from when it joined (plus granted history) | All headers |
| The community server (default mode) | Open and restricted channels, because it is a leaf there. **Not DMs.** | All headers, all key-log entries |
| A removed or banned member | Nothing sealed after the removal Commit (tested with its saved state) | What it already had |
| An agent | Only the channels its caps and owner scope allow, each its own group; the period current at its add; older history only with `can_read_history` | Headers of everything it syncs |
| A relay or network observer | Nothing (Iroh QUIC/TLS) | Traffic sizes and timing |
| Anyone holding a store copy without keys. **That is every member's device, for DMs and restricted channels it isn't in** | No bodies | Who posted, when, in which log, reply and thread structure, reactions as entries, and who is in which group (Commits are `PublicMessage`) |

The headers hide nothing on purpose: the authority checks need them.
Metadata privacy is not a goal of this spike.

## Forward secrecy and post-compromise security, honestly

- **MLS itself** gives PCS and FS at epoch granularity. A Commit with an update path heals a compromised leaf. Old epoch secrets are deleted once a device moves on, *except*:
  - **Losing-branch epochs**, kept 72 hours after a split brain so their messages stay readable (up to 28 days on a device that couldn't seal its own messages from there again yet). During that window a stolen device can open them.
  - **Rollback snapshots**, also kept 72 hours. An app makes one for all the Commits that it applies within an hour, from before the first of them, and always one from before a Commit of its own; going back, it applies the Commits between again. Going back doesn't make the snapshot that it starts from any younger. So the way back to a slot can end up to an hour before the 72 are over. They hold full MLS state for an epoch the device already passed, so they weaken FS for that window. One per group stays until the first server on the list has ordered the Commit after it, and with it those from before later slots for which the device had proposed a Commit itself, 26 at most: as long as a device is alone, and for good if there is no server any more. Whoever steals the device then, and has recordings of what the others sent meanwhile, can open those messages from the split on, until the Commit that removes the device. The first snapshot opens only what was written on a branch that parts from the device's before its own next Commit; each later one adds the branches that part after it. If the device had proposed a Commit itself at that point, the snapshot also holds what it had prepared for it, so the epoch that begins with that Commit as well, for as long as the snapshot stays. What the device wrote or read itself is in its history anyway.
  - **States set aside for own Commits**, at most four per group, for 72 hours after the device left that branch or gave the Commit up, and longer while the app is closed or its device removed (point 8 above). Each is the group's state before a Commit of the device's, with what it had prepared for it. Whoever steals the device in that time, and has recordings, can open what was written on the branch that goes on from that Commit, or from another at the same slot, until a Commit removes the device. That includes epochs that the device never entered itself. The device was a member there, so it is nothing that it wasn't meant to read, but without the state the thief would have to connect as the device to get it. If the device had been alone for weeks, a snapshot from that time is kept this much longer. None of them holds a private key of a key package.
- **Period keys trade FS for history.** A device keeps the period keys of every epoch it was in, so a stolen device exposes all history it holds, by design (§8). A history grant exposes the granted history to the new device.
- **The current-period grant** (decided) gives every joiner, an agent without history permission included, the week's key of the epoch before its add: up to a week of messages sent before it joined, back to that channel's last membership change.
- **Re-posts** (decided) re-seal losing-branch messages under winning-branch keys, so everyone in the winning epoch reads them: that is the point. A re-post goes through the same check as any post (never to an epoch that still holds a leaf the merged log removed), so a member banned on either side during the split doesn't get it.
- **The server** in default mode holds the period keys of the open and restricted channels. Compromising it exposes those channels' content (not DMs).
- **PCS after removal:**
  - A removed member's device stops at the removal epoch.
  - Messages sent before the removal Commit lands are readable by it. That is why clients queue messages while a removal is pending.
  - Once the Commit lands nothing new is readable. With the server online that takes seconds; with none online, up to the next admin's turn.
- **Weekly rotation** is a self-update Commit, giving PCS for the committer's own leaf at least weekly. It does not refresh every leaf: MLS heals a leaf only when that leaf commits or updates.

## Blind-server mode: what it would need

Sequencing already needs no keys: a sequencer checks Commit structure
against the membership log and signs an order. The DM groups already work
this way, with servers that are not members. A blind mode would need:

1. Servers not added as leaves (a roster flag, plus a community setting announced in the log).
2. History grants sent by an online member with permission instead of the server (the engine already supports any granting device given a `HistoryPolicy`). Joiners would wait for such a member to be online.
3. Welcomes made by an admin device: the committer must be a leaf, so a blind server can't commit adds. Today servers are first in the committer order; blind mode would skip them.
4. Commits validated by members only. Today a non-member sequencer can't run openmls checks, so it orders on structure alone (as for DMs), and members skip a bad Commit by rule.

## Behaviour choices the docs didn't specify

1. **Exporter, not application messages**, for period keys (see above).
2. **Per-week keys inside an epoch** bound history grants. Real rotation comes from epochs plus a weekly self-update.
3. **Updates only where they help.** Commits with a removal (or nothing else) carry an update path; pure adds don't, to keep them small.
4. **Grants live in the key log** as `history_grant` entries, right after the Welcome.
5. **Sequencer waits** are `position × 5 s`. Servers count from position 0; admins follow.
6. **A sequencer only orders when it is at the group's head.** It won't re-order a slot it already ordered.
7. **Narrow-scope agents** are leaves of exactly the channels they may read (Decided 21 Dec 2026), through one group per channel, always (see "Groups and leaves").
8. **The founding welcome is posted by the server**, not the owner's device.
9. **A member that lost its MLS state** (e.g. restored an old `mls.cbor`) drops the group. If its leaf isn't in the tree any more, the committer adds its device again. If it still is, nobody does: the device can only join again with the Welcome it was first added with, for as long as it has that key package's private key (16 weeks, see protocol-outline §8). After that it stays outside until it is taken out of the channel and let in again.
10. **A joiner can't fully check Commits made before it joined.** It trusts the Welcome (which names its key package) and the sequencer's order.
11. **Linked devices are new leaves** and get history like a joiner, under the same setting.
12. **Adds don't hold back senders.** Removals make clients queue; adds don't.
    - A member that hasn't yet synced the Commit adding someone seals to the previous epoch.
    - The server grants every joiner that epoch's current-week key (Decided 21 Dec 2026), so the joiner reads such messages, an agent without history permission included.
    - The real-Iroh checkpoint, which first exposed the problem and then waited for the agent's epoch as a workaround, no longer waits: A and B post as soon as their own keys are current.
    - Not covered: a sender two or more epochs behind, or a message whose timestamp falls in another week than the grant's.
13. **Messages that can't be opened** (keys never granted) are counted as `hidden`. The CLI says "N earlier messages can't be shown: this device doesn't have the keys for them". MCP adds them to `hidden_history`. Superseded first copies of re-posted messages are counted apart (`superseded`) and not reported as hidden.
14. **Re-post details** (see "Re-posts after a split brain"): every content kind is re-posted, only by the signing device, with the first entry as the stable ID; a re-post is shown where it lands; mismatched or foreign "re-posts" supersede nothing.

## Decided questions

The first version left three questions. They were decided on 21 Dec 2026, and
the answers are built:

1. **Losing-branch messages after a split brain** → the sender's client re-seals and re-posts them on the winning branch; readers dedupe on the first entry's ID and keep the first copy as superseded. (Decided 21 Dec 2026.)
2. **Agents with a narrower channel scope** → each open channel has its own MLS group; such an agent never gets keys for an open channel outside its scope. Chosen: always per channel (see "Groups and leaves" for why). (Decided 21 Dec 2026.)
3. **Should adds hold back senders?** → no; every joiner, agents included, gets the current period from the server; older periods follow the history setting and agent permission. (Decided 21 Dec 2026.)

## Open questions

1. **Post-quantum size, now per channel.** X-Wing keys make Welcomes large: chunking works, but a 100-member group's Welcome is about 120 KB over several `key_blob` entries, and every Commit's update path is several KB. With a group per channel, a join costs that once per channel the joiner may read. Fine for the POC and small communities; it matters on mobile data and for communities with many channels.
2. **How much the current-period grant opens.** It covers laggard senders, but also messages sent in the same epoch earlier that week (behaviour choice 12). If that is too much for agents without history permission, the alternative is a per-add period: the add Commit also starts a new period, and laggards' messages are re-sealed like re-posts. Not built; the decision as given is built.

## Tests

`pooch-sim/tests/mls.rs`: deterministic simulator, real openmls.

- `members_join_chat_and_converge`: also checks that no stored entry contains a message's plaintext.
- `large_welcome_is_split_into_blobs`: 12 members; every key-log entry is under 30 KiB.
- `removed_member_cannot_read_after_removal`: the removed member's saved engine can't open anything sent after the removal.
- `removal_during_partition_queues_until_commit`: posts return `Queued(PendingRemoval)`, then go out after the Commit lands.
- `split_brain_converges_on_the_winner`:
  - a backup server and the primary each sequence during a partition;
  - after the heal everyone is on the primary's branch;
  - losers re-propose;
  - (decided) bob and erin, on the losing side, each re-post their messages once; all seven nodes (both servers, the winning side, the losing side) read each losing-side message **exactly once** with nothing hidden, both before the 72-hour cutoff and after it, and nothing more is re-posted later.
- `sequencer_failover`: the primary is offline, so the second server sequences; with no servers, the top admin does.
- `joiner_history_follows_the_setting`: last week's message follows the setting (`from_join` no, `everything` yes); this week's message from before the add is read under both (the current period); later messages always.
- `a_joiner_reads_a_message_sealed_before_the_sender_saw_the_add` (decided): bob is cut off before an agent without history permission is added; he seals to the epoch before the add; after the heal the agent reads it. The agent holds exactly one granted key and can't read last week's message.
- `agents_read_only_what_caps_allow`: an agent outside a restricted channel can't read it or post there.
- `a_narrow_agent_reads_only_its_open_channels` (decided): an agent capped to `#general` joins; it is in `#general`'s group and never a leaf of `#random`'s; its keys open no `#random` entry; full members and the server read both open channels.
- `dm_group_has_only_its_members`: the server can't read a DM.
- `stolen_device_revoke_removes_the_leaf`.
- `malicious_commits_are_rejected`: no sequencer order, a forged order by a non-sequencer, and a stale epoch.
- `random_churn_converges_and_decrypts`: property test with random posts, bans, adds, role changes, partitions, faults, crashes and restarts. After heal, every honest member shares an epoch per group, and every reader reads everyone's last message. It uses `PROPTEST_CASES` (scaled down ×10, as MLS runs are slow) and `POOCH_SIM_SEED`. What it found has a small test each: `an_agent_signs_nothing_that_counts_for_nobody` and `an_agents_reposts_come_to_an_end` (the loop limit), `a_commit_that_nobody_has_any_more_holds_nobody_up`, `a_log_that_is_only_partly_back_is_waited_for` and `a_lost_ban_is_not_carried_out_by_the_owners_app_alone` (a device that made a Commit alone and then lost its log, but not its keys).

`pooch-sim/tests/alone.rs`: apps that run for weeks without a connection, 200 days after joining. The owner's and an admin's app come back after 21 and 60 days, also with restarts in between and both at once; what was written alone is read exactly once; old snapshots are kept only while alone, only from before Commits of its own, and without private keys of key packages; a connection that goes before the server's orders are back keeps nobody out. `random_absences_leave_nobody_outside` does it with random absences (`PROPTEST_CASES` ÷10). The server's order: the owner comes back days after the server went on from an admin's Commit; an admin can't replace such a Commit later; it still counts when the admin is demoted or banned, with and without a server; the owner's ban is carried out although an admin's Commit was first; a second server's order isn't final. `random_absences_of_the_server_leave_nobody_outside` lets the server be away too while both apps ban people and restrict a channel, and checks that the server never orders two Commits for one slot.

`pooch-sim/tests/prepared.rs`: an app that goes back past a Commit of its own, which then wins after all (one server, the owner's and an admin's app). It follows it, whether it had only proposed or already applied it; with restarts in between; when the app dies before going back or coming back is saved; when it had come in with the Commit before, and so has no snapshot. What is written meanwhile is read once by everybody. It makes no second Commit for the slot, and if there are two after a lost log, it can follow either. What is set aside is gone after 72 hours, and ten minutes after the start of an app that was closed; a clock that was behind, ahead or jumped to and fro doesn't delete it earlier, with restarts in between or not, nor keep it longer; it is never more than four per group and holds no private key of a key package. The same bytes, signed again for another slot or in a way that is wrong for everybody, don't bring it back. `pooch-core/tests/mls_storage.rs` checks that it is saved, and gone from the file.

`pooch-sim/tests/ordered.rs`: junk Commits that the server or an admin has ordered, by a device that never counted or by a member. An app looks at a few in each step, and at none again after a start; a real Commit after them has its turn; the order of arrival changes nothing. When nothing happens, nothing is read, and a new entry is read alone; everything that counts as new ends the rest at once. `pooch-sim/tests/kept.rs`: what is kept of the key log against a fresh reading, one test for each thing that it depends on, and random logs. It also counts what pieces cost that come after their Commits, and what Commits take that name the same pieces. The simulator compares the two at every step of every test. `pooch-group/tests/large.rs`: an app that goes back in all its channels at once can save that.

`pooch-core/tests/memnet.rs`:

- `a_join_carries_a_real_key_package_and_gets_a_welcome`;
- restarts keep keys (`a_restarted_member_keeps_everything`, `a_restarted_host_keeps_everything`).

`pooch-log/tests/store.rs`: `reposts_are_shown_once_and_cannot_hide_others`: a re-post is shown once and takes the first copy's reaction; a first copy the reader can't open is superseded, not hidden; a "re-post" of someone else's message, or with a different body, hides nothing.

`pooch-mcp/tests/checkpoint.rs`: the spike-3 checkpoint, both on the in-memory network and over real Iroh. Each version checks that the server's stored entries contain no plaintext of a known message, and that the server (a key-holding member) can read it. Over Iroh, A and B no longer wait for the agent's epoch before posting (decided: current-period grants).

`pooch-core/tests/iroh.rs`: timed join to the first readable (decrypted) message; a linked phone becomes its own leaf and posts.

Wire: golden vectors for every new kind, for a really sealed message and for its re-post (`message_resealed`, with `origin`), plus pinned derivations (`pooch-group/tests/vectors.rs`):

- group IDs (channel and DM);
- the leaf credential;
- period key and key ID;
- grant info, AAD and key list;
- key log ID;
- sealed-body AAD.

## Known gaps

- **No persistent outbox in `pooch-core`.** A message that can't be sealed yet is refused with `keys.not_ready`, and the CLI waits up to 20 s. The simulator has a queue.
- **MemoryStorage** is the openmls backend, saved whole on every change. That is fine at POC sizes; a real backend is needed later.
- **Multi-server dialing** isn't built. Backup servers are exercised in the simulator only.
- **Group DMs and restricted channels** exist in the protocol, the engine and the simulator. They have no CLI commands yet.
- **`last N days` history** has no UI setting.
- **Byte-level determinism:** openmls draws randomness from the OS, so MLS bytes differ between runs. Decisions replay; bytes don't.
- **Joiners trust pre-join history** (the Welcome and earlier orders) rather than re-checking every past Commit.
- **Re-posts need the signing device.** If it is lost or wiped before it syncs the winning branch, its losing-branch messages stay unreadable to the winning side (counted as `hidden`).
- **A re-post can lose too.** If the branch it was sealed on loses a later split, its author seals the message once more, and everybody reads it once. The re-post in between can't be told from any other entry without a key, so the others count it as `hidden`.
- **An app that has lost a snapshot it needs has to wait for the server.** openmls doesn't apply a device's own Commits again. If one lies between the last snapshot and the slot to go back to, the device can't read or write in the group until a Commit wins that is early enough. Snapshots from before own Commits are kept, so that happens only to an app that was alone for more than half a year (26 of them), if the server took some of its Commits and not the rest.
- **An own Commit that wins too late is lost to its author.** If the first server's order for it comes more than 72 hours after the device went back, or the device had more than four such Commits in one group, the device refuses its own Commit and stays outside that channel until it is taken out and let in again. Everybody else goes on. While the first server is away, an admin with a changed app can bring that about: they order a Commit, let the device build on it, and then order another for the same slot.
- **Somebody in a direct message can block it.** The server can't check a Commit there, so it may order one that only looks right, and the others then wait. Somebody in a group message can stop their own removal this way, and so can whoever has a stolen device of somebody in it. Nobody reads more than they should, because no app seals while somebody unwanted is in the group. In a group message a new conversation without that person works. Between two people there is no way out yet: opening the conversation again gives the same one.
- **Junk in the key log stays there.** Commits that are ordered but worth nothing are entries like any other: a changed app of an admin can order thousands, and anybody can get the server to order hundreds in a direct message of their own (715 in a test). They no longer make every step slower (point 10 above), but two things remain. Each new entry of the *membership* log has the key log read again, about 0.1 s with 5,000 of them, and so does each start. And an app that hasn't seen them yet looks at a few in each step, 5,000 in half a minute to a minute, and meanwhile that one channel or conversation waits: a real Commit there has its turn after them. The others go on: they take turns at the few looks of a step, so a new Commit in another channel waits for a step or two for each channel with such junk. After that it knows the answers, also after a start. (Looking at one takes 4 to 5 ms, because it means working out an old state of the community. More looks in each step would hold up everything else in the app.)
- **A server can throw people out.** It orders everything, so a hostile one can order a second Commit for a slot when nobody has a copy to go back to any more. No rule about copies prevents that.
- **Before the list of servers may ever change:** a device goes back as soon as another Commit than its own is first at a slot, and checks that one only then. If it has no copy, it leaves the group. The server's orders come first, so nobody can use that today. If a server left the list, its orders would lapse all at once, and one junk order for an old slot, planted before by an admin, would throw everybody out for good. No app changes the list. Whoever builds that has to see to it that a device never goes back without a copy.
- **What a device remembers of a Commit belongs to one version of the rules.** Whether it was right (`i/` and `l/` in the state file) is never asked again. If a later version judges Commits in another way, an updated device keeps its old answers and a new one gets others. Such a change has to drop the remembered ones, and everybody has to have the version first.
- **Writing the state file anew takes memory.** The old records, the new ones and the finished file are in memory at once, beside the group states themselves. For 200 devices in 15 channels, all of which go back in one step after six weeks alone, 204 MB have to be saved; that may be near 1 GB for a moment (an estimate, not measured).
- **A bug found while building the decisions:** the host ran its engine on its *invite* clock, which counts seconds, not milliseconds. On the server that skewed weeks (so grants carried the wrong week's key), made the 72-hour window 1000 times longer, and stretched sequencer waits. Fixed: the host gives the engine milliseconds. `a_restarted_member_keeps_everything` now checks the server's welcome timestamp is in milliseconds.
- **A sequencer that loses its store** may order a slot twice. The tie rule (lower Commit hash) resolves it, but it costs a rollback.
- **Metadata** (who, when, where, group rosters) is visible to any store holder.
- **No external audit** of any of this. It is a proof of concept.

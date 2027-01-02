# Pooch: protocol outline (draft)

*Started 20 Dec 2026, last changed 29 Dec 2026. Much of this is a plan. **Not built:** Private mode (Veilid, I2P), blind servers, the helper, checkpoints, retention, encryption of local files, link previews, disappearing messages, custom emoji, token budgets, linked identities, social recovery, signed updates, approval to join, provider labels, padding, and members' apps that sync or compare heads with each other directly. Local files are plain files and not SQLite. Where a [build note](README.md) differs from this outline, the note says what the code does.*

This is an outline, not a wire spec. It says which pieces there are, what they contain and how they fit together. The schemas and test vectors of what is built are in [`crates/pooch-wire`](../crates/pooch-wire).

Source of truth: [design-decisions.md](design-decisions.md) ("DD §n"). Nothing here changes a decision. Additions are marked **(Proposed)**. The choices they raised are listed at the end. Crate versions come from the crates.io API on 20 Dec 2026.

---

## 1. Scope

The protocol covers:
- identities and devices
- signed, hash-linked logs and how conflicts resolve
- group encryption and history sharing
- files
- message-level features (reactions, threads, tasks, approvals)
- agents and the local agent API
- the transport interface
- host succession
- versioning and the wire format

It doesn't cover UI, voice, bridges or mobile push (DD §14).

## 2. Setup and hosting requirements (hard rules)

Pooch's core goal is that it is **extremely easy to set up and to host**. These rules beat every other preference in this document. A proposal that breaks one needs a decision of its own.

### The rules
1. **Hosting is one click or one command.** The "Host this community" switch in the desktop app, `docker run …`, or `pooch host`. Nothing else is required (DD §3).
2. **Zero config by default.** The host never edits a file or sets a flag to get a working community.
3. **No port forwarding, domains, certificates, DNS or manual key handling.** Ever, on the default path (DD §3).
4. **Every setting has a sensible default.** Creating a community asks at most 4 questions: name, history, retention, Direct/Private (DD §12). (Retention isn't asked about yet, because nothing deletes old messages.)
5. **Joining takes under 30 seconds** from clicking an invite link (DD §12).
6. **`pooch doctor` fixes or explains problems in plain language.** It fixes what it can, and otherwise says what's wrong and the one thing to do, with no jargon.
7. **Upgrades, server migration and succession need nothing technical from anyone.** Members' apps follow the community automatically (DD §9, §13).

### How proposals are judged
- Every section below ends with a **Setup check** line saying whether the proposal meets the rules.
- **Security or privacy options that add setup friction are opt-in, with a safe default.** Examples: Private mode, blind-server mode, join approval, app PIN, never-share-history channels, extra Veilid hops.
- Protocol machinery (keys, logs, epochs, checkpoints, routes) is never visible to users. The core handles it.

### What the rules require of the protocol (Proposed)
- **The invite link carries everything needed to connect:** community ID, the host's dial info for each offered transport, and the invite secret. No lookup service.
- **Server keys are generated on first start.** The server is enrolled by the owner's device signing it into the server list. The user sees "Your computer is now hosting".
- **Transports pick sane defaults themselves.** NAT traversal goes through the community server as relay (Iroh). Veilid route rotation is automatic.
- **Upgrades go through the community.** Protocol-level changes are signed admin actions with grace periods (DD §13). The UI shows one "Update community" button to the owner when most members are ready.
- **Doctor needs structured diagnostics.** Every core error carries a stable code, a plain-language message and a suggested fix. `pooch doctor` runs reachability, clock, disk, version and key-health checks, and prints the invite link (DD §3).

## 3. Components and crate layout (Proposed)

All apps sit on one Rust core (DD §3). Proposed workspace:

- `pooch-wire`: entry types, deterministic CBOR encoding, CDDL schemas, test vectors.
- `pooch-crypto`: the algorithm registry and wrappers for signatures, hashes, AEAD and KEM. No crypto code of our own, only calls to vetted crates.
- `pooch-identity`: per-community identity chains, device add and revoke, the local vault that privately links your identities, recovery.
- `pooch-log`: the entry store, DAG validation, heads, per-device sequence numbers, equivocation detection.
- `pooch-auth`: membership and permission state, plus the conflict resolver (section 5.4).
- `pooch-group`: MLS via `openmls` (0.9.2), period keys, history bundles.
- `pooch-blobs`: file encryption, chunking, hash-verified transfer.
- `pooch-sync`: the sync protocol (heads exchange, set reconciliation, backfill) over the transport trait.
- `pooch-transport`: the trait, with `-iroh`, `-veilid`, `-i2p` (emissary over SAMv3) and `-mem` (in-memory, for the simulator).
- `pooch-store`: SQLite, encrypted at rest, key in the OS keystore.
- `pooch-agent`: agent certificates, scopes, trust tags, approvals, budgets, the loop counter.
- `pooch-mcp`: the local MCP server for agents, built on `rmcp` (3.16.0, the official Rust SDK: https://github.com/modelcontextprotocol/rust-sdk).
- `pooch-core`: the facade apps call. Later, FFI bindings for mobile.
- `pooch-server`: the always-on host. Server list, heartbeats, retention, optional search, succession.
- `pooch-doctor`: diagnostics and auto-fixes, shared by the CLI, desktop and server.
- Apps: `pooch` (CLI/TUI, with siggy's shared ratatui crate, DD §12) and the Tauri desktop app.
- `pooch-sim`: the partition simulator and adversarial test harness.

**Setup check:** internal only. Passes.

## 4. Identity

### 4.1 Per-community identity chains (DD §6)
- **No master key.** An identity is a chain of signed entries: `device_add`, `device_remove`, `identity_recover` (spike 17), `link` (optional, not built).
- **The identity ID is the hash of the genesis entry,** which the first device signs. For a person it also holds the public half of a recovery code (4.3).
- **Any current device can add or revoke another.** A revocation stands whatever the revoked device signs (spike 15, [poc/spike-15.md](poc/spike-15.md)). If two devices concurrently revoke each other, both are revoked by the rules; an honest server takes only the first, so one stays (spike 17).
- **Each community gets its own identity**, so its own chain and its own device keys. Nothing in one community's chain points to another's (DD §6).
- **Device keys are per community too** (Proposed). One device key shared across communities would link them.
- **The local vault** (Proposed) privately maps "me" to all my per-community identities. It syncs between my own devices over a private device channel, never through a community.
- **Linking is opt-in.** A `link` entry signed by both identities, published only where the user chooses (DD §6).

### 4.2 Adding a device (DD §6)
1. The existing device shows a QR code, or a short code plus emoji on both screens if there's no camera.
2. The new device scans it and opens a direct, authenticated channel. The shared secret comes from the code (PAKE-style; exact scheme to pick in spike 3).
3. The new device sends its public keys for each community.
4. The old device signs `device_add` in every community chain and sends MLS Welcome material.
5. The vault syncs. The new device backfills as a normal member.

### 4.3 Recovery (DD §6; the code is built in spike 17, the rest is Proposed)
- **The recovery code overrules every device** ([poc/spike-17.md](poc/spike-17.md)). It isn't a device in the chain that another one could revoke, as this section first had it: a stolen device would have revoked it.
- **The code** is 128 random bits plus a 32-bit checksum, in Crockford base32. The signing key is `Ed25519(BLAKE3-derive_key("pooch recovery key v1", code || server address key))`, so each community has its own. A server that changes its address key would void every code; server migration (DD §9) has to deal with that.
- **In the genesis:** `community_genesis` ends with the field `recovery`, the public key. `identity_genesis` says whose it is: `[0, recovery]` for a person, `[1, owner]` for an agent, `[2]` for a community server. A person always has a key; it can't be added later. The server refuses a join as a server.
- **`identity_recover`** (kind 36, critical, membership log): `[next, devices / null]`. `author` is the identity and `device` the recovery key that signs. `devices` (1–32) are the person's devices from now on, `next` the public key of the next code. `devices = null` only replaces the code.
- **Rules:** it counts if, in its own causal past, the genesis is there, the key is one of the identity's recovery keys, no recovery used it, and none of `devices` belongs to somebody else. No key is both a device's and a recovery key's in any entry's past. After it, only the devices it names and those they add are valid. Of the identity's earlier entries, exactly those stand that stood in its past. A recovery that has seen another replaces it; two concurrent ones both count, are `contested`, and don't put out each other's devices.
- **It is no authority act.** The permission rules (§6) don't know it; an entry that doesn't stand after it is void like one by a device that isn't the author's.
- **What the server adds (one door, whichever way an entry comes),** because the rules can't tell a hidden entry from one slipped in later, or which use of a code came first. It takes a recovery only if it leaves out nothing of the person's that counts, and each key once. It takes a `device_remove` only if its signer is the person's device now, and if it leaves out nothing by the removed device in the membership log that counts, or that is void only for now (for another reason than its device, so that it can count again), but what arrived in the last 10 s. An app hands a removal over (`RemoveDevice`) and signs it anew each second until it is in the log; the replacement of a code is handed over too (`ReplaceCode`), and stored by the app only when it comes back. While a proven session is open (a minute at most), new membership entries in that person's name wait; for repeated sessions, a third of the time at most. The door is open while the server lacks entries that one of its own statements lists. A hostile server can break all of this.
- **What else the door refuses:** a membership entry that didn't count by what its author knew, judged by its own causal past and nothing else. An honest app asks the same question before it stores anything it signs, so it never has such an entry. One that was right when it was signed passes, however late it comes and whatever happened meanwhile. That is no rule about what counts: members still work out the same answer from whatever is stored.
- **Limits at the door:** all devices of a person together can add 1,000 membership entries at once, and one every 10 minutes after that (144 a day). Of that one device gets half: 500, and one every 20 minutes. An entry costs one, plus one per 4 KiB. Whoever hands an entry over pays, and so does the device that signed it. The person whose name is on it pays only if that device is theirs now: somebody with the key of a removed one can sign with it for ever, as if from before. A refused entry costs only whoever brought it. What is over the limit isn't thrown away: the server stops fetching membership entries from that device for 30 s and then goes on. That can take long: whoever is 100 entries over waits more than a day, unless they have another device. Membership entries are fetched first, so they never wait for messages and key entries. The other way round they do: a message builds on every membership change its app has made, so it waits until the server has taken those. The app therefore signs no further membership change while 20 of this device's are unconfirmed, and says so. Making a restricted channel takes two, so it needs room for both before the first is signed: the channel alone would be open to everybody. (There is no such limit while the app holds a proof that the server's chain has forked: it takes no statement of that server any more, so nothing would ever count as confirmed.) Removing a device and using a recovery code stay possible. If somebody is stuck all the same, restarting the server is the way out: it counts from zero then. A recovery (or a new code) has an allowance of its own first, ten for each person who was ever let in (also if they are out now) and one more every 2.4 hours, which nothing but a recovery with that person's own code can use up. The recovery of anybody else costs whoever brings it like any other entry, because anybody can make up people with codes; only one that its person hands over goes by the ten too, after proving the code and showing an invite, since a restored server may not know yet who was let in. So neither a thief with a stolen device nor anybody else can hold up the one that puts the thief out. Only beyond those ten it costs like any other entry, and the person pays too, whoever hands it over: each recovery names the next code, so without a limit one person could add them for ever. The removal of a device goes only by what the device that signed it has used, up to twice as much, and it builds on what the server has said it has, so neither a stolen device nor changes of yours that still wait can hold it up. (If the app knows something by that device which the removal would then void, or the removal wouldn't count there, because the server repeats an old statement, it builds on everything the app has.) A ban does wait behind membership changes of your own that are over the limit, but not behind messages. The server's own entries are free. While it gets lost history back, so is part of what others bring, loose ends included. Of messages that is 400,000 points for each person and device (counted as below), of the key log 50,000, of the membership 1,000 (one per entry, one per full KiB and one for every four entries it cites), and twice as much from all of them together; what the owner's devices bring has a share of its own beside that. After that, what they bring counts as anything else does. Free too is letting people in by invite, which the server signs. After a restart everybody starts afresh. The server says in its log who is at a limit, once an hour for each person.
- **A ban of the server:** a `ban`, `member_remove`, `unban`, `member_add` or `role_set` of a server's identity counts only from the community's owner for as long as it is on the server list, by the rules (§5.4, rule 11; the exception is an entry that the list had seen), so the server takes it from nobody else. It lets everybody in, and anybody else's word could fall with a ban of whoever gave it, or count again when that ban falls. The owner's own ban, removal or demotion (a `role_set` to member, which changes nothing where it was written) must have seen everything that the server signed, but for the last 10 s, because with a stolen device of the owner's it could be written as if from long ago. Everybody would void what it hasn't seen, and with it everybody whom the server let in since. A `role_set` above member is void for a server, the owner's too, so it needn't have seen anything. By the rules an admin can ban the server too once the owner has taken it off the list, but the server takes neither such a list (rule 11) nor that ban. An app asks the same before it signs, and signs no ban, removal or role of the server at all, the owner's app neither. By the rules the owner's ban counts whatever it has seen, so a server that was taken over can still be put out. Only an honest server asks for more: see the gaps in [spike 10](poc/spike-10.md).
- **Loose ends:** an entry cites at most 250 others, `parents` and `auth_heads` together; one that cites more isn't valid. Once the membership log has more than 32 loose ends the server ties them together with entries of its own that change nothing, before anybody hears of them. An app cites all ends of the membership log, or signs nothing if there are more than 100; of a content or key log it cites the newest 100, always its own last entry, and whatever leads to the entry it is about.
- **Messages at the server's door:** what isn't in the membership log goes through a door too.
  - An entry that its author wasn't allowed to write by what they knew (the state at its `auth_heads`, judged by nothing but their past) is refused for good. An honest app asks the same before it stores one.
  - **Loose ends in channels:** what an honest device writes in a log forms a line, because it cites its own last entry, so it has one there. A person's first end in each log is free, however many devices they have. Beyond that they can have 200 in all logs together, for several devices that were offline at once, or a backup that was put back. What is over that waits on the device until somebody's entry, or the device's own, ties the others. (Entries by devices that aren't the person's any more are counted by themselves.)
  - **How much a person can write:** 25,000 points at once, and 2 a second come back. One device gets half of both. An entry costs one, one more per full KiB, one more for every four entries it cites, and a new thread 20 more, so one device can start about 500 threads at once. Whoever never stops comes to 170 MiB a day. An agent that posts a line every second uses all that comes back to its one device, and has 12,500 to spare. A refused entry costs whoever brought it 50, and any entry costs 50 more for which the server had to work out an old state of the community. Who pays is as with membership entries. What is over the limit waits on the device, which shows it as "sending". It isn't thrown away, but for somebody who never stops writing it can wait for ever. Files have limits of their own.
  - **How many threads and DMs people can start:** each one with something in it is in the server's list for good. So whoever writes the first entry in one may do that only while they have less than an eighth of what is still free, with their agents, whose own part is half of that; and everybody who came in by the same invite link together less than half. There is room for 24,000. Somebody alone gets to 2,667, their agents to 1,412 and one link to 8,000, and for others something is always left. What people started who were banned takes no room any more, up to 48,000 in all. Somebody who was only removed still counts. Channels don't count, and anybody can be the first to write in one.
  - **An app says so before anything is sent.** Only the server knows who came in by which link, so it tells each app whether there is room, after the sign-in and whenever that changes. What was written offline waits on the device, with that reason, until there is room. If an app sent one a moment before it heard, the server holds it back and takes it as soon as somebody else writes in that thread or DM, or there is room again; until then it says no reason. Everything else of that person's is taken as before. Whoever runs the server hears who started the most, not who was refused.
  - **Loose ends:** in each log the oldest end costs nobody anything. Every other one counts for whoever wrote it, until somebody writes on top of it, so nobody can make a last word count by writing beside it later. A person may have 200 of them in all logs together, or an eighth of what is left of 16,000 if that is less, but always 50, so that whoever writes at the same moment as somebody else isn't held up by what others did. What a person's agents leave is counted for all of them together, apart from the person's own, and so is what was signed with removed devices.
  - **The key log** has its own 10,000 points, one device half of them; one comes back every 30 s. A device needs about 8 for everybody who joins and opens a DM with it.
- **Getting in:** the server takes a proof of the code over its challenge (`Recover`, with an invite proof if the person was removed), and sends a report in parts that are asked for (`RecoverReport`, `RecoverNext`): what to cite, and what the devices did. Its size depends only on the person's own account and fixed limits. Then it takes one entry (`RecoverEntry`). The entry is made on a second connection, from a fresh report. The same device with the same key gets the same answer again.
- **Versions:** the server says what it understands before its challenge (`Level`), and apps answer with theirs. The server refuses apps that say less or nothing (`app.too_old`), and an app sends no join to such a server.
- **The owner's code must be saved before the server makes invite links.** Everyone else may go without.
- **Social recovery (Proposed):** guardians you name (their per-community keys) vouch for a new device, e.g. 2 of 3. They can only vouch in communities they share with you. It must not let a stolen device name its own guardians.
- **With no recovery:** admins re-invite you and sign `identity_successor` ("the new Dave"), which other members see (DD §6; not built).
- **Agents** go on without being certified again.

**Setup check:** passes. Device keys and chains are invisible. Recovery setup is a prompt after joining, not a setup question (DD §12).

## 5. Signed, hash-linked logs

### 5.1 Logs per community
- **Membership log:** members, roles, bans, invites, agent certificates and caps, channel list and settings, server list, wills, protocol level, checkpoints. Authority lives here.
- **One log per channel, thread or DM:** messages, edits, deletes, reactions, task fields, approvals.
- Each log is a DAG. Channel entries also cite the membership-log heads their author had seen. That's how a channel entry's permission is checked against the right membership state.

### 5.2 Entry structure (fields, not bytes)
- `v`: protocol version (DD §13).
- `community`: community ID (hash of the genesis membership entry, like Matrix room v12's room ID = hash of the create event: https://matrix.org/blog/2025/08/project-hydra-improving-state-res).
- `log`: which log.
- `kind`: entry type, from a registry. Each kind is flagged `critical` or `optional` (DD §13).
- `author`: per-community identity ID.
- `device`: signing device key ID.
- `seq`: per-device counter. Two different entries with the same `(device, seq)` prove equivocation.
- `parents`: hashes of the heads of this log the author had seen.
- `auth_heads`: membership-log heads the author had seen (channel logs only).
- `epoch`: MLS epoch or period-key ID used for the body, if encrypted.
- `ts`: the author's clock. **Display only, never used for ordering or authority** (DD §5).
- `body`: the payload. Plaintext CBOR for kinds the server must read in blind mode (the access envelope), otherwise AEAD ciphertext.
- `alg`: signature, hash and AEAD algorithm IDs (DD §13).
- `sig`: signature over the exact encoded bytes of every field above.
- **Entry ID** = hash of the full encoded entry.

### 5.3 Causal ordering
- **"A happened before B"** means A is reachable from B through `parents` (and `auth_heads` across logs). Otherwise they are concurrent. This is the hash-graph construction from Kleppmann's BFT-CRDT paper (https://martin.kleppmann.com/papers/bft-crdt-papoc22.pdf).
- **Validation on receipt:**
  1. Signature and algorithm IDs check out.
  2. All parents are present. If not, fetch them first.
  3. The author's device was valid in the author's own chain at the cited heads.
  4. The author had the needed permission in the membership state at `auth_heads`, as resolved by 5.4.
  5. No equivocation for `(device, seq)`.
- **Display order** within a channel is a deterministic topological sort. Ties break by `ts`, then by entry ID. `ts` may affect display, never authority.

### 5.4 Permission-conflict resolution

**Survey:**
- **Matrix state resolution v2.** It orders concurrent "power events" by sender power level, then by timestamp, then by event ID, and re-applies auth rules (https://spec.matrix.org/v1.16/rooms/v11/). It needed v2.1 and room version 12 in 2025 to fix "state resets", where a malicious server could revert a room's access control (CVE-2025-49090), and to make room IDs hashes of the create event (https://matrix.org/blog/2025/08/project-hydra-improving-state-res). Lessons: it uses timestamps, which Pooch rules out (DD §5), and it's subtle enough that even a mature team shipped exploitable edge cases.
- **Keyhive (Ink & Switch).** Signed delegation and revocation certificates (Keyline), plus BeeKEM for group keys. Revocation coverage is computed on the graph with revocations ignored, so concurrent mutual revocations both stand. Each revocation records the content heads it was issued after, so later content from the revoked key can be rejected. Its threat model says plainly that it can't tell a late genuine operation from a backdated one, and lists open gaps (e.g. a revoked member can re-seat a key) (https://github.com/inkandswitch/keyhive/blob/main/design/threat_model.md). `keyhive_core` is at 0.15.0.
- **p2panda-auth.** Membership as a causal-length CRDT, with a pluggable `Resolver`. Its "strong removal" ruleset: removing or demoting a manager invalidates that manager's concurrent actions; mutual removals both apply, and other concurrent actions by both are invalidated; re-adds are allowed; invalidation cascades to dependent operations. It notes that two managers removing each other freezes the group, and suggests seniority or "promote everyone" as alternatives (https://p2panda.org/2025/07/28/access-control.html). `p2panda-auth` is at 0.8.3.

**Recommendation (Proposed):** a strong-removal resolver like p2panda's, with rank in front and escalation behind:
1. **Rank first.** Owner > admin > mod > member. An action from a higher rank wins over a concurrent conflicting action from a lower rank. Rank comes from the membership state at the entry's own `auth_heads`, never from a claim in the entry.
2. **Strong removal.** If X is removed or demoted, every authority entry by X that is concurrent with the removal (doesn't have it in its causal past) is invalid. This is what stops backdating.
3. **Mutual removal at equal rank.** Both lose the role. Other concurrent authority actions by both are invalid. The bans themselves are held as "pending owner review" (Decisions, item 1).
4. **Transitive invalidation.** Anything that depended on an invalid entry is invalid.
   *(spike 10) Rank decides in cycles too: when entries depend on each other in a way that isn't a plain mutual removal, those of the lowest rank fall and the rest is judged again.* *(Added 29 Dec 2026) Among equals, the bans and removals of people who put each other out are the last to fall: they become a mutual removal by rule 3, and the owner decides. An entry waits only for earlier ones that can matter to it.* *(Added 1 Jan 2027) What is void however the cycle comes out falls first, and the rest is judged again. That is what somebody signed beside giving up their own rank, if everything in the cycle that can void the lower role puts them out, and neither has seen the other: normally either the lower role counts or one of the others does, and each of them voids it. Without this somebody else's ban could fall in its place, and nobody had to decide anything. It costs nobody anything that they had: only the person's own entries fall by it, which were void either way. So nobody can take a rank from others with it. What is left: if somebody is also given a role in the middle of such a cycle, a ban can still fall that had nothing wrong with it. Its signer signs it again.*
5. **Non-authority settings** (channel name, topic) use last-writer-wins over causal order, with an entry-ID tiebreak (DD §5).
6. **No frozen communities.** The owner role always exists. If the owner is gone, the owner will or an admin vote applies (DD §9).
7. **(spike 8) Anchoring late content.** A content entry whose author has a stop, ban or device change (a **cut-off**) outside its `auth_heads` is decided by the sequencers' heads statements: the first sequencer in §7.4 priority, at the cut-off, whose consecutive statements show the cut-off and the entry apart decides "seen before" or "seen after"; a tie falls through to the next, and ties all the way count as after. Seen after: invalid, with the usual reason. Not decidable yet: **pending** (not accepted). A sequencer's statements are numbered without gaps for each of its devices, and one "after" of any of them stands, so none can be put in later; one that contradicts itself counts for nothing, and ties after it leave the entry pending. Authority entries are not anchored; rule 2 already covers them. Rules and trade-offs: docs/poc/spike-8.md.
8. **(spike 10) Remove, and where the stricter one wins.** `member_remove` takes someone out without banning them; they come back with an invite made after it. A `ban` may also name someone who is out already. Whatever the ranks, a ban beats a concurrent removal, and a ban or removal beats a concurrent `member_add`: the server lets everybody back in who has a working link, so otherwise that would undo a moderator's ban. Mutual removals wait for the owner like mutual bans. Merge table: [poc/spike-10.md](poc/spike-10.md).
9. **What the owner declares void.** A `void` lists 1 to 100 entries that count for nothing (rule 10). That is settled before anybody's permission is looked at, from the entries' bodies, what came before what, and whose the devices are; so it can't be tied into a cycle, and it doesn't depend on what the listed entries did.
   - **It counts** if it was signed with a device that speaks for the community's owner by the same rules as any other entry, and if every entry it lists came before it and is a `ban`, a `member_remove`, or a `role_set` to member or moderator. Otherwise it does nothing at all.
   - **What it lists is void**, whoever signed it, the owner too. The one exception is a `role_set` before which nobody who could have done so had given the person a higher role: that one stays. (By what its signer had seen it took nothing away. If it crossed a promotion, the stricter of the two stands, so it did take that away; the owner gives the role again. Somebody who was an admin once and is made a moderator again counts as demoted here.)
   - **Nothing else is touched.** A ban that crosses the `void`, or that nobody listed, stands.
   - A `void` can't be void itself. The owner bans again instead.
10. **Void from the start.** Four sorts of entries are void before anybody's permission is looked at: one that wasn't signed by a device that speaks for its author (not valid there, removed meanwhile, or overruled by a recovery), one about a server that wasn't its author's to say (rule 11), one that a `void` which counts lists (rule 9), and a `void` that doesn't count. That is settled for all entries first. The devices come before everything else.
   - **Every other entry is judged as if these had never been written.** They give and take nothing, they attack nothing, and no other entry waits for them, so they are no part of any cycle in rules 3 and 4. Whatever rested on one, or had been void because of one, is judged without it.
   - **One thing stays of them:** what came before what. Whoever cites a void entry has still seen everything that it had seen.
11. **Servers belong to the owner.** A server is an ordinary member whom the owner put on the server list. Whether it is in, and as what (`member_add`, `member_remove`, `ban`, `unban`, `role_set`), only the owner says. From anybody else it is void from the start, whatever its date, unless the list had seen it, or unless whoever signed it had seen that the owner took the server off the list. An honest server takes no such entry about itself from anybody but the owner, on the list or not: an admin's could fall and count again later, and everybody who came by the server since would be out.
   - **The list is what counts for this, also a later one.** An entry about somebody is about a server if a device of the owner's signed a list with them on it that the entry hadn't seen and that hadn't seen the entry, or if one of the newest lists that the entry had seen names them. Whether a list took effect doesn't matter. So if the newest list is void and leaves out a server that is on the one before, that one is in force, and others can still speak about the server as about a person.
   - **A list without them ends it.** Whoever has seen that the owner took somebody off speaks about a person like any other: an admin can ban them, and they can get a role. What was signed without knowing it stays void. Two lists from the same time end nothing for anybody who is on one of them.
   - **A server has no rank.** A `role_set` above member for a server is void, the owner's too, and a list that names a moderator, an admin or the owner does nothing. So whoever becomes a server can have no role for as long as they are on the list.
   - **What a list makes void stays void,** and no `void` can name a list. So a server takes no list that would make something void which counts, or can count again, and which the list hasn't seen, but for the last 10 s (`NotTaken::HasntSeen`). The rules don't ask for that.
   - **A list can become void later,** and the one before is in force again. It is void as a whole if anybody on it was no member or had a rank, and what was said about that can fall months later: an admin's word, another server's, and the owner's own with a `void` or an old ban. Everybody who came by the server since would be out.
   - **One server for now.** So an honest server takes no list but the one with itself alone on it (`NotTaken::OtherServer`), whoever signed it, also while it gets a lost history back. That one doesn't fall: about the server only the owner's word gets in, and if it gives the server a rank, it may let people in by that. Only founding signs a list today, and a server that moves keeps its identity. The rules themselves know lists with several servers, and every app judges them. Before there is a second server, it has to be settled how such a list can't fall.
   - **Its devices** are its own to add and remove, as everybody's are.
12. **A server lets people in.** A `member_add` counts from a moderator or more, or from somebody who is on the server list where it was signed. It is the only thing in the membership log that a server may do and that needs more than being a member. (What follows from the list elsewhere: it orders key changes, its statements decide what came first, and it hands newcomers the older keys.)
   - **To void it takes as much as to void an admin's.** So a moderator who dates a ban back to before somebody was let in puts out nobody who stands above them. A ban or removal still beats it, whoever signed that (rule 8). It voids nothing itself (rule 13).
   - It takes no role away: if it crosses another entry that says what somebody is, the other one counts. Otherwise a server could make ordinary members of moderators by letting them in once more, as if from before.
   - **Taking a server off the list doesn't end this for good.** What it signs as if from before still counts. A ban ends it: that voids everything of its that the ban hasn't seen. Whom it let in and the ban has seen stays, made-up people too, and has to be put out one by one. The owner can ban it at any time, and an admin once the owner has taken it off the list.
13. **Letting somebody in attacks nobody, and lifting a ban only bans and removals.** Rank doesn't decide for the rest (rule 1), so nothing else falls because of them and nobody else has to wait for them:
   - **A `member_add` voids nothing,** whoever signed it. Otherwise a server could sign one as if from long ago, with the weight of an admin's word, and void a moderator's `unban`: the ban would stand again. It could also help two moderators to tie a ban of them into a knot.
   - **An `unban` voids only bans and removals** of lower rank from the same time. That can be a newer ban than the one it was meant for: if an admin's `unban` arrives late, and the person had come back and a moderator banned them again, that ban falls and they stay. Whoever means it signs it again.
   - **An `unban` puts nobody out who came back after all the bans.** If two people lift the same ban, and the person comes back after the first, they stay in, with the role they got since. They came back if a `member_add` has seen every ban and removal that whoever lifted one had seen, and nobody who lifted one had seen the `member_add`. All that lifted a ban count for this, not only the latest. If nobody who let them in had seen all of those bans, they are out until somebody lets them in again, whatever roles were given at the time of the ban, and also if they were in before: two people ban somebody at once, each lifts their own ban and lets them in, and then one of them lifts their ban once more. So an `unban` lets nobody in, and neither does a server that signs a `member_add` as if from before the ban.

Why not Matrix or Keyhive as-is: Matrix depends on timestamps. Keyhive's "concurrent revocations both stand" is close to step 3, but it is built for documents, uses its own key agreement without PQ, and is still changing fast. Pooch should write its own small resolver, keep it pluggable like p2panda's, and test it heavily in spike 2. **Setup check:** invisible. Passes.

### 5.5 Sync
- **Exchange heads, then reconcile:** fetch missing entries by hash in batches that fit the smallest transport frame (section 12). If the past of what was asked for doesn't fit into one answer, the entries that were asked for go first. Somebody can have more loose ends than they can list; they then see what they still need and ask for that, instead of getting the same entries again for ever.
- **The regular round is two hashes.** Every 1.25 s each side sends one hash over the heads of all logs and one over the IDs of the statements it keeps (`Summary`). Whoever has something else answers with its own list, once per round at most, and each side fetches what it lacks. Only between the server and somebody for whose threads it has no room (§5) does the list of heads go out less and less often, down to every 2.7 minutes, or every 10 s while something changes: there the two differ for long. The list of heads waits while entries that were just announced are on their way, for three rounds in a row at most. The hash over the statements leaves out those whose signer wasn't a sequencer at the membership heads they list: whoever joined later doesn't take them. Whatever changes meanwhile, the next round compares again. New heads are still announced at once, to the same peers as before. 1,000 threads and 10 members with nobody writing: 1.2 KB a second in all, instead of 1.1 MB.
- **What takes many frames waits for room,** so that no part of it is dropped by a full send queue.
- **A message that is too large is an error** that names the kind of message and its size, never what is in it. The two that can grow without limit, the server's heads statement and a proof that it forked, come in parts that are put together again and used only once the whole has the hash that every part names.
- **Every member's device gets every log,** also those of direct messages and restricted channels that its owner isn't in. The bodies are sealed; author, time, size and structure aren't ([threat model 4.4a](threat-model.md)). We plan to change this for direct messages.
- **The server is preferred for backfill.** Members who both chose Direct can also sync directly (DD §4). (Apps don't yet. Before they do: a member could pass on a removal that the server refused, and the server then refuses everything built on it, spike 17.)
- **Fork detection:** members gossip their latest server-signed checkpoint and heads to each other. A server showing different heads to different members is caught. (Only in the simulator so far. Apps talk to the server alone, so nobody compares, and no app shows a warning.)
- **(spike 8) Heads statements are synced like entries:** every replica keeps the ones that can anchor (each chain's latest and first, pairs across membership changes, fork evidence), announces their IDs and fetches what it lacks. The signature covers a hash of the list of heads; the list itself is sent and stored as what differs from an earlier statement.
- **iroh-docs** (0.101.0, last released June 2026, while `iroh` is at 1.7.0) is a key-value document store with its own sync (https://docs.rs/iroh-docs). DD §5 asks us to check it. Spike 2 checked it: it doesn't model causal parents or Pooch's auth rules, so it isn't used.

## 6. Checkpoints (DD §13; mechanism Proposed)

- **What it is:** an entry in the membership log that records a frontier (a set of heads) and the resolved state at that frontier: members, roles, device sets, server list, channel list, current epochs. Plus, per channel, the head hashes at the frontier.
- **Who signs:** the primary server plus one admin device (Decisions, item 7). The server half means it needs no human action most of the time. The admin device signs automatically when online.
- **Settle window:** a checkpoint only covers entries older than 7 days, so normal partitions have healed before it's made.
- **Effects:**
  - New members and devices start from the latest checkpoint instead of the genesis entry.
  - Retention can delete content entries older than a checkpoint. The checkpoint keeps the hashes, so the chain still verifies (DD §8, §13).
  - **Finality:** a late authority entry that is concurrent with a checkpoint is rejected and shown to admins. Late content entries are still accepted if their author was valid at the frontier.
- **Setup check:** automatic. Passes.

## 7. Group encryption

### 7.1 Base choice (DD §5)
- **MLS** (RFC 9420, https://www.rfc-editor.org/rfc/rfc9420.html) via `openmls`.
- **Hybrid PQ from day one:** `MLS_128_MLKEM768X25519_AES128GCM_SHA256_Ed25519`, or the ChaCha variant if one is registered. These suites come from draft-ietf-mls-pq-ciphersuites (still a draft, -08: https://datatracker.ietf.org/doc/html/draft-ietf-mls-pq-ciphersuites-08). OpenMLS has supported an X-Wing hybrid since 2024 (https://blog.openmls.tech/posts/2024-04-11-pq-openmls/). Its current code points differ from the draft's requested ones (e.g. 0x004F vs 0x0010; https://github.com/openmls/openmls/issues/2348), so Pooch's algorithm registry maps its own IDs to MLS suites and never stores raw MLS code points in entries.
- **Groups (Proposed):** one MLS group for the community's open channels, one per restricted channel, and one per DM or group DM. An agent is a leaf only in the groups it may read. *Implemented in spike 4 with suite 0x0010 (X-Wing = ML-KEM-768 + X25519, Ed25519), checked in the openmls source: see [poc/spike-4.md](poc/spike-4.md).* *(Decided 21 Dec 2026: one MLS group per channel, open channels included, so an agent scoped to some open channels is a leaf of exactly those and never holds keys for the others.)*

### 7.2 The commit-ordering problem
- **MLS assumes a Delivery Service** that puts Commits in one order. Each Commit moves the group from epoch n to n+1. Two Commits made from the same epoch are a fork: members who apply different ones end up with different keys and can't read each other.
- **In P2P, concurrent commits are normal:** two admins remove people during a partition, or two members rotate keys at once.
- **Keeping old epochs to process late commits weakens forward secrecy.** That's the problem the DMLS draft addresses (https://datatracker.ietf.org/doc/html/draft-kohbrok-mls-dmls-03).

### 7.3 Options
1. **The community server as sequencer.** Commits are proposed as entries. The current primary server accepts exactly one per epoch and signs the order. If the primary is unreachable, the next server in the server list takes over, as already happens in succession (DD §9). Works in blind mode, since ordering needs no keys. Weakness: no membership changes while no server is reachable. App messages keep flowing in the current epoch.
2. **DMLS / FREEK.** Allows forks and makes keeping old epoch state safer with a puncturable PRF. The draft itself says it's "still not as safe as … vanilla MLS" and wants forks to be short-lived (https://datatracker.ietf.org/doc/html/draft-kohbrok-mls-dmls-03). Individual draft only. Not in openmls as far as I found (unverified).
3. **BeeKEM (Keyhive).** A TreeKEM variant that needs only causal order, keeping "conflict keys" for concurrent updates. It has post-compromise security but **no forward secrecy**, uses DH only (no PQ) (https://github.com/inkandswitch/keyhive/blob/main/beekem/README.md, https://eprint.iacr.org/2026/1434.pdf). Clashes with the hybrid PQ decision.
4. **p2panda-encryption.** DCGKA-based (Weidner et al., https://eprint.iacr.org/2020/1281), with a "data encryption" scheme for late joiners and a forward-secure "message encryption" ratchet (https://p2panda.org/2025/02/24/group-encryption.html). It's at 0.8.3. I found no PQ statement (unverified).
5. **Sender keys over pairwise PQ sessions** (Signal-style). No ordering problem. Weaker post-compromise security, and O(n) work on removal, which is fine at 100 people.

### 7.4 Recommendation (Proposed)
Option 1, with a bounded fork-repair rule:
- The membership log is the authority. MLS follows it. A removal is valid as soon as it's in the log. The matching MLS Commit follows from the sequencer.
- **Clients stop encrypting** to an epoch that contains a member the log says is removed. They queue messages until the removal Commit lands. With the server online that takes seconds.
- **If no server is reachable,** the online admin device with the highest rank, then seniority, may sequence. If two sequencers both commit (split-brain), the one with higher priority in the server list or rank wins. Ties go to the lower Commit hash. Losers re-propose.
  - *The server settles it.* That order only decides until a server has. A server also orders every Commit that it follows and that no server before it on the list has ordered, so what reaches it first wins, over a later one of the owner's too. Otherwise an admin's order would never be final: somebody of a higher rank, or the same admin with a lower hash, could replace it weeks later, and it would count for nothing once the admin isn't one any more.
  - *This is about the order of key changes only.* A ban stands in the membership log whoever's Commit was first, and the next Commit carries it out.
- **Clients keep losing-branch epoch secrets for 72 hours** (Proposed), just to decrypt messages sent there, then delete them. The copies of a group's state that they need to go back to before a lost Commit are deleted after 72 hours as well, with one exception (one copy serves for all the Commits applied within an hour, except a device's own):
  - *One copy per group stays until the server has decided:* the one from before the first Commit on the device's chain that the first server on the list hasn't ordered yet. Without a connection the apps of the owner and of admins renew the keys by themselves every week. If the server did so too, its Commits win, and that copy is the only way back, however long it took. As soon as that server has ordered the Commit, the 72 hours count again. If there is no such server any more, the copy stays for good. There is never more than that first copy and one from before each later slot for which the device had proposed a Commit itself (one a week while it is alone), which it couldn't apply again otherwise, and never more than 26 per group: beyond that one from the middle goes, never the first and none of the newest. None holds a private key of a key package. A device that was put out of a channel keeps its copy for the same time: the Commit that put it out may lose. A device that was removed, or that needs an update, deletes nothing until it is back.
  - *Secrets of a lost branch* stay for up to 28 days if the device has messages of its own there that it couldn't seal again yet (its app was closed, say). Otherwise those would be lost for everybody.
  - *What a device had prepared for a Commit of its own* is set aside when it goes back past that Commit: it is published and may still win, and nobody can apply their own without it. At most four per group, for 72 hours. The app deletes these, like the copies and secrets above, when it runs: a closed one ten minutes after the next start, one on a device that was removed or needs an update not before it is back. A clock that is wrong for a while, ahead or behind, neither deletes them early nor keeps them much longer (spike 4, point 9).
  - *What it gives a thief who takes a device that is alone:* with recordings of what the others sent meanwhile, the copies open their messages in that group from the split on, wherever on the device's chain that was, until the Commit that removes the device. Without the copies the thief would have to connect as the device to get them. They open nothing from before the split that the device's history doesn't.
- **A Commit and its Welcome may have at most 16 MiB together.** Large ones are cut into pieces, and a piece that is named again counts again. A larger one is no Commit, for every device alike, so this number is part of the protocol and no setting. The largest honest ones have about 1.1 MB with 200 devices, 5.4 MB with 1,000 and 10.7 MB with 2,000 (everybody let in at once).
- **Keep option 5 as the plan B.** DD §5 allows "an equivalent if MLS can't cope". Watch DMLS.
- *Implemented in spike 4 (sequencer order, split-brain rule, queue on removal, 72 h window); plan B not needed so far. Details and open questions: [poc/spike-4.md](poc/spike-4.md).*
- *(Decided 21 Dec 2026.) After a split brain settles, each sender's client re-seals and re-posts its own losing-branch messages on the winning branch. The sealed plaintext names the message's first entry; readers show one copy per (author, first entry) and keep the first copy as superseded.*
- *(Decided 21 Dec 2026.) Adds don't hold back senders: unlike removals, a pending add doesn't queue messages (see §8 for how joiners read them).*
- **Setup check:** passes. The sequencer is the server the community already has. No new infrastructure or settings.

## 8. History sharing (mechanism Proposed)

- **The problem:** MLS deletes old keys for forward secrecy, so stored history needs its own at-rest key anyway, and new members can't decrypt old MLS messages.
- **Period keys:** each channel has a symmetric key per period (weekly, and rotated on every removal). Message bodies are encrypted with the current period key. The key itself is distributed inside MLS, derived through the MLS exporter or sent as an MLS application message.
- **Sharing history** means sending the joiner the period keys for the range the admin chose: none, full, or the last N days (DD §8). The bundle goes inside the MLS Welcome or as a follow-up, sent automatically by the server (default mode) or by any online member with permission (blind mode).
- **"Never share history" channels:** clients refuse to export period keys from before the join. Changing the setting is a logged, announced entry (DD §8).
- **Agents:** history keys are only sent if the admin cap and the owner allow history reads (DD §8, §10).
- **Trade-off, stated plainly:** history is protected by period keys, not per-message forward secrecy. A stolen device exposes all history it holds.
- *Implemented in spike 4: period keys come from the MLS exporter (per epoch, per channel, per week), and grants are HPKE-sealed `history_grant` entries sent right after the Welcome. See [poc/spike-4.md](poc/spike-4.md).*
- *Key packages* last 12 weeks. A device publishes a new one every four weeks, as soon as a server of the community has said that it has the last one. Whoever adds a device or sends it history takes the newest package that is valid now, by the clock of the one who adds; whoever joins or follows a Commit doesn't check the dates, because all devices must come to the same answer whenever they see it.
  - The private keys of a package are deleted four weeks after it has expired, so 16 weeks after it was made, but not before the server has had a later one for a week. Until then a Commit made with it may still arrive. Groups, and their copies for rolling back, keep none of these keys after joining. The state file is written anew when a key goes; old disk blocks and backups are beyond Pooch's reach.
  - What that means for a stolen device: whoever has recorded Welcomes and history grants can open those that were made for a package whose keys are still there. They go back at most 16 weeks, counted from when the device last ran with a connection and as a member: one that is switched off, has no connection or was removed deletes nothing. The history that the device holds has no such limit (see the trade-off above). The private key of its own leaf stays in each group until the device makes a Commit there itself; it doesn't open a Welcome or a grant.
- *(Decided 21 Dec 2026.) Every joiner, agents included, gets the current period's key from the server on join (the epoch before its add, this week), so it reads messages from members who hadn't seen the add yet. Older periods still follow the history setting and the agent's history permission.*
- **Setup check:** it's the existing history question. Passes.

### 8a. Private messages through a mailbox (built, not used yet)

This is to replace today's direct messages, which are logs that every member's device holds ([threat model](threat-model.md), 4.4a). The code is in `pooch-core/src/mail`; **no app uses it so far**: a switch keeps it off in apps and servers, and only tests turn it on (`mail::switch`). The format may still change.

- **Way.** The app signs a **letter**, seals it once for each device of everybody in the conversation (HPKE to the device's key package, padded to one of five sizes) and hands these envelopes to the server. The server keeps one until that device says that it has saved it, then overwrites it. Nothing of this is in a log.
- **Letter.** The signed fields are a version, the community, author, device, the conversation, the people in it (up to 10), a number per device and conversation, the last letters seen, the heads of the membership log that the author had, the server's last statement on a removal that the author had, the devices of the others that were left out because they never signed in (twelve at most, and how many there are altogether), the time, the kind, what it is about, and a hash of what it says.
- **Later versions.** The fields up to the number and what the signature covers never change. So an app can tell who signed a letter of a later version and where it belongs: it says there that this needs a newer Pooch, and doesn't take it for missing. It shows there only if its author is in the community when it comes, with the device that signed it, because an older app can't judge when it was written; otherwise it is only counted. It keeps 2 MB of those for each member, for 90 days, and counts the rest. In a conversation that only a later version can have (more than ten people), this one shows what it can and doesn't let anybody write. A new kind says itself whether an older app should mention it ("needs a newer Pooch") or not. Behind the text of a message there can be more, which an older app points out. Files belong there: their IDs and keys go when the text goes. The same goes for a deletion and a reaction: with something unknown behind it, it still deletes or shows. More people than ten, or more of anything else that has a limit, needs a new version. A letter of a later version is kept with what will decide whether it counts: the proof that came with it and the membership heads of that moment. A letter by an agent isn't shown yet, and counts as needing a newer Pooch. Which version a device reads can be added to its key package later.
- **Kinds:** message (also as an answer to one), edit, deletion, reaction. As in channels, only the author changes a message or takes it back, the last change counts, and a deletion is final. An edit replaces the text; what is behind it stays, unless the edit says otherwise. Unlike in channels, nobody can delete what others wrote.
- **After a deletion** there is one rule: **nothing counts that is about a message which its author took back,** whether it was written or arrives before the deletion or after it. Edits, reactions and a second deletion change nothing. An answer is a message of its own and stays. A deletion, an edit or a reaction can't be deleted or changed itself. All devices with the same letters agree on that in every order. The one thing that differs is a line on the screen: "Deleted" shows only where the text has been, and elsewhere nothing does.
- **"Delete here only"** is no letter. If nobody else can have the message yet (the server said no each time, and nothing that was handed over is without an answer), it is never sent: it goes out without its text, with its author's deletion, as if taken back. Otherwise the others still get it, the app says so, and its author can take it back for everybody later too. The text goes from the author's disk once everybody has it, and after about 90 days of use at the latest. After a restart an app counts everything that isn't confirmed as "may be out".
- **Conversations.** Between two people there is exactly one. Three or more get a random start value, so the same people can have several. One with nobody else in it is allowed too, for what one's own devices have to tell each other, such as what was read; no app writes there yet, and it isn't listed. Its people are part of its ID, so nobody can be added in secret. The start also has a place for the conversation that this one goes on from: adding somebody or leaving will be a new conversation that names the old one. No app does that yet.
- **Who wrote it, and when.** A letter is judged at its own membership heads. Only if its author was banned or removed, or the device removed, since then does it matter when it came. This device having had it before is one answer. The other is a proof from the server: when a person or device is put out, it puts the envelopes that wait into a tree of hashes, and the root goes into its next heads statement (`mail`). With each envelope goes its way to that root. Each statement also names the last one in which somebody or some device was put out (`step`), so the older roots are tied to it too, and none can be slipped in later (§5.4, 7). The tree has a fixed depth and random places, and the field is random if nothing waits, so nobody learns how many do. A root stands in one statement only. With thousands of envelopes the ways are written down in pieces, and the statement waits for that, some seconds at most. It waits up to ten seconds as well if the disk is full just then; after that, letters whose way couldn't be written go without one.
- **Reliable.** The server confirms once an envelope is on disk. The confirmation is a receipt that only it can read. After a restart of the server, apps show their receipts, and it says which it doesn't know, for instance because it was put back from a backup; those are handed over again.
- **Undelivered** envelopes go after 90 days, and the device is told how many. The server counts these days itself, while it runs, so a wrong clock deletes nothing and it can take longer than 90 days by the calendar. If a device is removed and its owner is left with only new ones, those are told how many letters are gone. A message that the server didn't take for anybody in 90 days shows as not sent, and can be tried again. If one of somebody's devices took it and another never had room, only that one knows that it lacks something, once a later letter comes. Of what waits for a banned person 400 KB stay for the 90 days, the oldest, and the rest is counted. In a group, somebody whose devices are all new by then (after a recovery) gets the message on those, and it isn't called sent before.
- **What is missing shows:** letters that others follow but that never came, or that came without their text, two different ones with the same number, and ones that couldn't be opened. If two people's apps were told different things by the server about a removal, a letter between them can show it. That is a mark and no proof, because its author could lie too.
- **Taken back.** What isn't signed yet leaves no trace. What is signed goes to those who don't have it yet without its text, with its author's signed deletion, and shows nowhere there. Whoever had the text sees "Deleted". On a device each text is encrypted with a key of its own, in a second file, and that key is overwritten as soon as the deletion is on the disk. If the device stops in between, the next start does it.
- **Damage on a device destroys nothing.** The messages and their keys are two files that have to fit together. Each transaction has a number, and the number of the last one that is on the disk is noted beside the keys. Before an app changes either file it compares them. What is missing at the end, and was never noted as done, is a write that was interrupted, and is cut off. Anything else (a wrong byte, a file that is missing, too short or from another day) leaves both as they are. The community opens all the same, private messages say what is wrong, and what comes waits at the server. Whoever has the right files can put them back. Otherwise the app starts anew: it puts both files aside, beside the new ones, and goes on with everything that can still be read, also behind the damage. It counts the rest. Numbers it can no longer know of are used again, and the others see those letters marked. Two files put back together from the same earlier moment can't be told from the newest.
- **After a write that failed** the app reads everything back before it does anything else. If that fails too, it does nothing with private messages until it works, and confirms nothing. Everything else goes on.
- **Limits.** Whoever hands something over pays, by size. No limit depends on what others do, or whoever reaches it would learn of them: each member has the same share, which follows only from how many there are. On disk that is 200 MB for everybody together up to 100 members and 2 MB for each one beyond that, at most 40 MB for one person; their devices divide it. From about half of a mailbox on each person can add only a little. Where "about half" is and how much "a little" is are drawn at random each time a mailbox is empty. Copies for one's own devices, in memory, have 4 MB for each device and for each person an equal part of 64 MB; if that is used up, the oldest of this person's device with the most go, and their app hands them over again later. Whoever runs the server hears the name of somebody who hands over far more than anybody writes, also from one device, not for whom, and when half of the room is used. (Not for a day after the server's file had to be put aside: then everybody hands over again what was in it.) Saying what has arrived is always free. After a removal the server takes nothing until its statement on it is signed, normally a fraction of a second. The ways through the tree come on top, up to 2 KiB for each envelope. None of this counts towards the room for threads (§5), because nothing of it is in the server's lists. That room is set by how long the list of all heads may get, so it stays as it is when direct messages no longer take any of it.
- **Sizes.** Every kind, and every short text, fills the same smallest envelope, also in a group. Only much around it (ten people with a dozen devices left out) or a longer text needs the next size.
- **Golden vectors** of all letters, frames and files are in `pooch-core/src/mail/tests/vectors.txt`.

## 9. Files and chunking (DD §11; mechanism Proposed)

1. The sender strips EXIF (unless "keep original"), makes a thumbnail, and picks a random file key.
2. The file is encrypted with the file key and split into 256 KiB chunks.
3. Chunks are addressed by a BLAKE3 hash tree, so each chunk can be checked on arrival. `iroh-blobs` already does verified BLAKE3 streaming and should be evaluated.
4. The message entry carries the root hash, size, MIME type, thumbnail blob hash and file key, inside the encrypted body.
5. The server stores chunks. Members cache them.
6. Over Veilid, the transport splits chunks further to fit 32 KiB frames (section 12).

Default cap is 100 MB, set by the host. **Setup check:** passes.

**(spike 9) As built, where it differs** ([poc/spike-9.md](poc/spike-9.md)):
- Chunks are 28 KiB, so each fits one frame and is checked by itself. A hash-addressed manifest lists pages of chunk hashes; its hash is the file's ID.
- Pieces travel on a third channel byte (`CH_FILE = 2`) of the existing connection and give way to chat. `iroh-blobs` was evaluated and not used.
- A sealed message with files also lists the file IDs in the clear, and its deletion names the message, so the server can manage files in DMs it can't read.
- The server checks every request: a current member, who may read a live message that uses the file, written by whoever uploaded it. Agents also need `can_read_attachments` from both sides.
- A message is sent only once the server has its files.

## 10. Entry kinds for features

- **Channel logs:** `msg` (text, mentions, reply-to), `edit` (replaces the body, UI shows "edited", DD §8), `delete` (best-effort tombstone), `react` (target entry ID plus emoji or custom emoji hash, `unreact` to remove), `thread_open` (root entry ID; the thread gets its own log; not inside a thread, spike 12), `task_set` (status open / in progress / blocked / done, assignee, due date; last-writer-wins per field, DD §11; a thread without one is a plain thread, and a due date is 00:00 UTC of its calendar day, spike 12), `approval_request`, `approval_response` (section 11), `link_preview` (made by the sender, DD §11), `disappear_set` (per-channel timer).
- **Membership log:** `member_add`, `member_remove`, `ban`, `role_set`, `invite_create`, `invite_revoke`, `channel_create`, `channel_set`, `agent_cert`, `agent_cap`, `server_list`, `will`, `will_postpone`, `vote_*`, `protocol_level`, `void` (the owner declares chosen bans, removals and demotions void, §5.4 rule 9), `checkpoint`, `history_grant`, `custom_emoji`.
- **Unknown optional kinds** are stored and synced but not shown. **Unknown critical kinds** don't stop anything by themselves either: an app can't tell whether whoever signed one had the right to, so any member could stop everybody. They count only where the owner had raised the community's level (§15), and that is what an older app stops at.

## 11. Agents in protocol terms (DD §10)

### 11.1 Certification
- **`agent_cert`**, signed by the owner's identity, contains: the agent's per-community identity ID, owner ID, provider label (e.g. `anthropic`, `local`), memory flag, requested capabilities, the ask scope and the command scope, and an optional expiry.
- **Agent identity chains** carry an `agent_of` link to the cert. That's how the protocol knows a key is an agent, and why agents can't vote (DD §9).
- **Agent keys** (Proposed) are held by the local Pooch daemon, not by the agent framework. The framework talks to the daemon over MCP. That keeps keys out of the model's reach and fits the "agent and server isolated" rule (DD §3).

### 11.2 Permissions: both sides agree
- **`agent_cap`**, signed by an admin, limits channels, history, posting, DMs, threads, attachments and rate limits.
- **Effective permission** = the intersection of the cap and the cert. Every client checks it on receipt. The server is to check rate limits (today the agent's own device does).

### 11.3 Trust tags
For each incoming entry, the agent's own core computes a tag from the signature chain:
- `owner (verified)`: signed by a current device of the owner's identity.
- `member (granted: ask)` or `member (granted: command)`: the author is in a granted scope.
- `untrusted`: everyone else, including other agents.

Tags are never read from message content (DD §10).

### 11.4 Ask vs command
- **Ask:** the agent may answer in text. The core rejects side-effect tool calls marked as triggered by that request.
- **Command:** the agent may act. Side effects that the owner's policy marks as sensitive still need approval.
- **Public persona:** for non-owner requests, the adapter withholds private memory and tools (DD §10). The MCP layer passes the trust tag with each request so any framework can do the same.

### 11.5 Approvals, budgets, loop limit
- **Approvals:** `approval_request` holds an action summary, the hash of the exact action, the approver set (owner, or owner plus an admin for community actions) and an expiry. `approval_response` is signed approve/deny. The agent's daemon only says "approved" when a valid response matches the hash (DD §10). It can't stop an agent that acts without asking.
- **Budgets:** enforced by the owner's daemon (tokens, cost per day and month). Optional `agent_status` entries publish "working… · tokens used" for the UI (DD §12).
- **Loop limit:** the core counts consecutive agent-authored entries in a channel or thread since the last human entry, along what each entry cites: a person who wrote at the same time doesn't end the row. At N (default 5) the agent's own daemon refuses to post, other clients collapse anything beyond, and the server rejects further agent entries until a human posts.
- **Pause and mute:** `agent_pause` (owner), `agent_mute` (admin), both signed entries.

### 11.6 Local agent API over MCP (Proposed)
`pooch-mcp` runs inside the user's Pooch daemon and is reached over stdio or a local socket only. It never listens on the network.
- **Tools:** `list_channels`, `read_messages` (returns trust tags), `post_message`, `react`, `open_thread`, `update_task`, `list_tasks` (its own tasks, each with the trust tag of whoever assigned it; spike 12), `request_approval`, `get_approval`, `get_budget`, `report_usage`, `search` (local; not built: spike 11 gives people a search on their own device, and agents none).
- **Resources and notifications:** per-channel message streams, mentions and task assignments.
- **Every tool call is checked** against the effective permissions and the loop limit before anything is signed.
- **The house agent and utilities** (onboarding, digests, task board helper) use the same MCP surface (DD §10).
- **Setup check:** the integration for agent frameworks sets this up in one step (DD §3). Passes.

## 12. Transport interface (Proposed)

The data layer only sees this trait (DD §4).

- **`Transport` offers:**
  - `local_endpoints()`: dial info to put in invites (Iroh node address, Veilid route blob or DHT key, I2P destination).
  - `connect(peer)` returning a session with `send(bytes)`, `request(bytes) -> bytes`, and optional `open_stream()`.
  - `max_frame()`.
  - `publish(record)` / `lookup(key)`: a mailbox for rotating endpoint handles.
  - `events()`: inbound frames, route changed, peer gone.
  - `capabilities()`: streams yes or no, hides IP yes or no, typical RTT.
- **Framing:** sync is designed as bounded request/response messages that fit the smallest `max_frame()`. Veilid caps `app_message` and `app_call` at **32,768 bytes**, has no stable streams, and has a 5 s default RPC timeout. So the frame budget is about 30 KiB after headers, every request is idempotent, and retries are routine.
- **Iroh (Direct):** QUIC streams. The community server runs as its own relay (DD §4). All default public relays and discovery are off (spike 2).
- **Veilid (Private, experimental):** the server publishes a private route in a DHT record. Members send over safety routes. The transport watches `RouteChanged` and republishes automatically. Exact version pin, no `footgun-*` features.
- **I2P via emissary (fallback):** SAMv3 streams through `yosemite`. The same code can point at i2pd.
- **Uniform wire:** Pooch frames look the same on every transport and are padded to size buckets (DD §4).
- **Setup check:** hosts pick "Direct / Private / both" as one of the four questions. The transport does everything else. Passes. Private mode stays opt-in.

## 13. Host succession and wills (DD §9; mechanism Proposed)

**Superseded on 28 Dec 2026.** DD §9 now has one host and a helper that can't read, without wills or votes. The new mechanism (an entry for the helper, signed invites, a handover with a turn number) is sketched in [research/hosting-helper.md](research/hosting-helper.md) and gets written down here once its experiments are done. The older sketch, for reference:

- **`server_list`:** an ordered list of server keys (primary first, then backups) with dial info, signed by the owner. Members' apps follow it automatically (DD §9).
- **Heartbeats:** the primary sends signed, ephemeral heartbeats (gossiped, not stored). Members' apps keep a local "last seen".
- **Failover:** if the primary is silent and a backup is healthy, the next server takes over sequencing at once. It posts a `server_list` update that the owner's device co-signs automatically when it next comes online. No vote is needed.
- **`will`:** signed by the host (and separately by the owner for the owner role). Contains: timeout (e.g. 14 days), action (hand over to a named member's server, or start a vote), warning schedule.
- **Running the will:**
  1. Members' apps sign `host_missing` attestations automatically when heartbeats stop.
  2. The host gets warnings through every route, and can sign `will_postpone` at any time, or use a "going away" toggle.
  3. Once the timeout has passed and a quorum of human attestations exists (threat-model Decisions item 3), the successor's app signs `will_execute` citing them.
  4. A returning host rejoins as a backup (DD §9).
- **Votes:** `vote_open` lists candidates with health-check proofs. `vote_cast` is signed by eligible humans only: no `agent_of` link, and a member before the cutoff. `vote_close` tallies with minimum turnout. Ties go to the best uptime as observed by members' heartbeat logs, not as self-reported.
- **Setup check:** the will default is filled in at setup ("if I'm gone 14 days, start a vote") and editable later. No setup question. Passes.

## 14. Invites and joining (Proposed)

- **Link form:** `https://pooch.chat/i#<payload>`. The payload sits in the fragment, so pooch.chat never receives it. The static page opens the app or offers a download.
- **Payload:** community ID, host dial info per offered transport, invite secret, and the expiry or use count.
- **Join:**
  1. The app connects to the host.
  2. It proves it holds the invite secret.
  3. It submits a key package.
  4. The server (or an online admin) adds it. The app gets the Welcome and the history bundle.
- Target: under 30 s (DD §12).
- **Setup check:** passes. Join approval is opt-in.

## 15. Versioning, feature flags and algorithm IDs (DD §13)

- **`v` on every entry.** Each kind is flagged `critical` or `optional`.
- **`protocol_level` entry:** a signed action by the owner that raises the community's level once most members' apps support it, with a grace period. The previous version is supported for at least 6 months. *(Built without the grace period and the button.)* The body is the level; it must be higher than the one so far. The highest that counts is the community's level, and every community starts at 1. Rules for later versions:
  1. Every new critical kind, and every other change of what counts, belongs to a level above the ones before it.
  2. It counts only where that level had been reached: in the entry's own past, or for content and key-log entries at their `auth_heads`. So whoever has an entry that counts also has the one that raised the level.
  3. An app stops in a community above its own level: it signs nothing, shows no logs, and keeps what is unsent.
  4. Nothing that a later level adds may undo the entry that raised the level, or what that one rests on.
  5. The server is updated first. It refuses a level above its own, so an app asks what the server knows before it signs one.
- **Feature flags** are advertised per device in its chain entries, so admins see readiness. The owner sees one "Update community" prompt when enough members are ready.
- **Algorithm IDs (Proposed initial registry):** sig 1 = Ed25519; hash 1 = BLAKE3-256; aead 1 = ChaCha20-Poly1305; kem/mls 1 = the hybrid ML-KEM768+X25519 suite. Later: hybrid Ed25519+ML-DSA signatures. *Spike 4: mls 1 = MLS code point 0x0010 in openmls 0.10.0-rc.3; aead 2 = XChaCha20-Poly1305 (content bodies).*
- **Setup check:** upgrades are a button for the owner and automatic for members. Passes.

## 16. Wire format: CBOR vs protobuf

**Recommendation (Proposed): deterministic CBOR** (RFC 8949 §4.2, https://www.rfc-editor.org/rfc/rfc8949.html), with schemas in CDDL (RFC 8610, https://www.rfc-editor.org/rfc/rfc8610.html).

Reasons:
- **Signing and hashing need canonical bytes.** CBOR defines a deterministic encoding. Protobuf says its serialization is not canonical (https://protobuf.dev/programming-guides/serialization-not-canonical/).
- **Unknown fields and kinds** survive in CBOR with integer map keys, which suits optional features.
- **It's an IETF standard,** compact, with a schema language (CDDL) good enough for an open spec and test vectors (DD §13).
- **Rule:** verify signatures over the received bytes, never re-encode. Reject any non-deterministic encoding.
- **Crate:** `minicbor` (2.3.1, released Oct 2026) rather than `ciborium` (0.2.2, last release Jan 2024).
- **Protobuf's advantages** (codegen, familiarity) matter less here. MLS messages keep their own TLS-style encoding inside a CBOR byte string.

## 17. Future extension: pop-up rooms (not v1, not in the POC)

**The idea:**
- A host starts a temporary room with one click or `pooch popup`, and shares a link.
- Guests join from a browser with no install, using throwaway per-session keys.
- The room auto-expires and is deleted.
- The host can turn it into a permanent community.

**Hooks the core should have now, so this isn't a rewrite later:**
- **Ephemeral community type:** a `community_kind` field in the genesis entry (`standard` / `ephemeral`) with an expiry. Ephemeral communities skip wills, votes and checkpoints, and delete everything at expiry.
- **Guest identities:** a one-device identity chain with a `guest` flag, no recovery, and keys only in browser memory. The resolver gives guests at most member rank.
- **Web client served by the host:** keep `pooch-core` buildable to WASM (no hard tokio-only or filesystem-only paths in `-wire`, `-log`, `-auth`, `-group`), and leave room in `pooch-server` for a static web origin.
- **Conversion:** a `successor_community` entry pointing to a fresh, standard community. Guests aren't carried over silently.

**Constraints:**
- **Host-trusted only:** the host serves the JS, so it could read everything. Not available in blind-server mode (threat-model §7a).
- **Reachability:** Iroh's browser build compiles to WASM but is **relay-only**. Browsers can't send UDP or hole-punch, so every browser connection goes through a relay server (E2EE, the relay can't decrypt) (https://docs.iroh.computer/languages/wasm-browser). It helps with the protocol side: guests could speak Iroh to the host's relay. But the relay and the page must still be reachable over public HTTPS. A host behind NAT doesn't have that, so this **breaks the "no port forwarding" rule** unless a tunnel, a VPS or a member's public server is used (Decisions, item 10).

## 18. POC mapping (spikes from DD §18)

### Spike 1: identity, devices and logs
- `pooch-wire` (deterministic CBOR, first CDDL, test vectors)
- `pooch-crypto` (Ed25519, BLAKE3, algorithm IDs)
- `pooch-identity` (chains, device add and revoke, per-community identities)
- `pooch-log` (entries, DAG validation, equivocation detection)
- `pooch-auth` (rank + strong-removal resolver)
- the `agent_cert` and `agent_cap` kinds, trust-tag computation
- `task_set`, `thread_open`, `react` as plain entry kinds
- Bodies in plaintext for now. MLS is not in spike 1.

### Spike 2: sync and adversarial tests
- `pooch-sync` over `pooch-transport` with `-mem` and `-iroh`
- `pooch-sim`, the partition simulator
- Adversarial tests: backdating by a removed admin, mutual bans, rejoin after ban, split-brain merge, equivocation, a server forking views
- Day-one checks: iroh-docs fit, and Iroh default relay and discovery settings
- Stretch: a server-sequenced openmls Commit flow

### Spike 3: UX
- The invite link format (fragment payload) and join in under 30 s
- QR and short-code device add with emoji comparison
- `pooch host` and `pooch doctor` skeletons, to prove the setup rules
- A minimal `pooch-mcp` (`read_messages` with trust tags, `post_message`, `update_task`) so the checkpoint's agent can work the task thread

### Spike 4: MLS and period keys
- `pooch-group`: MLS groups per §7.1, the sequenced Commit flow of §7.4, period keys and history grants per §8. See [poc/spike-4.md](poc/spike-4.md).

### Not in spikes 1–3
- Veilid and emissary
- Full MLS, period keys and history sharing (done in spike 4)
- Files, checkpoints, wills and votes
- Pop-up rooms

**Checkpoint (DD §18):** two humans and an agent work a task thread across three machines. One goes offline and comes back, and nothing diverges. Spikes 1–3 above are enough for that.

## 19. Decisions

**Every recommendation below was accepted on 20 Dec 2026.** Items marked (Proposed) elsewhere in this doc that match these recommendations are now Decided too.

1. **Conflict rule for mutual bans.** *Recommendation:* rank first; at equal rank both lose admin powers and both bans wait for the owner. Alternative: seniority wins, which is simpler but rewards whoever was promoted first.
2. **MLS commit ordering.** *Recommendation:* the community server is the sequencer, with fallback to the next server and then the highest-ranked online admin; sender keys as plan B. It adds no setup, but membership changes stall while no server or admin is online.
3. **MLS group granularity.** *Recommendation:* one group for open channels, plus one per restricted channel and per DM. *(Superseded, Decided 21 Dec 2026: one group per channel, open or restricted, plus one per DM, so narrow-scope agents never get keys for open channels outside their scope; see §7.1 and [poc/spike-4.md](poc/spike-4.md).)*
4. **History via period keys.** *Recommendation:* weekly keys, rotated on every removal. Accept the loss of per-message forward secrecy for stored history, and say so in the security docs.
5. **Wire format.** *Recommendation:* deterministic CBOR with CDDL, using `minicbor`.
6. **Hash function.** *Recommendation:* BLAKE3, with an algorithm ID (fits Iroh and verified streaming).
7. **Checkpoint signers and finality.** *Recommendation:* primary server plus one admin device, signed automatically, with a 7-day settle window.
8. **MLS in the POC.** *Recommendation:* not in spikes 1–3. Make it spike 4, straight after the checkpoint, since it's hard problem #2 (DD §16).
9. **Agent keys held by the Pooch daemon, not the framework.** *Recommendation:* yes. The framework only talks MCP.
10. **Pop-up rooms reachability (future, breaks "no port forwarding").** Options: a one-click tunnel integration (Cloudflare Quick Tunnel needs no account but is "for testing and development": https://developers.cloudflare.com/tunnel/get-started/quick-tunnels; Tailscale Funnel needs a Tailscale account: https://tailscale.com/docs/features/tailscale-funnel), a VPS, or any member's public server; public Iroh relays still need an HTTPS origin for the page. *Recommendation:* one-click tunnel plus "use a member's public server", with the provider named in the room. Decide before any pop-up work. See threat-model Decisions item 11.
11. **Default Veilid hop count (opt-in friction).** *Recommendation:* keep 1 hop per side by default, with "extra privacy (slower)" as an opt-in toggle, until spike A measures latency at 2 hops. Two hops would hide more and be slower.

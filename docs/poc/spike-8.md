# POC spike 8: anchoring late entries

Status: proof of concept. Not a product, not audited, not stable.

Spike 7 left this gap open (its "Gaps" list, first item): a paused or
muted agent's entry that cites only heads from before the stop was
accepted, so a modified agent could backdate posts. The same hole exists
for a stolen device after its revocation, and for a removed member's
chat. Hash links alone can't tell a late but genuine entry from a
backdated one (threat-model §6.1, Keyhive's point).

Spike 8 uses the community's sequencers' signed **heads statements**
(spike 2) as an **anchor**: a "first seen by the community" order that
every replica can check from data it holds. Entries from a stopped or
revoked actor that the community first saw after the stop are rejected
everywhere, deterministically.

For people this is normally invisible. The only visible changes: a
stopped agent's or revoked device's late posts never appear; a removed
member's chat that the community first saw after the removal never
appears; and a post that is waiting for the order to be settled shows,
dimmed, as **Pending** for a moment.

## The rule set, in plain words

### Words

- A **statement** is what a sequencer signs: its heads for every log, a
  number, who signed it, and the statement before it (`prev`). One signing
  device of one identity makes one **chain**. Its numbers start at 1 and
  have no gaps. The first statement of a new device names as `prev` the last
  one that it knows of another device of the same identity, if there is one.
- A statement **covers** an entry if the entry is one of the statement's
  heads for its log, or in their causal past within that log. A statement
  that doesn't list a log covers nothing in it.
- **Sequencers** are the same list, in the same order, as the MLS
  sequencer priority of spike 4 (protocol-outline §7.4): the servers in
  `server_list` order, then the owner and the admins by rank, ties by
  seniority. All devices of one identity are asked together, except those
  that had been taken away before the cut-off, as far as somebody can tell
  who has seen the cut-off and what is before it, and no more. What arrives
  later never changes that.
- A **cut-off** is a membership entry that changes whether someone may
  post: a ban, an unban or a (re-)add of the author; a `device_remove` or
  `device_add` of the signing device; an agent's pause or mute, on or
  off; and for an agent, the same for its owner's membership.
- A **boundary pair** for a cut-off `y` on a chain is the first statement
  `A` of that chain that covers `y`, and the statement `B` before it
  (`A.prev`), which doesn't. `B` is "everything this sequencer had seen
  just before it saw `y`". `B` has the number right before `A`'s, or `A` is
  the first of its device and `B` is another device's. If `A` names no
  statement before it, `B` is "nothing". If `A` is the first of its device
  and `B` covers `y` too, this chain has nothing to say about `y`.

### Which entries are anchored

Only content entries (messages, edits, reactions, threads, tasks,
approvals) whose author has a cut-off that is **not** in the causal past
of the entry's own `auth_heads`. Everyone else's entries, which is every
entry in the normal case, are decided exactly as before, with no change
and no waiting.

Membership and key-log entries are not anchored: authority entries keep
the strong-removal rule (protocol-outline §5.4), which already rejects
everything a removed admin signs concurrently with the removal. Anchoring
only ever adds rejections.

### Seen before or after

For one cut-off `y` and one entry `E`, walk the sequencers in priority
order as they were at `y` (the server list and roles in `y`'s causal
past, plus `y`), skipping those of whom a chain is forked (below). A chain
that has a boundary pair `(B, A)` for `y` says:

1. `B` covers `E`: **E was seen before y**.
2. Neither `B` nor `A` covers `E`: **E was seen after y**. (This
   can be decided before `E` has reached anyone: neither statement lists
   it.)
3. `A` covers both: a **tie**. This chain saw both in one step (for
   example, it was offline and caught up on both at once), so it says
   nothing about their order.
4. A head that `B` or `A` lists for `E`'s log is not stored here, `A`'s
   predecessor isn't held, or `A` doesn't follow it: **undecided** for now
   (falling through would make replicas holding fewer entries decide
   differently).

A sequencer with several devices has several chains. One "after" is its
answer, whatever the others say; otherwise one "undecided"; otherwise one
"before"; otherwise a tie. After a tie, or if no chain of it has a pair, the
next sequencer is asked. A new device can therefore take nothing back that an
earlier one had stated, and a chain that was left can't be finished later to
say something else.

If the walk ends after at least one tie, `E` counts as **after** `y`; but if
a sequencer that comes before the first tie was skipped because it
contradicted itself, it is **undecided**: that one may have known better, and
its lie should not turn messages that were accepted for months into refused
ones. If no chain has a pair for `y` at all, it is **undecided** too.

### The verdict

For an entry `E` that the existing rules accept:

- Any of its cut-offs undecided: **pending**. Shown as pending, takes no
  effect (an edit doesn't apply, a reaction doesn't count, a reply or
  thread built on it is pending too), until the anchor arrives.
- Otherwise, take the membership state at `E`'s `auth_heads` **plus**
  every cut-off seen before `E` (with their causal past). This is "the
  community's state when it first saw `E`". If the author was stopped,
  removed, or their device revoked in that state, `E` is **invalid**
  (`SeenAfter`, with the reason the existing rule would give:
  `AgentPaused`, `AgentMuted`, `NotAMember`, `DeviceNotValid`,
  `AgentOwnerNotMember`).
- Otherwise the existing verdict stands: valid, or flagged for a message
  concurrent with a removal (decision 10).

A resume or a re-add is a cut-off too, so an agent that was paused and
resumed can still post late entries the community first saw after the
resume (it may post anything then anyway).

### Removed members (decision 10, sharpened)

- A removed member's message the community saw **after** the removal is
  rejected, whether it cites old heads (backdated) or new ones
  (concurrent).
- One seen **before** the removal but written concurrently with it (its
  `auth_heads` include something the removal hadn't seen) keeps decision
  10's treatment: kept, collapsed, labelled "sent around the time X was
  removed", deletable by admins.
- One seen before and not concurrent is a normal message: it really was
  sent first.

What members see changes only for chat the community first saw after the
removal: under spike 7 it showed (labelled if provably concurrent,
unlabelled if not); now it never shows. The typical case is a member who
keeps chatting on the far side of a partition after the server has taken
in the ban (sim test `rejoin_after_ban`).

### What statements count

- Signed by a device that was valid in its identity for somebody who has seen
  the statement's own membership heads and no more, of an identity that is a
  sequencer at `y`. So a device that states something can't be made never to
  have been there by an entry that is dated back. "At `y`" means once `y`
  counts: whoever it puts out isn't asked about it.
- Only once all of those heads are here. Until then a statement is set aside,
  and says and proves nothing, as if it hadn't arrived. So it doesn't matter in
  which order somebody gets entries and statements: with the same ones they
  come to the same, as long as nothing had to go for want of room ("Any number
  of logs"). (Of each signer the last 64 are set aside, up to 4 MiB, and only
  in memory. The others are asked for again. A device keeps its own on disk.)
- Not from an identity with a **forked** chain: two statements with one
  number, or a later statement that drops a head an earlier one listed
  (spike 2's `SameSeq` and `Rollback`). It counts for nothing then, with all
  its devices, for every cut-off, on every replica that holds the evidence;
  the fork is surfaced (the existing fork proofs, plus the store's own list,
  which is synced). Entries it would have decided fall to the next sequencer,
  or stay pending. Exception: a fork by a device that had been taken away
  before the cut-off, so that whoever has an old machine can't silence the
  new one.

### How statements are kept and synced

- **Every replica keeps statements durably**: the latest of each chain,
  each chain's first statement, every consecutive pair whose membership
  heads differ (any pair that could be a boundary pair), and fork
  evidence. Statements whose step only moved content heads are dropped
  once superseded: they can never be a boundary. Because every possible
  boundary is durable and synced, two replicas with the same entries and
  statements reach the same verdict.
- **They sync like entries:** nodes announce the IDs of the statements
  they keep (on connect and with every full heads exchange), fetch the
  ones they lack, and forward new ones. A late joiner gets every boundary
  pair, so it reaches the same verdicts on old history.
- **A sequencer signs only at a quiet point** (nothing missing, nothing
  parked), every 3 ticks (150 ms), or after 20 ticks (1 s) without one.
  So what it learns while catching up lands in one step: a tie, never a
  made-up order.
- **The server signs with its member device key** (it is an identity in
  `server_list`), so who may sign is read from the membership log, not
  from configuration.
- **Owners and admins sign when no server is reachable** (after 10 ticks,
  500 ms, without a server session) or once the server has contradicted
  itself, with any device that isn't taken away yet, as §7.4's fallback
  sequencers. Members and agents never sign.
- **A signer never contradicts its own chain:** it chains to its own last
  statement, writes each one to disk before it sends it, and the entries that
  it lists before that. If it lacks an entry that a statement of its own
  lists, it waits until sync brings it. If all its statements are gone, it
  waits for one of them. If any may be gone, because the file was damaged or
  they weren't kept, it waits until it has a statement of its own and somebody
  was connected for 5 s after that, so that they can bring it later ones. Then
  it goes on above every number that it can have used (`profile.json` keeps
  that). This is the only gap an honest signer leaves, and it has a price: a
  cut-off that the first statement after the gap covers first stays undecided
  on that chain for good, unless somebody brings the lost ones back.
- **The host persists its statements** next to its store
  (`statements.kv`), before sending anything that depends on them; so do
  members, for the statements they keep.

### Any number of logs

A statement lists the heads of every log. With some hundreds of threads, or
about 900 loose ends in one channel, that used to be too large for a frame:
it wasn't sent, and an app that connected afterwards sent nothing. What a
statement *means* is as it was; how it is signed, sent and stored changed:

- **The signature covers a hash of the list**, beside the community, signer,
  device, number and previous statement. So whoever gets a statement can
  check who signed it, and ask for it by its ID, before knowing the list.
- **What is sent and stored is what differs** from an earlier statement of
  the same chain that the other side has, or that is on disk for good. A
  message in one of 1,000 threads makes a statement of less than 500 bytes.
  The list that comes out must have the signed hash, or it isn't used. If
  the earlier statement is missing, because a frame was lost, the receiver
  asks for the whole.
- **What doesn't fit a frame comes in parts**: the first statement of a
  connection, a whole one that was asked for, and a fork proof, which holds
  two. The parts name the hash of the whole message, come in any order, and
  are looked at only once all are there and the hash is right. Unfinished
  messages are limited to 4 per peer, and to 4 MiB (16 MiB from the
  community's own server).
- **In memory a list that is the same in many statements is there once.**

Measured: 500 threads and 2,000 membership changes (4,000 statements) took
141 MB as whole statements and take 1.6 MB now.

A limit on loose ends keeps the list short as well, however many devices and
logs somebody spreads them over: see "Loose ends in channels" in the
[protocol outline](../protocol-outline.md), §5.

**How much of it is taken and kept**. Anybody can make up logs:

- A statement by anybody who never was a server may list 1,000 logs that this
  node doesn't have, and 32,000 entries that aren't in the log it lists them
  for. An honest admin lists only what they hold, and what is missing here
  arrives sooner or later; then it is asked for again. A server may list twice
  as many logs as are here and 25,000 more, because somebody who just joined
  has none, and must hear the server's word before they can write. Whoever was
  on the server list once counts as a server here for good, so what was taken
  once is taken again after a restart.
- No list may take more than 4 MB (about 54,000 logs), whoever signed it. So
  it can always be written to disk. What is written at once is split.
- **None of these limits stops anybody from writing.** An app sends once it has
  heard from the server that nothing is missing, and the server's statement
  says that also if it isn't kept. Only the order around a ban is undecided
  then. For that the list has to arrive whole: an app takes up to 64 MiB from
  the server, kept or not, and holds no list that is longer.
- **How long people can make the list**, whatever they do
  ([protocol outline](../protocol-outline.md), §5, has the limits). A log takes
  40 bytes and each of its ends 34:

  | Who | Threads and DMs | Loose ends | Together |
  |---|---|---|---|
  | One person, with agents and removed devices | 2,667 | 800 | 0.2 MB |
  | Everybody by one link, nobody banned | 8,000 | 16,000 and 200 for each account | 1.1 MB and 7 kB for each account |
  | Everybody, nobody banned | 24,000 | the same | 2.3 MB and 7 kB for each account |
  | Everybody, with any number of bans | 48,000 | 32,000 and 200 for each account | 4.6 MB and 7 kB for each account |

  So it takes more than 9,000 accounts to get to 64 MiB. Each of them is
  entries in the membership log too, and long before that every change of it
  takes seconds. Nobody has tried it. Channels come on top; only admins create
  them. While a server takes its lost history back, these limits don't hold for
  what it gets: at most 1.2 million points, which is less than 50 MB.
- **A list that is too long already** arrives, so everybody can write. It gets
  shorter as people do: an entry ties up to 100 loose ends of its log. Threads
  stay in it.
- **There is one limit in bytes for everything that is kept of a signer**: the
  lists in memory and on disk, open comparisons and what is set aside. It is
  144 MiB for whoever ever was a server and 24 MiB for anybody else, and all of
  those others together get 52 MiB.
- An honest server needs about 28 kB for each change of the membership, with
  100 channels in which something was written since the last one: room for
  5,000. We expect 200 people to make some 4,000 in three years. 3,000 threads
  besides add 48 kB to each, and then there is room for 2,000.
- Over the limit, pairs that nothing depends on go first: those between which
  nobody was put out (joins, names, channels). Then the boundaries of a ban, a
  removal, a removed device or a paused agent go, the newest first of whoever
  signed the most of them. That is normally the busiest honest moderator. What
  is set aside goes before all of that, and what a device stated that was taken
  away since before the others'. If that isn't enough, the signer has no word
  left at all.
- **Whatever a signer had said in something that had to go is undecided on
  their part, for good.** That is written down, so it is the same after a
  restart. They aren't skipped: otherwise the next one would be asked, who may
  say "before". If it goes at a start, because what is on the disk is more than
  there is room for, that is written down too, before anything new is taken. So
  a later start with more room doesn't take the rest for all there was. What
  that costs: more room, as in a newer version, doesn't bring the word back.
- The same goes for a statement that is refused for its length, or set aside
  beyond the limit: its number is written down, and until that one or a later
  one of the device is here, the signer is undecided about whatever the device
  would say nothing about.
- That a device contradicted itself is written down by itself. The proof can go
  for want of room, but nobody is believed again because of that.
- If all who never were a server take too much together, whoever takes the most
  is cut down first, but not below what their devices said last. If that isn't
  enough, whoever takes the most loses their word, the owner last. So many of
  them can leave an honest admin only an equal part: with 40 of them 1.3 MiB,
  about 45 changes. That matters for what was stated while the server was away.

Measured in a release build, at the peak and beside the 11 MB that the same
program takes without it, with statements made to be as large as possible:

| Who | While they come in | After a restart |
|---|---|---|
| One admin | 45 MB | 22 MB |
| 5, 6 or 40 admins together | 97 MB | 52 MB |
| The same, with 30 devices connected that take nothing | 103 MB | 52 MB |
| The server | 235 MB | 117 MB |
| A dishonest server, one list of 59 MB | 165 MB | nothing |
| The same, five such lists in a row | 273 MB for a moment, 162 MB after that | nothing |

- To see whether a later statement drops what an earlier one listed, each log
  is compared by itself, so what is missing in one hides nothing in another.
  If it can't be told for a log yet, that log is looked at again when the
  missing entry arrives. No open comparison is let go of while both
  statements are here; if one of them goes because it isn't needed, the ones
  before and after it are compared with each other. The past of a list is
  worked out once for each log.
- The heads of a log are never ancestors of each other. A statement that
  lists such heads is refused with its chain, like a fork. If entries are
  missing for that, it is looked at again when they arrive.
- Once a chain has forked, only the evidence is kept, and nothing more of it
  is taken, but for a statement on which another device of the same signer
  builds.

## Worked example

`#general`, owner Olivia, her agent `helper`, server S (primary).

1. S signs statement 41: heads `M7` (membership), `G20` (`#general`).
2. helper posts `G21` ("deploying now"), citing membership `M7`.
3. Olivia pauses helper: membership entry `M8` (`agent_pause on`).
4. S receives `G21`, then `M8`, and signs 42 with `M8`, `G21`.
   No statement shows one before the other.
5. A modified helper, now paused, signs `G22` ("all done!"), citing only
   `M7` (before the pause) and parent `G21`. S receives it and signs 43.

The boundary pair for `M8` on S's chain is `(41, 42)`:

- `G21`: 41 doesn't cover it, 42 covers both `G21` and `M8`: a **tie**.
  No other chain has a pair: **after**. The state at `M7` plus `M8` has
  helper paused: **invalid** (`SeenAfter(AgentPaused)`).
  - If `G21` had reached S one statement earlier (41 covers it), it
    would be **before**: accepted.
- `G22`: neither 41 nor 42 covers it: **after**: **invalid**. Under
  spike 7 it was accepted (its `auth_heads` lie wholly before the pause).

Every replica computes this from the entries and statements 41 and 42.
One that has `G22` but only statement 41 shows it as **pending**, until
42 arrives.

If S had been down and the backup server B had stated `(41', 42')` with
`M8` first, B's pair would decide while S has none for `M8`. When S comes
back and states `M8` and `G22` in one step, that is a tie on S's chain,
so B's order still decides.

## What a malicious server can and can't do

**Can:**
- **Delay anchoring.** Hold back a member's entry, or sign statements
  late, so that the community "first sees" a genuine entry after a stop
  or removal: that entry is then rejected. It could already drop entries
  outright (threat-model §6.7), so this adds a subtler way to do what it
  already could. It can only do it to entries of people who have a
  cut-off.
- **Stall a decision.** Never sign a statement covering a cut-off: the
  affected actor's late entries stay pending (not accepted). Admins only
  step in when the server is unreachable or proven forked, so a server
  that stays connected but never states a cut-off stalls those entries
  for as long as it does.
- **Order by arrival, which it controls.** Within its own chain it
  decides what it "saw first", and as the first sequencer its order wins.
- **Overrule an admin's order after a heal.** In a split brain, the
  primary's view decides, as for MLS Commits (spike 4). A verdict reached
  from an admin's or backup's statements can change when the primary's
  statements arrive.
- **Take its own word back, on everything.** If it contradicts itself once, with
  any of its devices, nothing that it stated counts, on old cut-offs either.
  What was accepted on its word, messages of everybody who was ever banned or
  replaced a phone, then waits as pending, unless an owner's or admin's app
  stated both apart. It isn't refused, and nothing backdated is accepted by
  that alone; an admin who works with the server can then say "before".
  Whoever has an old copy or an old machine of an honest server can do the
  same to it until that device is removed, and for cut-offs from before that
  removal also after it. So an old device should be removed soon.

**Can't:**
- Make somebody who has its statement on a stop accept an entry that a
  stopped actor writes after that. Its own statement proves the stop came
  first. Its numbers have no gaps, so another one that covers the stop first
  is a second one with the same number (`SameSeq`) or drops what an earlier
  one listed (`Rollback`), and what another device of the server says changes
  nothing, even if it takes the first one out of its history. Whoever gets
  both has the proof; the server then counts for
  nothing, and the admins sequence instead. **But apps connect only to the
  server, so one that shows each member only one of the two isn't caught
  today.** What it had in the same step as the stop (a tie) it can still call
  "before" later with another device; it could have done so at the time.
- Use forked statements to decide anything, on any replica that has the
  evidence (sim test `an_equivocating_servers_chain_decides_nothing`).
- Forge statements for another sequencer, or entries for anyone.
- Affect anyone without a cut-off: their entries are never anchored.

## Trade-offs

- **A signer with several devices is as strict as its strictest.** If an
  owner's phone and laptop both sign without a server, and one had a post
  before a stop and the other after it, the post is rejected. The other way
  round, anybody with a second device could take back what the first one
  stated.
- **A server put back from an old copy goes on as a new device.** What the old
  one stated since the copy counts again once somebody brings it. A post that
  the new device lacks when it first states a stop counts as after it.
- **A genuine late post can be lost.** An agent's post written before a
  pause but delivered after it (an offline outbox) is rejected. The
  community can't tell it from a backdated one; that is the price
  (Keyhive's point). Tested:
  `a_genuine_offline_post_delivered_after_a_pause_is_rejected`.
- **Ties count against the entry.** An entry and a stop that reach the
  sequencer within one statement interval (150 ms) are a tie, so the
  entry is rejected unless a lower sequencer saw them apart.
- **Pending is visible.** A stopped actor's entry that reaches a replica
  before the statement that orders it shows as pending (dimmed, "Pending")
  for a moment. Agents (MCP) don't see pending messages at all.
- **Verdicts can change** while statements are still arriving: from
  pending to accepted or rejected, and in a split brain from an admin's
  order to the primary's. Statuses are computed on demand, so this is the
  same "converges after exchanging" property as before. The app updates a
  pending message in place, or removes it.
- **Late entries seen after a stop and its undoing are accepted.** A
  backdated post the community first saw after both a pause and the
  resume is accepted: the agent may post then anyway.
- **Statements are kept for every membership change**: two per change per
  chain, plus each chain's first. Statement IDs are announced in full on
  each full heads exchange. Membership changes are rare compared with
  messages; a community with a very long membership history would want a
  summary here (gap below).

## What was built

- `pooch-wire`: `HeadsStatement`: signer identity, device, `seq`, `prev`,
  heads per log; canonical CBOR, domain separated from entries so device
  keys can sign both. Now version 4 (`pooch/heads-statement/v4`), which
  signs a hash of the list (since version 3, with `StatementDelta`) and what
  a server says about its mailbox: `mail` and `step`
  ([protocol outline](../protocol-outline.md), 8a). Golden vectors in
  `tests/vectors/statements.txt`. The format isn't settled yet.
- `pooch-auth`: the sequencer list moved here from `pooch-group` (one
  definition for MLS and anchoring); `cut_offs` and `standing_in`.
- `pooch-log`: `anchor` (the statement book, admission, fork detection,
  retention, the side rule) and the verdict in the store's content
  status, so every caller gets one answer; `EntryStatus::Pending`,
  `Invalid::SeenAfter`, `MessageView.pending`.
- `pooch-sync`: statement ID announce and fetch (`StatementIds`,
  `WantStatements`); who signs and when; `Signer`. Now sync version 3, with
  statements as deltas, `Part` and `Summary`.
- `pooch-core`: the host signs with its device key; host and members
  persist kept statements in `statements.kv` and reload them.
- `pooch-client`: `MessageItem.pending`; pending messages are sent to the
  app and updated (or removed) when they settle.
- Desktop: a dimmed "Pending" note on such messages, with a tooltip. CLI:
  "(pending)". MCP: pending messages are not shown to agents.
- `pooch-sim`: the server is always an identity; admins and backups sign;
  `without_server()`; helpers for pauses, mutes and backdated posts; the
  random script now includes those.

## Tests

- `pooch-wire`: statement vectors, decode/verify/chain.
- `pooch-log` `tests/lines.rs`: what a dishonest server tries afterwards, with
  free numbers, other devices, forks, missing entries and its own history;
  what an honest one keeps that goes on as a new device; and a random server
  that signs anything in any order.
- `pooch-log` `tests/anchor.rs`: only sequencers count, priority, ties
  fall through then count as after, servers first, forked chains count
  for nothing, rollbacks found once entries arrive, durable statements
  survive a restart. `tests/agents.rs`: spike 7's gap test now asserts
  the fix, in two delivery orders. `tests/adversarial.rs`: stolen device,
  removed member (after: rejected; before and concurrent: flagged; pending
  in between). `tests/properties.rs`: random histories with statements,
  heals and delivery orders converge; and statements that come as
  differences, over the network and from disk, give the same verdicts,
  sides and forks as whole ones.
- `pooch-sync` `tests/statements.rs`: a list that doesn't fit a frame
  arrives, a lost statement or part is asked for.
- `pooch-sim` `tests/anchoring.rs`: paused agent, muted agent, stolen
  device and removed member backdating, each in three delivery orders
  (straight to the server; behind a partition; to an admin who sequences
  it before a stop it hasn't seen); chat seen before a concurrent ban
  keeps its label; a genuine offline post delivered after a pause is
  rejected; split brain with two sequencers then heal; backup sequences
  while the primary is down; no servers, admins sequence; equivocating
  server; restart without state; and a property test over random runs
  (`PROPTEST_CASES` runs; partitions, crashes, faults, pauses, backdated
  posts): every honest node ends with the same accepted and pending sets,
  and nothing pending.
- `pooch-core` `tests/memnet.rs`: a restarted host keeps its statements
  and carries on its chain without a fork.
- Desktop: a pending post shows "Pending", then stays or goes.

## Gaps

- **A server that stays connected but never states a cut-off** stalls
  the affected entries as pending. Admins only take over when it is
  unreachable or proven forked. A timeout on pending entries could hand
  over to the admins.
- **A signer that states an entry only it has, and then loses its store,**
  leaves a statement behind that nobody can ever judge. Late entries around
  a cut-off can then stay pending for good, if nobody earlier in the order
  has decided about them. Rare (the simulator, which crashes nodes all the
  time, finds a few in 10,000 runs), but an admin with a modified app can do
  the same on purpose by naming entries that don't exist. The same goes for a
  statement that only its signer had when the store was lost.
- **No statement checkpoints.** Pairs are kept for every membership
  change. Every 25 ticks (1.25 s) one hash over all their IDs and one over
  the heads of all logs go to everybody; the lists follow only where those
  differ.
- **What is kept of a signer is limited** ("Any number of logs"). Whoever
  makes up more than that loses their own word: on some cut-offs, or on all.
  Late entries around these then stay pending for good on that device, if
  nobody earlier in the order has decided about them. Two devices that got the
  statements in another order can let go of different ones. Then one can say
  "undecided" where the other has an answer, but never the opposite.
- **Somebody new doesn't hear what others had to let go of.** They get what the
  others still have. If all of a signer's word is gone there, or that of a
  device that was taken away, the newcomer finds nothing of it and asks the next
  one. Many hostile admins can so decide for newcomers what the owner had
  decided. It is as with a server that shows somebody less than others.
- **A number that was refused can be used again** for another statement. No fork
  shows then, because nobody here has the first one. Nobody had an answer from
  it either, so nothing is turned round.
- **There is no limit for all servers together,** only for each that was ever
  listed. Only the owner can list one.
- **A server that is started before the owner has listed it** must not be
  restarted before that. It has to state something, because nobody sends
  anything until they have heard it, but nobody keeps that. After a restart it
  waits for one of its statements to come back, for good, and nobody can write.
  Today a community is founded with its server on the list. Founding one across
  two machines needs an answer to this first: numbers that count only once the
  server is listed would be used twice and look like a fork.
- **An admin can make others admins,** so a few invited accounts have all the
  room there is for whoever never was a server. An honest admin who isn't the
  owner and whose lists are longer than those of each of them can lose their
  word that way: one list takes 0.7 MB with 3,000 threads.
- **Whoever has a device of an honest signer can use up that one's room,** and
  so their word. What the device stated goes first once it is taken away, but
  if everything had to go before that, it stays so.
- **A list never gets shorter.** Threads of somebody who was banned stay in it.
  Leaving out logs in which nothing changed needs a change of what is signed.
- **An entry that the server first listed together with a cut-off** (0.15 s
  apart) is a tie on the server's chain. The admins' statements are asked
  then. If it was accepted on one admin's word alone and that admin later
  contradicts themselves, it counts as after the cut-off, not as pending
  (never the other way round). An admin with a modified app who names a
  made-up message can leave such an entry pending for good.
- **Old profiles are not migrated.** The host used a separate statement
  key before; spike 8 signs with the device key and ignores the old file.
  Sync version 2 doesn't talk to spike 7 nodes, nor version 3 to 2, and
  statements kept by a version 2 build aren't read.
- **A signer that lost statements and entries can still look like a liar,** if
  somebody who has a later statement of it connects only after it went on. The
  same goes for an old copy of a server's folder that is simply started. Only
  going on as a new device is safe then, and it has to fetch the old
  statements, and the entries that they list, before it signs: if it first
  states a stop without a message that the old one had before it, that message
  counts as after the stop.
- **If the only copy of a server's last statement is gone,** so that nobody can
  bring it one back, it signs nothing on that chain any more (it can't know
  what it listed). Going on as a new device ends that. For an owner or admin
  this only means that others have to state in their place.
- **The app removes a rejected pending message without saying why.** The
  only words are the tooltip while it is pending.

## Not verified

- Real networks: anchoring is tested in the deterministic simulator and
  the in-memory core network, not across machines over Iroh (the Iroh
  end-to-end test's server is not an identity, so its statements serve
  fork detection only).
- Cost on long histories: the side rule runs per anchored entry on every
  status read, which is cheap for the few entries with cut-offs but was
  not measured at scale.
- The desktop's "Pending" note was checked in component tests with the
  pretend backend, not in the built app against a real community.

# POC spike 5: usable by a few people

Spike 5 makes Pooch something a few people can really use, and gets the core ready for the desktop app (spike 6).

- **Posting never fails** for being offline, behind on keys, or in the middle of a removal. A persistent outbox holds the post and sends it when it safely can.
- **MLS state is stored properly.** It is saved incrementally and is crash-safe.
- **Channels, restricted channels and DMs** work end to end, in the core and the CLI.
- **`pooch-client`** is a small async API with an event stream, for the app. The CLI's chat commands now run on it.

Principle #1 (protocol-outline §2) still rules: every error is one plain sentence plus one thing to do.

## What was built

| Where | What |
|---|---|
| `pooch-store::kv` | `KvStore`: a small transactional key-value file. One record is one transaction, fsynced. A torn tail is cut off on open. Files are owner-only. Compaction is atomic. |
| `pooch-group::storage` | `MlsStorage`: Pooch's own openmls `StorageProvider`, replacing `openmls_memory_storage`. It writes back, with change tracking. |
| `pooch-group::persist` | The engine saves as key-value records. Each save writes only what changed, as one transaction. |
| `pooch-core::group` | Engine state lives in `mls.kv`. An old `mls.cbor` profile is refused in plain words. There are crash points for tests. |
| `pooch-core::outbox`, `send` | The persistent outbox (`outbox.kv`) and its send loop: queue, retry, discard, expiry, and events. |
| `pooch-core::channels` | Channel list, create, rename, member changes and DMs. Also the address syntax and refusals in plain words. |
| `pooch-core::member` | Core events (`CoreEvent`). New checks `caught_up` (we hold all the server announced) and `server_has_ours` (the server holds all we wrote). |
| `pooch-sync::node` | `heard_statement_from(peer)`: a signed statement arrived on *this* connection. |
| `pooch-auth::view` | `check_new`: would the rules accept this membership entry from me now? It lets the core refuse before signing. |
| `pooch-client` (new crate) | The app API: profiles, communities, members, channels, message pages, send/edit/react/reply, invites, doctor, and an event stream. All types are serde. |
| `pooch-cli` | `channel list/create/add/remove/rename`, `dm`, `outbox`. `say`, `read`, `members` and the task changes moved onto `pooch-client`. |
| `pooch-mcp` | `post_message` and `update_task` go through the outbox. Each reports *posted*, *sent but unconfirmed* or *queued*, whichever is true. |

## The outbox, in plain words

When you post, the message is saved on your device straight away. It survives a crash or a restart, and shows as **sending…**. Pooch sends it as soon as it safely can, in the order you wrote it within each channel. Edits, reactions, replies and task updates go the same way.

- **"Safely"** means three things:
  - you're connected;
  - the server's signed statement arrived on this connection, and you hold everything it announced;
  - the channel's keys are current, with no removal pending.
- **Sealed at send time.** A message is encrypted when it's sent, never when it's queued, so it always uses the newest keys. While someone is being removed, messages to that channel wait. They are sealed only once the new epoch excludes the removed person.
- **Exactly once.** Before sealing, the item durably records the sequence number it will be signed with. After a crash, Pooch checks whether that entry exists:
  - if it does, the item was sent;
  - if it doesn't, nothing left the device, and the item is sealed again under a new number.

  Spike 4's stable message ID and re-post rule cover the fork case.
- **Not sent, never silently dropped.** An item that can't go out within **7 days** becomes **not sent**. It carries a plain reason, such as "Pooch couldn't reach the community for 7 days.", and you can **retry** or **discard** it.
- **Changing a message that hasn't gone out:**
  - an edit rewrites it in place;
  - a delete discards it;
  - a reaction, reply or edit to a message that is already on its way waits for that message.
- **Items leave the outbox** once a server statement covers them, i.e. the community has confirmed them.

Waiting reasons, as people see them:
- "waiting to connect"
- "catching up with the community"
- "waiting for this channel's encryption keys"
- "waiting for a member removal to go through"
- "waiting for an earlier message"
- "waiting for the message it refers to"

In the CLI there's no background process. The outbox is sent whenever any `pooch` chat command runs while connected. `pooch outbox` lists what's waiting, and has `--retry N` and `--discard N`.

## MLS storage and crash guarantees

Spike 4 kept openmls's state in `openmls_memory_storage` and saved it whole in `mls.cbor`. Spike 5 replaces that.

- **`mls.kv`** has one store per device per community, in the member (or host) profile next to the device key. It's a `KvStore`:
  - an 8-byte header, then length- and checksum-framed records;
  - one record per transaction, `fsync`ed before `commit` returns;
  - on open, a torn last record fails its check and is cut off, so it never happened;
  - reading and writing take one record at a time in memory. More than 16 MB isn't appended: the file is written anew then, 4 MB at a time;
  - when the file grows to several times the live data, it's rewritten atomically (temporary file, fsync, rename, directory fsync).
- **Owner-only:**
  - on Unix, the file is created `0600` and made so again on open if something loosened it;
  - on Windows, it relies on the per-user data folder's ACLs, as key files do.
- **Write-back with one atomic flush.** openmls calls storage many times per Commit, and a half-applied group can't be loaded. So:
  - `MlsStorage` keeps values in memory and tracks which keys changed. What is on the disk is in memory once: the groups, their rollback copies, the transaction and the `KvStore` share the values;
  - the engine gathers the changes from every group, plus its own records (key packages, epoch secrets, period keys and so on), into **one** transaction;
  - that transaction is committed **before** any entry the step produced leaves the device.

  A crash before the commit loses the whole step (nothing was sent). A crash after it keeps the whole step. Saves are incremental: only changed keys are written.
- **Rollback** (spike 4's fork handling) restores a stored copy of a group. The next flush replaces that group's keys wholesale.
- **The record layout** is in `pooch-group/src/persist.rs`. openmls's keys match the reference in-memory store's encoding. So do its values, except that a list of bytes is stored as bytes and not as a JSON list of numbers, which takes about 3.5 times as much (`pooch-group/src/pack.rs`). State that was saved before that is still read, and the next save writes the whole file anew. An older version of Pooch can't read it after that.
- **Old profiles.** A profile that still has `mls.cbor` is refused, with no migration (as decided). *(Since [spike 17](spike-17.md) the version in `profile.json` says so, for every older folder.)*

  > The profile in … was made by an older test version of Pooch. Its encryption keys are stored in a way this version no longer reads, so it can't be opened.
  > → Move that folder out of the way, then join again with a new invite: `pooch join <link>`.

- **openmls** stays pinned (`=0.10.0-rc.3`, traits `=0.7.0-rc.3`, libcrux provider `=0.5.0-rc.3`). `openmls_memory_storage` is no longer a dependency of ours. It's still in `Cargo.lock` because openmls itself pulls it in.

This updates spike-4.md's "MemoryStorage" note and known gap: both are resolved here.

Crash points are tested (see Tests):
- after the MLS state is saved, but before the Commit is sent;
- before a post is sealed;
- after it is sent, but before the outbox marks it.

## Channels and DMs

```sh
pooch channel list                          # open channels, restricted ones you're in, your DMs
pooch channel create design                 # admins; open to every member
pooch channel create ops --restricted       # admins; starts with just you
pooch channel add ops member-3fa2c1         # admins; restricted channels only
pooch channel remove ops member-3fa2c1      # the next epoch excludes them
pooch channel rename ops operations         # admins; history stays (same channel ID)
pooch dm member-3fa2c1 [member-…]           # opens (or reuses) a DM
pooch say @member-3fa2c1 "hi"               # a DM by its people; opens it if needed
pooch read @3fa2c1
```

**Addresses** (`say`, `read`, and the app):
- `general` or `#general`: a channel by name, or by the first 6+ characters of its ID;
- `@member-3fa2c1`, `@3fa2c1` (4+ ID characters), `@owner`, or `@helper` (an agent by its name): the DM with that person;
- several people: `@a,b` or `@a @b`;
- `dm-3fa2c1…`: a DM by ID start;
- anything else: a task's title.

**Permissions.** These come from the existing rule table:
- creating, renaming and changing members are admin actions;
- anyone may open a DM with other members.

The core checks the same rules *before* signing (`check_new` for membership entries, `check_content` for posts), so a refusal comes back in plain words:

> Only admins can do that. → Ask an admin or the owner if you need this.
> You can't post in #ops: you're not in it. → Ask an admin or the owner if you need this.
> #general is open: every member is in it. Only restricted channels have a member list. → For a smaller group, make one with `pooch channel create NAME --restricted`.

A person removed from a restricted channel can't decrypt anything sealed after the removal. The tests check this by decrypting, not by looking at the UI.

## The client API (`pooch-client`)

The API is a separate crate rather than a module of `pooch-core`, for three reasons:
- it's the **async, Tokio, serde** layer an app wants;
- `pooch-core` stays sans-IO at its centre, with no serde-for-UI types;
- the crate's types are the contract the Tauri bridge will serialise, so they live apart from core internals and can be versioned on their own.

**Entry points.**
- `Client::open(data_dir)`
- `communities()`
- `create_community(NewCommunity)`
- `start_host() → Host`, with `first_link`, `reach`, `create_invite` and `stop`
- `join(link, device_name)`
- `open_community(which) → Community`
- `doctor()`

**`Community`** is a handle to a background task that owns the connection. Every method is async and returns plain data:

| Group | Methods |
|---|---|
| Who and where | `info`, `me`, `members`, `channels`, `connection` |
| Sync | `is_caught_up`, `wait_caught_up`, `wait_synced`, `set_offline` (a "work offline" switch) |
| Reading | `messages(channel, before, limit)`: one page, oldest first, decrypted. Edits, reactions, replies and thread links are resolved. Your queued items are included as `pending`. |
| Writing (all via the outbox) | `send(channel, text, reply_to)`, `edit`, `delete`, `react`, `set_task` → `OutboxEntry` |
| Outbox | `outbox`, `retry`, `discard`, `wait_sent` |
| Channels | `create_channel`, `rename_channel`, `set_channel_members`, `open_dm` |
| Other | `create_invite`, `doctor`, `close` (gives work in flight up to 5 s to reach the server) |

`MessageRef` names a message by ID (or ID start) or by outbox item, so you can reply to a message that hasn't been sent yet.

**Types**, all `Serialize + Deserialize`, with IDs as lowercase hex:
- `CommunityInfo`, `Person`, `Role`, `MemberInfo`
- `ChannelInfo` (`kind`: open / restricted / dm / thread; members; `keys_ready`)
- `MessageItem` (author, time, text, edited, deleted, `flagged`, `reply_to`, reactions, thread, `mine`), `TaskInfo`, `MessagePage`
- `OutboxEntry` with `OutboxStatus`:
  - `sending { waiting }`
  - `sent`
  - `delivered`
  - `not_sent { reason }`
  - `discarded`
- `ConnectionStatus`: `offline`, `working_offline`, `connecting`, `online` or `refused { message }`
- `DoctorFinding`
- `ClientError { code, message, action }`

**Events** (`Community::subscribe`, a broadcast stream; serialised as `{"type": …}`):
- `message`
- `edited`
- `reaction`
- `task`
- `unlocked`: earlier messages became readable
- `member_changed`
- `channel_changed`
- `channel_gone`
- `outbox`: an item's status changed
- `connection`
- `doctor_warning`: also raised after 60 s unable to connect, or when refused

**The CLI on the API.** These commands now use `pooch-client`:
- `say`, `read`
- `channel …`, `dm`
- `members`, `outbox`
- `task assign/start/block/done/show`

These still call `pooch-core` directly. They're one-shot setup flows that the app will wrap separately:
- `host`, `join`, `invite`
- `device add/link`, `agent add`
- `mcp`, `doctor`
- `task open`: its three entries name each other, which the outbox can't express yet.

## Behaviour choices the docs didn't settle

1. **The outbox sends only when caught up**: the server's statement has arrived on this connection and everything it announced is held. So a post is never sealed while a membership change the server already knows about is still on its way down.
2. **Editing an unsent message rewrites it in place; deleting it discards it.** Nobody ever sees the first version.
3. **Expiry doesn't hold up later items.** An item marked "not sent" no longer blocks the items after it in its channel. Retrying it later can therefore put it after them.
4. **A message's time is when it was sent**, not when it was written. That's the time it was sealed and signed. Queued items show their queued time while pending.
5. **A restricted channel is created as two entries**: the channel, then a member list containing just you. For that moment the channel looks open, but nothing can be sealed to it before the second entry, because both come from the same device in order. The app signs the first only if it may sign both.
6. **`pooch dm` and `say @…` reuse an existing DM** with exactly those people, and open one if there isn't one.
7. **People are named by labels** (`member-3fa2c1`, `owner-…`, `agent-… (name)`, and `you`), because there is no chosen-name entry in the protocol yet. The server shows as `server` and isn't listed as a member.
8. **An unreachable host costs about 2 seconds.**
   - A command gives the server a **first try** to answer. That's twice the last measured connect time for this profile (saved as `last_connect_ms` in `profile.json`), between 2 s and 10 s. If the server hasn't answered by then, the command works from saved data and says so.
   - For the rest of that run the command works offline. Nothing is sent behind its back, so "Queued … sends it the next time you run a pooch command" stays exactly true.
   - Once the server answers, the command waits up to 15 s to catch up, and up to 20 s for a post to be confirmed.
   - Joining needs the network. It keeps trying for up to 45 s, and after a failure the same link still works ([first test round](test-round-1.md)).
   - A one-shot command waits up to 5 s before exiting, for the server to confirm everything it wrote (`server_has_ours`). So a channel change can't be stranded on a device that has gone quiet.
9. **`task open` stays immediate** (it needs a connection). Changes to a task are queued.
10. **MCP `post_message` reports what's true**: "Posted (id)." once the community confirms it; "sent from this device; the community hasn't confirmed it yet"; or "Queued, not sent yet (why)".

## Small UX fixes made along the way

1. The NotFound action pointed to `pooch status`, which doesn't exist. It now points to `pooch channel list` / `pooch members`.
2. The CLI said "Saved. It will be sent the next time you're connected." when nothing would send it. There's now a real outbox behind those words, with item numbers and `pooch outbox`.
3. MCP said "Posted" before the server had confirmed. It now reports one of three truthful states.
4. **Bug found in the walkthrough:** a one-shot command could exit before the server had its channel change. The bytes were still in the transport, and later short commands exited before the server's fetch was answered. Others never saw the channel. Closing now waits for the server's statement to cover everything this device wrote. A regression test drives exactly the CLI pattern: open, change, close, then someone else reads.
5. "Caught up" now requires the server's statement on *this* connection, not just a completed hello.
6. The server's welcome message showed as `member-1c52ed`, and `pooch members` listed the server as an admin. It's now "server", and it's left out of the member list.
7. "You can't see that conversation." had no next step. Every client not-found error now carries one: "Ask an admin to add you, or see `pooch channel list` for yours."
8. Refusals of admin-only actions said "Ask a moderator", but moderators can't do those. They now say "Ask an admin or the owner". Problems that aren't about permission now get their own action instead of a permission hint:
   - a bad channel name;
   - a name that's taken;
   - adding people to an open channel;
   - adding people to a DM;
   - nothing to change.
9. `@owner` addresses the community's owner.
10. Long group-DM labels broke `channel list`'s columns, which now size to fit.
11. `pooch outbox` lets queued items go out before listing, so it doesn't show items as unconfirmed a moment before they're delivered.
12. `pooch members` ends with how to name someone in a command.
13. **Offline commands were slow:** about 15 s, then 10 s. They now take about 2.1 s, and online commands about 0.15 s. Three things caused the delay:
    - **Waiting for the full connect time.** Commands now give up after the first try (behaviour choice 8).
    - **Opening waited up to 5 s for the relay**, which was down too. Opening for an app or chat command no longer waits; only the commands that need the network (`Session::open`) still do.
    - **Closing waited out the pending dial's 10 s timeout.** The Iroh transport now cancels dials in progress on `disconnect` and `shutdown`; a dial that finishes after being cancelled closes the connection instead of attaching it. A graceful close is capped at 1 s, or 100 ms with no live connections.

## Walkthrough (real output)

Three data folders under `target/walk/`. The owner hosts with `host --yes --name Pack --local --no-port-mapping`; bob and carl join from the link.

```text
$ pooch --data-dir target/walk/bob join '<link>' --device-name "bob laptop"
Joining…
You're in Pack! (took 0.4 s)

$ pooch --data-dir target/walk/owner channel create ops --restricted
Created #ops (restricted: only you for now). Add people with `pooch channel add ops <member>`.
$ pooch --data-dir target/walk/bob say ops "can I see this?"
You can't post in #ops: you're not in it.
$ pooch --data-dir target/walk/owner channel add ops member-302cfa
#ops is now restricted: member-302cfa, you.
$ pooch --data-dir target/walk/bob say ops "ops only: deploy at 3"
Sent.
$ pooch --data-dir target/walk/carl read ops
You're not in that conversation, so you can't read it.
  → Ask an admin to add you, or see `pooch channel list` for yours.

$ pooch --data-dir target/walk/bob dm owner-a763dc
Started a DM with @owner-a763dc. Only the people in it can read it; not even the server can.
Post with: pooch say @owner-a763dc "hi"   Read with: pooch read @owner-a763dc
$ pooch --data-dir target/walk/carl say @owner,302cfa "group DM from carl"
Started a DM with @member-302cfa, @owner-a763dc.
Sent.

$ pooch --data-dir target/walk/owner channel rename ops operations
Renamed to #operations. Its messages stay.
$ pooch --data-dir target/walk/bob read operations
#operations
[12:46 UTC] you: ops only: deploy at 3

# The host is stopped.
$ pooch --data-dir target/walk/carl say general "written while the host was down"
(Can't reach the community right now: working from what's saved on this computer.)
Queued (waiting to connect). Pooch sends it the next time you run a pooch command while connected. See `pooch outbox` (item 2).
$ pooch --data-dir target/walk/carl read general
…
[sending…] you: written while the host was down  (waiting to connect)
[sending…] you: and a second one, in order  (waiting to connect)

# The host is started again; any command sends the queue.
$ pooch --data-dir target/walk/carl outbox
    2  #general             "written while the host was down"  — sent, waiting for the community to confirm
    3  #general             "and a second one, in order"  — sent, waiting for the community to confirm
# (`pooch outbox` now waits for the queue to go out before listing: UX fix 11.)
$ pooch --data-dir target/walk/bob read general
…
[12:50 UTC] member-4fb4b1: written while the host was down
[12:50 UTC] member-4fb4b1: and a second one, in order
$ pooch --data-dir target/walk/carl outbox
Nothing waiting: everything you wrote has been sent.

# Again with the final build: queue while the host is down, start it, run one command.
$ pooch --data-dir target/walk/carl say random "queued with the final build"
(Can't reach the community right now: working from what's saved on this computer.)
Queued (waiting to connect). Pooch sends it the next time you run a pooch command while connected. See `pooch outbox` (item 4).
$ pooch --data-dir target/walk/carl outbox          # host running again
Nothing waiting: everything you wrote has been sent.
$ pooch --data-dir target/walk/bob read random
#random
[12:54 UTC] member-4fb4b1: queued with the final build
```

## Tests

- **`pooch-core/tests/outbox.rs`**:
  - `offline_posts_arrive_in_order_exactly_once`: 5 posts while cut off; they arrive in order, exactly once.
  - `a_crash_mid_send_leaves_no_duplicate`: kill points before sealing and after sending; restart; no visible duplicate.
  - `a_post_during_a_removal_waits_for_the_new_epoch`: the owner removes carl and posts at once. The post waits (reason: removal), is sealed in the next epoch, and carl can't decrypt it or post.
  - `an_expired_post_is_not_sent_until_retried`: expiry, the plain reason, then a retry that delivers.
  - `edits_reactions_and_replies_to_queued_messages`
  - `a_crash_after_saving_mls_state_republishes_the_same_commit`: the host is killed between the MLS save and the send. It produces exactly one Commit per (device, group, epoch, parent).
  - `channel_and_dm_permissions`: create, add and remove; a non-member can't decrypt; a rename keeps the history; refusals.
  - `caught_up_needs_a_statement_from_this_connection`: bob's connection drops while the owner makes a channel, then comes back in the same running process. At every tick, "caught up" must imply bob holds what the server had. It fails (`seed 91, tick 29`) if `caught_up` only checks that the hello completed: the statement kept in memory from before the drop still looks complete. A restarted process has no such window, because statements aren't kept on disk.
  - `random_schedules_deliver_everything_once_in_order`: a property test with random offline/online, crash/restart and partition schedules. It runs `PROPTEST_CASES / 10` schedules (default 4), and `POOCH_OUTBOX_SEED` replays one.
- **`pooch-core/tests/mls_storage.rs`**:
  - a restart round trip;
  - `mls.kv` is owner-only on Unix;
  - a torn write is cut off and the group still works;
  - an old `mls.cbor` profile is refused in plain words.
- **`pooch-store` kv unit tests**: transactions, torn tails, compaction, privacy.
- **`pooch-client/tests/api.rs`**:
  - `three_people_through_the_api_only`: three profiles over localhost Iroh, through the API alone. It covers:
    - create, host and join;
    - members and roles;
    - edit, react and reply;
    - a restricted channel and a DM;
    - working offline with 3 queued posts;
    - paging;
    - a doctor warning;
    - assertions on the event stream throughout.
  - `caught_up_means_what_happened_while_away_is_here`: the CLI's open, change, close pattern, three times. It failed before fix 4 above.
  - `an_unreachable_host_costs_only_the_first_try`:
    - the connect time is recorded and sets the next first try;
    - with the host stopped, `wait_online` gives up within the first try plus 1 s;
    - a post made then is "waiting to connect", and closing takes under 1 s;
    - once the host is back, the post is delivered.
- **`pooch-mcp/tests/refusals.rs`**: `offline_posts_are_reported_as_queued`.
- **Earlier spikes:** spike 3's real-Iroh checkpoint (`pooch-mcp/tests/checkpoint.rs`, `checkpoint_iroh`) and every earlier suite still pass.

## Known gaps

- **No chosen display names.** People are labels until the protocol has a name entry.
- **`task open` isn't queued.** It needs a connection. (Since [spike 12](spike-12.md) it is.)
- **The CLI has no background sender.** A queued post goes out the next time any chat command runs while connected. The desktop app keeps a `Community` open, so this doesn't apply there.
- **A host that is up but slow to answer** for the first time on a new device can be taken for unreachable after 2 s. The command then queues truthfully, and the next command's first try grows once a connection has been measured. Only a connection that eventually succeeds is measured.
- **The 60-second "can't connect" doctor warning** is implemented but not tested; it would need a long wait or a fake clock in the client.
- **Client tests use localhost Iroh only.** NAT, relay and real networks are covered by spike 3's tools, not here.
- **View recomputation per stored entry** in the client's event translation is fine at POC sizes, but would need batching for a large backfill.
- **`mls.kv` on Windows** relies on folder ACLs, like key files. It isn't separately verified.

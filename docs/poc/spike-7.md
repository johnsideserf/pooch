# POC spike 7: people and agents

Spike 7 closes the core gaps spike 6 found (see the table in [`spike-6.md`](spike-6.md#core-gaps-found)). Each feature goes end to end: the signed log and its resolver, `pooch-core`, `pooch-client`, the CLI, the MCP server and the desktop app.

- **Names.** Everyone chooses a name per community. Names aren't unique, so a badge goes with every name (it can be imitated on purpose, see Gaps), and lookalike names are flagged.
- **Presence.** Members see who's online, idle or offline, through the community's server, and can appear offline.
- **Channel topics.** Admins set and clear them.
- **Restricting a channel later.** An open channel can be limited to some people, and opened again. Its encryption group follows.
- **Agent controls.**
  - Agents ask before they act, and their owner approves or denies.
  - Owners pause their agents, and admins mute them.
  - The loop limit is enforced everywhere.
  - Trust tags reach the app.
- **Doctor findings** carry a structured action the app can phrase.

![Approval card, presence and badges, as they look today](../images/approval-dark.png)

## What was built

| Where | What |
|---|---|
| `pooch-wire` | Five new entry kinds. **Critical (even):** `agent_pause` (30), `agent_mute` (32). **Optional (odd):** `profile_set` (31), `approval_request` (71), `approval_response` (73). Golden vectors for each are in `tests/vectors/entries.txt`. |
| `pooch-auth` | `names`: the name rules, lookalike skeletons, key-derived badges (`badge`), safety numbers and topic rules. Resolver rules for `profile_set` (yours only; agents can't), topics (admins), pause (the agent's owner) and mute (admins). Profiles, pause and mute are last-writer-wins registers in `CommunityState`. A stopped agent's posts are rejected (`AgentPaused`, `AgentMuted`). |
| `pooch-log` | The **loop limit** as a validity rule. An agent's entry is invalid after `AGENT_LOOP_LIMIT` (5) agent entries in a row with no person's in between. The rule needs only authors, so the server, which can't read sealed bodies, rejects the same entries. The agent's own app counts the same way before it seals anything, a re-post after a split too: what is over the limit waits until a person has written. It leaves out other agents' full rows when it cites, so that one agent that never stops can't silence the rest. **Approvals.** Request and response rules: only agents ask, only listed approvers answer, the answer carries the same action hash, it is answered before expiry, and deny wins. `ChannelView.approvals`. |
| `pooch-core` | `people.rs`: names, private nicknames (`nicknames.json`), safety numbers, presence, appear offline, pause and mute. `approvals.rs`: `request_approval`, `answer_approval`, and `take_approval`, which recomputes the hash, checks it, and **consumes** the approval (`approvals_used.json`). `channels.rs`: `set_topic` and `set_restricted`. Presence goes over the control channel (`Presence`, `PresenceList`); the host keeps it in memory and relays it to authenticated current members only. |
| `pooch-client` | `Person.{key_name, badge, is_agent}`. `MemberInfo.{profile_name, avatar, nickname, lookalike, presence, paused, muted, can_pause, can_mute}`. `ChannelInfo.can_manage` and `MessageItem.trust` (how each of your agents treats a message). `MessagePage.approvals`. `Event::Presence` and `Event::Approval`. New `Community` calls: `set_profile`, `set_nickname`, `safety_number`, `presence`, `set_appear_offline`, `set_idle`, `set_topic`, `restrict_channel`, `open_channel`, `pause_agent`, `mute_agent`, `approvals`, `answer_approval`. `create_community` and `join` take your name. `DoctorFinding.action_kind`. |
| `pooch-doctor` | `ActionKind` on every finding with an action (`RunFix`, `SetClock`, `CheckHostOnline`, …). The CLI's sentences are unchanged. |
| `pooch-cli` | `pooch join --name`, `pooch host --your-name`, `profile --name/--avatar/--appear-offline`, `nickname`, `verify`, `approval list/approve/deny`, `channel topic/restrict/open`, `agent pause/resume/mute/unmute`. `pooch members` shows badges, presence, lookalike warnings, and paused or muted. |
| `pooch-mcp` | Tools `request_approval` and `get_approval` (`approved`, `denied`, `pending`, `not_sent`, `expired`, `used`). Every tool that writes refuses first, in plain words, when the agent is paused or muted (`agent.paused`, `agent.muted`). Reading still works. |
| Desktop (`apps/desktop`) | 12 new commands (42 in all). On first run, "your name" becomes your profile. Member list with presence, badges and lookalike flags. A card for each person: nickname, safety number, pause and mute. A profile editor with "appear offline". Topic editing in the top bar. Restrict and open in the channel dialog. Approval cards in the message list. Trust chips on messages. An idle timer. Doctor `action_kind` mapping. The self-test covers names and presence. |

## How each feature works

### Names (design-decisions "Names")

- **Choosing a name.** You choose a name per community with a signed `profile_set` (name, plus an optional avatar: an emoji or `hue:0`–`hue:9`). The latest one wins. An empty name goes back to your short ID (`member-3fa2c1`). The first-run "your name" in the app, `pooch host --your-name` and `pooch join --name` all set it. Spike 6's local name, shown only to you, is gone (`prefs.names` is no longer written).
- **Rules** (`pooch_auth::names`, all tested):
  - NFKC, then all white space becomes a single space, and the ends are trimmed.
  - 1–32 characters.
  - No control characters, invisible characters (zero-width, fillers, tags, variation selectors, soft hyphen) or bidi controls.
  - At most 2 combining marks in a row.
  - Not `you`, and nothing that looks like `member-xxxxxx`/`agent-xxxxxx`.
  - The resolver accepts only names already in that form, so every app shows the same characters.
- **Lookalikes.** A skeleton is NFKD with marks dropped, a confusables table, case folding, and separators removed. Two names with the same skeleton are both flagged, and each shows its short ID after it: "Ana (member-3fa2c1)".
- **Badge: always shown.** The badge is there all the time, also when no names clash. The confusables table covers the common attacks (Cyrillic and Greek lookalikes, `0/O`, `1/l/I`, `rn/m`, `vv/w`) but not all of Unicode's list. A badge shown only on detected clashes would vanish exactly when detection misses. A badge (a colour and an emoji from the identity key) next to every name costs one glyph and never depends on detection. It has only 320 values, though, so it catches casual lookalikes, not a determined one (see gaps).
- **Private nicknames.** Kept in `nicknames.json` on this device only, never signed or sent. A nickname replaces the shown name for you, and the person's card still says what they call themselves.
- **Safety numbers.** 60 digits from both identity keys, the same on both sides. They're shown on a person's card and by `pooch verify`. Comparing them is manual; nothing records that you did (until [spike 14](spike-14.md)).
- **Agents can't choose names.** An agent can't sign `profile_set` (`AgentProfile`). It is always shown as `agent-645e26 (helper)`, where `helper` is the name from its owner-signed certificate, with the Agent badge and "run by" its owner. A person can't take the `agent-` form, so an agent can't pass for a person and a person can't pass for an agent.
- **Mentions** use the short ID (`@member-3fa2c1`), not the chosen name. Short IDs are unique and have no spaces. The app shows the person's name in place of the token.

### Presence

- **Ephemeral.** Nothing is signed or logged. An authenticated connection says how it wants to appear (`Presence`: online, idle, or hidden). The host sends **authenticated current members** the list of who is online or idle (`PresenceList`) whenever it changes, and re-checks membership every 20 ticks, so someone removed drops out of the list and stops receiving it.
- **No leak to non-members.** A connection that hasn't authenticated, or whose member was removed, never gets the list, and nothing it sends counts.
- **Appear offline.** You're left out of the list entirely. Others can't tell "appearing offline" from "offline". It's remembered in `profile.json` and applies on the next connection too.
- **Idle.** The app marks you idle after 10 minutes without keyboard or mouse and online on the next input. `set_idle` applies to every open community.
- **Server restart.** Presence is in the host's memory only. After a restart everyone shows offline until their app reconnects and says how it appears (tested).

### Topics

`ChannelSet{topic}`, last writer wins, admins only (checked by the resolver, not just the app). At most 250 characters, one line, no hidden characters, trimmed; empty clears it. The app shows it in the top bar, and admins click it to edit (Enter saves, Esc cancels). The CLI shows and sets it with `pooch channel topic`.

### Restricting and opening a channel

- **Restrict** (`set_restricted(channel, Some(people))`, admins). The channel becomes restricted to you and the people you choose. Everyone else is removed from the channel's MLS group in the same step, so the next epoch excludes them. Nobody posts there until that commit is in, so they can't read anything new.
- **Honestly: old messages stay read.** People taken out keep whatever they could already decrypt; their devices still hold those epoch and period keys. Pooch can't take back what was delivered. The dialog says so before you save.
- **Open again** (`set_restricted(channel, None)`). Every member is added back. Whether they also get what was said while it was restricted follows the community's history setting: with history on, they're granted the period keys; with it off ("from join"), they come back like someone joining the channel now. They keep what they had, and get no key to anything sent while they were shut out, not even this week's. (A key opens a whole week of one epoch, so the server withholds any key that opens even one such post.) Under "last N days" they get those days, like anyone joining now.
- **Tested with decrypt checks.** In `pooch-core` and the client integration test, a removed member can't decrypt posts after the restriction but still reads earlier ones. After opening, they read new posts. With the default history setting they also read what was said while they were out. With "from join" (`opening_again_with_history_off_keeps_the_restricted_time_closed`), they don't: the restricted-time posts stay sealed for them, while those who stayed in still read everything.
- **Found by that test and fixed.** Under "from join", the server used to grant keys for everything sent after the person joined the *community*, and every re-added device also got the current week's key for the epoch before its add. Either one handed a re-added member the restricted-time posts. The server now leaves out any key that opens something they were shut out of (`pooch-group`, `shut_out_keys`).

### Agent controls (protocol-outline §11.4–§11.6)

- **Approvals.**
  1. The agent calls MCP `request_approval` with the exact action (JSON), a summary in plain words, minutes until expiry (1–1440, default 60) and whether admins may answer too.
  2. It posts a signed `approval_request`: the action's hash, the summary, the approvers (its owner; plus admins if asked) and `expires_at`.
  3. The owner sees a card with Approve and Deny. Everyone else in the channel sees the card without buttons. An `approval_response` cites the request and repeats the hash.
  4. The agent calls `get_approval` with the same action before running it. Its daemon recomputes the hash, finds the request, checks the outcome and the expiry, and **consumes** the approval.
  - **What is rejected.** A wrong approver, a hash mismatch, an answer after expiry, and a request from a person are all invalid entries for every resolver. A replayed approval returns `used`.
  - **An approval doesn't outlive whoever gave it** (added after spike 16). If their device was removed since, or they were removed or are no longer an approver, `get_approval` refuses with `approval.withdrawn`, and the agent has to ask again. While the agent is paused or muted it refuses too; the approval keeps.
  - **Deny wins** if both answers exist.
- **Pause** (`agent_pause`, the agent's owner only) and **mute** (`agent_mute`, admins).
  - **Signed and last-writer-wins.** Undo is the same entry with `on = false`.
  - **Enforced twice.** The agent's MCP server refuses to post while stopped, in plain words ("This agent's owner has paused it, so it can't post. It can still read; its owner can resume it."), and signs nothing. Every resolver also rejects a stopped agent's entries that cite the stop, or that are concurrent with it.
  - **What still works.** A stopped agent can still read, and can still look after its own devices.
- **Loop limit.** After 5 agent entries in a row in one channel with no person's in between, the next agent entry is invalid for every resolver. The MCP server refuses first, with the same number. A person speaking resets the count.
- **Trust tags in the client and app.** `MessageItem.trust` lists, for each of *your* agents in that channel, how it treats the message: your words, may instruct, may ask, or not trusted. The app shows them as small chips on other people's messages.

### Doctor findings

`pooch-doctor` findings now carry `action_kind`. The app phrases each kind itself: "Pooch can fix this for you" with a **Fix it** button, or a plain sentence without command syntax. The CLI keeps its sentences. Codes without a kind fall back to spike 6's code table.

## Behaviour choices the docs didn't settle

1. **The badge is always shown**, not only on detected clashes (reasons above).
2. **Lookalikes show their short ID** next to the name for everyone, and both names in a lookalike pair are flagged, not just the newer one. Deciding which is "the real Ana" would need a judgement the protocol can't make.
3. **Names are limited to 32 characters**, with at most 2 combining marks in a row. Topics are limited to 250 characters on one line.
4. **Reserved names**: `you`, and anything whose skeleton looks like `member-`/`owner-`/`agent-` plus 6 hex digits.
5. **Profiles are plaintext signed entries**, like other membership-log entries. That matches what the default-mode server already sees (threat-model §4.1: the full membership log). In blind mode (not built) they'd have to be encrypted; see gaps.
6. **Presence states** are online, idle and offline, with idle after 10 minutes. Members see each other through the server they're connected to. The CLI's one-shot commands show you online only while they run.
7. **You see yourself as offline while appearing offline**, so the app doesn't pretend otherwise.
8. **Approvals.** Expiry defaults to 60 minutes and is capped at a day. The answer's own timestamp is checked against `expires_at`, so a late answer is invalid everywhere; the daemon also checks its own clock. Admins answer only when the agent asked for them. If approvers disagree, deny wins, even when the approval came first. An approval that has already been used stays used.
9. **Replay protection lives in the agent's daemon** (`approvals_used.json`). The log says "approved"; the daemon says "already used". A second request for the same action needs a new approval.
10. **Pause versus mute.** Only the agent's owner can pause or resume it. Only admins can mute or unmute it, so an owner who isn't an admin can't lift a mute. An admin can't pause someone else's agent. Each switch is set and undone by the same kind of person.
11. **Trust chips** appear only for your own agents and only on others' messages. Your own messages are always "your words" to your agents, so showing that would be noise.
12. **Doctor actions.** New kinds `AskOwner` and `CloseOtherApp` exist in the client only, for the client's own findings (`connection.refused`, `store.locked`).

## What others can see

| | Who sees it |
|---|---|
| **Your chosen name and avatar** | Every member of that community, and the community's server (in the default mode it holds the membership log). Not other communities: names are per community. They are signed and kept in the log: an old name stays in history after you change it. |
| **Your badge and short ID** | The same people. Both come from your identity key, so you can't choose them, but somebody can make a new identity whose badge or short ID matches yours (see Gaps). |
| **Nicknames you give people** | Only you, on that device. Never signed or sent. |
| **Safety numbers** | Only the two of you, each computing it locally. Nothing records a comparison. (Since [spike 14](spike-14.md) your own device can, for you alone.) |
| **Presence** (online / idle / offline) | The community's server (which already saw your connection, threat-model §4.1) and every current member connected to it, while they're connected. Not non-members, not removed members, not other communities. "Appear offline" hides you from members, but not from the server, which still sees your connection. Nothing about presence is stored on disk or in the log. |
| **Topics** | The app shows a restricted channel's topic only to its people. But name, topic and members of every channel are readable in the membership log, which every member's device and the server hold. |
| **Approval requests and answers** | Everyone in that channel (it's a channel message): the summary, who may answer, and the outcome. Only approvers get buttons. The action itself is a hash; only the agent knows what it hashes. |
| **Pause and mute** | Every member and the server (membership-log entries). |

## Names and blind servers

Do **plaintext profile names** break the threat model? Threat-model §4.2 promises that display names stay encrypted from a **blind-mode** server. Blind mode isn't built, and the default-mode server already sees the membership log (§4.1). So nothing changes for any mode that exists. The gap is recorded below for when blind mode is built.

## Gaps

- **Blind mode needs encrypted profiles.** Today `profile_set` is plaintext, like the rest of the membership log. A blind-mode community will need profile names sealed to members (threat-model §4.2).
- **Badges are small: 320 values (10 colours × 32 emoji).** *([Spike 14](spike-14.md) changed this: 40,960 values, 16-digit IDs beside names that look alike, a longer table, and a remembered comparison. A badge can still be copied on purpose, in about 41,000 tries. What follows is how it was in spike 7.)*
  - **By chance.** Two members share a badge about once in 320 pairs. In a community of 25 people, some pair very likely does.
  - **On purpose.** An impersonator can make new identity keys until one has the victim's badge: about 320 tries, a second's work.
  - **What still protects.** The badge alone doesn't stop a determined lookalike. Three things do:
    1. **The lookalike flag**, which fires on the name's skeleton whatever the badge.
    2. **The short ID** shown after flagged names. It has 24 bits, which still takes about 16 million key generations to match.
    3. **The safety number** (60 digits), the real check.
  - **The hole.** An attacker who grinds a matching badge *and* uses a confusable missing from the table gets neither flag nor short ID.
  - **Possible fixes.** More badge bits (two emoji and a colour give about 10,000 values), the short ID shown more often, or names checked against the full UTS #39 list. Design-decisions "Names" says badges stop lookalikes; in this build they only make casual ones visible.
- **Confusables are partial.** The skeleton covers the common Cyrillic, Greek, digit and letter-pair lookalikes, not the whole Unicode confusables list (UTS #39). The always-on badge is the backstop. *(The table is longer since [spike 14](spike-14.md), and still not the whole list.)*
- **Names depend on the Unicode tables** of the `unicode-normalization` crate. A real protocol would pin a Unicode version.
- ~~**A stopped agent's entry that cites only heads from before the stop is accepted.**~~ Closed in spike 8 (docs/poc/spike-8.md): such an entry is rejected when the community's sequencers first saw it after the stop, and pending until that is known. `pooch-log/tests/agents.rs` now asserts the fix. The trade-off: a genuine post written before the stop but delivered after it is rejected too.
- **Budgets aren't built** (token and cost budgets on the owner's side, design-decisions §10). Neither are **server-side rate limits for agents**.
- **No activity indicator** ("working…", tokens used), **no provider label** in the client or app (still MCP only), and **no per-agent settings panel**.
- **Presence across backup relays.** Presence goes through the community's host. A member connected only through a member-run backup relay doesn't see presence or appear in it.
- **Presence is per connection, not signed.** A member who controls their own client can claim to be online or idle at will; presence is a hint, never proof.
- **Safety-number comparisons aren't recorded**, and there's no "verified" mark.
- **The approval's action is opaque to approvers.** They see the agent's summary and a hash, not the action itself. A lying summary is caught only if the approver checks elsewhere. Showing the action needs a structured action format, which isn't built.
- **Restricting can't unsend.** People taken out keep what they already read (stated above and in the dialog).
- **Old names stay in history.** Changing your name doesn't erase the earlier `profile_set` entries.
- **Community icon and colour** are still local only, as in spike 6.

## Tests

| Suite | What it covers |
|---|---|
| `pooch-auth` (unit) | Name normalisation, limits, invisible and bidi characters, combining-mark runs, reserved names, stored-name checks, skeletons and confusables, avatars, badges, and safety numbers (the same both ways). Topic rules are tested through the resolver in `pooch-log`. |
| `pooch-log/tests/agents.rs` | Profile rules (`BadName`, `AgentProfile`). Topic permissions and `TopicError`s. Pause and mute permissions (`NotAgentOwner`, `InsufficientRank`, `NotAnAgent`). Stopped posts: at the stop and concurrent are rejected, older heads were kept (the gap; since spike 8 they are rejected once anchored after the stop), resume works, and replicas agree in reverse delivery order. Loop limit with two agents and a branch at the limit, with a person resetting it. Approvals: request from a person, empty approvers, `NotApprover`, `ActionMismatch`, `Expired`, `BadTarget`, deny wins, replay is a no-op, `admin` lets an admin answer. |
| `pooch-core` (`spike7_tests`, in-memory network) | Names: last writer wins, normalised and checked. An agent can't pose as a human. Presence through the server to members only, with appear offline and a server restart. Topic permissions. Restrict and open with decrypt checks, with history on and with "from join". Approvals: wrong approver, hash mismatch, expiry, replay. Paused and muted agents can't post, even from a queued post. The loop limit for every resolver. |
| `pooch-mcp/tests/approvals.rs` | `request_approval`/`get_approval` round trip: not found, bad arguments, pending, a non-approver refused, approved, used, denied, expired (clock +120 s). A paused or muted agent's posts are refused in plain words with nothing signed or queued, while reading still works. |
| `pooch-client/tests/people_agents.rs` (real Iroh) | Everything above through the client API: names, badges, a Cyrillic lookalike, nicknames, safety numbers, presence (online, idle, appear offline, back, the agent online), topics (`auth.not_allowed` for non-admins), restrict and open with decrypt checks, trust tags, an approval from the agent to the owner's `Event::Approval` to approved to used, pause refusing the agent's post, and mute seen by another member. |
| `pooch-wire/tests/golden.rs` | Golden vectors for the five new kinds. |
| `pooch-desktop` | The 12 new commands over real Tauri IPC. The capability, `COMMANDS` and `build.rs` lists match. `--self-test` now also sets a name and checks it from the guest's side, and checks that presence arrives. |
| vitest | Approval-card placement, name splitting (lookalike and agent tags), trust words, mention tokens by short ID, doctor `action_kind` wording. Component tests: presence groups and lookalike flags, your card and theirs (nickname, safety number, appear offline), the profile editor (including a refused bidi name), topic editing (admins only), restrict and open, approval cards (with and without buttons), pause and mute. |
| Playwright | First-run name as your profile, presence (come and go, idle, appear offline), lookalikes and a nickname, topic editing, restrict and open, approving an agent request, pausing an agent from a right-click. Screenshots in both themes. |

## Not verified

- **The real window** was again not opened (a headless machine with no display). The Rust side runs for real in `--self-test` and the client tests. The UI runs in Chromium against the pretend backend.
- **The pretend backend** imitates the Rust rules for names and lookalikes in a simplified way (a few Cyrillic letters). The real rules are tested in Rust.
- **Windows and macOS.** Everything ran on Linux only.
- **The README's CLI walkthrough** wasn't run by hand for the new commands. The same paths are covered by the client integration test and the CLI's own tests.
- **A screen reader** wasn't tried on the new cards and dialogs. They have labels, roles and focus handling, checked only by the component and e2e tests.

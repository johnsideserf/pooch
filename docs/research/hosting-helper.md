# Keeping a Pooch community alive when its host is gone

Written on 28 Dec 2026 from reading the code; none was run. File and line numbers are from that day. **[V]** read in the code, **[I]** follows from it but untested, E1-E5: experiments below.

## Recommendation

One host that holds keys, plus a **helper**: a relay that also stores the encrypted community and passes messages on.

- The helper carries messages straight away, without a takeover.
- After 24 hours, or when the owner or an admin taps "Take over now", it stands in: it orders key changes and lets invited people in. It still can't read.
- Only a person can make a machine the full host.
- No voting and no Raft.

This started from the idea of a blind copy, a long delay and a button. What changes: messages don't wait, taking over doesn't open content, and the helper can't be an ordinary backup server in today's code.

## 1. What only the host does today

- Members dial one stored server and ignore everyone else (member.rs:1234-1239, 1396). [V]
- It admits people, keeps the invites on its own disk, and gives newcomers old keys (host.rs:733-906; record.rs:5-11; group.rs:53-62). [V]
- It stores all files, disconnects removed people, shows who is online, and runs the relay in the same process (net.rs:687). [V]
- It comes first in ordering key changes and signing statements. Owner and admin devices are next in line (sequencers.rs:40-64). [V]
- It is a full **admin** (entries.rs:193-203). A seized host can ban, promote and add people; threat model 4.1 ("can't forge an admin action") understates this. [V]

It can read every channel, the member list and IP addresses, and has the keys to open channel files. It has no DM keys.

A plain relay sees IP addresses, connection IDs, timing and volume. (On that day ours also served strangers. It has access rules now: [threat model 4.9](../threat-model.md).)

## 2. When the host is gone today

- Reading and local search work. Posts wait, and after 7 days become "not sent" (outbox.rs:73), before the planned 14-day will would run. [V]
- Members never sync with each other. The sync code can, and the simulator tests it, but the app never turns it on (config.rs:136-147). [V]
- No joins or file transfers.
- Saved addresses change only on a rejoin (member.rs:671-679). If a home host's internet address changes, members probably lose it. [I]

## 3. Can a helper hold a copy it can't read?

Yes, for content. **Every member's device already holds one**: sync sends all logs to every member, including restricted channels and DMs they can't open (node.rs:852, 1173-1230). [V]

- **Encrypted:** message text, edits, reactions, file names and contents.
- **Clear:** community, people's and channel names, topics, roles, bans, agents, who is in which DM, who posted where and when, reply structure, sizes.
- **Feeding and checking:** ordinary sync. Signatures and permissions need no keys. Key changes get structural checks only, as for DMs today (engine.rs:948-975).

A member running the helper learns little new: IP addresses, online times, file traffic. A rented box's provider could see all the clear items.

**Trap:** a listed server must be a member, and every member joins the encryption groups of all open channels; listed servers join restricted ones too (rules.rs:522; roster.rs:75-81). The helper needs its own entry type. [V]

## 4. What a takeover needs

- **Ordering:** no keys needed, as with DMs.
- **Keys for newcomers:** any member device in a channel can add someone (roster.rs:114-135). A channel with nobody online waits.
- **Old messages for newcomers:** only hosts hand out old keys. Members' apps must learn to, and the history setting must move from the host's disk into the log.
- **Invites:** must become signed entries holding a public key. Then links survive the host, and a helper can't invent a guest. Links also need the helper's address; the format has an unused `backups` field.
- **Files:** copied in advance, still encrypted.
- **Moderation:** admins' bans work through the helper. A *moderator's* ban blocks sending in the affected channels until a host, helper or admin orders the key change, because moderators can't. [I]
- **Agents:** need the new address too. One running on the dead host stays down.

## 5. Two hosts at once

Messages and bans merge. The danger is key changes.

- If both order the same step, the higher-listed server wins, the others roll back, and senders re-post automatically. Tested in the simulator (mls.rs:260).
- Rollback copies last **72 hours** (engine.rs:62, 1448-1451). After that, a losing device drops the group. Ordinary members can probably rejoin from their first welcome. The old host created the groups and has no welcome, so it probably gets **stuck**. [I, E1]
- A host returning after a week makes and orders a fresh key change at startup, before hearing from anyone (engine.rs:1073-1098; host.rs:1200-1203). If still listed first, it beats the stand-in. [I]
- Taking the old host off the list invalidates its past orders, because all history is judged by today's list (engine.rs:416; chain.rs:229). Messages stop. [I, E2]

**Fix:** a signed handover with a turn number and each channel's last agreed key change. The newer turn wins; older turns can't add after that point. A returning host becomes the copy until someone taps "Host here again".

**Spike 8 statements:** the old host's view still outranks the helper's, so a removed person's late message can appear or vanish after healing.

**Banned people:** a ban beats a simultaneous add, so they don't come back. Where the ban hasn't arrived, they can still read.

### Do members' apps need consensus?

- **(a) Is the host gone?** No. A vote can't prove absence, but presence can be proved: a member's app that reaches the host brings the helper a fresh answer signed by the host, which stops the clock. Fake accounts can't forge it.
- **(b) Who takes over?** No. The owner's signed nomination decides in advance.
- **(c) Ordering with no host?** No. Once devices have synced, the rules give one answer: highest-ranked sequencer, then lowest ID. [RFC 9750](https://www.rfc-editor.org/rfc/rfc9750.txt) §5.2.2 describes this approach.
- **Messages** need none.

Why quorums fail here:

- With 2 people a majority is both. With 3, two asleep, nothing happens. In an even split both halves stop, so nobody can be removed.
- The accepted "host missing" quorum is capped at 5, so five invited sock puppets meet it. Agents can be excluded and devices counted as one person, but an AI with a human account still votes.
- If membership is disputed, so is the voter list.

[Signal](https://signal.org/blog/signal-private-group-system/) calls Paxos and Raft impractical across phones that come and go. A [Matrix design](https://github.com/element-hq/matrix-rust-sdk-tachyon/blob/matthew/tachyon/docs/boson/DESIGN.md) uses a server that orders key changes and can't read, much like this helper.

**Verdict:** Raft or BFT isn't worth it. Authority runs: owner; an admin, choosing only the nominated helper; nomination plus 24 hours without a witness; the owner's recovery code. With none of these, members start a new community.

### Is 24 hours right?

As one number, no.

- Messages: no wait.
- An admin's ban: seconds, by existing rules.
- Automatic stand-in: 24 hours is reasonable. It outlasts a night, stays inside the 72 hours, and the stand-in is blind and reversible.
- Keys, ownership: never by timer.

A lying clock can start a stand-in early, so a time limit alone is unsafe.

## 6. Attacks

- **Malicious helper:** can delay, hide, delete its copy, map who talks when, or stand in too early. It can't read or, after build step 3, invent guests. The owner's tap reverses a takeover.
- **Malicious or seized host:** reads all channels. A narrower role would stop it promoting or banning.
- **Helper plus removed member:** it can hide the ban from some members, who go on using keys the removed person has.
- **Blocking the host to force a takeover:** gains no content.
- **Stolen admin device:** it can't change the server list; only the owner can. Nominating a helper should be the owner's too.
- **Owner lost for good:** nobody can be given the owner role (rules.rs:361-366). Only the recovery code helps.

## 7. What people see

- **Owner:** "Add a helper" shows one command and a code to paste. Later: "Take over now", "Host here again", "Move to this machine".
- **Whoever runs the helper:** "You store this community. You can't read its messages."
- **Members, at first:** "The host is away. Messages still arrive."
- **Members, stand-in:** "Sam's server is standing in. New people may wait until a member is online."
- **Nobody nominated:** posts wait as today. The owner's app suggests a helper once.

**One technical person:** home computer as host, a cheap rented box as helper. The box has no keys and also helps homes that can't be reached from outside. Today a relay is used only if opening the router fails (reach.rs:183-210); it should always be listed.

The host's relay dies with it, so members' desktops alone usually can't find each other. [I, E4]

## 8. Designs compared

- **A. Notes: readable backups, instant.** Joining works at any hour. Every backup can leak everything, and instant switching causes needless splits. Effort: large.
- **B. Blind helper, delayed takeover.** Good privacy. But chat waits a day. Effort: large.
- **C. Members' apps carry messages, manual takeover.** No extra machine or wire change for messages. Members see each other's IP addresses and must be online together. Effort: medium.
- **D. Host blind too.** Best privacy, easy moving. Each join needs someone online, unless newcomers add themselves through MLS "external commits" (RFC 9420 §12.4.3.2), which Pooch refuses today (engine.rs:689-715). Effort: large.
- **E. Recommended: B's helper, C's instant carrying, a host that keeps keys.** New entry types for helper, invite, handover and addresses, and a narrow server role. All apps must update. Effort: large, in useful steps.

### Costs of E

- Messages sent while the host is away may use keys of someone the host just removed, if that news died with it.
- What reached only the host in its last seconds may be missing. Authors' devices resend messages; joins and files may be lost.
- It replaces decisions already made: readable backups, instant failover, a vote.

## Build order

1. **Addresses:** signed, updatable list of host and relays; relays serve members only. Fixes changing home addresses.
2. **Helper copy:** encrypted logs and files, used by apps directly. Chat survives the host.
3. **Signed invites, narrow server role:** members' apps hand keys to newcomers. Limits a seized host.
4. **Safe handover:** turn numbers, "Take over now", "Move to a server".
5. **Automatic stand-in** with witnesses.
6. **Optional blind host.**

## Experiments first

- **E1. Long split:** simulator, 5 days apart, then the old host returns. If every device recovers, step 4 shrinks. If any gets stuck, repair comes before step 2.
- **E2. Replace the server** in the list. If chat continues, this reading is wrong and moving is easier.
- **E3. Blind join:** the helper orders, one member is online, a newcomer joins and reads history. If that fails, choose A, on the owner's machines only.
- **E4. Real networks:** two homes and a rented box, host off, address changed. If homes connect without the box, C becomes the free default.
- **E5. External commits** with our post-quantum keys. If they work, consider D as the default.

## Three questions

**Decided on 28 Dec 2026: yes to all three.**

1. **Should the helper stay unable to read, even while standing in?** Recommended: yes. Catch: newcomers may wait until a member's app is online.
2. **Should it stand in by itself after 24 hours, with only a person able to make it the real host?** Recommended: yes. Catch: a host switched off for a weekend returns as the copy until you tap "Host here again".
3. **Should we drop the host vote from the plan?** Recommended: yes. Catch: if the owner and recovery code are lost and there is no admin or helper, members must start a new community.

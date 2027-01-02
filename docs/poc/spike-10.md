# POC spike 10: keeping a community in order

Status: proof of concept. Not a product, not audited, not stable.

Owners, admins and moderators can delete other people's messages, remove
people, ban and unban them, and change roles. There is a log of who did
what. This page covers the rules, the core, the client API and the command
line.

## In plain words

- **Remove** takes someone out. They can come back with an invite made
  after the removal, as the same person and an ordinary member.
- **Ban** takes someone out and keeps that identity out, whatever invite
  they have, until somebody lifts the ban. Someone who is out already can
  be banned too.
- **Unban** lifts the ban and nothing else. The person needs a new invite.
- Every one of these is a signed entry in the membership log. The server
  and every member's app check it by the same rules, so a modified app can
  sign what it likes and nobody counts it.
- **A ban stops an identity. It can't stop a human being.** Someone
  determined can come back as a new person if anybody gives them a new
  link, or if an open link was left on.

## Who may do what

| Action | Who | About whom |
|---|---|---|
| Remove, ban | moderators and up | members up to their own rank; never the owner or themselves |
| Ban someone who is out | moderators and up | anyone the community has seen who isn't banned yet |
| Unban | moderators and up | anyone who is banned |
| Change a role | admins and up | members up to their own rank, to a role up to their own; never the owner |
| Delete others' messages | moderators and up | in channels and their threads; never in a DM |
| Turn off invite links | moderators and up | all open links at once |
| Settle a mutual ban | the owner | the people it is about |

- An agent has no rank, whoever runs it. It can do none of this, has no
  tool for it over MCP, and can't be made a moderator.
- Someone who is out has no rank left, so any moderator may ban a former
  admin.
- A second ban is refused ("already banned"). So is removing someone who
  is out: there is nothing to do.
- Nobody can ban an identity the community has never seen. An identity
  that is in the log but was never let in can be banned.
- Ownership can't be handed over yet.

## The new entry

`member_remove = [target]`, kind 34, in the membership log. It is critical:
an app that doesn't know it stops instead of carrying on with someone who
was removed. It has no reason field, and Pooch leaves the one in `ban`
empty: a reason would be an accusation in a permanent log on everyone's
device.

Rekeying (spike 4), anchoring (spike 8) and file access (spike 9) treat a
removal exactly like a ban. Banning someone who is out rekeys nothing,
because they hold no current key.

## When two things happen at once

"At once" means that neither person had seen the other's entry. Clocks
play no part.

| At the same time | Result |
|---|---|
| Remove and ban | Banned, whatever the ranks |
| Ban (or remove) and being let back in | Banned (or out), whatever the ranks |
| Ban of someone who is out and being let back in | Banned, whatever the ranks |
| Ban or remove, and a role change by a **higher** rank | The role change; the ban or removal doesn't count |
| Ban or remove, and a role change by the same or a lower rank | Banned, or out |
| Two different roles, same rank | The lower role |
| Unban by a higher rank, and another ban | The unban |
| Unban, and being let back in or getting a role after that | They stay in, whatever the ranks |
| Two bans of the same person | Banned |
| Someone is put out, and acts as a moderator meanwhile | What they did doesn't count, unless they had the higher rank |
| Two people of the same rank put each other out | Both stay as ordinary members until the owner decides |

The first three rows are exceptions to "the higher rank wins". What the
server signs to let somebody back in takes as much to void as an admin's word.
If rank decided, anyone with a working link could undo a moderator's ban by
using it at the right moment. So letting somebody in voids nothing at all, and
lifting a ban voids only bans and removals
([protocol outline](../protocol-outline.md), §5.4, rule 13).

Two people may lift the same ban. Whoever came back after the first stays in,
with the role they got since, also if the second is the owner's word.

One consequence of the fourth row: someone removed, let back in **and**
promoted by the owner stays, even if a moderator who hadn't heard of it
banned them meanwhile. The moderator can ban them again.

### Bans that wait for the owner

Mutual removals work like the mutual bans of spike 1. The owner gets one
sentence ("Ana and Ben banned each other while disconnected. Both are
ordinary members until you decide.") and decides about each person. Until
then only the owner may do anything about them.

- The first of the two to reconnect would get the other one shut out
  before their side was heard. So an app that is told "you're out" may
  answer once with its own unconfirmed entries (`Appeal`). The server tries
  them on a copy, and keeps them only if the person is then a member again.
- A held ban of someone who was out when it was written doesn't let them
  in. Without that, the rule "both stay as ordinary members" would have
  made them a member at that point in the log.

### Tying knots

Someone being banned can sign entries that depend on each other and on
their own ban, as if they hadn't heard of it. The resolver of spike 1 saw a
circle with no fair answer and threw out everything in it, **the ban
included**. Any admin could void the owner's ban that way. It also happened
by accident: two admins who banned the same two people in opposite order,
both offline, ended up with no ban at all.

Two changes in the resolver:

- An entry no longer waits for one whose author can't have had the rank to
  overrule it. That settles the accident.
- In a circle, the entries of the lowest rank fall, and the rest is looked
  at again. The highest rank an author can have had is read from the role
  changes in the entry's past, so nobody can claim one.

**Among equals the owner decides.** Ann bans Bob. Bob, with a
modified app, signs something else and on top of it a ban of Ann, as if he
hadn't heard. Both bans used to fall, nobody was asked, and Bob was an admin
again. Now the bans wait for the owner like any mutual ban, both are ordinary
members until then, and the owner sees the same question as always. How:

- An entry waits only for entries before it that can matter to it: those
  about its author, about whom or what it is about. Bob's ban of Ann doesn't
  depend on the channel he made before it, so there is no circle.
- A role change that can't have lowered anybody's rank attacks nobody.
- If a circle is left, only entries of the lowest rank in it can fall. The
  first of these that applies is settled, and the rest is looked at again:
  1. what may be overruled by a higher rank falls;
  2. going by who puts whom out, from the top: what the people signed who
     are put out falls. Of two who put each other out both are on top, and
     what they do to each other stays, so it ends as a plain mutual ban;
  3. what can't be judged yet falls, and if there is nothing of that, all.
- The owner is asked once about each person by each person, however often it
  was signed.

Bob can still pull Ann down with him until the owner decides, as with any
mutual ban. He can't get anybody held who did nothing to him, nor somebody of
a higher rank.

## Invites after a removal

- The server notes what it knew of the membership log when it made each
  invite. An identity whose latest removal or ban isn't part of that is
  refused: "You were removed from this community after this invite link was
  made". Invites from before this spike count as older than any removal.
- Having used a link before is no pass once you're out.
- Coming back (`Rejoin`) is signed by a device of that identity. A plain
  `Join` is refused for any identity the community has seen: everything in
  it except the invite proof is public to members, so anyone with a link
  could have joined as somebody else.
- "Also turn off open invite links" is on by default for a ban and off for
  a removal. It goes to the server over the control channel, which checks
  the rank again. Offline, it waits and is sent on the next connection,
  also after a restart.
- An agent can't come back, or join, while the person who runs it is out.

## Deleting messages

- One rule (`CommunityStore::may_delete`) is used by sending, the entry
  store, the reader's view and the server's file index: your own message
  anywhere, or as a moderator and up anyone's in a channel or its threads.
- **In a DM nobody can delete anyone else's message**, whatever their role.
  Up to spike 9 a moderator's deletion counted there.
- Readers see "removed by a moderator" when somebody other than the author
  did it. If both did, the first in the log's order counts.

### Ban with clean-up

- A ban can also delete the person's messages from the last hour, 24 hours
  or 7 days, or all of them. The default is none.
- The banning moderator's own app does it: one ordinary signed deletion per
  message, newest first, so the files go too.
- It signs at most 8 per tick (50 ms), never has more than 64 that the
  server hasn't confirmed, and waits while anything the moderator wrote is
  still to be sent.
- Only the wish is saved (who, and from when on). What is left to do is
  read from the messages, so after a restart it carries on and deletes
  nothing twice.
- It never touches DMs, or restricted channels the moderator isn't in.
- It stops if the ban is lifted or has to wait for the owner.
- "The last hour" goes by the time each message claims. Someone who set
  their clock back escapes a window, but not "all of them".

## The community's own server

The app refuses to remove or ban the server's own identity, or to give it a
role, in plain words. The owner's app does too, and doesn't offer to undo that
the server was added when the community was founded.

**A server is an ordinary member on the owner's server list, without a rank**
(since 1 January 2027; before, it was an admin). Being on the list lets it
sign `member_add`, and nothing else that needs a rank.

**Whether it is in, and as what, is the owner's to say, by the rules:** a ban,
removal, unban, return or role of a server from anybody else counts for
nothing, on every device, whatever date it has, unless the list had seen it
already
([protocol outline](../protocol-outline.md), §5.4, rules 11 and 12). The
server lets everybody in. So whoever could make something about it count, or
fall again later, could put out everybody who joined since. An honest server
doesn't take such an entry in the first place.

The owner's own ban or removal of the server must have seen all that the
server did, but for the last 10 s. That is for a stolen device of
the owner's: it could sign one as if from long ago, and letting the server
back in wouldn't bring back who joined since. ("A ban of the server" in the
protocol outline, §4.3.) Only the server's door asks for this. The rules
don't, because a server that was taken over must stay removable.

That is the owner's to do, and an admin can't do it for them while the server
is on the list. No app has a
command for it yet. Such a server doesn't have to keep to what an honest one
does at its door, and can hold back the owner's entry too, because apps get
everything through it.

## Agents

A removed or banned person's agents stop with them: the server ends their
sessions, they get no new keys, and what they post counts nowhere. Members
lists show them as stopped. They stay in the log as members, so they start
again if their owner comes back. An agent can also be removed or banned by
itself.

## The moderation log

`pooch moderation log` lists who removed, banned, unbanned, muted, changed
the role of, or deleted messages of whom, and when. Deletions by one
moderator of one person's messages in one channel within ten minutes make
one line.

- **It is a view for moderators. It is not a secret.** It is made from the
  membership log and the channels, which every member's device holds. A
  modified app can show it to anyone.
- Only what counted is listed. A forged ban isn't.
- Times are the actors' own clocks.
- It shows deletions only from channels the reader can read.

## What a removed or banned person can still do

- Read everything that is already on their devices, and keep files they
  downloaded. That can't be taken back.
- See nothing new: the groups are rekeyed, the server ends the session at
  once, refuses files, and sends no presence.
- Post nothing. Messages they wrote before the removal but that nobody had
  seen by then are refused too (spike 8).
- Their app says "You've been removed from this community" (or banned),
  stops connecting and stays readable. "Check again" asks once.
- A modified app can keep knocking. It gets the same answer every time.
- Go on in DMs with nobody: DMs run through the community.
- Come back as a new identity, if somebody gives them a link.
- A friend who is still a member can pass on what is said. Nothing prevents
  that.

## Command line

- `pooch member remove <who> [--links-off]`
- `pooch member ban <who> [--delete hour|day|week|all] [--keep-links]`:
  also for someone who was removed, by name or by the ID in
  `member-3fa2c1`. When a member and a former member share a name, the
  name means the member.
- `pooch member unban <who>`, `pooch member banned`
- `pooch member role <who> member|moderator|admin`
- `pooch member links-off`, `pooch member review [<who> uphold|dismiss]`
- `pooch message delete <channel> <id>`, with IDs from `pooch read --ids`
- `pooch moderation log`

Removing, banning and deleting name the person with their badge and key
name and ask first. Without a terminal they need `--yes`.

## What was built

- `pooch-wire`: `member_remove`, with a golden vector; cycles broken by
  rank in `label`.
- `pooch-auth`: the rules, the merge exceptions, removals that wait for the
  owner, the membership half of the moderation log.
- `pooch-log`: `may_delete`, who deleted a message.
- `pooch-invite`: what the server knew when it made an invite.
- `pooch-core`: `moderation`, `cleanup`, and in `control` the messages
  `RevokeInvites`, `InvitesRevoked`, `Rejoin` and `Appeal`.
- `pooch-client` `moderation`, and the commands above.

Found and fixed on the way:

- The knots above (spike 1's resolver).
- Anyone with an open link and somebody's public entries could join as that
  person (spike 3).
- Devices judged an MLS Commit by everything they held, so two of them
  could disagree about it for good. They now judge it by what its author
  had seen (spike 4).
- Someone who came back could be given the keys to what was said while they
  were out.
- A device whose store was lost before its key package reached anyone could
  never be added to a group.
- A removed device joined and left the group again at every step, and saved
  that to disk each time.
- Sync could stall when both sides had news and a long history in common
  (spike 2).

## Tests

- `pooch-auth` `tests/moderation.rs`: every action by every rank on every
  rank, yourself and the owner included; the merge table; bans of people
  who are out, against a return in both delivery orders; knots.
  `quarrels.rs`: circles among equals, by hand and at random, also with
  friends of the same rank. `props.rs`:
  random histories in random orders give the same result, nobody put out is
  a member, and nothing undoes what the owner did.
- `pooch-log` `tests/moderation.rs`: who may delete in channels, DMs and
  threads.
- `pooch-core` `moderation_tests.rs`, with real profiles and modified apps:
  what stops after a removal and a ban, invites, links, forged entries,
  agents, the server, mutual removals and appeals, clean-up windows, an
  interrupted clean-up, and 5,000 messages while others chat.
- `pooch-sim` `tests/moderation.rs`: random moderation with partitions,
  crashes, lost frames and real MLS (`PROPTEST_CASES`), and two seeds that
  once failed.
- `pooch-client` and `pooch-cli` over real Iroh on localhost. `pooch-mcp`:
  the exact list of an agent's tools.

## Trade-offs

- **"More restrictive wins" can be wrong.** A moderator who missed that
  somebody was forgiven and let back in puts them out again. That is
  visible in the log and takes one unban and one invite to undo.
- **A ban by name covers one identity.** Pooch doesn't link identities or
  look at IP addresses.
- **Clean-up needs the moderator's app to be open and online.** The server
  can't sign for them.
- **Turning off links hits everyone's.** People who were sent a link and
  haven't used it need a new one.

## Gaps

- **An admin can undo what another admin did.** Bob, an admin up to no good,
  signs a ban of Ann as if it were old. Then what Ann did since never counted:
  her channels, the roles she gave, whom she banned, and whose ban she lifted,
  so that they are out again. Bob stays an admin until somebody bans him.
  That is strong removal (spike 1), not a circle, and a test shows it. If
  somebody of his rank has banned him already, it gets him nothing. Who joined
  by an invite stays, because the server let them in.
  **The owner can undo it:** a demotion of Bob on the same parents as his ban
  is a higher rank's word from the same moment, so the ban falls and what Ann
  did counts again. The rules and the server's door allow that (tested). No
  app offers it yet.
- **With the server that no longer works** (since 1 January 2027): an admin's
  ban of it counts for nothing, in the rules, so also at a hostile server or
  one that is getting its lost history back. What is left is a ban signed by a
  device of the owner's as if from long ago, which only an honest server's door
  refuses.
- **Somebody with a stolen device of the owner's can put the server out**, with
  a modified app. Nobody can join then, and messages stop, until the owner
  lets it back in. The rules and the server allow that, but no app offers it
  yet.
- **Device revocation had the same weakness** (spike 1, not changed here).
  A stolen device that was being revoked could sign a circle of its own, and
  the revocation fell with it. *([Spike 15](spike-15.md) changed this: a
  removal stands. The stolen device can still take the person's other devices
  out with it; since [spike 17](spike-17.md) a saved recovery code brings the
  person back.)*
- **Undoing a compromised admin's work** is by hand, one action at a time.
- No handing over of ownership, reports, timeouts, or approval of joins.
- A moderator can't clean up in restricted channels they aren't in.
- Someone removed who never opens Pooch again isn't told.
- The review isn't shown for things the resolver threw out: people whose
  action was voided aren't told so.

## Not verified

- Real networks and more than one machine. Everything ran in the simulator,
  the in-memory network, or Iroh on localhost.
- Windows and macOS.
- More than 5,000 messages, or a membership log with thousands of entries.

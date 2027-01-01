# POC spike 17: a recovery code brings your account back

Status: proof of concept. Not a product, not audited, not stable.

Somebody who has one of your devices, or had one years ago, can remove all
your others ([spike 15](spike-15.md)). Until now you were then out for good,
and an owner left the community without one. Now you write down a **recovery
code** when you join. With it you get your account back in that community,
from a new computer, whatever any of your devices signed.

**A recovery decides which devices are yours, and nothing else.** It undoes
nothing that anybody did, you included.

It works from the command line and in the app: see [In the app](#in-the-app).

## What it can't do

- **Whoever finds the code can take your account.** They can put you out with
  it, just as you can put a thief out. That is the price of a code that
  overrules every device.
- **It can't be added later.** You get it when you start or join a community.
- **Skipping is final.** The code is deleted, and there is no second one. The
  gaps of spike 15 stay for you.
- **Until you save it, it is on your device,** in a file that isn't
  encrypted. Whoever takes the device before that has the code too, and can
  lock you out for good. If the device is lost before that, so is the code.
  While a join hasn't ended, the code is in the file of that join, just as
  readable.
- **It doesn't undo what the thief did.** You see a list of it, and undo what
  your role allows, one by one. What was read is read, and messages sent
  before the recovery stay.
- **It doesn't lift a ban or a removal.** A thief can get you banned, and then
  somebody has to lift that first. After that, or after a removal, you need a
  new invite link beside the code.
- **It doesn't give you a role back.** If the thief gave yours up, or had it
  taken away, somebody with the power has to give it to you again.
- **It needs the community's server,** and an honest one: see
  [What a hostile server can do](#what-a-hostile-server-can-do).
- **A server that moves to a new address key makes all codes worthless,**
  because the key is made from the code and that address key. Pooch can't
  move a server yet. Whoever builds that has to solve this first.
- **A copied computer.** If you recover on a computer that is in the
  community already, it keeps its device key. If somebody copied that
  computer's files, use another data folder (`--data-dir`) or another
  computer.
- **Overwriting a file isn't erasing it.** A disk, a snapshot or a backup may
  keep the old bytes. The terminal may keep what it showed, and shows the
  code while you type it.

## The code

`1KQ7-M3XP-…`: 32 letters and digits in groups of four.

- 128 random bits and a 32-bit checksum. A typing error is noticed on the
  spot, except one in four billion. Capitals, spaces and dashes don't matter;
  `O` is read as `0`, and `I` and `L` as `1`.
- The key that signs a recovery is derived from the code and the address key
  of the community's server (BLAKE3 `derive_key`, then Ed25519). Nothing new
  was needed.
- **Every community has its own code.** Even if one code were used in two,
  the keys would differ, and nobody without the code could tell that they
  belong together.
- The code never leaves your computer. The server sees a signature.

## The rules

The public half of the first code is in your very first entry, the one your
identity is named after. So no device, admin, owner, server or agent can add,
swap or remove it. Every person's first entry has one, and no agent's.

An entry `identity_recover` is signed with the code's key. It names your
devices from now on and the public half of the next code.

1. **It counts if its own past says so,** and nothing else is asked: your
   first entry is there, the key is one of your recovery keys there, and no
   recovery there used it already. Nothing a device signs is looked at,
   except that a key which somebody else already uses can't be named.
2. **Your devices start anew.** They are the ones it names and those they add
   later, less those they remove.
3. **Of what your devices signed before, exactly what counted in its past
   stays.** That is a fixed set. An entry that turns up years later isn't in
   it.
4. **A recovery that has seen another replaces it.** Two that haven't both
   count until the next one, and neither puts out the devices of the other.
5. **A key is a device's or a code's, never both,** as far as an entry's past
   says. Otherwise one signature could pass for either.

Recoveries are settled first, then removals, then additions, then roles.
Nothing waits for itself, so the order of arrival can't matter. The rules for
roles, bans and channels don't know recoveries at all, except that what rule
3 drops doesn't count.

### What the rules can't tell, and who does

An entry that a recovery *hides* looks just like one that was *slipped in*
later with an old date. By rule 3 both fall. A modified app could hide your
own ban of somebody, and so lift it. The removal of a device has the same
trouble: a thief's phone can remove your laptop as if two years ago, and
everything the laptop did since would be void. The server was there and knows
better. So **every entry from somebody else goes through one door** on the
server, whichever way it comes: syncing, waiting entries that are let go,
joining, an appeal, a recovery, a removal. There:

- **A recovery is taken only if it hides nothing** of yours that counts, and
  **each code is taken once.**
- **The removal of a device is taken only from a device that is yours now,**
  not from one that was put out and pretends not to have heard.
- **...and only if it has seen what the removed device did,** but for the
  last ten seconds. Your app signs a removal on top of all it knows. If that
  wasn't enough it catches up and signs again, every second, also after you
  removed something while offline. That usually takes a moment. Until it is
  through, the device is still in the list, marked as being removed, and
  nothing you write goes out. The ten seconds are
  there because a thief's phone could otherwise sign without a pause and
  always be one entry ahead.
- **More loose ends than a removal can cite** (180) don't keep a device in:
  your app first ties them together with entries of its own that change
  nothing. If you remove this device along with others, it goes last, once
  the others are through.
- **What your devices sign while you recover waits,** from the proof of the
  code until the entry is in. Otherwise a busy thief could always slip in one
  more thing. A session has a minute, and nothing makes it longer. If the same
  person is held back again and again, it is for a third of the time at most.
  A code that was used holds nobody back.

This is only about what a server passes on. It isn't a rule about what
counts, so everybody still works out the same answer from the same entries.
A server whose own signed statements list entries that it doesn't have was
put back to an earlier state. It then takes its history as it comes, until
it has everything. **Meanwhile it doesn't fully check removals and
recoveries, and confirms no messages. If no member has a missing entry any
more, that never ends.** Somebody who was the only one online since the backup
could bring that about by keeping an entry back, and then use a code twice or
hide something. Whoever runs the server sees a line about it, when it starts
and when it is over, and `pooch doctor` says it too. There is no command yet
to write entries off; that belongs to the always-on server.

### The guarantees

| | Holds | Limits |
|---|---|---|
| A. A recovery changes nobody's role, ban, removal or channel | Yes | Needs an honest server |
| B. Old devices change nothing afterwards, ever | Yes, for whatever the community hadn't accepted before | For people who used the code. For the others see [spike 15](spike-15.md) |
| C. Nobody can stop a recovery by writing entries | Yes, for what we tried: 2,000 junk entries by a member, 480 loose ends in your name, claimed keys, a busy thief | A thief with your role can get you banned. Somebody with a copy of your code can recover before you, or keep you from it with a device that never stops signing |
| D. Everybody gets the same answer | Yes, for the same entries | |
| E. The code beats every device | Yes, whatever they signed | Needs the server and the newest code; not while you are banned |
| Nobody can change the code without it | Yes | A code still waiting on a stolen device is in the thief's hands |
| Codes don't link you between communities | Yes | |

### What a removed device costs you

A device that is still yours can always remove your others: nobody can tell
which of two is the thief's. That no longer takes your work with it. **Void is
only what the community got in the last ten seconds before the removal, and
what the removed device hadn't sent yet.** The code brings you back, and what
was void stays void: do it again. This is about roles, bans, channels and
devices; messages follow [spike 8](spike-8.md).

### What a hostile server can do

- Refuse you, or pretend that you aren't there.
- Lie about what your devices changed, or about your role. After the recovery
  the list comes from your own copy of the log (`pooch recovery review`).
- Lead your code to another account that was made for it: your public key can
  be copied into somebody's first entry. An account that doesn't name the key
  is refused. So look at the name and role you are shown before you say yes.
- Leave things out of what your entry has to cite. Those then fall for
  everybody, for example a ban you made.
- Take a removal with an old date from a thief's device, also from one that
  was put out long ago. What the removed device did since is void then, for
  good, and Pooch doesn't show that.
- Let an old, used code through that hides that it was used. So destroy the
  old paper. Then both people are on the account and everybody's log shows
  it. Recovering again with the newest code puts the other one out, but only
  an admin's ban ends it. Until that next recovery, a device that one of the
  two had already put out can still act. The same goes for a second server
  that hasn't heard of the first recovery. There is none yet.

It can't sign anything in your name, or add a device of its own to your
account.

## Undoing what a thief did

`pooch recovery use` shows, before anything is signed, what your devices
changed in the community, latest first, with the device and the date. **The
dates are what each device's clock said,** and a thief can set a clock.
`pooch recovery review` shows the same list at any time, and undoes what you
pick with the ordinary action that does the opposite, signed by you now, with
the role you have now.

| Done | Undone by |
|---|---|
| Ban, unban | Unban, ban |
| Role changed | The role from before |
| Somebody added | Removing them |
| Channel renamed, or its topic changed | The name or topic from before |
| Who is in a private channel | Who was in it before |
| Your name or avatar | The one from before |
| Agent paused or muted | Resumed, unmuted |

There is no way back for:

- a removal: that person needs a new invite link;
- a new channel: channels can't be deleted, only renamed or limited;
- an agent that was set up: remove it;
- what an agent may do: set it anew;
- devices: that is what the code decides.

If somebody changed the thing since, the list says so and there is nothing to
undo. Undoing a ban doesn't bring the person back in by itself.

## When the code is made, saved and skipped

- **Made** when you start or join a community.
- **Saved:** `pooch recovery save` shows it and asks for two groups of it
  back. Then it is overwritten and deleted.
- **Skipped:** `pooch recovery skip` deletes it. Your entry still has the
  public half, so other people can't see that you skipped.
- **The owner can't skip,** and the server makes no invite links before the
  owner has saved the code: "Nobody can be invited yet". This also holds for
  every new code, after a recovery or a replacement. Links made before go on
  working.

The server goes by the word of the owner's app, which repeats it on every
connection. `pooch recovery save` waits until the server has heard it, so
that the invite link appears where the server runs. This protects an owner
from a slip, not from themselves.

### When joining takes more than one try

Joining dials again when a try fails, also after a restart
([first test round](test-round-1.md)). The server may have added you before
the line dropped, with the public half of a code in your first entry. So:

- **The code is kept with the new identity,** in one owner-only file, written
  before the request goes out. If it can't be written, nothing is sent.
- **The next try goes on as the same person** with the same code. Pooch
  checks that the code is the one in the first entry. If it isn't, or the
  file can't be read, it erases both and starts over.
- **When the join is over, the file is overwritten and deleted.** After a
  join that worked, the code waits in your profile as after any other. After
  a refusal, or once the link has expired, it is gone. Pooch looks for
  leftovers at every start, at every join, and once an hour while a community
  is open. If it isn't running when a link expires, the file stays until the
  next start.
- **"Update Pooch" is not the end of a join.** The file stays, and after the
  update you go on as the same person.
- **The server says on every connection what it understands.** If it is too
  old, also on a later try, it isn't even asked whether you are in. The join
  ends and nothing is kept.

**Why not let a device set a code later?** Then a thief could set one too. If
the first one wins, a thief who is faster than you owns the account. If the
last one wins, a thief can always swap it. Giving everyone a code at the
start is the only way we found in which a stolen device never decides. Its
price is the time in which the code waits on the device.

**If you skipped it, or a thief got the code first,** nothing here helps. An
admin has to put that account out, and you join again as somebody new. For an
owner nobody can do that.

## Using it

1. `pooch recovery use '<address>'`, then type the code.
2. Your computer connects to the server and proves that it has the code. Only
   then does the server look for you, and it sends a report: your role, your
   devices and what they changed.
3. You see what will change, and say yes.
4. Your computer connects again. The next code goes to disk, then the signed
   entry, and then the entry goes to the server.
5. Your new device signs in like any other. The old ones are disconnected and
   say why.
6. You get the next code to write down. The one you typed is worth nothing.

**It keeps trying,** like joining does, until the server answers or the time
is up; the time starts again whenever the answer gets further. If the line
drops after the entry went out, Pooch first finds out whether it arrived. You
can also run the command again: the server gives the same device the same
answer.

**The next code is erased only when your own log shows** that somebody else
used the old one first. What the server says isn't enough. Until your log is
up to date, `pooch recovery status` says that this device hasn't caught up.

### Finding the community again

The sheet to write down also has the **community's address**. Any invite link
to the community works instead, also one that has expired.

- The address is in every invite link already. It isn't secret, it lets
  nobody in, and it says nothing about you.
- Nobody is asked where a community is, so nobody learns that you are looking.
- The server learns your internet address when you connect, as always, and
  who you are once you prove the code.
- If the server's internet address changed since, use a fresh link from
  somebody.

### After a ban or a removal

A ban has to be lifted first; until then the code is refused. Then, or after
a removal, give a new invite link instead of the address. You come back as
the same person, as an ordinary member, just as you would with a device
([spike 10](spike-10.md)). A link from before the removal doesn't do.

### What the server allows

- Somebody without a proof gets a refusal and nothing else. The signature is
  checked before anything is looked up. It names the connection and the new
  device, so it can't be passed on.
- Somebody with a proof gets the report. **Its size depends on what your own
  account did, and on fixed limits,** never on how much other people wrote.
  It comes in parts, and each is asked for, so a slow line loses nothing as
  long as the whole takes less than a minute.
- **The work for a proof grows with your own entries and the length of the
  history,** and not with one times the other.
- They may hand in one entry. It is tried on a copy, and it isn't stored if
  it doesn't make the proven device yours or hides something you did. An
  invite link is asked about again at that moment: one that was withdrawn,
  has expired or is used up since the proof doesn't help.
- An entry can cite 180 of your loose ends. If a thief left more, the server
  first ties them together with entries of its own that change nothing. It
  does that at the proof, before you say yes.
- Of two people who prove the same code at the same time, the first to hand
  in the entry wins, and the other's session ends.
- **A key belongs to whoever published it first.** The public halves can be
  read by every member, so somebody could put yours into their own first
  entry. The code still leads to you.
- **There is no limit on attempts,** on purpose. 128 random bits can't be
  guessed, and a limit would let anybody keep the rightful person out.

## Encryption

The new device joins every channel, private channel and DM you were in as an
ordinary new device, and the old ones are taken out. A test hands the old
devices every later entry, and they can't open them. In a DM one of the other
people has to be online first, as before.

## What others see

- **Members** see in the membership log that you used a code, and when.
  Moderators and admins have a line about it in the moderation log. There is
  no line in the main channel.
- **People who had compared numbers with you** ([spike 14](spike-14.md)). The
  mark is gone, and beside your name it says to compare again. The number
  itself is the same, because it is about the identity and not the devices.
  So do it in person or on a call. If they had said that the numbers
  *didn't* match, that stays.
- **Your other devices** say that your recovery code was used, and that
  somebody else has it if that wasn't you. If one hears of it from the log
  first, the notice of [spike 16](spike-16.md) says that the code did it.
- **Whoever runs the server** sees a line that somebody got their account
  back.
- **The community's relay** treats the new device as a member's as soon as it
  has signed in, and the old ones as strangers from then on.
- **Agents** are told nothing, and no MCP tool mentions codes. But an agent
  that may read your files can read a code that waits to be saved.

## What is kept where

| Where | What |
|---|---|
| Everybody's copy of the membership log | The public half of each code |
| `recovery-code.waiting` in your profile | The code, until you save or skip it. Owner-only (0600 on Unix), not encrypted |
| `joining/…` in the data folder | The new identity's keys and its code, until the join is over. Owner-only, not encrypted |
| `recovery-code.next`, `recovery-entry.waiting` | The next code and the entry, until your own log says what became of the entry |
| Your `profile.json` | Whether you said that you saved or skipped it, with the public key |
| The server's `profile.json` | The public key of the code the owner saved; the address in invite links |
| `checked.json` | How often somebody had used a code when you compared numbers |

Nothing prints a code but the commands that show it to you to write down. It
is read from the terminal or stdin and never from an argument. In memory it
is overwritten after use, as far as a program can do that. `pooch doctor`
checks who can read the files with a code, also those of an unfinished join.

**Data folders from older test versions are refused in plain words and left
as they are.** `profile.json` has version 5 now (version 4 came with the
server's statements about its mailbox, version 5 when servers lost their
rank, [spike 10](spike-10.md)), and nothing else in a folder
is read before that is checked. Only a leftover of an unfinished join is
deleted, as always when it can't be used.

## Commands

```
pooch recovery status
pooch recovery save
pooch recovery skip
pooch recovery use [<address or invite link>]
pooch recovery review [--all] [--undo <change>]...
pooch recovery replace      # somebody may have seen it; needs the old one
```

A script types the code on stdin. `use` and `skip` then need `--yes`.

## In the app

- **Saving.** The code shows up right after you start or join a community. You
  copy it, save it as a file or write it down, and type two of its parts back.
  "Later" puts it off, and a quiet line reminds you after three days. Whoever
  isn't the owner can go without, which is asked twice.
- **Inviting.** The owner is led to the code first. After the check, the app
  waits up to eight seconds until the community has heard that it is saved.
  If it hasn't by then, the invite window says so, and the link appears there
  as soon as it has.
- **The file** goes to Downloads and is for you only (0600 on Unix; on Windows
  as private as that folder). Pooch can't delete it for you.
- **Getting back in.** "Get back in with your code" is on the first screen, in
  "Add a community", and on a device that another one removed. You see what
  will happen before anything does. While the community doesn't answer, Pooch
  asks again until you stop it.
- **Afterwards** you save the next code and see what your devices changed, with
  Undo or the reason why not. Settings has that list too, and the code's
  replacement: waiting, done or refused.
- **The device that is out** says that your code was used elsewhere, and what to
  do if that wasn't you.

The commands behind it: `code_info`, `code_sheet`, `save_code_sheet`,
`confirm_code`, `skip_code`, `check_code`, `replace_code`,
`community_address`, `recover_begin`, `recover_finish`, `recover_cancel`,
`my_changes` and `undo_change`. The event `code` says when anything about your
code changes, also by itself. A code goes to the one screen that shows it and
comes back from the field where it is typed, and is in no event, error,
setting or log.

One recovery at a time is held in the app's Rust side. Cancelling, hiding the
window and quitting drop it. If the community is open in the app, it is
closed while its folder is used, and opened again if nothing comes of it.

**An owner whose community runs on the lost computer has lost the community.**
The code brings back an account, and there is nothing left to have an account
in. The app says so where the code is shown. If the community still runs, on
the old computer or on a server, the code makes the new computer the owner's,
and the old one goes on hosting. Moving a community to another computer isn't
possible yet.

## On the wire

- `community_genesis` always ends with the public half of the first code.
- `identity_genesis` says whose it is: a person's, with that key; an agent's,
  with its owner; or a community server's.
- The new kind 36, `identity_recover`, is critical:
  `[next, null / [1*32 device]]`.
- Between app and server: `Recover`, `RecoverReport`, `RecoverNext`,
  `RecoverEntry`, `CodeSaved`, `RemoveDevice`, `ReplaceCode`, `Level`, and the
  refusals `device.recovered`, `recovery.*`, `app.too_old` and
  `invite.save_code_first`.

**Old and new versions.** An app that can't read a new kind of entry doesn't
notice that a recovery put devices out. So server and app tell each other
what they understand (`Level`), and the server turns away an app that says
less or nothing, with words that ask for an update. An app that meets such a
server says that the server has to be updated, and sends nothing about you.

## Agents

An agent has no code. Its owner can remove it and add a new one. The agents
of somebody who recovers go on without being certified again, which is
different from what design decision 6 had planned.

## What was built

- `pooch-wire`: the first entries and the kind.
- `pooch-identity`: `code.rs` (the code) and `recovery.rs` (whose the devices
  are).
- `pooch-auth`: what a recovery means for roles, messages and notices.
  `recovery.rs` says what one has to cite, what it hides, and what a removal
  would void. The resolver only asks whose devices signed.
- `pooch-sync`: the server's door (`closed_to` in `node.rs`) and holding
  back.
- `pooch-core`: `recovery.rs` and `recovery/using.rs`, `report.rs`, the
  server's side in `host.rs`, and the owner's rule. `devices.rs` signs a
  removal until the server has taken it. `joining.rs` keeps the
  code of an unfinished join.
- `pooch-client`: `recovery.rs`. A code is a type that doesn't print itself
  and can't be put into an event. `code_info.rs` has the plain data for an
  app, the event and the file.
- `pooch-cli`: `pooch recovery`.
- The app: `recovering.rs` and the commands in `src-tauri`; the screens in
  `apps/desktop/src/components` and `src/lib/recovery.ts`.

## Tests

- `pooch-identity` `tests/recovery.rs`: the rules one by one, and random
  histories in which the fast way must agree with the plainest one.
- `pooch-auth` `tests/recovery.rs`: roles, bans, agents and messages, and
  property tests with dishonest devices: the order never matters, no old
  device is valid after a recovery, the code always wins, a recovery changes
  nothing but devices, a removal that has seen what the device did voids
  nothing, and what a device that is out adds never counts.
- `pooch-core` `spike17_tests.rs`: with real profiles on a network in memory.
  Lockout, encryption, bans, wrong and used codes, replays, a lost answer, a
  hostile server, a stranger, a copied public key, versions that are too old,
  the owner's rule, and a search of the data folders for the code. Also joins
  that are cut off, with and without a restart: the code that is left really
  brings the account back.
- **`review.rs` in both, and `door.rs`:** what three security reviews found, as
  tests named after the findings (`f1_` to `f10_`, `r1_` to `r8_`, `t1_` to
  `t7_`). Nearly all failed before the fix; `door.rs` says which didn't.
  `door.rs` has every way into the server, and
  honest cases that the door must not get in the way of.
- `pooch-sync` `tests/speed.rs`: an idle server doesn't get slower with its
  history.
- `pooch-core` `joining.rs`: what is kept, and that it goes when the join is
  refused, has expired or has worked. `relaying.rs`: a recovered device.
- `pooch-cli` `tests/recovery.rs`: real processes, from the stolen phone to
  the new computer and undoing what the thief changed.
- The gap tests of spike 15 are still there, for people without a recovery.
- The app's `src-tauri/tests/recovery.rs`: the whole journey through the
  commands the window calls, with their shapes compared to `types.ts`, then a
  search of everything that was said and written for the codes. Also stopping
  at any moment, quitting, an owner whose community is off, and a
  replacement. The self-test (`--self-test`) gets a guest back in on an empty
  folder and undoes a change.

**Tried by hand in the real Linux app,** in containers with a virtual screen,
mouse and keyboard: saving (Copy, file, a wrong part), inviting right after,
"Later", getting back in on an empty computer, the old device being signed
out, undoing a rename and a ban, replacing (offline, waiting, taken), a
typing mistake, a used code, a community that is off and comes back, a ban,
an owner on a new computer, and a window of 760 x 500.

That found what the tests hadn't, all fixed: earlier messages and "Waiting for
the keys" stayed wrong on screen until a restart, you could show as offline in
your own list, a renaming was listed with the new name twice, and a device
that had got back in was called your first one. A test had already found that
somebody who had just joined wasn't shown the code.

## Gaps

- **Everything under "What it can't do".**
- After "Later", the reminder only comes while the app is open. On the command
  line, only `pooch join` and `pooch recovery status` mention a code that
  waits.
- You can't test a code without using it.
- No handing over of ownership, so an owner who loses the devices and the code
  leaves the community without one.
- No recovery through friends.
- **A server put back to an earlier copy of its whole folder** notices only
  when a member shows it one of its own later statements. A removal of a
  device that comes in before that can be refused although it was taken once.
  It is asked about again as soon as the server notices.
- **Somebody who was banned while offline** can appeal only with decisions. If
  they had also changed their name before the decision, the appeal fails,
  because the decision builds on that. The owner can still settle it.
- Replacing a code needs a connection. Until the server has taken the new
  one, the old one is the one that works, and `pooch recovery status` says
  so. If the old one was used or replaced elsewhere first, nothing changes on
  this device.
- *(Three gaps that stood here are closed: a phone that floods the
  history to keep its removal waiting, about 900 loose ends that kept
  everybody from signing in, and an entry of an unknown kind that stopped
  every app. The limits are in the
  [protocol outline](../protocol-outline.md).)*
- *(Loose ends in a channel used to stop people from writing when they
  connected, also on the new device after a recovery. They don't any more:
  [spike 8](spike-8.md), "Any number of logs".)*
- The membership history can still get long. One device can add 500 entries at
  once and 72 a day after that. It doesn't make the report longer, but the
  new device fetches it all once it is in, and everything gets slower.
- Before a recovery, the list has the 300 latest changes, by the devices'
  clocks. A thief can push others off it with junk; `pooch` says how many
  more there are, and `pooch recovery review --all` has them all afterwards.
- A computer that was just removed from the community can't use its relay for
  about two and a half minutes. If the relay is its only way to the server,
  recovering on it has to wait that long.
- Joining with a second link after a try that broke off is a new person: only
  the same link goes on with the first one.

## Not verified

- Windows and macOS. In the app, also a screen reader, a tray icon, and
  "Get back in" on a device that another one removed. The tests try that on
  one that was signed out by a code.
- Real networks and more than one machine.
- Whether people do write the code down.
- The cryptography and the rules by anybody outside the project.

# POC spike 16: you're told when your devices change

Status: proof of concept. Not a product, not audited, not stable.

Somebody who has one of your devices could quietly add another one of their
own and keep reading. Now each of your other devices tells you when a device
is added to your account in a community or removed from it, and keeps telling
you until you answer.

**It tells you. It doesn't stop anyone.** Everything under "What it can't do"
in [spike 15](spike-15.md) still holds. The app still has no buttons to add
or remove a device. *(There is a recovery code since
[spike 17](spike-17.md). A device it puts out is told so, and one it brings
in is announced here as well.)*

Nothing on the wire changed, and no rule about which entries count.

## What it can't do

- **It needs a device of yours that still works.** A thief who removes your
  other devices first cuts them off: the server hangs up, and what happens
  after that doesn't reach them. They say that they were removed.
- **A device that is off tells you when it is on again.** Until then nobody
  does. There is no email and no other way to reach you.
- **It can't tell who did it,** only which device signed it. If the thief
  uses your phone, the notice says your phone.
- **The thief sees the same notices** on a device they hold, and can answer
  them there. That changes nothing on your other devices.
- **It comes too late to undo reading.** A new device may have read things
  before you see the notice.
- **A modified server or member can hold entries back** from you, as before.
  Then you hear of it when they arrive another way.

## Who is told, and when

- **Every device of yours except the one that did it.** However it learns of
  it: while connected, after being offline, or at the next start if Pooch
  stopped before it could tell.
- **Once per change.** The notice stays until you answer, also across
  restarts, but it isn't announced again.
- **Not about history.** What had happened before a device became yours is
  not news to it. What the device that added it didn't know of yet is.
- **Added and gone again** before you answered is one notice about both. The
  device was there, and may have read things.
- **Gone without being removed:** if the device that added it was removed at
  that moment, the addition doesn't count ([spike 15](spike-15.md)). The
  notice says so instead of naming somebody.
- **Removing it yourself answers it,** on the device where you do that.
- **Other people are told nothing,** and other people's devices tell you
  nothing.

**Agents.** An agent is an identity of its own. Its profile tells nothing,
neither about its owner's devices nor about its own, and keeps no note.
No MCP tool mentions devices. Its owner isn't told about the agent's devices
either; that is a gap.

## Times

An entry carries the clock of the device that signed it, and that clock can
be wrong or lie. If it is within a day of when this device learned of the
change, that time is shown. If not, the notice says when this device noticed
and what the other clock said.

## What is kept on this device

`devices-told.json` in the community's profile folder: owner-only (0600 on
Unix), not encrypted. For each device you were told about:

- its key,
- whether it was yours when you were told,
- when this device learned of it,
- a number that puts the changes in order,
- what you haven't answered yet, and whether you may have been told before.

It has nothing about devices this one added itself, or that were there before
it, unless something has happened to them since. All the rest comes from the
membership log, which every member has.

**It fails safe.** If the file is damaged or gone, or has anything in it that
Pooch doesn't know, none of it counts and you are told again, with a line
that says this may be old. If it can't be written, you are told again at the
next start.

## In the app

- **A notice above the messages,** whichever community you're looking at, one
  community at a time. It says what happened, to which device, by which, and
  when. It doesn't take the keyboard from what you're writing.
- **"That was me"** answers it.
- **"That wasn't me"** says what to do: the commands to remove the new device
  and, if you've lost it, the one that did it, each with a Copy button. It
  says that the device may already have read things, that it can still try to
  remove your others, and to act soon. Closing it leaves the notice.
- The commands name the community by the start of its ID. Its name is
  whatever its owner chose, and that shouldn't end up in a terminal.
- **Settings** lists your devices in the community you're in: ID, name if
  this device knows it, which one you're on, where each came from, and new
  ones marked. It is read only, and looking answers nothing.
- **Many at once are one notice:** 200 devices are "200 added", three of them
  by name.

### The desktop notification

**It gets through mutes, "Nothing" and do not disturb.** We weighed it:

- *Against:* you asked not to be disturbed, and it can show up while you share
  your screen.
- *For:* mutes are about conversations, and this is about who can read them
  as you. Waiting costs something, because whoever holds one of your devices
  can remove the others. It is rare, and only somebody with one of your
  devices can cause it.

What it shows follows your setting:

- By default the community's name and "A device was added to your account".
  Never which device.
- With "Only 'New message in Pooch'", exactly those words. So with do not
  disturb on, that can be a device and not a message. Other words would give
  away what you chose to keep hidden.

**Not too many:** what happens within 3 seconds is one notification. If it
goes on, the next comes after 30 seconds, then 1, 2, 4 and at most every 5
minutes, for all communities together. Messages don't hold it back.

There is none while the window is in front, and none for what was already
there when the app starts: the notice in the window is enough then.

## On the command line

```
Your devices in pack changed since you last looked: 1 added. See `pooch device list`.
```

- Every command that connects says this in one line **on stderr**, until you
  look. What it prints on stdout and its exit code stay the same.
- `pooch device list` marks new ones, lists those that are gone, and counts
  as looking.
- Commands that don't connect (`pooch search`, `pooch files`), `pooch host`,
  `pooch doctor` and `pooch mcp` don't say it.

## Long histories

Nothing limits how many device entries a member may write. Measured in a
release build on one Linux computer, with tests that aren't part of a normal
run:

| 2,000 device entries | Before | Now |
|---|---|---|
| One device adds and removes others in turn | 107 ms | 1.8 ms |
| Each new device removes the last | 111 ms | 1.5 ms |
| The same, with the start in dispute | 111 ms | 1.4 ms |
| Made to be slow | 152 ms | 231 ms |
| Received one entry at a time | 70 s | 2.8 s |

- **What changed:** for each removal, everything before it used to be judged
  again. Now only what that removal depends on is, and only if the answer can
  be another one than last time.
- **The answers are the same.** The old way is kept in the tests, and both
  are compared on random histories in which devices lie about what they saw.
- **The worst case is still there,** and got half as slow again. Somebody
  who sets out to can make every removal depend on a long disputed chain. It
  grows with the square of the length, as before.
- **Receiving entries one at a time** still grows with the square, because
  the store works out the whole membership again for each.

## Tests

- `pooch-core` `spike16_tests.rs`: told once across restarts, offline and with
  several devices; a stop before telling; your own action; a new device and
  history; added and gone again; a thief's device that adds the next; a
  damaged file; 200 devices; other members; agents; nothing sent; nothing in
  what could be logged.
- `pooch-core` `device_news.rs`: the file, each kind of damage, and a file
  that can't be written.
- `pooch-identity` `tests/speed.rs`: old and new on random histories, a long
  chain on a small stack, and the timings. `pooch-log` `tests/speed.rs`:
  receiving.
- `pooch-client` `tests/device_news.rs`: an open app, over real Iroh.
- `pooch-cli` `tests/devices.rs`: real processes, two communities, stdout and
  exit codes compared.
- `pooch-mcp` `tests/device_news.rs`: an agent reads the same before and
  after, even with the file copied into its folder.
- The app: `tests/devices.test.ts` and `e2e/devices.spec.ts`, by keyboard and
  in both window sizes.

## Gaps

- **Everything under "What it can't do".**
- **You need the command line to act,** and Pooch has to be closed for it.
  Somebody who only has the app can't remove a device.
- **Nobody is told about an agent's devices.** Whoever copies an agent's key
  and links another device to it isn't noticed.
- **Each community tells for itself.** A device added to five communities
  gives five notices, one after the other.
- **"That was me" answers for all that is shown,** also when only three of
  200 are named.
- Answers stay on the device where you gave them, so each device asks.
- `pooch device list` answers even if nobody reads what it prints, such as in
  a script.
- The file isn't encrypted. Somebody who can read your folder sees which
  devices you were told about, and could edit it to keep you from being told.
- Nothing limits how many device entries a member may write. *(An honest
  server does since: 1,000 at once and 144 a day, see the
  [protocol outline](../protocol-outline.md), 4.3.)*

## Not verified

- Windows and macOS.
- A real notification on any system, and what it looks like with the system's
  own do not disturb.
- The notice in a real window. The browser tests use a pretend backend.
- `--self-test` doesn't cover it: linking a device needs the app closed.

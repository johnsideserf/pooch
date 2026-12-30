# POC spike 15: removing a device really removes it

Status: proof of concept. Not a product, not audited, not stable.

If your phone is stolen, you remove it from another of your devices. Until
now the thief could undo that with a modified app,
and the server only noticed the next time the
phone signed in. Now a removal stands, the phone is disconnected at once, and
there is a command for it. **It doesn't stop the thief from removing your
other devices** while the phone is still yours. *(Since
[spike 17](spike-17.md) an honest server closes the rest of the gap below,
and a recovery code gets your account back if you saved one.)*

Nothing on the wire changed.

## What it can't do

*Since [spike 17](spike-17.md) the server takes a removal only from a device
that is yours at that moment, whoever passes it on, and only if it has seen
what the removed device did, but for the last ten seconds. So the first
point needs a hostile server now, or one that was put back to an old copy
and doesn't know it yet. The rules that every device applies are the same as
before. What stays open with an honest server: of two devices that are both
still yours, each can remove the other, and the first one wins.*

- **A removed device can still take your other devices out,** at once or
  years later, if the server lets it. It signs "remove the laptop" as if it
  had never heard of its
  own removal, and nothing in the entry says when it was written. This
  reaches every device that existed when it was removed, not those added
  afterwards by a device that knew. If one of them added a newer device, that
  addition falls with it, and so do admin actions it signed that the removed
  device didn't acknowledge.
- **That reach grew with this spike.** Before, such an entry counted only
  against the device that had done the removing; a third device was safe. It
  is the price of the promise below: a rule that lets some removals void
  others has to know which devices are the thief's, and all your devices are
  equals.
- **If all your devices are out, you are out.** Nobody can be you in that
  community again, and an owner leaves it without one. *(Unless you saved a
  recovery code: [spike 17](spike-17.md).)*
- **It needs a way in.** The server refuses the removed device's connection,
  so its later entries need another member's connection, or the time before
  the server has heard of the removal. *(Since spike 17 the server doesn't
  take them from another member either.)*

The tests `gap_a_device_removed_long_ago_can_still_take_the_others_out` and
`with_three_devices_the_thief_is_out_and_can_take_the_others_along` pin this
for the rules, and `spike17_tests/door.rs` pins what the server does.

## The promise

**If a device that was one of yours removes another that was one of yours,
as far as the remover could know, the removed one is not valid for anyone who
has that entry.** It doesn't matter what the removed device, or devices it
added, sign before or after.

- **"As far as it could know"** means: in the history the entry builds on,
  and nothing else.
- **The one exception** follows from that: a remover that had already been
  removed in its own history removes nobody.
- It is final. The same key can't be added again. *(A recovery code can name
  it again: [spike 17](spike-17.md).)*
- It holds for agents' devices too. An agent is an identity of its own, so
  removing one of your devices doesn't touch your agents.

## The rule

| Entry | Counts if |
|---|---|
| Remove a device | Its signer and its target were devices in the entry's own past |
| Add a device | The same for its signer, the key is new, **and** no removal of the signer happened at the same time |

So two devices that remove each other are both out, as before. A circle of
removals puts out everyone in it. *(By the rules. An honest server takes only
the first of such removals since spike 17.)*

**Why not let additions fall first?** That was the plan: in a circle, drop
the additions and keep the removals. We built it on a copy and ran the new
tests against it. It fixes the attack exactly as reported, but nine of the
new tests still fail, three of them because a removed device is valid again.
For example, the thief adds a device in good time, and it removes
the laptop later: there is no circle at all, and the phone came back.

**Why there is only one answer.** A removal depends only on its own past. An
addition depends on its past and on removals. Nothing waits for itself, so
there are no circles to break and the order of arrival can't matter. Device
entries never look at roles or bans, so a circle through both can't exist
either.

## What the removed device had done

- **What the remover had seen stays:** messages, channels, bans, and devices
  it had added. `pooch device remove` lists those, so that you can remove
  them too.
- **What the remover hadn't seen is void:** additions, roles, bans and
  everything else in the membership log, except removals of devices. That
  includes honest work that hadn't arrived yet. *(Since spike 17 the app
  signs a removal anew until it has seen what the server had, so only the
  last seconds and what wasn't sent are lost. What the phone did while you
  removed it offline stays, devices it added included.)*
- **Chat messages** follow [spike 8](spike-8.md): what the community first
  saw after the removal is rejected.

## The server

- It ends the session as soon as it stores the removal, says why
  (`device.removed`), sends nothing more and hangs up. Your other devices
  stay connected.
- Before, it looked only at the person. A removed device kept its connection,
  and went on receiving, until it dropped.
- **No appeal.** Somebody who was removed may answer once with entries that
  show it was void ([spike 10](spike-10.md)). A device can't: nothing it
  could show would make it valid again.
- An invite link doesn't bring it back either.

## Encryption

The removed device is taken out of every group, and new keys are made without
it. This already worked. In channels the server does it; in a DM one of the
people in it has to be online, and until then nobody can write there with the
old keys. A test hands the removed device every later entry, and it can't
open them. It keeps the keys for what it could read before.

## What the removed device shows

The app and `pooch` say "This device was removed from your account" and keep
the local history readable. Posting is refused. Like the notice for a removed
person, this goes by the server's word.

## Commands

```
pooch device list
pooch device remove <device>
pooch device remove <device> --this-device   # the one you're using
pooch device remove <device> --last-device   # your only one: only a saved recovery code brings you back
```

- `<device>` is an ID such as `device-3fa2c1`, six digits or more of it, or a
  name. If it could be two, both are listed and nothing happens.
- It explains the consequences, limits included, and asks. In a script it
  needs `--yes`, which doesn't replace the two flags above.
- **Names are only on the computer that added the device.** Your other
  devices show the ID. Others never see either in Pooch, though the keys and
  their order are in the membership log.
- **One community at a time,** because you are somebody else in each of them.
  The command names the others you are in.

The app has no screen for this yet. *(It lists your devices since
[spike 16](spike-16.md), but adding and removing them is still for the
command line.)*

## Who may do what

- Any of your devices may remove any other, or itself. All are equals; the
  first one has no special say.
- Nobody else can remove your device, neither the owner nor the server. They
  can remove or ban you.

## What was built

- `pooch-identity`: the new rule. It no longer uses the engine for circles in
  `pooch-wire::label`, which `pooch-auth` still does.
- `pooch-auth`: `device_gone`, `devices_of`.
- `pooch-core`: `devices`, `Ended::DeviceRemoved`, and the session check per
  device in `host.rs`. `profile.json` has a new optional field,
  `device_names`.
- `pooch-client`: `my_devices`, `find_device`, `remove_device`. Also a fix
  that isn't only about devices: after a membership change, a command could
  say "Saved on this computer; it reaches the community the next time you're
  connected" although it was connected and the change was on its way.
- `pooch-cli`: `device list`, `device remove`.
- The app: the words for a removed device.

## Tests

- `pooch-identity` `tests/removals.rs`: the attack described above, again after
  a second removal, a chain of eleven devices, a removal signed by the added
  device, three devices, circles through two honest devices or another
  identity, the first device, agents, and the gap above. Each is checked in
  several orders of arrival.
- `pooch-auth` `tests/devices.rs`: with roles and bans, and property tests
  over random histories in which any device may lie about what it had seen.
  The order never matters, and a removed device never ends up valid. Another
  test makes sure that those histories contain the hard cases.
- `pooch-core` `spike15_tests.rs`: sessions, files, encryption, DMs, a device
  that ignores the refusal, one that was offline, the attack over the
  network, and an agent.
- `pooch-cli` `tests/devices.rs`: real processes, with two devices linked by
  code.

One old test changed, because it described the old rule:
`revocation_chain_only_first_stands` is now
`a_removal_stands_though_its_signer_was_being_removed`. No test vector
changed.

## Gaps

- **Everything under "What it can't do".**
- **A thief can be faster.** Until you remove the phone it is you, and it may
  remove your other devices first.
- **A device the thief added stays** if the remover had seen it. You have to
  remove it too. *([Spike 16](spike-16.md) tells you about it.)*
- **Nobody is told** when a device is added to or removed from their account.
  *(Your other devices are, since [spike 16](spike-16.md).)*
- `pooch device add` goes through all your communities and stops at one you
  are out of.
- To use a computer again whose device was removed, link it with another data
  folder. Pooch has no "leave" yet.
- **Long histories take longer to work out:** a made-up chain of 2,000 device
  entries took 1.2 s in a debug build, four times as long as before. Both
  grow with the square of the length, and nothing limits how many device
  entries a member may write. *([Spike 16](spike-16.md) measured this in a
  release build and made all but the worst case fast. Since then an honest
  server limits how many it takes from a person, see the
  [protocol outline](../protocol-outline.md), 4.3.)*
- The list on a removed device shows what it last knew.

## Not verified

- Windows and macOS.
- Real networks and more than one machine.
- The app's notice in a real window, with a device that was really removed.
- How long histories do in a release build.

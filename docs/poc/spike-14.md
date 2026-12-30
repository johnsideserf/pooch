# POC spike 14: who's really who

Status: proof of concept. Not a product, not audited, not stable.

Names aren't unique, so anybody can call themselves Ana. Pooch now remembers
whom you compared numbers with, speaks up when somebody else looks like them,
and gives everyone a badge that is harder to match. Nothing on the wire
changed, and no name is refused that was allowed before.

## In plain words

- **Compare numbers** with somebody, in person or on a call: on their card,
  or from the menu on one of their messages. Say "The numbers match" and a
  small shield with a tick stands beside their name.
- **Only you see it.** It isn't sent, and it says nothing to anyone else.
- **"They don't match"** is remembered too. Pooch says what to do: compare
  once more, share nothing private, and tell whoever runs the community, but
  not through Pooch. The words stay beside their name until you compare again
  or choose "Forget this".
- **"This is not the Ana you checked."** That is what you see when somebody
  else's name looks like hers.
- **Two people called Ana** are otherwise left in peace. Each has an ID
  beside the name, and there is no warning.

## What a check means

- **It is about an identity,** not a name, nickname or badge. Ana keeps the
  mark when she changes her name. Somebody new called Ana never has it.
- **It isn't about devices.** The number is made from the two identities. When
  Ana adds a computer, the number and the mark stay the same. So they do if a
  thief who has one of her devices adds another: the mark doesn't say who is
  holding the device. *(Since [spike 17](spike-17.md) there is one exception:
  if Ana uses her recovery code, the mark goes and you are asked to compare
  again.)*
- **It isn't a recommendation.** It says that this is the person you compared
  with, not that they mean well.
- **Agents** have no number to compare. An agent's card says who runs it, and
  that comparing with that person is the way to be sure. An agent can't check
  anybody either.

## Whom you are warned about

| What you see beside the name | When |
|---|---|
| Numbers didn't match | You said so |
| Not the one you checked | The name looks like that of somebody you checked, or your nickname for them |
| Not you | It looks like yours (shown quietly) |
| Not the owner | It looks like the owner's |
| Not the admin | It looks like an admin's |
| Misleading name | It has a tick, or words like "checked", "verified" or an ID |

- **It ends** when you compare numbers with that person and they match, or
  when you give them a nickname: then you know who they are.
- **Rank counts.** Nobody is warned about for looking like the owner, an admin
  or you if their own role is higher, nor an admin for looking like another
  admin. Looking like somebody you checked counts for everyone.
- **An agent may have the name of the person who runs it.** That person
  signed for it, and "run by" says so.
- **Somebody who left still counts,** if you had checked them: a newcomer
  could be posing as them.
- **Where:** beside messages, in the member list, search, "For you", new
  messages, the channel dialog, roles, tasks, removing and banning. In the
  dialogs the whole sentence is there before you press the button.
- **Notifications** say "Careful, lookalike: Ana (member-…)". They never say
  that you checked somebody, because the system may keep what it shows. With
  "New message in Pooch" they say nothing more than that.

The mark is a drawing, placed after the badge, where no name reaches. A
name can have a tick character in it, but then it gets "Misleading name".
The mark has a shape and a spoken text, so it doesn't depend on colour.

## Which names look alike

- A name is taken apart, accents and hidden characters are dropped, and
  letters that look like another one are replaced. Done once with capitals
  and once without, since a capital I looks like a small l.
- The table was **written by hand**. It has common cases of Latin, Cyrillic,
  Greek, Armenian, Cherokee, Coptic and Lisu; fullwidth, circled and
  mathematical letters are covered by Unicode's own decomposition. No data
  file from Unicode was found on the machine and none was downloaded. **It is
  not UTS #39,** and it will miss some.
- **Being in one script is never a reason for anything.** Czech, Greek,
  Russian, Arabic, Japanese, Turkish and other names are in the tests. A name
  that mixes alphabets within a word gets one quiet line on the card.
- **It doesn't refuse names.** Which names are allowed must be the same on
  every device, so that rule keeps spike 7's small table, unchanged.

## Badges

Two emoji out of 64 and one of 10 colours, from
`BLAKE3("pooch-badge-v2:" + identity ID)`. Before, it was one emoji and a
colour straight from the first two bytes of the ID, which are also in the
short ID. **Everybody's badge changed once** with this spike.

- 64 × 64 × 10 = **40,960** badges, up from 320. Without telling colours
  apart: 4,096.
- **By chance:** 25 people have about a 0.7% chance that any two share one,
  100 people about 11%.
- **On purpose:** about 41,000 tries on average. That is a second or so on an
  ordinary computer. **A badge can be copied.** It helps you notice a mix-up;
  it doesn't stop somebody determined.

## IDs

The short ID (`member-3fa2c1`) has 24 bits: about 17 million tries, which we
estimate at minutes on one computer. That is too few for telling apart two
people of whom one may be posing, so there it now has 16 digits, 64 bits:
`member-3fa2c19b04d7e6a1`. Matching all of it is out of reach of ordinary
means. Matching only the digits somebody bothers to read is not.

Everywhere else the short ID stays, and commands take either.

## What is stored, and where

`checked.json`, in the community's folder in the Pooch data folder:
owner-only (0600 on Unix), **not encrypted**, like the rest of Pooch's local
data in this proof of concept. For each person you compared with:

| Field | What |
|---|---|
| the key | Their identity ID |
| `match` | Whether the numbers matched |
| `ts` | When you said so |

- No names, and not the number itself.
- **Whoever can read your files learns whom you compared with.** That
  includes a program, or an agent, running as you with access to your files.
- It is deleted when you are removed or banned. Pooch has no "leave" of its own
  yet; deleting the community's folder takes this file with it.
- **If the file is damaged, nobody counts as checked,** and Pooch goes on.
  One wrong entry is enough. The next answer replaces the file.

## Commands

```
pooch member check ana              # shows the number, and what you said
pooch member check ana --match      # the numbers match
pooch member check ana --no-match   # they don't
pooch member check ana --undo       # forget it
```

- `pooch members` says it in words. `pooch verify` still shows the number.
- A name that could be two people is never guessed: the answer lists both
  with their IDs.
- Giving a role, or adding somebody to a restricted channel, asks first if
  there is something to be careful about. `--yes` skips the question.

## Agents don't learn it

The names agents read are made from what everybody sees. An agent gets the
longer IDs of two people with one name, and never whom its owner checked. A
test compares everything an agent reads before and after, also with a copy of
the file in the agent's own folder.

## What was built

- `pooch-auth`: `looks` (with `lookalikes.txt`) and `badge`.
- `pooch-core`: `checks` (what you said) and `faces` (who looks like whom,
  and whom to be careful about).
- `pooch-client`: `set_check`, `Person.long_id`, `MemberInfo.{check, caution,
  mixed}`.
- `pooch-cli`: `member check`.
- The app: `NameMarks`, `Compare`, `CompareDialog`, `PickedWarning`. One
  command of the app's own joined the capability: `set_check`. No new
  dependency and no plugin.

## Tests

- `crates/pooch-auth/tests/vectors/`: names and badges that Rust and the
  pretend backend must agree on.
- `pooch-core` `spike14_tests.rs`: a check follows the person through names,
  nicknames, a new device and a restart; newcomers with the same name; two
  honest Anas; you, the owner and admins; agents; nothing sent; gone when
  your time is over; a damaged file; ambiguous names. `checks.rs`: a new
  identity with the same badge.
- `pooch-client` `tests/lookalikes.rs`, `pooch-cli` `tests/moderation.rs`,
  `pooch-mcp` `tests/checks.rs`, and a step in `--self-test`.
- `apps/desktop/tests/checks.test.ts` and `e2e/whos-who.spec.ts`: every flow,
  also with the keyboard alone and at 800×600.

## Gaps

- **A lookalike that isn't in the table** gets no ID beside the name and no
  warning. If the badge was copied too, only comparing numbers helps.
- **A first contact can't be checked by Pooch.** Before you compare, a mark
  can't tell you anything.
- **A nickname ends a warning,** also if you gave it to the wrong person.
- **Checks are per device.** Your other computer doesn't know, because that
  would mean sending it.
- **A damaged file isn't announced.** The marks are just gone.
- **Whoever can change your files can add a mark.** The file isn't signed.
- **A person who gets a new identity** starts unchecked, and looks like
  somebody posing as their old one until you compare again.
- Blind mode still needs names that the server can't read
  ([spike 7](spike-7.md)).

## Not verified

- Windows and macOS, and how emoji look there. Some differ a lot between
  systems.
- Whether colour-blind people can tell the badges apart. The design doesn't
  need the colour, but nobody was asked.
- Real screen readers. The spoken names are tested as text.
- How long a deliberate copy takes. The numbers of tries are arithmetic; the
  times are estimates.
- Real networks and more than one machine.

# POC spike 13: notifications you control, private by default

Status: proof of concept. Not a product, not audited, not stable.

A notification says who and where, not what they wrote. You choose what
notifies you, for each community, channel, conversation and thread, and you
can mute any of them or all of Pooch for a while. Nobody is told. Nothing on
the wire changed.

## In plain words

- **You hear of** direct messages, mentions, replies in threads you started
  or wrote in, tasks someone gives you, requests from agents that you can
  answer, and people who removed each other when you decide.
- **You don't hear of** what you do on another device, messages that are
  deleted or rejected before they are told, or anyone who was removed.
- **After being away** you get one notification: "21 new messages while you
  were away".
- **Right-click a channel** (or press the menu key, or use the bell) for
  Everything, Mentions only or Nothing, and to mute it for 1 hour, for 8
  hours or until you turn it back on.
- **Do not disturb** is the moon beside your name. It has the same durations
  and stays visible while it is on.
- **For you** lists mentions, replies, tasks and open requests, newest first.
- **Clicking a notification** brings up Pooch at that message.

## What a notification shows

| Setting | Example |
|---|---|
| Who it is from, and where (default) | **Sam** Mentioned you in #games, Pack |
| Show message text in notifications | **Sam** Mentioned you in #games, Pack: bring dice? |
| Only "New message in Pooch" | **New message in Pooch** |

The operating system shows notifications outside Pooch and may keep them in a
list of its own, also after the message is deleted. Pooch can't take them
back. The settings say so.

- **The default leaves out more than message text:** thread and task titles
  (often a message's first words), what an agent asks, and who removed whom.
- **With text on,** spoilers show as ▒▒▒, links as "(link)", and formatting
  marks are left out. A group of several never shows text.
- **Text can't pass for the sender or the place.** The title is only ever a
  name, and the text comes after the real place, on the same line.
- The app's Rust side makes the words plain again, whatever the window sends:
  no line breaks, no hidden characters or ones that turn text around, no `<`
  or `>` (Linux desktops read those as formatting), at most 100 characters of
  title and 240 of text.

Someone can still choose a misleading *name*. The app marks lookalikes; since
[spike 14](spike-14.md) a notification does too ("Careful, lookalike: …").

## What notifies

| Level | In a channel | In a DM | In a thread |
|---|---|---|---|
| Everything | Every message | Every message | Every message |
| Mentions only | Mentions, tasks for you, requests, replies in threads you're in | Mentions, tasks, requests | Mentions, tasks, requests |
| Nothing | Nothing | Nothing | Nothing |

- **Defaults:** channels "Mentions only", DMs "Everything", threads
  "Everything" if you started or wrote in them, else like their channel.
- A place without its own choice follows the one around it: a thread its
  channel, a channel its community. A choice for a channel goes before the
  one for its community.
- **Muting always wins,** and covers what is inside: a muted channel mutes its
  threads, a muted community everything in it.
- **A task** notifies when someone else gives it to you, also when it comes
  back to you. Not when you take it yourself, and not for other changes.
- **A pending message** (not yet confirmed by the server,
  [spike 8](spike-8.md)) notifies once it is confirmed, not before: it may
  still turn out to be from someone who was banned. If it is rejected you
  never hear of it. The price is a short delay in that rare case. Unread
  counts and the list of threads leave it out until then, too.
- **Requests from agents and reviews don't get through a mute.** Muting means
  quiet. They still show in the app, in the channel and under "For you". A
  request that nobody answers runs out and nothing happens, which is the safe
  way round.
- Nothing notifies while the window is in front.

### After being away

The device knows when it has fetched everything it missed. What comes until
then is collected and told as one notification, with a number. Several
communities that catch up at about the same time share it. If you're looking
at Pooch by then, there is none.

### Not too many

- The first one comes at once. The next about the same channel (with its
  threads), or from the same person, comes after 30 seconds and says how many
  there were. While it goes on that grows to 1, 2, 4 and at most 5 minutes.
- **A person and their agents share one limit,** so running ten agents gets
  nobody ten times the attention.
- Everything together is held back after 4 in a minute, however many people
  take part.
- Held back isn't lost: it is counted in the next one.

## Do not disturb

It stops every notification from Pooch on this computer. It is local: it
isn't sent, and it doesn't change the presence others see. The count in the
window title stays, because that only shows when you look.

## What is stored, and where

In `desktop.json` in the Pooch data folder, with the drafts and read markers:
owner-only (0600 on Unix), **not encrypted**, like the rest of Pooch's local
data in this proof of concept. Under `notify`:

| Field | What |
|---|---|
| `show` | `text` or `little`. Missing for the default |
| `dnd` | When do not disturb ends, 0 for no end. Missing when off |
| `levels` | Community ID → ID of a channel, DM or thread (or the community) → `all`, `mentions`, `nothing`. Only where it differs from the default |
| `muted` | The same IDs → when it ends, 0 for no end. Gone when it is over |
| `seen` | Community ID → when you last looked at "For you" |

- No names, no text, and no record of notifications.
- Whoever can read that file learns which places you muted, by ID. The
  message logs beside it say more.
- Leaving, being removed or banned drops everything about that community.
  Deleting a community's data does too, the next time Pooch starts.
- Which message a click leads to is in memory only, for the last 64. The
  system gets a number, not an ID.

## The app

- **Muted places** don't turn bold, have a crossed-out bell and a grey count,
  and don't count in the title or beside the community. Alt+Shift+↑/↓ skips
  them.
- **The bell** is in the top bar and in a thread. The community's own is in
  its menu.
- **By keyboard:** Shift+F10 or the menu key on a channel, conversation,
  thread or community; arrow keys, Enter and Esc in the menu.
- **A mute can't outlast its time.** If the clock was set back so that the end
  is further off than 8 hours, the mute is over.
- **For you** is worked out from what is on this device each time it opens. It
  asks nobody and keeps no list of its own. It also has what came from muted
  places, because it only shows when you ask for it. What somebody wrote while
  being removed is listed without its text. At 800×600 it covers the
  messages.
- In a window under 1000 pixels the button for the keyboard shortcuts is
  hidden (Ctrl+/ still works), and a long channel name is cut off.

### Clicking a notification

The notification plugin Pooch already used reports clicks on the desktop, so
this needed no new dependency and no permission for the window. Where the
message is gone, it opens the channel. For several things in different
places it goes no further than what they share. According to the plugin's
source, Windows only reports a click while the notification is on screen, not
later from its list; on Linux it depends on the desktop.

## What was built

- `pooch-core`: `Thread.joined`, whether you started a thread or wrote in it
  (from any of your devices).
- `pooch-client`: `ThreadInfo.joined`, `TaskInfo.assigned_by` and
  `assigned_ts`, `Event::CaughtUp`, `is_catching_up`, `for_you`,
  `plain_words`.
- The app: `src/lib/notify.ts` (words and limits), `src/lib/notices.svelte.ts`
  (what notifies, levels, mutes), `src-tauri/src/notices.rs` (plain words,
  clicks), the menu, the settings and the list. One command of the app's own
  joined the capability: `for_you`. No new dependency, no plugin, and the
  window still has no notification permission.

## Tests

- `apps/desktop/tests/notices.test.ts`, with a clock the test moves: no text
  by default for every kind of notification, text with spoilers and disguises,
  each level and duration, do not disturb, tasks given, taken and given back,
  one notification after being away, floods from one and from many, your own
  messages, removed people, pending messages, restarts, leaving, and that
  choosing calls nothing but `set_prefs`.
- `apps/desktop/e2e/notices.spec.ts`: every flow in a real browser, by mouse
  and by keyboard, also at 800×600.
- `pooch-client` `tests/notices.rs`, over real Iroh on localhost: what was
  missed comes before `CaughtUp` and what is new after it, who a thread is
  for, who gave a task, and the list.
- `pooch-desktop`: the plain words, clicks, that what you mute is in
  `desktop.json` and no other file and adds nothing to the outbox, and a step
  in `--self-test`.

## Gaps

- A notification that was shown stays with the system. Pooch doesn't take it
  back when you read or delete the message.
- Muting is per device. Your other computer doesn't know, because that would
  mean sending it.
- ~~Lookalike names aren't marked in a notification.~~ They are since
  [spike 14](spike-14.md), where being wrong matters.
- Levels and mutes can't be set from the command line.
- "For you" is per community and has the newest 100.
- An edit that adds a mention doesn't notify.
- No reminders for due dates.

## Not verified

- A real notification on any system: how it looks, whether the system keeps
  it, and clicking one. Tests stop at the call that shows it.
- Windows and macOS.
- Real networks and more than one machine.
- Screen readers.

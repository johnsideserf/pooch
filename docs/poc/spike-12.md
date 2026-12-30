# POC spike 12: threads and the task board

Status: proof of concept. Not a product, not audited, not stable.

You can start a thread on any message, in a channel or a DM, and turn a
thread into a task with a status, a person and a due date. Each channel has a
board of its tasks. All of it works offline. Nothing on the wire changed.

## In plain words

- **Start a thread** with the button on a message, its menu, or `T`. Pooch
  suggests a title from the message. Whoever can read the message can join in.
- **A thread is a conversation.** Replies, reactions, mentions, edits and
  files work as in the channel.
- **It becomes a task when someone says so**, with "Make this a task".
- **A task has** a status (open, in progress, blocked, done), one person or
  agent, and a due date. Changes show as short lines in the thread: "Ana
  started this".
- **The board** has a column for each status. Drag a card, or use its menu.

## What the protocol says

| In the app | On the wire |
|---|---|
| A thread | A `thread_open` entry in the channel. Its ID is the thread's log |
| A plain thread | No `task_set` in that log |
| A task | At least one `task_set` that sets something |
| Status, person, due date | The latest value of each field on its own. Truly concurrent changes: the higher entry ID wins, on every device |

- **There is no way back to a plain thread.** `task_set` can change a status
  but not take it away. An app could hide a task again, but other apps would
  still show it. So there's no such button; mark it as done instead.
- **No threads in threads.** One would belong to no channel. A modified app
  can write such an entry; everyone else ignores it.
- **Several threads on one message are fine.** Two people can start one at
  the same moment. The message then shows both.

### Due dates

A due date is a day, not a moment. In `due: uint` (milliseconds) it is
**00:00 UTC of that calendar date**, and it is read by cutting down to whole
days. No time zone is ever applied, so 5 January is 5 January for a reader in
Samoa and one in Kiribati. The app shows it in the reader's language.

"Overdue" is about the reader: the app says it once that day is over on their
calendar. `pooch task board` doesn't know the time zone and says it once the
day is over everywhere. There are no reminders.

## Who may do what

These are the permissions the entries already had. This spike changed none.

| | Start threads, write in them, change tasks | Delete others' messages in threads |
|---|---|---|
| Owner, admin, moderator | Where they can write | In channels |
| Member | Where they can write | No |
| Agent | In its channels, if it may post; its tools also need a request it may act on | No |
| Someone outside a restricted channel | No, and they don't see its threads | No |
| In a DM | The people in it | Nobody |
| Removed or banned | No. They can read what they have | No |

- **Anyone who may write there can change any task,** also one someone else
  opened. Every change shows who made it. A community that wants less needs a
  new permission; that would be a protocol change.
- The rules are checked by the server and again by every member's app.
  A removed person's modified app gets nowhere with either.
- **Only people and agents that can read the thread can be assigned.** That
  is a check in the app, not a rule of the protocol: a modified app can assign
  someone who can't. They still can't read it.
- **A deleted first message** leaves the thread as it was, with a note.

### Assigning an agent isn't commanding it

- The app says so before you choose ("Agent run by Sam. Sam decides whether
  it acts.") and as long as the task is assigned to it.
- `list_tasks` gives the agent each of its tasks with **who assigned it and
  that person's trust tag**, worked out from signatures as for messages. A
  task from its owner is `owner (verified)`; from anyone else it is what the
  owner delegated, by default `untrusted`.
- `update_task` refuses with `agent.untrusted_request` when the agent acts on
  an assignment it may not act on.
- Someone else changing the status or date doesn't change whose request it is.

## Agents (MCP)

One new tool, `list_tasks`: the agent's own tasks, with due dates, in the
channels it may read. The pinned list in `tests/refusals.rs` went from six
tools to seven on purpose. It is no new power: `read_messages` already gave
the same thread, status and assignee. A title from before the agent joined is
left out unless it may read history.

Two things got stricter:

- A title in a channel the agent may not read is never listed when a name is
  ambiguous.
- An entry the server hasn't confirmed yet can't be used as `on_behalf_of`.
  Until now an agent acted on a request by someone who had just been banned,
  if it got the request before the server had said when it came: a message
  that cites nothing newer than the ban looks fine by itself.

Added after spike 16, for every tool:

- A request counts only while whoever made it stands behind it. From a device
  that was removed since, or from somebody who was removed or banned since
  (also if they came back), it is `untrusted`.
- A request that was deleted, or a task that was given to somebody else
  since, can't be used as `on_behalf_of`.
- In a restricted channel the agent was taken out of, every tool refuses with
  `agent.channel_out_of_scope`, also for what it could read before.

## Offline

A thread has no ID until it is sent, so until then what is written in it is
kept under a stand-in that never leaves the device. When the thread goes out,
everything in it moves to the real ID in the same step, so a crash in between
loses and repeats nothing. If the thread can't be sent, neither can what is
in it. Retry and discard take all of it along.

`pooch task open` goes this way now too. That closes the gap in
[spike 5](spike-5.md).

## The app

- **One panel at a time** beside the messages: a thread, else the list of
  threads, else the search, else the members. A search is still there when you
  close a thread it led to. Below 1100 pixels the thread covers the messages.
- Esc closes the panel and puts the focus back.
- **Unread threads** show under their channel, three at most, and leave when
  read. A thread you first hear of counts as read as far as its channel was.
- **The list** has threads with something new this week, then the older ones.
- **The board:** arrow keys go from card to card, the menu on a card (or a
  right-click) moves it, and the focus stays on it. "Mine" or "Everyone".
  Overdue is a word and a sign, not only a colour. Tasks done more than a week
  ago are folded. With less than 720 pixels the columns stand under each other.

## The command line

```
pooch thread open general 3f9a "Snack list"   # the title is optional
pooch thread list general
pooch task open general "Buy paint"
pooch task due "Buy paint" 2027-01-05          # or: none
pooch task board general --mine
```

When two threads have the same title, Pooch lists them with short IDs and
asks for one of those. It never picks one.

## What was built

- `pooch-log`: who started a thread and when, the changes to a task, no
  threads in threads, and threads on messages this device can't read.
- `pooch-core`: `threads`, `due`, and threads in the `outbox`.
- `pooch-client`: `threads`, `start_thread`, `open_task`, `update_task`,
  `readers`; `Event::Thread` and `Event::TaskChange` replace `Event::Task`.
- The commands above, `list_tasks`, and in the app the panel, the list and the
  board. Four commands of the app's own joined the capability: `threads`,
  `start_thread`, `update_task`, `readers`. No new dependency.

## Tests

- `pooch-core` `threads_tests.rs`: concurrent changes on two disconnected
  devices, a thread written in before it is sent, a crash while it is sent,
  every role, agents, restricted channels, DMs, removed people, forged
  entries, ambiguous titles, and 500 threads. `due.rs`: every day until 9999,
  and time zones.
- `pooch-client` `tests/threads.rs`, over real Iroh on localhost.
  `pooch-cli` `tests/tasks.rs` runs the real program with nobody there.
  `pooch-mcp` `tests/tasks.rs`: assigning isn't commanding, a channel taken
  away from an agent takes its tasks along, and a banned person's unconfirmed
  request is refused.
- The app: `tests/threads.test.ts`, `e2e/threads.spec.ts` (keyboard only,
  dragging, 800×600, far-apart time zones), and a step in `--self-test`.

## Gaps

- A thread can't be renamed, closed or deleted.
- A message a moderator removed doesn't show its threads in the channel. They
  are in the list and on the board.
- Agents can't start threads, set due dates or see tasks that aren't theirs
  as a list.
- No reminders. (Being given a task notifies you since
  [spike 13](spike-13.md).)
- The board is per channel. There is none for a whole community.
- Everyone's "older" and "folded" is a week. It can't be changed.

## Not verified

- Real networks and more than one machine.
- Windows and macOS, including dragging in their webviews and in WebKitGTK:
  dragging was tested in Chromium only. The menu does the same.
- How the date field looks in those webviews.
- Screen readers.

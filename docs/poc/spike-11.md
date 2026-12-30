# POC spike 11: searching on your own device

Status: proof of concept. Not a product, not audited, not stable.

You can search your messages, and files by their name. Only the messages on
this device are searched, and nobody can tell that you searched. This spike
also closes two gaps of [spike 9](spike-9.md): files you added to a message
but didn't send no longer vanish without a warning, and downloaded files
have a limit and a clear button.

## In plain words

- Ctrl+F (Cmd+F on macOS) or the Search button opens a panel beside the
  messages. Clicking a result, or Enter, goes to that message in its place.
- Pooch looks only through what this computer already has and what you may
  read. It asks nobody, sends nothing and remembers no searches.
- If some messages can't be read here or haven't arrived yet, the panel says
  so. Otherwise it says nothing about it.

## What can be found

A result comes from the same view that shows the channel. What a reader
isn't shown can't be found.

| Message | In a search |
|---|---|
| Edited | Only its current text |
| Deleted by its author, or by a moderator | Not found |
| Edited or deleted by you while offline | As on your screen: the new text, or gone |
| Refused by the community | Not found |
| Not confirmed yet ("pending") | Found by its text, not by its files, which aren't shown yet either |
| Still waiting to be sent | Not found until it is sent |
| Written around its author's removal | Found, but the result doesn't show what it says, like in the channel |
| In a restricted channel you were taken out of | Not found, although this device still holds it |
| In a DM | Found by the people in it. Not by the owner or the server |
| In a task | Found, with the task's name |
| Hidden parts (`\|\|like this\|\|`) | Found, but covered in the result |
| No key for it on this device | Counted, not shown |

Someone who was removed or banned can still search what is on their device.

## How words match

- Upper and lower case and accents don't count, either way round: `creme`
  finds "Crème", and `CRÈME` finds "creme". `strasse` finds "Straße".
- A word matches from its start: `gard` finds "garden", `arden` doesn't.
- Several words must all be there, in any order, in the text or a file name.
- `"game night"` in quotes finds exactly those words in that order.
- Chinese, Japanese, Thai and other scripts written without spaces, and
  emoji, match anywhere.
- Newest first, by the time on the message. A page starts after the last
  result of the one before, so new messages don't move or repeat anything.

## Filters

Three, as controls or typed: `from:ana`, `in:general`, `has:file`. Names
with spaces go in quotes. `from:me` is you, `in:@ana` is your DM with Ana.
Two people under From mean either of them.

**A name that could be two people is never guessed.** Names are compared
like lookalikes are (spike 7), so "Ana" and one written with a Cyrillic "а"
are the same. If more than one person fits, nothing is searched; the panel
lists them with badge and key name, and you choose. An exact name comes
before the start of a longer one.

## Privacy

- **Nothing is sent.** Searching happens in the member core without the
  network. Neither the server nor other members can see that it happened.
- **Nothing is written.** There is no word list on disk, no log line and no
  search history. What was typed is gone when the panel closes.
- **In memory only,** from the first search until the community closes. A
  channel you are taken out of leaves memory at the next search.
- `pooch search` opens the profile without connecting. A search from the
  command line doesn't even show that you were online.
- Agents have no search tool. The list of their tools is unchanged.

While the app is open, its memory holds your messages as readable text once
you have searched. Someone who can read that memory can already read the
keys and the messages.

## Not freezing chat

The first search opens every message once. It does that in steps of about
12 ms between which chat goes on. After that a channel is put together again
only when something in it changed. If the device gets or loses keys,
everything is opened again.

Measured once with 20,000 messages in one channel, in a build **without**
optimisation on one Linux machine (`twenty_thousand_messages`):

- Getting ready for the first search: 1.1 s in 72 steps, about 30 MB of
  memory.
- The longest step, at the end, puts the whole channel together and holds
  chat up for 0.2 s. It grows with the size of a channel.
- Each search after that: about 4 ms, with 0 to 11,111 results.
- The first search after a new message in that channel: 0.2 s.

## Going to a message

- If the message isn't loaded, the app gets the 50 messages around it and
  shows them instead of the newest ones. Scrolling down loads more until
  they meet the newest, then they are one list again.
- "Jump to present" and sending a message go back to the newest.
- Looking at old messages doesn't mark anything as read.
- The message is marked for two and a half seconds and has the focus. In a
  narrow window the panel closes, because it would cover the message.
- A message deleted in the meantime gives "That message isn't here any
  more."

Keyboard: Enter goes to the first result, the arrow keys move through them,
Esc closes the panel and puts the focus back where it was. The magnifier
used to open the quick switcher (Ctrl+K). That one has an arrow now.

## Files you added but didn't send

- Closing the window asks first, names the channel, and "Stay" has the
  focus. Without such files it closes at once.
- They stay in their channel while you look at others or at another
  community.
- If the window hangs and can't ask, pressing close again closes it.
- No new Tauri permission: two commands of the app's own (`set_unsent`,
  `close_window`).

## Downloaded files

- At most **2 GB per community**. Settings show how much is used, change the
  limit and have "Clear downloaded files". `pooch files`,
  `pooch files --limit 5` and `pooch files --clear` do the same.
- Over the limit, files that weren't sent, downloaded or opened for longest
  go first.
- Never removed: files being sent (also those marked "not sent"), downloads
  that are running, and files being read. The limit also leaves alone what
  was used in the last minute.
- **The server's files are never touched,** also when the host uses the app
  on the same computer. The server keeps its own folder and its own list.
- A removed file is downloaded again when someone opens it, if the community
  still has it. Someone who was removed is told that it won't be.
- The smallest limit is 100 MB, the usual largest size of one file.

## What was built

- `pooch-core` `search`: `text` (matching and marking), `filter` (what was
  typed), and the index. `files/kept`: limit and clearing.
- `pooch-log`: how many unreadable entries are messages. Views no longer go
  through all reactions once per message.
- `pooch-group`: a counter that tells when the keys on this device changed.
- `pooch-client`: `search`, `messages_near`, `kept_files`, `set_kept_limit`,
  `clear_files`, `open_offline`.
- The commands above, the panel, the closing question and the settings.

`unicode-normalization` is a new direct dependency of `pooch-core`.

## Tests

- `pooch-core` `search/tests.rs`: the rules in the table above, no
  frames and no changed file on disk because of a search, names that two
  people have, pages while messages arrive, and 20,000 messages.
  `text.rs` adds random texts.
- `pooch-core` `files/tests.rs`: order of removal, also after a restart;
  what is never removed; the server's files on the same computer.
- `pooch-client` `tests/search.rs` over real Iroh on localhost: searching
  without the server ever seeing a connection, chat during a first search,
  clearing and downloading again. `pooch-cli` `tests/search.rs` runs the
  real program with nobody there.
- The app: `tests/search.test.ts`, `e2e/search.spec.ts` (keyboard, focus,
  going to a message far back), and a step in `--self-test`.

## Trade-offs

- **The first search takes a moment** on a long history, because nothing is
  prepared on disk. A list of words on disk would be faster, and would be a
  second copy of what you read.
- **Closed means forgotten:** the first search after a start is the slow one
  every time.
- **Times are the authors' own clocks,** so a wrong clock puts a message in
  the wrong place in the results.
- **A word in a folded message** can be tested for: the result shows that
  the word is in it. It is the reader's own device, and one click shows the
  whole message in the channel.

## Gaps

- Results leave out the marks for bold, struck-through text and code, but
  show the rarer ones (`*slanted*`, `> quoted`, code blocks) as typed.
- Quitting in another way than closing the window (Cmd+Q on macOS, logging
  out, `kill`) doesn't ask about files that weren't sent.
- Messages waiting in the outbox aren't searched.
- One community at a time. No dates as a filter.
- The limit counts a file that has only partly arrived in full.

## Not verified

- Real networks and more than one machine.
- Windows and macOS, including Cmd+F and the closing question in a real
  window. The self-test checks the closing question without a window.
- More than 20,000 messages in one community.
- Screen readers.

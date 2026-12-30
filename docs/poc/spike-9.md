# POC spike 9: files and pictures

Status: proof of concept. Not a product, not audited, not stable.

People can send files and pictures in channels, threads and DMs, from the
desktop app and the command line. Files are encrypted on the sender's
device, and the server stores and serves only encrypted bytes. In a DM the
server has no way to open them. In a channel it has the same access as to
the messages (spike 4: the server is a member of every channel's group),
so a dishonest server could open a channel's files, as it could read the
channel's messages.

## The design in plain words

1. You attach a file. Pooch works out what it is from its content, removes
   hidden details (where a photo was taken) if it can, makes a small
   preview, and encrypts all of it on your device under a fresh random key.
2. Your message waits in the outbox while the encrypted pieces go to the
   community's server. Only when the server has confirmed the complete
   file is the message itself sent. So nobody sees a message whose file
   isn't there.
3. The message, which is encrypted like any other, carries the file's name,
   size and key. Next to it, readable by the server, is only the file's
   **ID** (a hash), so the server knows which stored bytes belong to which
   message.
4. Someone who opens the channel asks the server for the pieces. The server
   checks, for every request, that they may read that message now. Knowing
   the ID is not enough.
5. Deleting the message tells the server to delete the bytes.

## Encryption

- One file, one fresh random 32-byte key. The preview is a second file
  with its own key.
- The file is cut into **chunks** of 28 KiB (28,672 bytes). Each is sealed
  with ChaCha20-Poly1305 (`pooch-crypto::aead::seal`, already used), with
  the chunk's index as the nonce counter. A key is used for exactly one
  file, sealed once, so a nonce never repeats.
- The associated data of every chunk is
  `["pooch file chunk v1", index, chunk count, file size]`. A chunk moved,
  dropped, cut off or taken from another file doesn't open: another file
  has another key, and a different position, count or size changes the
  associated data.
- The key, name, type, size, picture dimensions, description and preview
  reference are in the encrypted message body (`message.attachments`).

## Addressing

- Every sealed chunk is named by its BLAKE3 hash. The hashes are grouped
  into **pages** of 896 (one page is 28 KiB), and the **manifest** lists
  the file size and the BLAKE3 hash of each page. The file's ID is the
  BLAKE3 hash of the manifest.
- So everything that crosses the wire (manifest, page, chunk) fits in one
  30 KiB frame and is checked against a hash the receiver already trusts
  before it is stored or used. There is never a buffer of unverified data.
- The manifest's own limits: at most 896 pages, so a file is at most about
  21 GiB whatever a host sets.

**Why 28 KiB and not the outline's 256 KiB.** A 256 KiB chunk has to be cut
into nine frames, reassembled in memory and only then checked; a lost or
forged frame wastes the lot. A chunk that fits one frame is checked by
itself, resumes at single-frame granularity, and works the same on the
in-memory transport, Iroh and (later) Veilid. The cost is a longer hash
list (32 bytes per 28 KiB, 0.1%), which is why it is split into pages.

## Transfer: why not iroh-blobs

Looked at: iroh-blobs 0.105.0 (its source and dependency list).

For it: verified streaming (bao), resumable ranges, maintained by the
people who make our transport, and its provider can ask our code to allow
or refuse each request (`EventMask` with `RequestMode::Intercept`).

Against it, for this project:

- **It needs a real Iroh connection.** The provider and the getter take
  `iroh::endpoint::Connection` and QUIC streams and run as Tokio tasks.
  Our simulator and in-memory network are single-threaded, tick-driven and
  have no streams. Every crash, partition and authorisation test here
  would have to run over real sockets.
- **It isn't made of 30 KiB frames.** It streams 16 KiB groups interleaved
  with tree hashes on a byte stream. The frame floor (protocol-outline
  §12) exists so that Pooch can move to Veilid later.
- **It authorises by connection and hash.** That can be made to work, but
  the decision needs our session (which identity signed in on this
  connection), kept in step between two protocols on two ALPNs.
- **Uploads are the weak side.** `push` is off by default and has no quota
  or "who may still upload" notion; we would write that part anyway.
- **It competes with chat.** It uses its own streams and sends as fast as
  QUIC lets it. We need file traffic to give way.
- It brings its own store (redb) and RPC layer (irpc), some 15 direct
  dependencies we don't have, to replace about 600 lines.

So file pieces travel on Pooch's own connection, as a third channel byte
(`CH_FILE = 2`) beside sync and control. If large communities later need
direct member-to-member transfer, iroh-blobs is worth a second look: the
stored format (hash-named pieces) doesn't rule it out.

### Messages

| | |
|---|---|
| `Begin { id, manifest }` | client: I want to upload this file |
| `State { id, pages, chunks }` | server: these ranges are still missing (none: complete) |
| `Put { id, part, bytes }` | client: one page or chunk |
| `Got { id, part }` | server: checked and stored |
| `Get { id, part }` | client: send me the manifest, a page or a chunk |
| `Data { id, part, bytes }` | server: here |
| `Refused { id, code, message }` | server: no, and why in plain words |
| `Drop { id }` | client: I cancelled this upload |
| `Limits { max_file }` | server, on sign-in: the per-file limit |

Every message can be lost, repeated or reordered: they only move the state
forward, and the client asks again after a timeout.

### Giving way to chat

All frames to a peer share one queue, so a chat message waits behind
whatever file data is already queued. The client therefore keeps only a
few pieces in flight, and adjusts that number by **delay**: it notes the
shortest round trip it has seen, and as soon as answers take more than
150 ms longer than that (a queue is building somewhere), it halves the
number in flight; otherwise it adds one per round. Never fewer than 1,
never more than 32 (under 1 MiB). It is the idea behind LEDBAT, in the
simplest form that works with our 50 ms tick. Uploads and downloads are
paced separately. The server answers at most 64 file requests per peer per
tick.

## What a message with files looks like to the server

A sealed entry gets one optional, readable field next to its ciphertext:

- on a message with files: the list of file IDs (each with its preview's
  ID), and for a re-post the message's first entry ID;
- on a deletion of a message with files: that message's ID.

**Why in the clear, and why in the signed entry.** In a DM the server has
no key, so it can't read which files a message uses or which message a
deletion names. Telling it in a side message would work until one is lost:
the server's idea of what is in use would then depend on who was connected
when. In the signed log it is the same for everyone, survives any crash or
restart, and is bound to its author. A reader checks that the readable
list matches the encrypted one and doesn't show the message otherwise.

This is a new optional field; entries without files are byte-for-byte what
they were.

## Who may fetch

For each `Get`, from an authenticated session, the server requires all of:

1. The person is a member now, and this device is still theirs.
2. Some accepted, undeleted message uses the file, was written by the
   person who uploaded the file, and is in a log this person may read now
   (channel, restricted channel, DM). Pending and rejected messages
   (spike 8) don't count.
3. **History.** With history off ("from join"), they could already read
   that channel when the message was written: the community's state at the
   message's own `auth_heads` included them. That also keeps files closed
   that were posted while a channel was restricted without them, after it
   is opened again. With "last N days", or that many days before they were
   last let in: into the community, or into the channel if that was later.
   Like the messages' keys, this rounds out to whole weeks.
4. **An agent** also needs `can_read_attachments` from both its owner and
   the admins, access to the channel, and `can_read_history` for anything
   from before it could read the channel.

The uploader condition in 2 closes a hole: otherwise anybody who learnt a
file ID could post a message naming it in a channel of their own and so
grant themselves access.

Every refusal says the same thing ("not available to you"), so asking
doesn't tell an outsider whether a file exists.

## Limits, enforced by the server

- **Per file:** 100 MB by default. The host changes it in the desktop app
  (Connection, "Files") or with `pooch host --max-file <MB>`. Checked on
  `Begin` from the size in the manifest; every chunk must then have
  exactly the length that size implies. 1 MB is 1,048,576 bytes here.
- **Per message:** 10 files. It is part of the entry format, so an entry
  with 11 is refused by everybody, the server included.
- **Previews:** 256 KiB. The server can't tell a preview from a file (it
  sees two IDs), so the receiver checks this before it downloads one.
- **In total:** 10 GB by default (`--max-storage <GB>`). The whole size is
  reserved when an upload begins. When full: "This community's file
  storage is full (10 GB). An admin can delete old files or raise the
  limit."
- **Unused uploads:** bytes that no accepted message uses are deleted 24
  hours after the last progress (7 days after they were begun, at most).
  One member can have at most 40 such files, and at most ten full-size
  files' worth of bytes or a quarter of the total storage, whichever is
  less (one file may always use what it needs). A message whose files
  can't fit in that share together says so after about a minute instead
  of waiting for ever.
- `pooch doctor` (and the app's check-up) notes it from 80% full and calls
  it a problem from 95%.

## Deleting

- The deletion entry names the message, so the server drops that message's
  use of its files. A file nothing uses any more is deleted at once. The
  server accepts it from the author, or from a moderator or above: the
  same people whose deletion readers honour, in DMs too.
- Members' apps delete their cached copies when the deletion syncs, unless
  another message still uses the same file.
- **Honest limits.** Someone may already have saved the file, taken a
  screenshot or run a modified app that keeps everything. A member who is
  offline keeps their cached copy until they sync. A deletion from a
  modified app that leaves out the message ID hides the message but leaves
  the (unreadable) bytes on the server.

## Pictures

- The type is decided from the first bytes. JPEG, PNG, GIF and WebP are
  pictures. SVG and HTML are recognised and treated as files, never shown.
- Before decoding, dimensions are read from the header: more than 50
  megapixels, or more than 16,384 on a side, and Pooch doesn't decode it:
  the file is sent and shown as a plain file. The decoder also runs with a
  memory limit.
- The preview is at most 480 pixels on its longer side: JPEG, or PNG when
  the picture has transparency. It is made from pixels only, already
  turned the right way up, so it can't carry metadata.
- The receiver repeats the checks on the decrypted bytes: type from
  content, dimensions from the header. Bytes that aren't one of the four
  picture types are never handed to the web view.

## Hidden details in files

- JPEG: every APP and comment segment goes except JFIF, Adobe and the
  colour profile. PNG: only the chunks that draw the picture stay. WebP:
  EXIF, XMP and unknown chunks go. GIF: comments, plain text and unknown
  application blocks go; the loop count stays. The pixels are untouched
  (no re-compression).
- A photo's "turn me 90 degrees" flag lives in the metadata. If it was
  set, Pooch writes back a minimal EXIF block holding that one number and
  nothing else, so the picture still appears upright.
- Anything after the end of the picture (phones hide a video, or a second
  photo with its own GPS position, there) is cut off.
- For types Pooch can't clean (HEIC, TIFF, PDF, video, audio, Office and
  archives), and for a picture it can't parse, it says before sending:
  "This file may include details such as where it was taken."
- "Keep original" sends the exact bytes. It is asked per send and starts
  off every time.

## File names

The name is untrusted, on the way out and again on the way in: only the
last path part, no control, bidirectional or invisible characters, no
characters Windows forbids, no reserved Windows names, no leading or
trailing dots or spaces, at most 120 characters with the extension kept.
`photo.jpg.exe` is shown whole, and the extension that counts is shown
again on its own on the file card. Saving writes to a new file (`name
(1).ext` if taken), never overwrites, never opens it, and never marks it
executable.

A saved file carries the system's "from the internet" mark, so opening
`photo.jpg.exe` brings up the usual warning:

- **Windows** (app and command line): Pooch writes the `Zone.Identifier`
  stream (`ZoneId=3`) on the finished file. Where the file system has no
  such streams (many USB sticks), the file is saved without it.
- **macOS** (the app only, not the command line): the app's `Info.plist`
  sets `LSFileQuarantineEnabled`, and the system marks every file the app
  writes. That includes Pooch's own data files, which is harmless: the
  mark matters when something is opened from Finder or started as a
  program, and Pooch starts no other programs and only reads and writes
  its data.
- Linux has no such mark.

## What the server sees, and what it can do

In the clear, for every file: its size (to the byte), its ID and piece
hashes, who uploaded it and when, which message and channel or DM it
belongs to, that a message has files and how many (a preview shows as a
second, small one), who fetches it and when, and when it is deleted.

**Other members' devices** hold the signed entries too, also of DMs and
channels their owner isn't in. So a modified app can see that a message there
has files, how many, and their IDs. The server refuses it the pieces, and it
has no key.

Not visible to the server: in a DM, the name, type, description, dimensions and
content. In a channel it holds the channel's keys, as for messages
(spike 4), so it could open those; Pooch's server code doesn't.

A dishonest server can refuse to store or serve a file, say it's gone,
keep the bytes after a deletion, or give the bytes to somebody who isn't
allowed them (who still needs the key from the message to open them). It
can't change a file, swap one for another, or cut one short unnoticed.

**A removed member** can't fetch anything any more, not even with the IDs
and keys they already have. They keep what their device had downloaded or
saved.

## The desktop app

- **Getting a file in.** The window has no access to the disk. A picked,
  pasted or dropped file is read with `File.slice` in 1 MiB pieces and
  handed to Rust one at a time as raw bytes; Rust writes them to a private
  folder (`attaching`, emptied at every start). A big file is never whole
  in memory on either side. No dialog, file system or clipboard plugin.
- **Previews before sending** are made in Rust and drawn on a canvas from
  bytes, so no `blob:` or `data:` source is needed.
- **Pictures on messages** come through one scheme, `pooch-file:`. An
  address names a community, a message and a file number, never a path. The
  handler answers only for a picture on a message of an open community
  that this person can read, takes the type from the content, and sends
  `nosniff`, `no-store` and a policy that allows nothing.
- **Content policy.** `img-src 'self' pooch-file:` and nothing else new.
  WebView2 can't use custom schemes directly and spells the same thing
  `http://pooch-file.localhost`, so Windows has its own two lines in
  `tauri.windows.conf.json` with that one host. It never leaves the
  computer.
- **Only previews load by themselves**, when their message is on screen.
  The full picture loads when you click it, other files when you save.
- **Saving** goes to the Downloads folder, from Rust, and the card says
  where.
- **Pending messages** (spike 8) say that they have files and show nothing
  of them, not even names. Flagged messages hide their files with their
  text.

## Command line and agents

- `pooch send-file <channel> <files…> [--text …] [--describe …]
  [--keep-original] [--yes]`: warns, and asks, before a file whose details
  it can't remove. `pooch save-file <channel> <name or code> [--to
  folder]`: into the current folder unless told otherwise. Both show
  progress.
- `pooch agent allow-files <agent>` and `deny-files`, for its owner and for
  admins. It takes both. The app has the same on the agent's card.
- Over MCP an agent with the permission sees each file's name, type and
  size, and can call `read_attachment`: pictures and plain text only, with
  a size cap, always labelled untrusted, whoever sent it (your own photo of
  a sign can carry someone else's instructions). Without the permission it
  sees "has attachments you can't read", and the server refuses it the
  bytes.

## What was built

- `pooch-wire`: `file` (manifest, pages, IDs, file messages, limits),
  `message.attachments`, and the readable references on sealed entries.
  Golden vectors in `tests/golden.rs`.
- `pooch-files` (new): sealing, names, types from content, cleaning,
  previews, the store on disk, preparing and saving. Uses `image` and
  `img-parts`, pinned.
- `pooch-core` `files`: the server's side (who may fetch, limits,
  clean-up), the member's side (uploads, downloads, resume, pacing), and
  the outbox rule that a message waits for its files while others pass it.
- `pooch-log`, `pooch-group`, `pooch-doctor`, `pooch-client`, `pooch-cli`,
  `pooch-mcp`, and the desktop app with its pretend backend.

Found and fixed on the way:

- `pooch-sync`: a server could miss its own heads statements (spike 8).
- The desktop app's "Delete message" button threw an error and deleted
  nothing.
- The message list didn't stay at the newest message when the composer
  grew, and could take a change of size for someone scrolling up.

## Tests

- `pooch-files` unit tests: tampered, reordered, truncated and swapped
  chunks and wrong manifests are refused; GPS details in JPEG, PNG and
  WebP come out and the picture stays upright; "keep original" is
  byte-identical; huge declared dimensions, SVG and HTML named `.png`,
  hostile names, empty files, exactly the limit and one byte over.
- `pooch-core` `files/tests.rs`, each its own test, with modified clients
  that know every hash: a non-member, a removed member, someone outside a
  restricted channel or a DM, an agent without both permissions, a member
  who joined with history off, someone shut out of a channel while it was
  restricted, and anyone reaching back past "last N days" all fail to
  fetch. Limits, clean-up,
  resume at a random piece and across restarts, offline then sent, the
  deletion rules, chat latency during a large transfer, pending and
  rejected messages.
- A property test over random drops, partitions and crashes: a file
  arrives intact or its message isn't shown (`PROPTEST_CASES`).
- `pooch-client` over real Iroh on localhost, `pooch-cli`, `pooch-mcp`,
  and the desktop commands over Tauri's IPC, picture scheme included.
- The app's `--self-test` sends a picture to a second app and compares
  bytes.
- Vitest and Playwright for the window, one of them under the real content
  policy. The run writes screenshots to
  `docs/ui/screens/`, which isn't in the repository.

## Trade-offs

- **"From join" and messages crossing a join.** Someone who joins with
  history off can read a message its author sent without knowing about the
  join (spike 4), but not open its file: the server goes by what the
  message's author had seen.
- **Slow uplinks.** A chat message can wait for the one file piece already
  on its way (28 KiB: about 2 seconds at 128 kbit/s).
- **Clear references.** The server learns which messages have files, in
  DMs too. Without that it couldn't delete a DM's files.
- **Pictures over 32 MiB** are sent as plain files, without a preview.

## Gaps

- A member's cache of downloaded files only shrinks when messages are
  deleted. There is no size limit or "clear" button.
  (Both came with [spike 11](spike-11.md).)
- A modified app can post a message that names a file it never uploaded
  (others see that it isn't available), or a preview that shows something
  else than the full picture.
- Attachments not yet sent are lost when the app closes, with no warning.
  (Closing the window asks since [spike 11](spike-11.md).)
  Once sent, a message and its files survive a restart.
- On macOS, files saved with the command line get no "from the internet"
  mark.
- The doctor looks at the storage limit, not at the free space on the
  disk.
- The server writes files on its main loop. A slow disk would slow chat.
- The window offers "Delete" only on your own messages; moderators can't
  delete others' there yet.

## Not verified

- **On a real display:** that WebKitGTK, WebView2 and WKWebView draw
  pictures from the scheme, and paste and drop into the real window. The
  window was tested in Chromium with a pretend backend, and the scheme's
  answers from Rust, but not the two together on a screen.
- Windows and macOS builds, including the Windows content policy and the
  "from the internet" marks on both. Only Linux was run here. CI runs the
  test for the Windows mark; on macOS only the setting is tested.
- Real networks and slow links: latency was measured in the simulator, and
  real Iroh only on localhost.
- Files near 100 MB or larger end to end, and a storage folder near 10 GB.
- Cleaning was tested on files made in the tests, not on a collection of
  photos from real cameras and phones.

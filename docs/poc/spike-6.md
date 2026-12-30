# POC spike 6: the desktop app

Spike 6 is the first app people can use without a terminal. It's a desktop window in the familiar layout of a community chat app: a rail of communities on the left, then channels, then messages, then members. In it you can:

- start a community or join one with a link;
- chat in channels and DMs;
- see who's there.

It runs on the same Rust core as the CLI, through `pooch-client` (spike 5).

Principle #1 (protocol-outline §2) still rules. Starting a community asks at most four questions, joining asks two, and every error is a plain sentence plus one thing to do.

![The window today, dark theme](../images/approval-dark.png)

## What was built

| Where | What |
|---|---|
| `apps/desktop/src-tauri` (crate `pooch-desktop`) | The thin Rust side. It has 30 Tauri commands, each calling one `pooch-client` method, and forwards each open community's event stream to the window as Tauri events. It also holds the app's own settings file (`desktop.json`), owner-only and size-capped. `--self-test` checks it all without a window. |
| `apps/desktop/src` | The window: Svelte 5 + TypeScript + Vite, with hand-written CSS (no UI kit), a dark theme by default and a light one. |
| `apps/desktop/src/lib` | Pure, unit-tested logic: message grouping and day dividers, the markdown renderer, unread counts, composer keys and mentions, outbox overlay, quick-switcher matching, and doctor findings in app words. |
| `apps/desktop/src/lib/mock` | A pretend backend behind Tauri's mocked IPC. It serves `pnpm dev:mock`, the component tests and Playwright. It is never part of the real app: the production bundle leaves it out. |
| `pooch-core`, `pooch-log` | Mentions are wired end to end. The wire field `Message.mentions` already existed, but nothing filled it in or read it back. `MemberCore::label()` gives what *others* call a person (never "you"). |
| `pooch-client` | `post()` takes a `NewMessage` (text, reply-to, mentions by ID or handle). `MemberInfo.handle`, `MessageItem.mentions`/`mentions_you`, `OutboxEntry.target`/`reaction_on`, `Host::reach_info()` and `Host::status()` (who's connected), and `Client::doctor_fix()`. A running host's console events are drained, so they don't pile up. |

### What you can do

- **First run.** You choose between two big buttons.
  - **Start a community** asks:
    1. its name;
    2. an icon colour or emoji (optional);
    3. whether people who join later can read earlier messages;
    4. your name (optional).

    It's then hosted on this computer, and the app says in plain words how far it reaches ("Your router opened a port for Pooch, so friends can join from anywhere") with the one thing to do if it doesn't. Next it shows an invite link.
  - **Join with a link** asks for the link and, optionally, your name.
- **Layout.**
  - **Rail.** Community icons, an unread pill, a mention badge, and "+".
  - **Sidebar.** The community menu has Invite people, Create channel, Message someone, Connection, and Your name and icon. There's a hosting switch if this computer hosts the community. Channels are listed with a lock on restricted ones, unread ones in bold, and mention counts. DMs come under their own heading. You are at the bottom with your settings.
  - **Message pane.**
    - Messages are grouped by person (7 minutes, the same day) with day dividers and a "New" line.
    - The hover bar has react, reply, edit (yours) and more (copy text, copy ID, delete).
    - Each message shows "Sending…" or "Not sent" with Retry and Discard, "(edited)", reactions, and a reply preview.
    - Older history loads as you scroll up, and "Jump to present" brings you back.
    - Messages that mention you are highlighted.
  - **Composer.** Enter sends, Shift+Enter makes a new line, and Up in an empty box edits your last message. Typing @ lists people to mention, and each channel keeps its own draft.
  - **Member list.** People are grouped online/offline when this computer hosts the community, otherwise by role. Agents get a badge and "run by" their owner. Click someone to message them.
  - **Top bar.** The channel name and topic, a chip when not connected that says why as far as that can be known (since the [first test round](test-round-1.md)), and buttons for the quick switcher, the member list and the shortcuts.
- **Community actions.**
  - Create a channel, open or "only some people".
  - Rename a channel, and add or remove people in restricted ones.
  - Start a DM, including a group DM.
  - Make an invite. It shows "Works for 7 days, for 5 people." with a choice of 1, 7 or 30 days and 1, 5, 25 or any number of people, plus Copy.
  - Use the Connection panel. It shows the connection in words, a "Work offline" switch, hosting reach and its one action, and a check-up with one action per finding (and a **Fix it** button where the doctor can fix it itself).
- **Keyboard** (Ctrl+/ lists them):
  - Ctrl+K jumps anywhere. Start with `#` for channels, `@` for DMs, `*` for communities.
  - Alt+↑/↓ moves between channels, Alt+Shift+↑/↓ between unread channels, and Ctrl+Alt+↑/↓ between communities.
  - Esc closes dialogs and cancels a reply or edit.
  - In the message list, ↑/↓ move between messages, and E, R, + and Delete act on the focused one.
- **Notifications.** A DM or mention that arrives while the window isn't focused shows a native notification. (Since [spike 13](spike-13.md) it leaves out the message text unless you turn that on, more things notify, and places can be muted.) The window title counts mentions ("(3) Pooch | #general") or shows "• Pooch" for other unread messages.

## How to run it

You need Rust 1.94+, Node 22+ and pnpm 12. On Linux you also need WebKitGTK 4.1 (`libwebkit2gtk-4.1-dev`).

```sh
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev          # the real app, with live reload
pnpm --dir apps/desktop tauri build --debug --no-bundle   # target/debug/pooch-desktop
```

`POOCH_LOCAL_ONLY=1` makes communities started in the app accept connections from this computer only, the same as the CLI's `--local`. It's handy for trying two copies side by side with different data folders.

Without the Rust side:

```sh
pnpm --dir apps/desktop dev:mock           # the UI in a browser at http://127.0.0.1:1420, pretend data
```

Add `?fresh` to the URL to see the first run, `?theme=light` to start in the light theme, or `?long` for a long history in #games.

Checks:

```sh
pnpm --dir apps/desktop check              # svelte-check, warnings fail it
pnpm --dir apps/desktop test               # vitest: unit + component tests
pnpm --dir apps/desktop exec playwright install chromium   # once
pnpm --dir apps/desktop exec playwright test               # e2e, CSP check and screenshots
cargo test -p pooch-desktop --locked
target/debug/pooch-desktop --self-test     # the real backend, no window
```

## Architecture

```
┌──────────── window (Svelte) ────────────┐      ┌──────── pooch-desktop (Rust) ────────┐
│ components  ──►  state.svelte.ts        │      │ commands.rs   #[tauri::command] × 30 │
│                    │        ▲           │      │      │                               │
│                  api.ts   onEvent()     │ IPC  │ backend.rs  ──►  pooch-client        │
│                    │        ▲           │◄────►│      │             (Client, Community, │
│        invoke("post", …)  "pooch:event" │      │      │              Host, events)       │
└─────────────────────────────────────────┘      │ error.rs: every error → {code, message, action}
                                                 │ prefs.rs: desktop.json (theme, drafts, …)
                                                 └───────────────────────────────────────┘
```

- **Thin layer.** Each command checks only app limits: a message is at most 4,000 characters, a community name at most 48, and a page at most 200. Then it calls one `pooch-client` method. Anything the app needed that the client lacked went into `pooch-client`, with tests, not into the app.
- **Events.** Opening a community starts a task that forwards its event stream as `UiEvent::Community`. If the window falls behind and events are dropped, it gets `UiEvent::Resync` and reloads that community. Hosting changes come as `UiEvent::Hosting`.
- **Errors.** `ClientError` becomes a `UiError {code, message, action}` in plain words. Actions written for the CLI ("run `pooch doctor --fix`") are reworded for the app, and the Connection panel maps doctor codes to a button or a sentence.
- **State that's the app's own.** These live in `desktop.json` in the Pooch data folder, owner-only and capped at 1 MiB:
  - read markers;
  - drafts;
  - the name you chose;
  - the community icon;
  - the theme;
  - the hosting switch;
  - the last place you were;
  - what you muted and what notifies you ([spike 13](spike-13.md)).

  Nothing in that file leaves the computer.
- **Shutdown.** When the app exits it closes communities (sending what it can, within 6 s) and stops hosts (5 s).

## Security

- **CSP** (`tauri.conf.json`):

  ```
  default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; font-src 'self';
  connect-src ipc: http://ipc.localhost; media-src 'none'; object-src 'none'; frame-src 'none';
  worker-src 'none'; manifest-src 'none'; base-uri 'none'; form-action 'none'
  ```

  There's no `unsafe-inline` or `unsafe-eval` and nothing remote. That rules out style attributes, so components use classes. Avatar colours are `.hue-0`…`.hue-9`, and the composer's auto-height is set through the CSSOM. The dev server gets a looser `devCsp` for Vite's hot reload only.
- **Tested against the real CSP.** Playwright serves the production build with the real CSP header. It drives the UI and fails on any `securitypolicyviolation` and on any request that leaves the app.
- **Capabilities** (`capabilities/main.json`). The window gets `core:event:allow-listen`, `core:event:allow-unlisten`, and `allow-<command>` for exactly the 30 app commands. That set is generated from `build.rs`'s app manifest. A test checks that the capability, `COMMANDS`, `build.rs` and the handler all list the same commands, and that no other permission exists.
- **No plugins that reach out.** There's no shell, fs, http, opener, updater, deep-link or global-shortcut plugin. The notification plugin is used from Rust only, and the window has no notification permission, which a test checks.
- **Other settings.**
  - `freezePrototype: true`. The e2e suite also runs with `Object.prototype` frozen.
  - `withGlobalTauri: false`.
  - A navigation guard: the webview may only be the app itself. Links never navigate it, and a test lists hostile URLs.
- **Message text.** `lib/markdown.ts` parses a small subset of Markdown, plus spoilers, into a tree, and the renderer outputs only text nodes and a few fixed elements. There is no `{@html}` anywhere.
  - Only bare `http(s)` URLs become links, and they're buttons that **copy** the URL. Nothing opens a browser, and there are no masked `[text](url)` links.
  - Link previews and images are off.
  - XSS attempts are tested at the parser level and in the rendered DOM: no `script`, `img`, `iframe` or `on*` attributes, and no `javascript:`.
- **No telemetry, no auto-update, no remote fonts or assets.** System fonts only (`createUpdaterArtifacts: false`, no updater plugin).

## Accessibility

- **Landmarks and labels.**
  - Landmarks: community navigation, the channel sidebar, the message main area, and the member list (complementary).
  - Every icon button has a label, and icons are `aria-hidden`.
  - Unread state and mention counts are in the labels ("#games, 2 mentions").
- **The message list** is an `<ol>` of messages with a label per message: author, time, edited, delivery state.
  - It's one tab stop with ↑/↓/Home/End inside (roving tabindex).
  - Day dividers and "New" are separators.
  - New messages in the open channel are read out through a polite live region. Not-sent posts are `role="alert"`.
- **Dialogs** have `role="dialog"`, `aria-modal`, a label, focus moved in, a focus trap, Esc, and focus returned on close.
- **Widgets.** The quick switcher is a combobox and listbox with `aria-activedescendant`. The @-mention list is the same. Switches are `role="switch"`.
- **Keyboard and contrast.** Visible `:focus-visible` rings everywhere. A "Skip to the message box" link. Avatar colours keep white text above 4.5:1.
- **Reduced motion.** `prefers-reduced-motion` turns off all transitions and animations, and Playwright runs with reduced motion.
- **Forms.** Real `<label>`s, with hints joined by `aria-describedby`.

Not verified: a session with a real screen reader (NVDA, VoiceOver, Orca) and a contrast audit with a tool. Both should be done before people depend on the app.

## Behaviour choices the docs didn't settle

1. **Your name is local.** The core has no chosen display names. The name you give is kept on this computer and shown only to you, with "Everyone else sees you as owner-334a7a" beside it. Others see your short ID. (Replaced in spike 7 by a signed profile name everyone sees.)
2. **Device name** for a join from the app: "desktop app".
3. **Message length** is capped at 4,000 characters (a counter appears near the end). Community names are capped at 48.
4. **Deleted messages are hidden**, not tombstoned. Deleting asks first and says plainly that people who already read it may keep a copy.
5. **Links copy, never open**, and there are no masked links. You paste the link into your browser yourself.
6. **Mentions** are `@member-3fa2c1` in the text, picked from the @ list. The app works out who's mentioned from the text and sends their IDs.
7. **Unread** markers are kept on this computer, per channel. A channel seen for the first time counts as read. Every DM message counts as a mention in badges.
8. **Hosting is on by default** for communities this computer hosts, and the switch is remembered. Communities started in the app try to open a port on the router (UPnP), unless `POOCH_LOCAL_ONLY=1`.
9. **Invites** default to 7 days and 5 people. Days are clamped to 1–30. Invites from a running host here don't need a connection.
10. **Window title**: "(n) Pooch | #channel" for mentions, "• Pooch | #channel" for other unread.
11. **Notifications** only fire when the window isn't focused, and only for DMs and mentions. (Changed in [spike 13](spike-13.md).)
12. **Community icon and colour** are local, and the default colour is derived from the community's ID.
13. **Restricted channels** are labelled "Only some people" in the UI.
14. **History for newcomers** defaults to on when starting a community (it's one of the four questions).
15. **The settings file** (`desktop.json`) is owner-only, like the keys, because drafts are private.
16. **No desktop session** (Linux without X11/Wayland): the app says so in one sentence instead of crashing, and points to `--self-test`.

Nothing here changes what others can see or what the threat model promises, so nothing was stopped to ask about.

## Core gaps found

Spike 7 ([`spike-7.md`](spike-7.md)) closed most of these; the right-hand column says what changed.

| Gap | What the app does for now |
|---|---|
| No chosen display names | **Fixed in spike 7:** a signed profile per community, with a badge. The local "shown only to you" name is gone. |
| No presence for members (only the host knows who's connected) | **Fixed in spike 7:** online / idle / offline for every member, through the server, plus "appear offline". |
| No way to set a channel topic (`ChannelSet` has the field, the core and client have no call) | **Fixed in spike 7:** admins set and clear it (top bar, CLI). |
| An open channel can't be made restricted later (only at creation) | **Fixed in spike 7:** restrict and open again, with the encryption group following. |
| No community icon or colour in the core | Still local only. |
| Trust tags and agent provider/memory labels are in MCP only, not in `pooch-client` | **Trust tags fixed in spike 7** (client API, shown on messages). Provider and memory labels are still MCP only. |
| No approvals, pause or mute for agents in the core | **Fixed in spike 7:** signed approvals with cards, pause (owner) and mute (admin) enforced by the resolver. |
| Doctor actions are written for the CLI | **Fixed in spike 7:** findings carry an `action_kind` the app phrases; the CLI keeps its wording. |
| Mentions existed on the wire but nothing used them | **Fixed in this spike** (core, log view, client). |
| No backup-relay or tunnel setting for the host | Still: the Connection panel tells you to ask a member who runs a server. |

## Known gaps

- **Deep links.** `pooch.chat/join#…` links aren't opened by the app; you paste them. It would need the site to redirect to a custom scheme, plus the deep-link and single-instance plugins.
- **The real window was not opened in this spike's environment** (a headless machine with no X11/Wayland and no Xvfb). What was verified:
  - the app builds (`tauri build --debug --no-bundle`);
  - the Rust side works end to end without a window (`--self-test`: host, post, invite, join, event stream, clean shutdown);
  - the UI works in Chromium against the pretend backend, including under the real CSP.

  Not verified: WebKitGTK/WebView2/WKWebView rendering, native notifications, the window title, and the real IPC from a real webview.
- **Not built:** installers or bundles, code signing, a tray icon (both since the [first test round](test-round-1.md): ad-hoc signing on macOS, and a tray icon on Windows and macOS), start-at-login, spell check, file and image attachments, search, threads UI beyond opening a task thread, roles management, kicking members, and device management.
- **Editing others' messages** isn't offered (only your own). Moderator deletes aren't in the UI.
- **The pretend backend** answers like the real one but is not the real one. Behaviour that only the core has (keys arriving late, removals, crashes) is covered by the Rust tests, not the UI tests.
- **Windows and macOS** are covered by CI (`desktop` job) but weren't run by hand.

## Tests

| Suite | What it covers |
|---|---|
| `cargo test -p pooch-desktop` | Each command over real Tauri IPC (`tauri::test`, the real config and ACL) maps to `pooch-client`. Refusals arrive as plain-words `UiError`s. The capability, command list and `build.rs` match. CSP rules. Navigation guard. Prefs (owner-only, size cap, damaged file). Error wording. The self-test. |
| `cargo test -p pooch-client` | New: mentions (by handle, refusing non-members), handles, host reach and status, outbox targets (`{"pending": n}`), editing a queued post in place, replies, `doctor_fix`. |
| `pnpm test` (vitest) | Grouping and day dividers, the markdown parser and XSS attempts, unread logic and the title, composer keys and mentions, outbox states, switcher matching, plain-words helpers. Component tests with the pretend backend: the main window, send, Shift+Enter, offline → not sent → retry, Up to edit, react, first run in ≤ 4 questions, a bad link refused, Ctrl+K, notifications only when unfocused. Every rendered DOM is checked for active content. |
| `playwright test` | First run with an invite, join, send with formatting, @-mention, a DM from the member list, edit (Up and hover bar), react and un-react, reply, offline → not sent → retry, discard, Ctrl+K / Alt+arrows / Esc, scrolling back through three pages of history (`?long`) and jumping to the present, a restricted channel, the Connection panel, a background mention (title and notification). The built UI under the real CSP, and no remote requests. Screenshots in both themes. |

CI has a `desktop` job on Ubuntu, Windows and macOS. It installs WebKitGTK on Ubuntu, then runs `pnpm install --frozen-lockfile`, svelte-check, vitest, Playwright (Ubuntu), and cargo build, clippy and test for the desktop crate, then `--self-test`. The `check` job is unchanged except that it excludes `pooch-desktop`.

# First test round

The first hands-on test of the app: Windows 11 as host and owner, a Mac as the second member, on the same home network.

Status: fixed and tested on Linux, in automated tests. **Not yet tried again
on a real Windows computer or Mac.**

## What was found and what changed

- **Joining gave up at the first failed try**, with "Pooch couldn't start its
  network connection."
  - It now keeps trying for 45 seconds. Only a refusal by the community ends
    it sooner.
  - It says that the community couldn't be reached, and if the link only has
    home-network addresses, that it works only on the host's network. On a
    Mac it also names the Local Network setting.
  - A failed join leaves no community behind, and the same link works again,
    also a link for one person whose connection dropped half-way. For that,
    the new identity is kept (owner-only file) until the join is over.
- **After starting, the host's own app said "Not connected"**, and "Start
  hosting" gave no sign for up to 10 seconds.
  - It says "Starting…" and "Connecting…", the button waits, and the app
    connects as soon as its server is up. Before, that took up to 11.8 s in
    our test, because a dial that began too early had to run out first.
  - Once the host's app stayed on "Not connected" until hosting was restarted.
    **We couldn't reproduce that**, so its cause isn't known. We did find and
    fix one fault that looks alike: after a restart, an old connection could
    shut out the new one.
- **It wasn't clear whose connection was down.** The app now tells "This
  computer is offline" from "Can't reach the community". It looks at this
  computer's own routes and contacts nobody. If the host doesn't answer, it
  can't know why, and says "may".
- **The check-up stayed on "Checking…" on Windows.**
  - Windows gave the same finding once per key file, and a list in the
    window can't hold the same entry twice, so it stopped drawing. There is
    one finding per profile now, and the window copes with repeated ones.
  - Four other lists could stop the same way and are fixed: disputes for the
    owner, files in a message, search filters, "For you".
  - After 15 seconds without an answer the check-up says so.
  - On every host it also claimed that a secret was missing. It looked for a
    file that Pooch hasn't used since spike 8.
- **Anybody could use the host's relay** for any traffic. Members and the
  server now have it to themselves, and an unknown computer gets just enough
  to join. Limits and what remains: [threat model 4.9](../threat-model.md).
- **The Mac app counted as damaged**, and the local network question didn't
  stick. The bundle is now signed ad hoc and says why it needs the local
  network. The build stops if the signature is missing.

## New

- **Lines about people** in the main channel: who joined, came back, was
  removed, banned or unbanned, got another role, or added an agent, and by
  whom. Being added to a channel for some people shows only there.
  - Each device works them out from the signed membership log. Nothing is
    sent. A line goes away if what it says turns out not to count.
  - They aren't messages: no unread count, no notification, not in search,
    "For you" or what agents read. `pooch read` doesn't show them either,
    because scripts read its output; `pooch moderation log` has most of them.
  - Three or more in a row are folded.
  - The main channel is the first one made that everybody can read. The
    times are the clocks of whoever did it.
- **Closing the window** asks once whether to keep Pooch in the tray, and
  warns a host. Settings changes it. Starting Pooch again shows the open
  window.
  - **Not on Linux:** many desktops show no tray icons and the library can't
    tell, so a hidden window could be lost. X closes there, as before.
- **About Pooch** at the end of Settings.
- **The host's file storage says what it is**: everybody's files, kept here
  because this computer hosts. A button leads to your own downloaded copies,
  which are a different store and can be cleared.

## Left

- Try all of this on Windows and a Mac, above all: joining from the Mac while
  the Local Network question is open, the tray, and whether the signed bundle
  opens without extra steps. It still isn't notarised, so macOS will warn.
- The lasting "Not connected" now has a likely cause, found by running the real
  app on Linux: what happened to a community between "… is ready" and the click
  on "Go to …" was lost, and at the start an older look could overwrite a newer
  event. The app was connected and the window said otherwise until hosting was
  restarted, as in the test. Fixed (`tests/early-news.test.ts`); to be
  confirmed on Windows.
- In the same run: someone who joined before the channels had arrived stayed on
  "No channels you can read yet". The first channel now opens by itself.
- `pooch relay` is still open to whoever knows its address. Limiting it needs
  a way for the community to tell it who the members are.
- Invite links that open the app, and checking people with a few live words.

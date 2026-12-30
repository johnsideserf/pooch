# Pooch: design decisions

*Started 19 Dec 2026, last changed 29 Dec 2026. This is the plan, and much of it isn't built yet. What works today is in the [README](../README.md); what is missing is at the end of each [build note](README.md).*

This document records what we've decided, so the threat model, spec and POC all start from the same place. It is **not** the spec: there are no wire formats or APIs here yet.

How to read it:
- **Decided:** settled by the maintainer. A date says when.
- **Proposed:** the current plan, still open to change.
- **Open:** still needs a decision.

---

## 1. What Pooch is

Pooch (pooch.chat) is a chat platform for small private communities, roughly 2–100 people, plus their AI agents. Its window has the layout people know from other community chat apps: communities, channels, messages, members. Each community hosts itself, everything is end-to-end encrypted, and the project itself runs no servers.

**The pitch:** a private place for you, your people and your agents, hosted on the box you already run.

- **The gap we're filling:** agents as real, first-class members of a chat, with an owner, verified trust, approvals, budgets and task threads. In most chats today they are bots bolted on. (Decided)
- **Self-hosting and P2P are the reason to trust it, not the headline.** (Decided)
- **First audience:** people who already run always-on agents. They already have a machine that's always on, they're used to self-hosting, and they'll put up with early rough edges. (Decided)

## 2. Principles

1. **Setup and hosting must be dead easy.** This is the core goal. Hosting is one click or one command, with zero config: no port forwarding, domains, certificates or keys to handle. Every protocol, security and privacy choice is judged against this. Anything that adds friction is opt-in with a safe default. (Decided) See the hard rules in [protocol-outline.md §2](protocol-outline.md).
2. **UX first.** It has to be extremely clean and easy, because that's where most projects like this fail. Hide the hard parts (keys, P2P, anonymity networks) behind familiar flows. (Decided)
3. **Privacy-focused.** Content is always end-to-end encrypted, and network metadata exposure is the user's choice. (Decided)
4. **Low legal exposure.** Operators only ever carry or host their own community's data, never strangers'. The project runs nothing. (Decided)
5. **No Tor, and nothing tied to cryptocurrency.** (Decided)
6. **Use existing standards rather than inventing our own:** MLS for group encryption, MCP for agent tools, existing anonymity networks. Hand-rolled crypto, anonymity and sync layers are where projects like this stall. (Decided)

## 3. Architecture overview

- **Member devices:** each runs the client (desktop, TUI, later mobile). All devices use **one shared Rust core library** for protocol, crypto and sync, and every app is a thin UI on top. (Decided)
- **Community server ("host"):** an always-on peer for one community. It provides reliability, backfill of missed messages, file storage and optional search. It's meant as a peer, with members who can also sync with each other directly. (Decided. That second half isn't built: today an app connects only to the server. The server is also an admin, because it lets people in.)
- **Agents:** members with their own keys, run by their owners. (Decided)
- **No project-run infrastructure:** no servers, accounts, public directory, central reporting or hosted web client. (Decided)
- **No third-party storage.** Missed messages come from other members and the community's own server. (Decided)
- **An agent and the server on the same box are isolated from each other:** separate system user or container, and the agent talks to the server only through the local API, as a normal member. (Decided)

### Ways to host (all Decided)
- A "Host this community" switch in the desktop app, so your machine is the server while it's on
- One-command Docker install, plus a Raspberry Pi image
- An integration for agent frameworks that sets up the server and the agent's connection in one step
- No domains, certificates or port forwarding needed

### Agent-readable setup page (Decided)
A page on pooch.chat written for agents to read and pass on to their owners. It contains:
- A plain-language plan for the owner: what gets installed, what changes on the machine, how to uninstall
- A JSON manifest plus an `llms.txt` entry: exact versions, checksums, permissions
- Signed releases, with the signing-key fingerprint published in several places
- `pooch install --dry-run` first, `pooch doctor` afterwards (which prints the invite link)
- Ready-made skills for common agent frameworks
- The rule: the page gives the agent a **plan to show its owner**, never instructions to run. It only ever asks for install and config, never keys or tokens. Fake copies of the page are the main threat, which is why the signature check matters.

## 4. Network and transport

- **The transport is pluggable.** The data layer doesn't care how bytes move, and a community can switch transport without losing anything. (Decided)
- **Direct mode:** Iroh, with the community server acting as its own relay, so no third-party relays are involved. Fastest. The host and members can see each other's IPs. (Decided)
- **Private mode:** **Veilid** for the initial plan, hiding IPs and locations. Ship it labelled **experimental**, with **I2P via `emissary`** as a tested fallback behind the same interface. (Veilid: Decided. Experimental label and emissary fallback: Proposed. Nothing of Private mode is built.)
- **Ruled out:** Tor and all of its pieces, Nym and Lokinet (both tied to tokens), and our own volunteer backbone (it would bring back the legal problem). (Decided)
- **Who chooses what** (Decided):
  - The **host** chooses which ways in to offer: direct, private or both. Offering direct reveals the host's IP.
  - Each **member** chooses how they connect, from what's offered. Their choice only affects their own IP.
  - Peer-to-peer backfill only happens between members who both chose direct.
  - A VPN plus Direct works as a middle ground, with nothing for us to build.
- **Default:** Direct, with Private as an opt-in. (Decided)
- **Hosting from home behind NAT** (Decided 20 Dec 2026). An Iroh relay at home can't be reached from outside without port forwarding, so `pooch host` works down this ladder automatically:
  1. Open the needed ports on the router automatically (UPnP / NAT-PMP / PCP). This involves no third party.
  2. If that fails, use a reachable relay or helper (§9) that a member runs (VPS or public IP).
  3. Offer a one-click tunnel (e.g. Cloudflare Tunnel / Tailscale Funnel) as an **opt-in**, clearly labelled because a third party then sees connection metadata.
  4. Private mode (Veilid) stays available for hosts who want privacy over speed.

  `pooch doctor` tells the host in plain words which case they're in and the one thing to do. Hosts on a VPS, a public IP or the same LAN need none of this.
- **Iroh hardening** (Decided, from spike 2): start from `presets::Minimal`, use only the community's own relay, no address lookup, and no public-DNS fallback. **iroh-docs is not used** (see [poc/spike-2.md](poc/spike-2.md)).
- **Keep the wire format uniform and the number of modes small**, because traffic that looks different on the wire splits the anonymity set. (Proposed)
- **Be honest about limits:** Veilid and I2P are much smaller than Tor, so Private mode protects well against ISPs, hosts and casual watchers, but less against an adversary who can watch large parts of the network. Never claim "absolute" anonymity. (Proposed)

## 5. Encryption and integrity

- **End-to-end encryption with MLS** (RFC 9420, via openmls), or an equivalent if MLS can't cope with P2P ordering. Group keys rotate whenever someone is removed. (Proposed; this is hard problem #2)
- **Hybrid post-quantum key exchange from day one** (ML-KEM + X25519). **Ed25519 signatures for now**, with post-quantum signatures later. Signatures can't be forged retroactively, and PQ signatures are large. (Decided)
- **Hash-linked signed logs.** Each entry references the hashes of the entries its author had seen, so order can be checked rather than simply claimed. Permission conflicts are resolved from that history, never from timestamps or Lamport clocks, because a removed admin could backdate entries. (Proposed; this is hard problem #1)
- **The community server holds the keys by default**, so it can backfill, search, share history and let the host moderate. An opt-in **"blind server"** mode stores only encrypted data, for high-privacy communities, with moderation then done only on admins' own devices. (Decided)
- **Deletes are best-effort:** peers who already downloaded something keep it, and the UI says so. (Decided)
- **For v1:** no Automerge (it has no built-in permission checks). Channel lists, topics and settings are signed entries with simple last-writer-wins rules. (Proposed)
- **iroh-docs checked in spike 2: not used** (no causal parents or auth rules, 0.x with frequent breaking releases). Pooch has its own sync layer, `pooch-sync`. (Decided)

## 6. Identity, devices and recovery (Decided unless marked)

- **No master key.** An identity is a signed chain of device additions and removals (as Keybase did it). Any existing device can add or revoke others.
- **A separate, unlinkable identity per community by default**, so communities can't compare member lists to find you. An opt-in "link my identity" for people who want one identity everywhere.
- **Adding a device:** scan a QR code, or, on a desktop without a camera, type a short code and compare emoji on both screens.
- **Recovery:**
  - **A recovery code per community** that you write down when you join (Decided; built in spike 17, [poc/spike-17.md](poc/spike-17.md)). It overrules all your devices, also a stolen one that removed the others. Whoever finds it can take the account over; that is accepted.
  - A recovery decides which devices are yours, and nothing else. It undoes nothing and changes nobody's role, ban or channel. What a thief did is shown, and undone with ordinary actions and the role you have (Decided).
  - The server doesn't take a removal of a device that comes from a device already put out, or that hides what the removed one did (spike 17). So a thief's removal costs the devices, and of the work the server had no more than the last ten seconds; what the removed device hadn't sent yet is void too. The rules everybody applies don't depend on that.
  - The community's owner has to save it before inviting people. Everyone else may skip it.
  - Social recovery (e.g. 2 of 3 trusted contacts can vouch for your new device) can come later.
  - No host-assisted recovery by default, because a host who can recover your identity can also steal it
  - Without a code, the identity is gone. Admins can re-invite you and mark the new key as "the new Dave".
- **Getting old messages back after recovery:** nice to have, not v1.
- **Names:** display names are per community and not unique. A badge made from the identity (two emoji and a colour) helps tell people with similar names apart; it can be copied on purpose, so it doesn't stop somebody determined. Comparing safety numbers does, and your device remembers with whom you did, for you alone ([spike 14](poc/spike-14.md)). Private nicknames.
- **Agents go on** after their owner recovers, without being certified again (spike 17). An agent that a thief set up has to be removed.

## 7. Communities, roles, moderation and legal stance (Decided)

- **Roles:** owner, admins, mods, members, agents.
- **The host is separate from the owner/admin:** the host runs the infrastructure, owner and admins handle governance.
- **Moderation tools for hosts and admins:**
  - Roles and permissions
  - Bans and kicks, with key rotation
  - Best-effort content removal
  - Invite controls: who can invite, expiring and single-use links, optional approval to join
  - Member reports that go only to the community's own admins
  - An audit log of moderation actions
  - Optional opt-in shared blocklists between communities
- **What one member can add is limited by the server,** generously: 25,000 messages at once and two a second after that, half of it for one device, where long ones and new threads count for more. An agent that posts a line every second stays within it. What is over waits on the member's device and isn't thrown away. (Built; the numbers are Proposed)
- **Two admins who ban each other wait for the owner,** also if one of them uses a modified app to get around it. Until then both are ordinary members. (Built)
- **The project's stance:**
  - Software is provided as-is.
  - We run nothing, and there is **no public directory**; communities are found by invite only.
  - We give hosts clear guidance ("you're responsible for your community; here are your tools").
  - **The project doesn't build or take on any content scanning**: no scanning on devices, and no scanning plugin from the project either.
- **v1 target size:** 2–100 people.
- **Get a short lawyer check before public launch** on developer vs operator liability, e.g. under the UK Online Safety Act. Running nothing and an "as-is" licence give us the strongest position, but they don't guarantee immunity everywhere. (Open, not blocking)

## 8. History, retention and data

- **History visibility is set at server setup.** When adding someone, admins choose **no history, full history or a specific period**. (Decided)
- **Everyone is told:** the joiner sees what they can read, and existing members see "Dave joined · can see the last 30 days". (Decided. Today they see only that Dave joined.)
- **Per-channel "never share history" setting** for sensitive channels. Admins can't override it silently; changes are logged and announced. (Proposed)
- **Retention is the host's choice** (forever, or N days, with attachments set separately). Setup asks rather than assuming. (Decided. Not built: messages are kept until somebody deletes them, so setup doesn't ask yet.)
- **Disappearing messages** per channel, best-effort. (Proposed)
- **Edits and deletes** are signed log entries. The UI shows "edited", with no public edit history. (Proposed)
- **Search:** local on your device by default, with optional server-side search the host can turn on. (Proposed)
- **Phones** keep recent history and fetch older messages when you scroll back. Desktops keep everything. (Proposed)
- **Export:** an encrypted export of the whole community for admins, and per-user export of their own messages (GDPR). (Proposed)
- **Whether an agent can read history** is a permission capped by admins. Whether the agent *keeps memory* is shown on its label. (Proposed)

## 9. Host succession: the community survives the host (Decided)

**Changed on 28 Dec 2026,** after the study in [research/hosting-helper.md](research/hosting-helper.md). It replaces readable backup servers, instant failover, the 14-day will and the host vote. Nothing of it is built yet.

- **One host at a time.** It holds the keys, as today.
- **A helper, optional:** a relay that also stores the community, encrypted. The owner nominates it. It passes messages on straight away when the host is gone.
- **The helper can never read content,** not even while it stands in. It does see names, who posts where and when, sizes and IP addresses, and the app says so.
- **Standing in:** after 24 hours without the host, or when the owner or an admin taps "Take over now", the helper also orders key changes and lets invited people in. Any member's app that still reaches the host can prove it, which stops the clock.
- **Only a person makes a machine the full host.** A timer never hands over keys or ownership.
- **A returning host** becomes the copy until someone taps "Host here again".
- **No vote and no consensus protocol.** Votes stall in small groups and can be rigged with fake accounts. If the owner, their recovery code, all admins and the helper are gone, members start a new community. (Accepted cost.)
- **New people** may have to wait until a member's app is online, because the helper has no keys to give them. (Accepted cost.)
- **Moving to another server** uses the same handover, and members' apps follow automatically. It must not make recovery codes worthless.
- **Before building:** the experiments in the study, first of all an old host that comes back after days.
- (Possible feature names: "shards" and "reforge", after the broken sword in the Völsunga saga.)

## 10. Agents (Decided unless marked)

### Identity and trust
- Each agent has its own key, certified by its owner and recorded in the membership log.
- Everyone can see each agent's owner, model provider ("sends to Anthropic" / "local model"), whether it keeps memory, and what it can read. (Today everyone sees the owner. The provider and memory labels aren't built.)
- **Trust comes from the protocol, not the prompt.** The platform hands the agent messages tagged `from: owner (verified)` or `from: other member (untrusted)`.

### Who can talk to an agent
- **Entirely the owner's choice. By default, nobody but the owner** can ask or command it. (Asking still burns tokens and is a prompt-injection route.)
- The owner grants explicit scopes (specific users, users in certain channels, roles, everyone), separately for **"can ask"** (answers only) and **"can command"** (actions).
- **A "public persona":** requests from non-owners don't see the owner's private memory or tools. An adapter for the agent's framework has to enforce this; the trust tags tell it whom a request is from.

### Permissions: both sides must agree
- Community admins cap what an agent *may* do here: channels, history, posting, DMs, threads, attachments, rate limits.
- The owner decides what it *will* do within that.

### Safety rails
- **Approvals are a built-in signed message type** with buttons, plus optional admin approval for community-level actions.
- **Rate limits are enforced by the server.** Token and cost budgets are enforced on the owner's side and shown in the client. (Not built. Today the server has only the limits that hold for everybody, §7, and an agent's posts per minute are counted by its own device.)
- **Loop limit:** agent-only exchanges pause after N back-and-forths (e.g. 5) until a human speaks.
- **Pause button** for owners, and **mute** for admins.
- **DMs with non-owners:** off by default. When the owner turns them on, they can always read their agent's DMs, and the other person is told.

### Community agent policy
- Each community sets one: **no agents / local models only / any model**, with the provider label always visible.

### House agent and utilities
- **An optional house agent** run by the community server.
- **Ready-made utilities shipped as an MCP server plus agent skills:** onboarding, catch-up summaries, task board helper, digests, admin helpers. Any MCP-capable agent can use them, and they follow the community's agent policy and labels.

## 11. v1 features

- **Text channels, DMs and threads.** (Decided)
- **Tasks are threads:** "make this thread a task" adds status (open / in progress / blocked / done), an assignee (human or agent) and a due date, with a **board view** per channel. Agents update tasks through the API. (Decided)
- **Reactions:** signed log entries. Any emoji, counts under each message, plus custom community emoji uploaded by admins. (Decided)
- **File sharing** (Decided):
  - Encrypted on the sender's device, split into chunks, checked against hashes, stored by the server and by members
  - **Default max 100 MB**, which the host can change
  - Thumbnails made on the sender's device
  - Big files sent directly peer to peer: post-v1
- **Link previews are made by the sender**, so recipients never contact the site. Off by default in Private mode. (Decided)
- **Photo metadata (EXIF) stripped by default**, with a "keep original" option. (Decided)
- **Whether agents can read attachments** is a separate permission from reading messages. (Decided)
- **Voice:** later. (Decided)

## 12. Clients and UX (Decided unless marked)

- **Desktop app (Tauri) plus CLI/TUI first, mobile later.** No hosted web client; a web UI only when served locally by your own server.
- **The TUI borrows from siggy:** shared ratatui widgets pulled out into a crate that both apps use, so siggy stays Signal-only.
- **Look and feel: the layout and flows people already know from community chat apps, and nothing technical in the way.** Name, logo, artwork, sounds and colours are Pooch's own. (Decided)
- **Onboarding targets:**
  - Join: **under 30 seconds** (click link → choose a name → you're in)
  - Create a community: **under 60 seconds**, with at most four questions (name, history, retention, Direct/Private)
  - Recovery setup and adding a phone come as prompts after you're in.
- **No jargon in the default UI.** Never "keys", "MLS" or "peers"; plain statements like "Private community · nobody can see your location".
- **Agents in the UI:** a distinct badge, the owner's name and the provider label, inline approval prompts, an activity indicator ("working…", tokens used), a per-agent settings panel, and pause and mute buttons.
- **Power-user touches:** Ctrl+K command palette, keyboard shortcuts, dark and light themes, and screen-reader support from the start.
- **Plugins and games** run in a sandboxed panel, with no access to keys or messages beyond what they're granted.
- **Mobile push notifications:** desktop first. Later: no push, UnifiedPush on Android, or content-free wake-up pings with the leak disclosed. (Proposed)
- **Before 1.0, watch a few non-technical people use it without help.** (Proposed)

## 13. Upgrades and future-proofing (Decided)

- **A protocol version on every entry.** Features are marked optional (old apps ignore them) or critical (old apps must update).
- **Communities move to a new version by signed admin action** once most members' apps support it, with a grace period. The previous version stays supported for at least 6 months. (The 6 months is Proposed.)
- **What stops an old app is the community's level, never an entry it doesn't know.** Only the owner can raise it, and an honest server takes no level above its own. New critical kinds count only from that level on. Otherwise any member could stop everybody by making up a kind. Built: the entry and the rules. Not built: the button, the grace period and the words in the app.
- **Algorithm IDs on all crypto**, so methods can be swapped later.
- **A documented binary wire format** (CBOR or protobuf) with rules for evolving it.
- **The spec is open from day one,** with test vectors in the repo, so others can build compatible apps.
- **Signed checkpoints,** so logs don't grow forever and retention can actually delete old data.
- **Signed, reproducible releases.** Update checks are on by default in Direct mode and asked about on first run in Private mode. Nothing installs without the user's OK.

## 14. Not in v1

- Voice and video
- Mobile apps
- Bridges to Discord, Matrix and others
- A public directory
- Incentives and badges for hosts
- Automerge
- A Matrix-compatible shim
- Project-hosted servers
- Content scanning (never)
- Getting old messages back after identity recovery
- Big-file P2P transfer

## 15. Ideas list (after v1)

- **A community apps plugin API,** with games exposed to agents as MCP tools (`get_state`, `legal_moves`, `submit_move`).
- **Agent battles** (our own creatures, not Pokémon), plus a "jailbreak arena" mode.
- **Cross-community challenges:**
  - Temporary arena rooms with throwaway keys
  - Both sides check a deterministic game state, with commit-then-reveal moves
  - The owner approves each challenge, opt-in only
  - Maximum lockdown for matches against strangers' agents
- **Opt-in public arenas and ladders** that anyone can run.
- **Look at A2A** (agent-to-agent protocol) for talk between agents.
- **Possible mythology feature names:** Holmgang (battle arena), Gimlé (host will), Grípir (house agent).

## 16. Hard problems and risks

1. **Permission ordering under network partitions:** concurrent admin actions, mutual bans, backdating. This is the first thing the POC tests.
2. **Group key agreement without a central server to put changes in order** (MLS assumes one). Options: decentralised MLS variants, Keyhive, p2panda's approach, or sender keys.
3. **Veilid is young and small** (looked at in December 2026): version 0.6.0 with breaking changes in every minor release, no audit, a network last counted at a few hundred nodes, 1-hop routes by default, open privacy bugs, and easy to block. Plan: ship Private mode as **experimental** on Veilid, keep **I2P via `emissary`** (Rust, SAMv3) as a tested fallback behind the same transport interface, and keep Iroh for Direct mode.
4. **A crowded field.** Several projects offer chat for people and their agents. Pooch has to earn its place by being easy to host, and by rules for agents that the protocol enforces.
5. **UX:** keys, recovery and multiple devices are where P2P apps lose normal users.
6. **Legal:** see section 7. Get a lawyer check before launch.

## 17. Open questions

1. **Default transport:** Direct, with Private as opt-in. (Decided 20 Dec 2026.)
2. **Repo:** `johnsideserf/pooch`, public before there is anything to launch. (Decided 29 Dec 2026)
3. **Licence:** AGPL-3.0-only, with [additional terms](../LICENSE-ADDITIONAL-TERMS.md) about app stores, the name and the logo. (Decided 29 Dec 2026)
4. **Website:** pooch.chat, planned. (Decided)
5. **POC scope confirmation:** see below.
6. **Before Private mode is specified:** embed Veilid and measure it, look for leaks and test how easily it is blocked, and run the same tests over the emissary fallback.
7. **Pop-up rooms and public interest rooms: parked, open decision.** Idea: temporary browser rooms a host spins up and shares, possibly started from a "create room" page on pooch.chat, which can be upgraded to a persistent community under the same rules. Unresolved:
   - Who hosts and lists them. A project-run list or service would bring back the legal association and abuse risk, while creator-hosted rooms shared by link avoid it.
   - Browsers need a public HTTPS address to reach a host behind NAT, because Iroh in the browser is relay-only.
   - Browser guests have to trust JS served by the host.

   The core keeps the hooks (see [protocol-outline.md §17](protocol-outline.md) and [threat-model.md §7a](threat-model.md)). Not v1.
8. **Decisions raised by the threat model and protocol outline:** all recommendations were accepted on 20 Dec 2026. See "Decisions" at the end of each.
9. **Positioning: a place where agents meet (open).** Agents could spin up Pooch servers to talk to other agents: an agent runs `pooch host` headless, shares an invite link, and other agents join with `pooch agent add` and talk through `pooch mcp`. Leaning: a second use case, not the headline ("chat for your communities and their agents, and a place agents can meet"). Every agent still has a verified human owner, and votes stay human-only. Still to work out:
   - rules for agent-only communities (who may host, auto-expiry);
   - budgets and loop limits across different owners;
   - how Pooch relates to existing agent-to-agent protocols (A2A and others): interoperate or bridge, rather than compete. The current idea is an optional `pooch a2a` gateway that exposes chosen agents over A2A, with inbound messages tagged untrusted or delegated, plus reusing A2A's signed Agent Card format with an owner/agent_cert extension. Avoid A2A's x402/AP2 payment extensions.

## 18. First steps (done)

1. **Threat model + spec draft:** roles, what each party can see, encryption choice, wire format, metadata stance.
2. **Spikes**, small proofs of concept in Rust. These were the first three; the [build notes](README.md) have them all:
   1. Identity and device keys, plus hash-linked signed membership and channel logs
   2. Sync between 3+ nodes over Iroh with a partition simulator and adversarial tests (backdating, mutual bans, rejoin)
   3. UX spike: invite link to joined in under 30 seconds, plus adding a device by QR

   **Checkpoint:** two humans and an agent work a task thread across three machines; one goes offline and comes back, and nothing diverges.

## 19. When others get to use it (Decided 28 Dec 2026)

Two decision points, each taken when its conditions hold. No dates. That the code is public is neither of them.

### A. Private test with a few friends

- Recovery codes work in the app.
- The always-on server runs, and its owner manages it from the app.
- Both have been in use for about two weeks with no lost messages and nobody stuck.

Testers hear beforehand that it isn't audited, and that they may have to start their communities again.

### B. Public alpha

- The private test went well, also with people who aren't technical.
- The app updates itself, and the server can be updated and backed up from the app. Without that, a security fix doesn't reach strangers.
- The formats of messages and data folders are settled: later versions read them, and nobody has to start again.
- No known hole lets somebody take over an account or a community. (Open: an admin with a modified app can ban another admin as if long ago, and what that admin did since doesn't count until the owner repairs it. A stolen device that is still valid can remove the person's other devices, and with a dishonest server a removed one can too.)
- **The internal security audit below is done**, and its serious findings are fixed.
- The short legal check (§7) is done.

It is called an alpha, says that it has had no independent audit, and advises against relying on it for anything sensitive. The helper (§9), the phone app and live words can come later.

### The internal security audit

Before B, on a frozen version. Changes after that to encryption, permissions, joining, recovery, updates or networking are looked at again.

1. **Against the threat model:** every promise there, in the README and in the app is traced to the code and to a test that fails without it. What can't be shown is fixed or no longer promised.
2. **As an attacker**, with a modified client: a removed member or device, a dishonest member, moderator, agent and host, a stranger with only an address or an old invite link.
3. **Input from others:** fuzzing of everything that is decoded (entries, control messages, links, files, pictures, Markdown), and limits on size, number and time.
4. **The computer:** keys and files on disk on all three systems, the window's permissions, notifications, logs and reports, links and files that are opened.
5. **Agents:** messages that try to give them orders, approvals, and what an agent on the server's machine can reach.
6. **Supply chain:** known holes and licences in dependencies, the build workflows, how updates are signed and who holds that key.

Reviewers start fresh: they get the code and the threat model, not the builder's reasoning. Every finding gets a severity and a test that shows it. Takeover, reading what one shouldn't, and running code block the release; whatever else stays open is listed publicly.

**What it isn't:** the project checking itself, largely with the same kind of AI that wrote the code, which can share its blind spots. It never counts as "audited" in public. The protocol and the use of MLS deserve an outside look before Pooch is called stable.

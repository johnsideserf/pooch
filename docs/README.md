# Pooch's documents

Pooch is in development. These documents say how it is meant to work, what is built, and what is missing.

## Start here

1. The [README](../README.md): what Pooch is, what works, and how to try it.
2. [Design decisions](design-decisions.md): what was decided and why. A plan, further along than the code.
3. [Threat model](threat-model.md): what Pooch protects against, what it doesn't, and what isn't built yet.
4. [Protocol outline](protocol-outline.md): identities, the signed history, encryption, sync and agents. The schemas and test vectors are in [`crates/pooch-wire`](../crates/pooch-wire).
5. [Pooch on Linux](linux.md): installing, updating and removing a package, and building one.
6. [Licences of the work by others](licences.md): how the notices are made, what to do when adding a dependency, and what is still open.

## Build notes

Pooch is built in steps, which the notes and the code call "spikes". Each has a note, written when it was done, with the rules, the tests, the gaps and what nobody has verified. An older note can be out of date; where that matters, it links to the newer one.

| To read about | Notes |
|---|---|
| Identities, the signed history, who may do what | [1](poc/spike-1.md), and [8](poc/spike-8.md) for entries that arrive late |
| Sync and connections | [2](poc/spike-2.md) |
| Hosting, invite links, linking a device, agents over MCP | [3](poc/spike-3.md) |
| Encryption with MLS | [4](poc/spike-4.md) |
| Messages written offline, channels, direct messages, the client API | [5](poc/spike-5.md) |
| The desktop app and its security settings | [6](poc/spike-6.md) |
| Names, who is online, approvals by an agent's owner | [7](poc/spike-7.md) |
| Files and pictures | [9](poc/spike-9.md) |
| Removing, banning, moderation | [10](poc/spike-10.md) |
| Search | [11](poc/spike-11.md) |
| Threads and tasks | [12](poc/spike-12.md) |
| Notifications | [13](poc/spike-13.md) |
| Telling people apart | [14](poc/spike-14.md) |
| Stolen devices and recovery codes | [15](poc/spike-15.md), [16](poc/spike-16.md), [17](poc/spike-17.md) |
| The first test on Windows and a Mac | [test round 1](poc/test-round-1.md) |

## Planned

- [Keeping a community alive when its host is gone](research/hosting-helper.md): the study behind section 9 of the design decisions. Nothing of it is built.

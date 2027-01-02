# Security

Pooch is in development. Nobody outside the project has reviewed it, and there are no releases that get security updates. Please don't use it for anything sensitive.

## Reporting a hole

Please report it privately on GitHub: open the [Security tab](https://github.com/johnsideserf/pooch/security) of this repository and choose "Report a vulnerability". Please don't open a public issue for it.

It helps to know:

- which commit you looked at, and on which system;
- what somebody could do with it, and what they need for it (an invite link, a member's device, the host's computer);
- the steps or a test that shows it.

This is a small project. There is no bounty, and we can't promise when you will hear back. If the hole is real, we would like to name you in the fix. Tell us if you'd rather we didn't.

## What counts

Reports against the current `main` are the useful ones. Most of all we want to know if somebody can:

- read messages or files that they shouldn't;
- act or sign as somebody else, or take over an account or a community;
- get around a ban, a removal or an agent's limits;
- run code on somebody's computer, or get at files outside Pooch's folder.

## What we know already

These are open, so you don't need to report them. A better attack than the one described is still worth a report.

- Whoever runs the host can read all channels, and can let in made-up people, or people who were removed, in the server's name. They can also hold messages back, or show different people different histories, and no app warns about that yet.
- Every member's device holds names, roles, who is in which direct message or restricted channel, and who wrote where and when. It also holds the encrypted messages of places its owner isn't in, and can't open them. The host has the same.
- Keys, drafts and waiting messages are in unencrypted files that only the user's own account may open. On Windows that rests on the default rights of the folder.
- An admin with a modified app can sign a ban of another admin as if it were old. What that admin did since then doesn't count until the owner repairs it: their channels, the roles they gave, whom they banned, and whose ban they lifted. The rules allow the repair, but no app offers it yet.
- An admin who is banned by another admin can pull that one down too, with a modified app. Both are ordinary members until the owner decides.
- A stolen device that hasn't been removed yet can remove the person's other devices. A saved recovery code brings the account back.
- A dishonest host can let a device that was removed, or a recovery code that was used, act again.
- A member with a modified app can write up to 170 MiB a day, which every member's device stores, and long histories take a lot of memory. An invite link for many people gives each of them that allowance.
- An agent's own limit of posts per minute is kept by its own device only.
- The relay that `pooch relay` starts is open to anybody who knows its address.

The [threat model](docs/threat-model.md) explains these and lists more, and each [build note](docs/README.md) ends with the gaps of its part.

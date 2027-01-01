# Licences of the work by others

Pooch contains work by hundreds of other people. Nearly all of their licences ask for the same thing: whoever gets the program also gets their copyright lines and the text of the licence. `THIRD-PARTY-NOTICES.txt`, at the top of the repository, has all of them. People find it

- in the app, under Settings, About Pooch, Licences,
- with `pooch licences`,
- as a file in every package, beside `LICENSE` and `LICENSE-ADDITIONAL-TERMS.md`.

The Linux packages hold the `pooch` command too, with the same three files. Whoever offers the command by itself as a download puts them next to it.

## When you add or update a dependency

```sh
pnpm --dir apps/desktop install
pnpm --dir apps/desktop notices
```

Commit what has changed. The same lock files always give the same file, and if you forget, `cargo test` or `pnpm test` fails and tells you to run this.

It can also stop and ask you for something:

- **The licence isn't on the list.** `licences/allowed.txt` has the licences that fit. Read the new one in full before you add it. It has to fit the AGPL, version 3, and it mustn't forbid distribution through an app store. So nothing under a GPL or LGPL, unless its authors have given the same permission as Pooch's [additional terms](../LICENSE-ADDITIONAL-TERMS.md). If it doesn't fit, please look for another package.
- **The package comes without the text of its licence.** Look where it is developed, save the text in `licences/texts` and name it in `licences/parts.json`, under `missing`, with the address it is from. If there is no text there either, use the general one and say so.
- **The package brings C code or a finished library.** Look whose it is, and write what you found under `foreign`.

## How it works

`apps/desktop/scripts/notices` asks cargo what is built into the app and into `pooch`, for Linux, Windows and macOS, and asks the bundler which npm packages are in the window. It takes the licence files from the packages, and the copyright lines and licences that are written inside their source files. A text that many packages share is in the file once. Every copyright line stays.

It names some packages that only help while Pooch is built (Rust's macros), because what they write ends up in the program. Cargo chooses what a macro uses for the computer that builds, so on Windows or a Mac it lists a few more. Those are left out: they never get into Pooch, and the file is the same wherever it is made.

Two tests keep the file up to date: `crates/pooch-cli/tests/notices.rs` for Rust, and `apps/desktop/tests/licence-notices.test.ts` for the window and for what was added by hand.

## What is added by hand

Neither cargo nor the bundler knows about these. They are in `licences/parts.json`, under `others`.

- **Rust's standard library.** Its version is the one that builds the downloads. When that changes, run `node apps/desktop/scripts/notices/rust.ts` on Linux, put the version in `licences/parts.json` and make the notices again. The build of the Linux packages stops if its Rust is another one. Nothing notices this for Windows and macOS yet.
- **Microsoft's WebView2 loader**, inside the Windows app.
- **The installers.** Tauri's bundler puts parts of NSIS or WiX into the installers for Windows, and a small plug-in for sound and video into the packages for Linux. When `@tauri-apps/cli` is updated, a test fails until somebody has looked at the new version and written it under `with`.

## Licences with a wish of their own

- **MPL-2.0:** people must be told where the source code of these parts is. The notices give the address of each one. Changed files would have to stay under the MPL; Pooch changes none.
- **Apache-2.0:** a file called NOTICE has to be passed on. The script looks for it.
- **Unicode-3.0, BSL-1.0, BlueOak-1.0.0, CDLA-Permissive-2.0:** they ask for their text. The last one covers the list of web authorities, which is data.

The fonts on the website are under the OFL and have their text beside them in `site/fonts`. The app uses the fonts of your computer and ships none.

## Not settled yet

This page was written by developers, and no lawyer has looked at it. These questions are open:

- **The AppImage isn't ready to be handed out,** so the build leaves it out. It contains about 160 libraries from the computer it was built on, many of them under the LGPL. Their copyright files are mostly in it. The text of the LGPL and an offer of their source code are not.
- **Parts of the Windows app come from Microsoft without source code:** the WebView2 loader, and the start-up code of Microsoft's compiler. Does the AGPL's exception for system libraries cover them?
- **The Windows installers** contain code under the CPL (NSIS) and the MS-RL (WiX). Neither fits the GPL. The installer is a program of its own that unpacks Pooch: is that separate enough?
- **The Mac app uses descriptions of Apple's own interfaces.** The project that makes them, objc2, says itself that Apple's terms are unclear about this. Two packages also hold something adapted from files of Apple's under the APSL, which doesn't fit the GPL. Neither is built into Pooch: explanations in `security-framework`, and a small structure in `noq-udp` that is only used with its feature `fast-apple-datapath`. Please leave that off.
- **Some packages name their licence and nothing more.** `enum-assoc`, `reloadable-core`, `reloadable-state` and three called `rustls-cert-…` have no text and no copyright line anywhere. `hpke-rs` and its two companions say MPL-2.0, but the repository they are developed in has the texts of the Apache licence and the MIT licence.

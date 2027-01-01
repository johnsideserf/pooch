# Contributing

Thanks for looking. Pooch is young and changes quickly, so please open an issue before you write anything larger than a small fix. That way we can tell you if somebody is already changing the same code.

Holes in the security go to [SECURITY.md](SECURITY.md), please, and not into a public issue.

## What helps most

- Trying it, above all on Windows and on a Mac, and saying what happened.
- Reading the rules and the use of MLS critically: [threat model](docs/threat-model.md), [protocol outline](docs/protocol-outline.md).
- Pointing out where the documents promise more than the code does.

## Checks

CI runs these on Linux, Windows and macOS (Playwright on Linux only):

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

pnpm --dir apps/desktop install --frozen-lockfile
pnpm --dir apps/desktop check
pnpm --dir apps/desktop test
pnpm --dir apps/desktop build
pnpm --dir apps/desktop exec playwright test
```

The desktop crate needs WebKitGTK on Linux and the built window (`pnpm --dir apps/desktop build`) before cargo can compile it. To leave it out, add `--exclude pooch-desktop` to the clippy and test commands. Linking takes a lot of memory; `-j 3` helps on a small computer.

## Pull requests

- One change per pull request, with a test that fails without it.
- Changes to what is signed, encrypted or sent, or to who may do what, need the reason in the description, and the documents changed with them.
- New dependencies need a reason too. Their licence has to fit the AGPL. After adding or updating one, run `pnpm --dir apps/desktop notices` and commit the result: [licences of the work by others](docs/licences.md).
- You may use AI tools. Say so, and only send what you have read and understood yourself.
- Text that people see is plain English without technical words, and says what to do next.

You keep the copyright on what you write. By sending it you agree that it is published under the project's licence, [AGPL-3.0-only](LICENSE) with the [additional terms](LICENSE-ADDITIONAL-TERMS.md). Those include the permission to distribute Pooch through app stores, which an iPhone app needs.

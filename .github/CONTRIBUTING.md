# Contributing to Rustylight

Thank you for helping. Bug reports, fixes, translations and testing on devices we do not have are all welcome.

## Before you start

- **Bugs.** Open an issue with the bug report form. A session report helps most: turn on **Settings → Diagnostics → Save session metrics to a file**, reproduce the problem and attach the `rustylight-*.jsonl` file. It holds no keys, host address or input.
- **Larger changes.** Open an issue or a discussion first, so we can agree on the approach before you write the code. A protocol change usually touches the host too: [Rustyshine](https://github.com/affectman/rustyshine).
- **Security problems** go through private reporting, not issues: see [SECURITY.md](SECURITY.md).

## Language

Everything that goes into the repository history is written in **English**:

- commit messages, pull request titles and descriptions;
- branch names, tags, release titles and release notes;
- code identifiers, comments and developer documentation.

The launcher's source strings are in Russian; translations live in gettext catalogs under `clients/launcher/locales`, and every new string needs an English entry there.

Turn on the commit hook once per clone. It rejects a commit message with Cyrillic text, and CI runs the same check on every pull request:

```sh
git config core.hooksPath .githooks
```

## Branches and commits

- Name a branch `<type>/<short-name>` in kebab case: `fix/android-tv-remote`, `feature/webos-hdr`, `docs/build-notes`, `chore/update-deps`.
- Write the commit subject as a short sentence about what changes and why, up to about 72 characters. Use the body for the reason and for anything a reviewer would otherwise have to rediscover.
- Keep a pull request to one topic. Rebase on `main` rather than merging `main` into your branch.
- Work on a branch in a worktree next to the clone: `pwsh -File scripts/worktree.ps1 add <name> -Branch <type>/<name>`, and remove it with `scripts/worktree.ps1 remove <name>`. Don't link `node_modules` or other folders into a worktree with a junction: `git worktree remove` on Windows deletes what a junction points to. The script unlinks them before removing the worktree.

## Building and checking

The tools for each platform are in the [README](../README.md#build). Before opening a pull request run the checks and list the result in the pull request:

```powershell
pwsh -File scripts/check.ps1
```

Add `-Android`, `-WebOS` or `-Linux` when you touch those clients, and `-Interop -Rustyshine ../rustyshine` when you touch the protocol. Say in the pull request which devices you tested on.

`Cargo.lock` has a known trap: `cargo update` can move `bindgen` back to `syn` 2, which breaks the Android build. After updating dependencies check that `bindgen` still depends on `syn 3.x` in the lock file.

## Translations

A new interface language is a new `.po` file in `clients/launcher/locales/<language>/LC_MESSAGES/`, with no code changes; see `clients/launcher/locales/README.md`. Check that the language's script renders in the launcher on desktop and on a TV.

## License

Rustylight is licensed under the [GNU General Public License v3.0 only](../LICENSE). By submitting a contribution you agree that it is licensed under the same terms. Code copied from another project must have a compatible license and keep its notice; mention it in the pull request and in [THIRD-PARTY.md](../docs/THIRD-PARTY.md).

## Code of conduct

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

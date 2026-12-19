# Contributing

Read the project's [design and scope](docs/design.md) before proposing a change to the Linux clients.

## Build and test

Install the Linux development packages and the pinned Rust and Zig toolchains as [Installing and building](docs/building.md#building) describes. Then build both clients:

```sh
export ZIG=/absolute/path/to/zig
cargo build --locked -p rex-gui -p rex-tui
```

Build caches are optional. If you work in several checkouts, the [build cache guide](docs/building.md#reusing-libghostty-vt-across-worktrees) shows how to share the `libghostty-vt` build and compiler output between them.

Before you open a pull request, run `scripts/check.sh`. See the [local check prerequisites](docs/building.md#local-checks).

For dependency changes, CI also runs `cargo deny --locked check advisories bans licenses sources`. The [Cargo license policy](docs/package-notices.md#cargo-license-policy) lists what it allows.

Check behavior changes in the [lab kit](docs/lab.md), which runs its own Rex server and client profile. Never test against a Rex server you use, or with your real sessions or settings.

## Issues and security reports

Search the [open issues](https://github.com/zzwong/rex-ox/issues) before filing a [Bug report or Feature request](https://github.com/zzwong/rex-ox/issues/new/choose). Include the client version from `rex-gui --version` or `rex-tui --version`. When relevant, add the display backend (Wayland or X11), the Rex server version and the negotiated Rex API revision. In `rex-gui`, **Copy Version Info** in the command palette copies the versions and API revisions without host names. For bugs, give the smallest reproduction you can, using synthetic data.

For a suspected vulnerability, follow [SECURITY.md](SECURITY.md) and use GitHub's private vulnerability reporting. Do not report security issues in public issues or pull requests.

## Public posts and attachments

Treat pull request descriptions, review comments, issues and attachments as public. Don't name private machines, hostnames, tailnets or accounts, or disclose home paths. Don't link to private evidence paths or describe private infrastructure or coordination. Never post credentials, keys, host lists or raw logs.

Share only evidence you have permission to share. Attach only screenshots and clips from isolated labs using synthetic content. Never show real sessions, prompts or account names. Review the whole image or clip, including any audio. If you're unsure about any part, crop it or leave it out.

## Third-party material

Before you add or change third-party code, assets, fonts, generated data or other bundled material, record where it came from, its version or revision, its license, the notices and attributions it requires, and whether it may be redistributed. Note whether release packages include it, and update [Linux package notices](docs/package-notices.md). A passing dependency license check does not show that an asset may be redistributed. Raise open rights or attribution questions before you add the material.

## Pull requests

Use a short title such as "Fix …" or "Add …". The description becomes the squash commit message. Say what changed, why, how you tested it, and what you did not cover. Use a closing issue reference only if the change fully addresses the issue. Add an `Unreleased` entry in [the changelog](CHANGELOG.md) for user-visible changes.

For UI changes, attach reviewed lab screenshots to a comment, not the description. Add a short lab clip in a comment if the change involves motion or interaction. With the GitHub CLI, `gh pr comment <number> --attach <file>` uploads an image or a clip.

You can also publish a verification report as a pull request artifact. Install the `github/gh-pr-artifact` extension for the GitHub CLI, then run `gh pr-artifact publish <number> 'verification.md#Verification'`. To include a screenshot, link it by file name in the report and add `--attach 'shot.png#alt text'`. A `.html` file publishes as a rendered HTML report. The report appears on the pull request's **Artifacts** tab for the head commit. Artifacts are public, so the rules for attachments apply to them.

## Reference docs

- [Design and scope](docs/design.md) and [Client architecture](docs/architecture.md)
- [Protocol](docs/protocol.md), [Rex API compatibility](docs/rex-api-compatibility.md), and [Client scripts](docs/client-scripts.md)
- [The lab kit](docs/lab.md), [Property tests](docs/property-tests.md), and [Terminal rendering](docs/terminal-rendering.md)
- [Vendor patches](patches/README.md)
- [Releasing](docs/releasing.md) (maintainer process; tag pushes run CI only, and **Linux release candidate** requires explicit dispatch)

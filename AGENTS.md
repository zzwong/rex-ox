# rex-ox

Linux clients for Rex.

- `crates/gui`: `rex-gui`, the desktop app (GPUI).
- `crates/tui`: `rex-tui`, the terminal client, a second frontend for the same sessions.
- `crates/core`: shared code (control connection, sessions, the terminal mirror for each pane).

The [README](README.md) covers features and installation. See the [build guide](docs/building.md) for prerequisites, [Design and scope](docs/design.md) for what belongs in the clients, and [Client architecture](docs/architecture.md) for internal state invariants. [CONTRIBUTING.md](CONTRIBUTING.md) covers issues, pull requests and third-party material. Discuss significant changes in an issue before implementing them.

## Product scope

Follow [docs/design.md](docs/design.md). Before adding a native feature, check whether it improves core interaction or exposes a general capability that existing Rex actions and Lua scripts cannot provide. Keep specialized workflows outside the client, preserve the server's authority over workspace state, and do not add plugin infrastructure where the existing scripting interface is sufficient.

## Hard rules

- **Don't test against the installed Rex server.** It hosts live sessions. Don't stop, restart, upgrade or reconfigure it, edit its `init.lua`, or create or kill sessions on it. Use the [lab kit](docs/lab.md) with its own server and client profile. Never point a test client at the installed server or the user's real client settings.
- **Only kill processes you started**, by PID or with the lab's `down`. No `pkill`, `killall` or `kill $(pgrep …)`. Take labs down and delete scratch before you finish.
- **Use synthetic test data.** Don't use real names, accounts, hostnames, or terminal output in fixtures or pull request evidence.
- **Leave the GPUI forks and `vendor/` alone** unless that's the task. Changes there are tracked in `patches/README.md`.
- **Don't retry a mutation that timed out.** A request past its deadline has an unknown outcome (`control::is_unanswered`).

## Public posts and attachments

Treat everything you post as public, including pull request descriptions, review comments, issues and attachments. Don't name private machines, hostnames, tailnets or accounts, or disclose home paths. Don't link to private evidence paths or describe private infrastructure or coordination.

Attach only screenshots and clips from isolated labs using synthetic content. Never show real sessions, prompts or account names. Review the whole image or clip, including any audio. If you're unsure about any part, crop it or leave it out.

## Build and test

Follow the [build guide](docs/building.md#building) to build both clients. Caches are optional.

Run `scripts/check.sh` before opening a pull request. See the [local check prerequisites](docs/building.md#local-checks).

For server-backed changes, verify with [an isolated lab](docs/lab.md) and the qualified [server builds](docs/rex-api-compatibility.md), including stable Rex Server 1.0.1 at the default r31. Check X11 and Wayland when the display backend matters. The lab starts `rex-gui` with animations off; turn them on to check anything animated. Say which checks you could not run.

## Code conventions

- Comments explain why, not what. No bug narration, dates or history; git has those. A comment is one line; when it needs several lines, restructure the code.
- A **Settings** control either works or appears disabled with "Not on Linux yet". `LIVE_SETTINGS_FIELDS` in `crates/gui/src/settings.rs` is the list.
- Palette rows, action names and shortcut IDs live in the registry in `crates/gui/src/commands.rs`. A new action needs a line there, a `Command` variant and dispatcher arm, a remote-request scope, and new lines in the golden tests. Don't edit existing golden lines.
- Terminal input goes through `rex_core::input::TerminalInput`. Don't send `write` or `client.key` around it.
- Only offer a new API revision after qualifying it (`docs/rex-api-compatibility.md`).
- Changes to `rex-core` must not break `rex-tui` or add to its dependencies.
- Move a module's tests to `foo/tests.rs` or `foo/<subject>_tests.rs` once they pass about 500 lines, and split a source file by responsibility once it passes about 1,500 lines. Do either in a pull request that changes nothing else.

## Writing

Follow these rules in markdown files, pull request descriptions, issues and UI copy:

- Write plainly and specifically for a reader who was not there. Lead with what the user sees, then explain how it works.
- Use short sentences and active voice. Address the reader as "you" in guides and refer to "the user" in specs. Write "is", not "serves as" or "represents".
- Name UI controls, menu items, actions and settings in **bold** using the exact label shown on the surface you are describing (`crates/gui/src/commands.rs`, `crates/tui/src/commands.rs`, or the Settings UI; for example, **Settings > Shortcuts** omits palette ellipses). Use the same name for the same concept on a given surface.
- State only what you verified, and say how you checked it (test, environment, Rex API revision, version or count). Put known limits in their own sentence or section.
- Cut hype, filler and closing summaries. Avoid words such as "seamless", "robust", "powerful", "crucial", "simply" and "just".
- Per section, use at most one em dash and at most one "not X but Y" contrast. Avoid participial tails such as "..., ensuring ...".
- Don't cite issue or pull request numbers, dates, or project history in guides or specs; git keeps history (exceptions: release dates in `CHANGELOG.md`, and build or server identifiers in qualification records).
- Never name private machines, hostnames, accounts, home paths or private evidence. Use synthetic names in examples, such as Lab Alpha and `example.invalid`.
- Keep existing hard wrapping in repo markdown (about 76 columns in `docs/`). Never hard-wrap GitHub bodies (pull requests, issues or comments).
- Write headings in sentence case. Put code, file paths, commands and identifiers in backticks. Write keyboard shortcuts as Ctrl+Shift+P.

## Pull requests

- Use a short, conventional title ("Fix …", "Add …").
- Describe what changed, why, how it was tested, and known limits. Use a closing issue reference only if the change fully addresses the issue.
- For UI changes, attach reviewed lab screenshots to a pull request comment rather than the description. Add a short lab clip for motion or interaction. `gh pr comment <number> --attach <file>` uploads an image or a clip, and `gh issue comment` takes the same flag for study evidence.
- Publish what you verified as a pull request artifact named **Verification**: the checks you ran, the server builds and API revisions, the counts, what you did not run, and the reviewed media. `gh pr-artifact publish <number> 'verification.md#Verification'` ties it to the head commit, so publish it again after a push that changes the result. To show a screenshot or clip in the report, link it by file name in the Markdown (`![alt](shot.png)`) and add `--attach 'shot.png#alt'`; the command uploads it and rewrites the link. A `.html` file publishes as a rendered HTML report, which suits long tables. The command comes from the `github/gh-pr-artifact` extension. Artifacts are public and follow the rules in "Public posts and attachments".
- A user-visible change adds a line under `Unreleased` in `CHANGELOG.md`.

## Releases

[Release qualification and publishing](docs/releasing.md) are maintainer tasks, separate from contributor checks. Tag pushes run CI only. **Linux release candidate** starts only by explicit dispatch on a protected tag. The maintainer publishes the approved draft by hand. A `vX.Y.Z-rc.N` tag makes a prerelease draft, which GitHub does not mark latest while the publisher leaves **Set as a pre-release** selected. `v1.0.0` stays source only.

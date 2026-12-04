# rex-ox

Linux clients for Rex.

- `crates/gui`: `rex-gui`, the desktop app (GPUI).
- `crates/tui`: `rex-tui`, the terminal client, a second frontend for the same sessions.
- `crates/core`: shared code (control connection, sessions, the terminal mirror for each pane).

The [README](README.md) covers features and installation. See the [build guide](docs/building.md) for prerequisites and [Design and scope](docs/design.md) for what belongs in the clients. [CONTRIBUTING.md](CONTRIBUTING.md) covers issues, pull requests and third-party material. Discuss significant changes in an issue before implementing them.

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

Run these checks before opening a pull request:

```sh
python3 -I -B -m unittest discover -s tools/lab -p 'test_*.py'
cargo fmt --check
sh scripts/test-build-cache.sh
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

For server-backed changes, verify with [an isolated lab](docs/lab.md) and the qualified [server builds](docs/rex-api-compatibility.md), including stable Rex Server 1.0.1 at the default r30. Check X11 and Wayland when the display backend matters. The lab starts `rex-gui` with animations off; turn them on to check anything animated. Say which checks you could not run.

## Code conventions

- Comments explain why, not what. No bug narration, dates or history; git has those.
- Docs don't cite issue or pull request numbers. History lives in git.
- A Settings control either works or is shown disabled with "Not on Linux yet". `LIVE_SETTINGS_FIELDS` in `settings.rs` is the list.
- Palette rows, action names and shortcut IDs live in the registry in `crates/gui/src/commands.rs`. A new action needs a line there, a `Command` variant and dispatcher arm, a remote-request scope, and new lines in the golden tests. Don't edit existing golden lines.
- Terminal input goes through `rex_core::input::TerminalInput`. Don't send `write` or `client.key` around it.
- Only offer a new API revision after qualifying it (`docs/rex-api-compatibility.md`).
- Changes to `rex-core` must not break `rex-tui` or add to its dependencies.

## Pull requests

- Use a short, conventional title ("Fix …", "Add …").
- Describe what changed, why, how it was tested, and known limits. Use a closing issue reference only if the change fully addresses the issue.
- For UI changes, attach reviewed lab screenshots to a pull request comment rather than the description. Add a short lab clip for motion or interaction.
- A user-visible change adds a line under `Unreleased` in `CHANGELOG.md`.

## Releases

[Release qualification and publishing](docs/releasing.md) are maintainer tasks, separate from contributor checks. Tag pushes run hosted checks only. The first public release is source only.

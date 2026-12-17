# Session links

Wait for Rex server support before adding a session link handler. No
documented Rex session link format exists today. This change adds no
client behaviour, no URL scheme registration and no prototype patch. It
specifies the behaviour a later handler must provide and records what a
copied link may contain.

## What a link would identify

A working session link needs two opaque identifiers:

- The stable ID of a host the receiving client already knows. The Rex Lua
  host field `id` is documented as the stable ID that keeps a host through
  a rename. In `rex-gui`, a saved or synced host row also has an `id` that
  survives a rename, and the client uses it to keep a Remote Control grant
  through a host rename. A link must resolve this ID against configured
  or saved hosts. It must not carry the saved address, because addresses
  can contain a user name, a host name or a local socket path.
- The full session ID, in the server's `session:<uuid>` form. The client
  resolves it by exact ID only. A session label and an ID suffix are not
  sufficient for a link: two hosts can have sessions with the same label,
  and a rename changes the label.

`whoami --json` and `server.status` report `host_id`, but the documentation
defines that value only as a statement that two servers see the same
files. It is not a link or server identity. The client still has no
documented field that maps a link to a known host across devices.

### Documented format search

The published documentation was fetched into scratch:

```sh
/usr/bin/curl -L -o llms.txt https://www.superlogical.com/rex/docs/llms.txt
/usr/bin/curl -L -o llms-full.txt https://www.superlogical.com/rex/docs/llms-full.txt
```

`llms.txt` listed the current pages, and `llms-full.txt` contained 14,991
lines (867,188 bytes). The combined documentation had zero matches for
`rex://`, `session link`, `session-link`, `deep link`, `shared link`,
`share a session`, `Copy Session Link`, `session URL` and
`x-scheme-handler`. It documents `server.pairing.open` links that carry a
one-time pairing token and `server.tailscale.login` sign-in links. Neither
names an existing workspace.

The top-level `rex help`, `rex help open`, `rex help session`, `rex help
hosts` and `rex help api` on both Rex Server 1.0.1 (API r31) and
1.0.2-snapshot.3133 (API r41) had no command or option that prints or
accepts a session link. `rex open` takes a URL or file, and both Linux
clients accept only `http`, `https` and `file` targets for it. The server
method list had 111 output lines on 1.0.1 and 113 on 1.0.2-snapshot.3133;
the only link-producing methods were `server.pairing.open` and
`server.tailscale.login`. `rex session` offers `new`, `ls`, `inspect`,
`rename`, `move` and `kill`. `rex hosts` offers `list`, `add`, `edit`,
`remove` and `check`.

## Fixture: host and session identity

Two isolated lab servers were used: Lab Alpha ran Rex Server 1.0.1 at API
r31, and Lab Beta ran Rex Server 1.0.2-snapshot.3133 at API r41. Each
started with a private socket, state directory, home directory and config.
Each created one session with the label `Lab Shared`.

| Host | Server build | API | Session label before | Full session ID |
| --- | --- | ---: | --- | --- |
| Lab Alpha | 1.0.1 | 31 | `Lab Shared` | `session:01a28594-aaf2-73ab-81d3-3493f39802d5` |
| Lab Beta | 1.0.2-snapshot.3133 | 41 | `Lab Shared` | `session:01a28594-b6c4-7c26-ae7a-b97fac65a83e` |

The labels matched and the full session IDs differed, so the label did
not distinguish the two hosts' sessions. On each host, `rex session
rename` changed the label to `Lab Renamed` and kept the same full session
ID. Stopping the lab server and starting it again with the same Rex
binary and `--restore` kept the same session ID, label, window ID and
block ID in `rex session ls --json` and `rex session inspect --json`.

`rex whoami --json` reported a `host_id` that stayed the same across each
server restart and differed between Lab Alpha and Lab Beta:
`27fcc8d0-d243-4331-957c-86d92d1eace7` and
`4d035212-9e18-46c1-81b2-310c5d3058e0`. The documentation limits what
this value means to shared files, so the fixture does not treat it as a
stable host identifier for links.

To repeat the fixture, use fresh lab names `alpha` and `beta` with `TMPDIR`
set to executable scratch outside `/tmp`. With `lab` standing for
`python3 -I -B tools/lab/lab.py`:

```sh
lab alpha server start --rex PATH_TO_1.0.1 --restore
lab beta server start --rex PATH_TO_3133 --restore
lab alpha rex new "Lab Shared" --json
lab beta rex new "Lab Shared" --json
lab alpha rex session ls --json
lab beta rex session ls --json
lab alpha rex session rename "Lab Shared" "Lab Renamed"
lab alpha rex session ls --json
lab alpha server stop
lab alpha server start --rex PATH_TO_1.0.1 --restore
lab alpha rex session ls --json
lab alpha rex session inspect "Lab Renamed" --json
lab alpha down
lab beta down
```

### Current simultaneous launches

As an observation of the current client, not a test of a handler, an
isolated Xvfb lab ran Rex Server 1.0.1 at API r31 and created one session
with the label `Lab Shared`. Two `rex-gui` processes were started back to
back with `-S` naming the lab's Unix socket and the same full session ID.
Each opened one **Rex Ox** window, and both processes stayed alive. The
server listed two `rex-gui` clients attached to that session.
`rex session ls --json` still listed one session with the same ID and
label. Named launches do not coalesce today. The two-launch rule below
applies to a future link handler.

## Specified behaviour

These rules apply to any future session link handler in either client.
The handler resolves the link's host ID before connecting to the host. It
does not accept an endpoint, pairing token, credential or command from
the link. It never pairs a device, adds or edits a host, starts a
program, creates a session or runs a startup command.

The user sees the destination before any handoff. Before switching a
workspace, connecting to a host or raising another window, the client
shows a panel naming the matched host and the full session ID. After it
reads the host, the panel can also show the current session label. Links
are treated as untrusted input, so choosing **Open Session** is required;
**Cancel** or Escape declines without connecting or changing the window.
A malformed link is refused with a notice before any connection.

| Case | Required behaviour |
| --- | --- |
| Matching workspace already open | The panel names the host and session. Choosing **Open Session** raises the most recently focused window already showing that host identity and session ID. It does not open a second window or attach another client. If the matching workspace is on another desktop or display, it is not reused. |
| Saved host offline or paused | The panel names the saved host and session ID and says the host is offline, unreachable or paused. Choosing **Retry** checks the saved host again before asking for the session. The client stays on its current host and session and offers no fallback to This Computer. A paused host is not resumed automatically. |
| Missing session | After the host answers, the panel names the host and the full session ID and says that session no longer exists. The client shows no first-session fallback, no new session and no startup command. It leaves the current workspace unchanged. |
| Unknown host | If no saved or configured host matches the host ID, the client shows that no saved host matches the link and does not connect anywhere. It does not show or try an address from the link, pair a device or add a host. |
| Two launches at once | One process handles link opens for a desktop display and profile. Arrivals are serialized by the same single-instance handoff used for activation. Two requests for the same host identity and session ID produce one destination panel and one raised or opened workspace, with no second attach. Different destinations each get one panel and one workspace in arrival order; neither creates a session. A request that arrives while the first is connecting waits for the first handoff instead of opening a parallel window. |

The existing exact-destination path in `rex-gui` already refuses a
missing session without a replacement and its restart path keeps the
original host identity through a failed attempt. A future handler should
reuse those rules and add the host ID and session ID checks above.

## Copied link content

Neither client has an action that copies a session link today. Session IDs
are printed by `rex session ls --json` and `rex-tui ls --json`, and **Copy
Block ID** copies a block ID, not a session ID or a host.

A copied session link must contain only the stable host ID and the full
session ID. It must leave out:

- The saved host address, including a socket path, user name, port,
  query or fragment.
- Host labels and session, tab or block labels.
- Pairing tokens, Remote Control grants, the script-questions host token
  and any credential.
- Terminal contents, working directories, commands, environment values
  and transfer paths.

Both values are opaque identifiers. The session ID is a server UUID, not
terminal text or a local path. The host ID is the saved or configured
host identifier, which is separate from the address in `RemoteHost`.

The policy for links printed by programs stays as it is. `links.rs`
blocks the `rex` scheme together with `javascript`, `data` and the other
script and local-data schemes, so a printed `rex://…` link never opens
and is never offered for trust. `trusted_links.rs` stores only exact
custom URIs that the user chose under **Links that open apps**, and its
entries do not cover `rex:` links. A future desktop or command-line
session link handler must not make printed terminal links a source of
session link requests.

## Platform and protocol limits

No desktop registration is changed here. The shipped desktop entry has
`Exec=rex-gui` and no `MimeType`, no `x-scheme-handler/rex` declaration
and no `%u` or `%U` field. The tarball installer rewrites only the
`Exec` path. Current packages therefore register no URL scheme handler.

- **X11 and Wayland desktops.** Both use the XDG desktop entry and MIME
  association, so a link needs a new `MimeType` entry and a URL field in
  the launcher. The application also needs a new command-line URL
  argument: `rex-gui` currently treats its first positional argument as a
  session query, and `--dir`, `--title`, `--app-id` and `-e` open a new
  session on This Computer. Descending activation differs by backend.
  The existing activation scope is keyed by display and profile, is used
  only for a bare launch, and is unavailable when `WAYLAND_SOCKET` is
  set. Named session launches currently bypass it and open another
  process and window. X11 has no portal activation token; Wayland
  activation tokens come from a portal or compositor launch, and the
  compositor still decides focus. A future handler needs a URL-capable
  single-instance handoff and separate X11 and Wayland qualification.
- **Flatpak.** This checkout has no Flatpak recipe or package. The
  application only detects `FLATPAK_ID` or `/.flatpak-info` to suppress
  tarball updates and server start. A sandboxed build would need the host
  to associate the scheme with the exported desktop entry, and the
  launch path would need to be qualified through the sandbox boundary.
  No Flatpak registration was built or tested.
- **Terminal client.** `rex-tui` installs no desktop entry and takes no
  URL argument. Its `rex open` review accepts HTTP and HTTPS links, file
  downloads and loopback forwards, and copies a reviewed URL to the outer
  terminal. It has no peer activation socket or single-instance view
  handoff, so it cannot receive a desktop session link or raise an
  existing workspace from one. Terminal OSC 8 links and printed links
  belong to the outer terminal and keep the existing `rex:` block. A
  session link handler belongs in `rex-gui` unless a later terminal
  protocol adds a destination handoff.

## Decision and what would change it

Wait for server support. The format is undocumented, no server command or
copy action emits one, and the host identity a link should carry is not
defined across devices. This change is documentation only: `links.rs`,
`trusted_links.rs`, open requests and desktop entries stay untouched.
Inventing a client-only scheme would create a second format beside the
Rex clients and would still leave the host ID undefined on machines that
have not synced the same host list. The behaviour above is ready for a
handler once Rex documents the link format, a copy action or server
method that produces it, the stable cross-device host identity it
carries, and a fixture showing it resolves an existing session after
rename and restart.

Revisit a native handler when that documented format exists and the
change fits in the GUI with the existing activation handoff. At that
point add the desktop entry field and URL argument, qualify X11, Wayland
and any packaged sandbox, and keep terminal-printed `rex:` links blocked.
A separate decision is needed for `rex-tui` because it has no desktop
registration or activation path today.

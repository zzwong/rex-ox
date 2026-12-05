# Design and scope

What rex-ox builds natively and what it leaves to the Rex server and external tools, alongside the rest of the project in [README.md](../README.md).

`rex-gui` and `rex-tui` are native Linux clients for Rex, not an all-in-one development or agent environment.

- **The server owns workspace state.** Rex owns sessions, tabs, pane layouts, and running programs. The clients present and operate on that state rather than inventing a second workspace model. Appearance, input, windowing, and desktop integration belong to the local client.
- **Terminal size follows ownership.** When a client attaches, its first size can take a terminal in the tab it shows. It can also take a terminal it saw in a hidden tab when that tab comes into view. A terminal that appears later in a tab the client already shows keeps the owner Rex assigned it. In particular, Undo Close can reopen a terminal at the restoring client's size even when another client is already showing that tab. Either client can fill a vacancy Rex reports, but neither takes ownership of hidden terminals or port forwards just by attaching. A tab that first appears already showing keeps the owners Rex reports there.
- **Compatibility with the Mac client.** Keep actions, settings, and Rex configuration compatible with the official Mac client where practical. Diverge where Linux conventions or everyday use justify a different choice.
- **General capabilities over specialized workflows.** Focus native work on terminal interaction, navigation, accessibility, and reliable Rex scripting and action interfaces. Project launchers, agent orchestration, and custom dashboards belong in Lua scripts, command-line tools, and external integrations. Add a native feature only when it improves core interaction or exposes a general capability that existing Rex actions and Lua scripts cannot provide.
- **Coherent defaults and a small surface.** Pick sensible defaults and keep the interface restrained. Revise those choices when real use shows a clearer path rather than expanding the surface for every edge case.

## Who changes a window's connection and display

Each `rex-gui` window has at most one installed control connection. [`ControlState`](../crates/gui/src/workspace/control_state.rs) owns its handle, an incarnation that changes on every installation, the last handshake the window accepted, and the first handshake of the current server-side client. It also owns the window's endpoint, which stays the same while the window is offline, and the connection status the banner shows, which changes only through named transitions. A change of host replaces the window's `Workspace`. Only a handshake on the installed handle's live socket can advance the accepted handshake. Until then a newer live socket is not current, and `Workspace` drops replies stamped with another socket or incarnation. `Workspace` decides what an accepted handshake changes, and in what order: input, views, terminal streams and attachment recovery. `Attachments` owns attachment leases and `SwitchState` owns switches in progress. Features read these facts through the queries in [`target_queries.rs`](../crates/gui/src/workspace/target_queries.rs), which keep a live socket, an accepted handshake, direct attachment and the painted view apart.

[`Displayed`](../crates/gui/src/workspace/displayed.rs) owns the shown session ID, last direct attachment evidence, and the single installed view. It admits views against a revision floor and keeps announcements separate from what has arrived. Features can borrow the last view even when it is stale, and pending work can subscribe to its progress. A fresh client resets admission without discarding the last picture. Showing a view does not prove a lease, and a refused or unavailable view does not undo a successful direct attach. A pending switch is a destination, not the shown ID. `Workspace` runs the view and switch effects in order, including sending the switch acknowledgement; the serialized lease transaction acts on that acknowledgement.

## Terminal client state

Rex owns session membership, layout, pane ownership and the PTY grid. The terminal client owns its accepted attachment, subscriptions, mirrors and host screen.

- [`AcceptedAttachment`](../crates/tui/src/app/attachment.rs) owns the current endpoint and control handle, the last processed handshake, and the accepted session view. A `Back` event alone does not authorize input on the recovered connection.
- [`AttachAttempts`](../crates/tui/src/app/attach_attempts.rs) tracks the latest selection separately from pending opens and possible extra attachments. It checks attachment inventory after a timed-out detach rather than sending the detach again.
- [`Terminals`](../crates/tui/src/app/terminals.rs) owns one cancellable subscription per followed block. Only data from the installed generation can update the block's mirror. The size and theme caches record what the client requested, not what Rex applied to the PTY.
- [`DisplayFence`](../crates/tui/src/app/display_fence.rs) records the last successful paint and keeps host input stamped with its original workspace and target. The TUI chooses modal targets and tracks workspace and host geometry changes.

The [application root](../crates/tui/src/app.rs) orders events and performs host I/O, while the [core stream supervisor](../crates/core/src/stream.rs) handles bounded data delivery and cancellation.

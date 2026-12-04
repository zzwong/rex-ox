# Design and scope

What rex-ox builds natively and what it leaves to the Rex server and external tools, alongside the rest of the project in [README.md](../README.md).

`rex-gui` and `rex-tui` are native Linux clients for Rex, not an all-in-one development or agent environment.

- **The server owns workspace state.** Rex owns sessions, tabs, pane layouts, and running programs. The clients present and operate on that state rather than inventing a second workspace model. Appearance, input, windowing, and desktop integration belong to the local client.
- **Compatibility with the Mac client.** Keep actions, settings, and Rex configuration compatible with the official Mac client where practical. Diverge where Linux conventions or everyday use justify a different choice.
- **General capabilities over specialized workflows.** Focus native work on terminal interaction, navigation, accessibility, and reliable Rex scripting and action interfaces. Project launchers, agent orchestration, and custom dashboards belong in Lua scripts, command-line tools, and external integrations. Add a native feature only when it improves core interaction or exposes a general capability that existing Rex actions and Lua scripts cannot provide.
- **Coherent defaults and a small surface.** Pick sensible defaults and keep the interface restrained. Revise those choices when real use shows a clearer path rather than expanding the surface for every edge case.

## Who changes a window's connection

Each `rex-gui` window has at most one installed control connection. [`ControlState`](../crates/gui/src/workspace/control_state.rs) owns its handle, an incarnation that changes on every installation, the last handshake the window accepted, and the first handshake of the current server-side client. Only a handshake on the installed handle's live socket can advance the accepted handshake. Until then a newer live socket is not current, and `Workspace` drops replies stamped with another socket or incarnation. `Workspace` decides what an accepted handshake changes, and in what order: input, views, terminal streams and attachment recovery. `Attachments` owns attachment leases and `SwitchState` owns switches in progress. Features read these facts through the queries in [`target_queries.rs`](../crates/gui/src/workspace/target_queries.rs), which keep a live socket, an accepted handshake, direct attachment and the painted view apart.

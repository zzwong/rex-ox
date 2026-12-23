# Design and scope

What rex-ox builds natively and what it leaves to the Rex server and external tools, alongside the rest of the project in [README.md](../README.md).

`rex-gui` and `rex-tui` are native Linux clients for Rex, not an all-in-one development or agent environment.

- **The server owns workspace state.** Rex owns sessions, tabs, pane layouts, and running programs. The clients present and operate on that state rather than inventing a second workspace model. Appearance, input, windowing, and desktop integration belong to the local client.
- **Terminal size follows ownership.** When a client attaches, its first size can take a terminal in the tab it shows. It can also take a terminal it saw in a hidden tab when that tab comes into view. A terminal that appears later in a tab the client already shows keeps the owner Rex assigned it. In particular, **Undo Close** can reopen a terminal at the restoring client's size even when another client is already showing that tab. Either client can fill a vacancy Rex reports, but neither takes ownership of hidden terminals or port forwards by attaching alone. A tab that first appears already showing keeps the owners Rex reports there.
- **Compatibility with the Mac client.** Keep actions, settings, and Rex configuration compatible with the official Mac client where practical. Diverge where Linux conventions or everyday use justify a different choice.
- **General capabilities over specialized workflows.** Focus native work on terminal interaction, navigation, accessibility, and reliable Rex scripting and action interfaces. Project launchers, agent orchestration, and custom dashboards belong in Lua scripts, command-line tools, and external integrations. Add a native feature only when it improves core interaction or exposes a general capability that existing Rex actions and Lua scripts cannot provide.
- **Coherent defaults and a small surface.** Pick sensible defaults and keep the interface restrained. Revise those choices when real use shows a clearer path rather than expanding the surface for every edge case.

## Look and motion

- **Position moves, color cuts.** When something changes place, it travels there from where it was, and a change midway sets off from where it has got to. Colors change in one frame, so a theme or color scheme never fades through a mix of two.
- **The new state takes input first.** A click or key acts on what is arriving, from its first frame. Motion never makes the user wait. A control pressed on its way stays under the pointer until the button comes up, so the press counts.
- **One bold moment, at first launch.** The first launch opens with the robot in the dark. His eye lights him, and his outline grows until the walkthrough's first page fills the window. The opening is made from the robot's own outline, so the shape belongs to this app. It plays once, for someone new to the app, covers the whole window and ends with nothing moving. It gives way at once to a message, a question or a screen reader. Nothing else in the app is this loud.
- **The robot has no gestures.** The robot is the app's picture. It can change place and size with the page, but it doesn't blink, wave or react.
- **Reduced motion is a cut.** With **Animation style** set to **Off**, or animations turned off on the desktop, everything goes straight to where it ends. While the desktop has yet to answer, nothing moves and the robot doesn't show.

## Client architecture

For contributors: internal connection, session view, terminal stream, and sizing invariants for `rex-gui` and `rex-tui` live in [Client architecture](architecture.md).

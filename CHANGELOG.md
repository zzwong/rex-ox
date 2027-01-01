# Changelog

User-visible changes in `rex-gui` and `rex-tui`, newest first. Version
1.0.0 is the public launch and is source only. Entries before 1.0.0 describe
development before that launch. For Arch and Nix updates to published
releases, see [stable recipe pins][pins].

[pins]: https://github.com/zzwong/rex-ox/blob/main/docs/releasing.md#stable-recipe-pins

## [Unreleased]

## [1.16.2] - 2027-01-01

### Fixed

- In `rex-gui`, with **Toolbar layout** set to **Left**, sidebar tab and **Activity** rows no longer leave an empty gap for a hidden scrollbar. The scrollbar shows over the ends of the rows while you scroll, clear of their close buttons. Rows keep the same width whether or not the list scrolls.

### Security

- `rex-gui` updates `zbus` to 5.19.3 and 6.12.0 and `zgvariant` to 2.1.0 to address two local denial-of-service advisories (RUSTSEC-2026-0752 and RUSTSEC-2026-0751).

## [1.16.1] - 2026-12-31

### Fixed

- `rex-gui` checks GitHub Pages first for updates to avoid delays when other apps on your network use up GitHub’s anonymous API quota.

## [1.16.0] - 2026-12-31

### Security

- Updated `rex-gui` to `zbus` 5.19.2 and 6.10.0 and `zvariant` 5.15.2. These versions fix D-Bus message handling that could disconnect the app, cause a panic or exhaust memory ([RUSTSEC-2026-0740](https://rustsec.org/advisories/RUSTSEC-2026-0740), [RUSTSEC-2026-0741](https://rustsec.org/advisories/RUSTSEC-2026-0741)).

### Added

- In `rex-gui` and `rex-tui`, press `%` in copy mode to jump to the matching bracket or extend a selection to it.
- In `rex-gui`, click **Scroll to Bottom** in a pane’s lower right corner to return to live output without moving keyboard focus.
- `rex-gui` and `rex-tui` keep your place in each pane's scrollback when a reconnect brings back matching history.
- In `rex-gui`, drag a file or folder from Rex’s file browser onto a shell or file browser on another host in the same tab. Rex copies it and types the new path in a shell only after the copy finishes. This needs Rex API r69 or later.
- In `rex-gui`, drag a remote file or folder out of the file browser, choose **Download**, then drag the temporary copy into another app. You can cancel the download on its transfer card. This needs Rex API r55 or later.

### Changed

- `rex-gui` and `rex-tui` send eligible large text pastes up to 2 MiB as one paste on terminals that offer text drops at Rex API r69–r75. On those terminals, `rex-tui` now accepts up to 2 MiB instead of 1 MiB.

### Fixed

- In both clients, a delayed paste checks for a change in bracketed paste mode before skipping confirmation. Enter queued behind the paste stays with its pane and is discarded if you cancel the warning.

## [1.15.2] - 2026-12-29

### Fixed

- In `rex-gui`, **About Rex Ox** keeps the size your desktop assigns it. Opening it from the update notice could leave part of a tiled window transparent.

## [1.15.1] - 2026-12-28

### Security

- For desktop portals and screen readers, `rex-gui` now uses the upstream `zbus` 5.19.1 fix for unknown D-Bus header fields and flags ([RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724)). It replaces the local fix shipped in 1.15.0.

## [1.15.0] - 2026-12-27

### Added

- In `rex-gui`, open **Settings > Terminal > Advanced font settings** to turn on **Force bold and italic styles** for fonts with missing styles or turn off **Font smoothing** for sharp pixel edges.
- On Wayland and local X11, drag one verified local file from the `rex-gui` file browser on **This Computer** into another app. Rex Ox offers a copy, never a move. This needs Rex API r55 or later.
- Turn off **Settings > General > Show window on launch** to start `rex-gui` in the background. Launch Rex Ox again to open a workspace. This leaves **Reopen the last session on launch** unchanged.
- In `rex-gui`, choose from nine cursor effects in **Settings > Terminal > Cursor > Shader** or with **Change Cursor Shader**. **Cursor shaders** stays off by default. If you already use it, **Warp** keeps the original trail.
- In `rex-gui`, turn off **Settings > Interface > Window > Preserve width when resizing sidebar** to grow or shrink the window when you show or hide the sidebar. **Keep sidebar width when resizing window** controls the sidebar’s width separately.
- In `rex-gui`, use **Close Port Forward…** to find and stop a port forward in the current window.
- Turn on **Settings > Remote Hosts > Direct terminal connections** in `rex-gui` to try receiving terminal output from the pane host on Rex API r67–r75. Input still goes through the workspace server. **Local connection receipt** shows which route opened.

### Changed

- In the `rex-gui` **Activity** popover, your **Show Next Tab** and **Show Previous Tab** shortcuts move the highlight without switching tabs.
- In separate tab and pane windows, **Show Key Hints** lists the next keys and keeps the sequence open, even with **Show key sequence hints** off.
- In `rex-gui`, source locations next to CJK punctuation are clickable without spaces. **Copy Location** leaves out the surrounding punctuation.
- The sidebar scrollbar now sits in a gutter to the right of the tab and **Activity** rows, clear of their highlights and controls.
- In `rex-gui`, choose several hosts in **Filter Tabs** without reopening the menu. Click anywhere on a host row or press Space or Enter to toggle it. Escape closes the menu without clearing the filter.
- On Wayland, Quick Terminal now uses the app ID `io.github.zzwong.RexOx.QuickTerminal`. You can match it in a Hyprland window rule without matching ordinary workspaces. Existing rules for `io.github.zzwong.RexOx` alone no longer cover Quick Terminal. X11 is unchanged.
- **Settings** remembers its window size across launches. On X11 it also requests its last position if it is still on screen.
- In **Settings > Interface > Closing tabs**, choose **Confirm before closing** separately from the **Undo Close** time limit. You can now use **Longer undo** even when you ask for confirmation.

### Fixed

- A separate tab or pane window in `rex-gui` no longer sends a late text composition to a new pane after losing focus or reconnecting. If a selected pane leaves a floating card and comes back, select it again to resume typing.

### Security

- `rex-gui` now ignores unknown D-Bus header fields and flag bits so desktop services can keep working when a message uses a newer extension. This addresses [RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724) with `zbus` 6.9.0 and a local backport for libraries that still use `zbus` 5.

## [1.14.0] - 2026-12-26

### Added

- In `rex-gui`, a two-finger flick keeps scrolling terminal history, the sidebar, tabs, **Settings** and pickers. Faster flicks travel farther. Scroll again, click or press a key to stop. **Touchpad momentum** and **Smooth scrolling** are on by default in **Settings > Terminal > Scrolling**. Momentum respects **Reduced Motion**, never starts from a mouse wheel and never sends input to terminal programs.
- In **Settings > Interface > Quick Terminal Window**, set **Width** and **Height** for the next open. Set **Toolbar** to **Show on hover** to reveal it at the top edge without resizing the panes.

### Changed

- In `rex-gui`, vertical touchpad gestures move the sidebar’s session and tab list 50% farther. Mouse wheels are unchanged.
- In `rex-gui`, scrollbars are easier to see and grab. **New Session**, **New Tab**, **New Window** and **New Floating Pane** have distinct icons. Tab and pane icons are smaller, with the same button targets.

### Fixed

- In `rex-gui`, a pane showing a terminal error message and a reconnecting host scrolled out of view in the sidebar no longer keep waking the app to redraw.

## [1.13.0] - 2026-12-26

### Added

- On GNOME Wayland with global shortcut support, use **Settings > Interface > Quick Terminal > Shortcut** to open or hide Quick Terminal from another app while `rex-gui` is running. This shortcut is separate from **Toggle Visibility** and the in-app key.
- In **Settings > Interface > Quick Terminal Window**, choose a separate color scheme, pane spacing and opacity, or inherit each from the workspace. Turn on **Toolbar** to drag the window, open the **Command Palette** or hide Quick Terminal without ending the session.
- On X11, use **Open on** and **Pin to** to request a display and starting edge for Quick Terminal. Wayland compositors control placement.

### Changed

- Both clients now negotiate Rex API r75 with Rex 1.1.0-snapshot.3905. This compatibility update adds no new commands. Stable Rex Server 1.0.1 still uses r31.

## [1.12.0] - 2026-12-26

### Changed

- Both clients now offer Rex API revisions r20 to r74. They use r74 with Rex 1.1.0-snapshot.3842, r73 with 1.1.0-snapshot.3811, r69 with 1.1.0-preview.4, and r31 with stable Rex Server 1.0.1. At r74, questions from panes show the current tab number and, for tabs with several panes, the pane's position before any titles. If the location is uncertain, they show a short pane ID. `rex-gui` opens the question in the window showing the focused pane. Questions from other panes wait in **Question from** without taking the keyboard. An outline marks the asking pane in a visible split.
- When another host runs the pane, `rex-gui` points you to the file browser’s own keys for **Rename** and **Filter This Folder** instead of showing a missing argument error.

### Fixed

- In `rex-gui`, a click between the keys of a key sequence now cancels the sequence, and the next key works on its own. Before, the rest of the sequence could run in the pane you clicked, for example **Clear Terminal**. You can still type the next sequence before the last command has finished, now also while you switch sessions on the same host.
- In separate tab and pane windows of `rex-gui`, key sequences from `init.lua` now run the focused pane's own actions, such as **Rename** in the file browser. Before, the keys did nothing. For an action that Rex doesn't list, such as a Lua method without a title, use the main window.
- In a separate tab or pane window on X11, adding Ctrl and Alt to a held letter no longer runs a shortcut such as **Clear Terminal**, even if you pressed the letter in another window.
- In **Quick Terminal**, if another client selected a different tab in the same session, a shortcut for a pane action such as **Clear Terminal** now shows a notice. Before, nothing happened.
- In `rex-gui`, when you double-click a tab title to rename it, Enter now saves the name even if a separate tab or pane window redrew while you were editing. Before, the field could stay open.
- If a question ends on its own while you type in `rex-gui`, the next keys no longer run commands in the pane that regains focus. Pause for half a second, click or change focus to resume. You can type in a new field right away.
- In `rex-tui`, Enter no longer submits a highlighted choice that is still out of view after you scroll or that does not fit in the terminal. If the question does not fit, enlarge the terminal or press Esc to cancel.

## [1.11.0] - 2026-12-25

### Changed

- Both clients now offer Rex API revisions r20 to r73. They use r73 with Rex 1.1.0-snapshot.3811 and 1.1.0-snapshot.3842, r69 with 1.1.0-preview.4, and r31 with stable Rex Server 1.0.1. From r72, **Settings > Shortcuts** in `rex-gui` shows titles instead of internal names for more file browser and viewer actions that you bind to a single key in `init.lua`, and holding a key sequence that moves the file browser's selection repeats the move.
- At Rex API r73, if `rex-gui` or `rex-tui` has no room for a question, the script gets `busy` unless another app takes the question. With Rex 1.1.0-snapshot.3811, it got `unsupported` before.

### Fixed

- In `rex-gui`, a question opens at once when you ask for it with a shortcut, such as **Rename** in the file browser of Rex 1.1.0-snapshot.3842. Before, the question waited in the **Question from** chip if you had typed in the pane a moment earlier, and your answer went to the pane. There, a `q` could close the file browser's tab.
- In `rex-gui`, a shortcut you record in **Settings > Shortcuts** for **Clear Terminal**, **Reset Terminal**, **More Opaque Window** or **More Translucent Window** works in the main window, and the pane menu shows the keys of the first two. Before, the key went to the program in the pane.
- `rex-gui` offers **Clear Terminal** and **Reset Terminal** only on terminal panes. On other panes, such as Rex's file browser, the pane menu shows them disabled, and the command or its shortcut shows a short notice. Before, the menu offered them there too, but they cleared nothing.
- In `rex-gui`, what you type right after a key sequence from `init.lua` reaches the text field that the sequence opens in the pane, such as one in a Lua block. This also works while another action is still running, and while a tab or pane has its own window. Before, Rex held the text back, or some of it was lost. Rex 1.1.0-snapshot.3842 asks some of these questions in the app instead, such as the new name for **Rename**. Wait until the question opens before you type. Through Rex API r69, and in a pane that another host runs, `rex-gui` can refuse such a sequence with a notice right after a reconnect, until the session is attached again.
- In `rex-gui`, a key sequence after a click no longer runs a pane action in the pane you left or ahead of keys still waiting for the click. If the destination is unclear or the action would run out of order, `rex-gui` shows a notice instead.
- In `rex-gui`, an action that repeats while you hold its key stops when you let go, also on a slow connection. Before, the repeats piled up and kept running. A repeat that was already sent can still take effect.
- When Rex refuses a file browser, viewer or Lua block action, `rex-gui` shows its title, if any, with Rex's reason, such as "Show View: No view was given." Before, the notice began with an error code.

## [1.10.0] - 2026-12-24

### Added

- In `rex-gui`, drop any number of files and folders on a terminal pane on This Computer to type their original paths. Before, folders and drops of more than 16 files were refused there.
- In `rex-gui`, drop folders, or up to 256 files and folders at a time, on a remote terminal pane. Rex copies them to the pane's machine and types their paths once everything has arrived. A longer copy shows a card with its progress and **Cancel**. One drop can copy up to 1 GiB. This needs Rex API r51 or later. On older servers, including stable Rex 1.0.1, a remote pane still takes up to 16 files, and a folder opens **Upload to Pane Folder…**.
- In `rex-gui`, a thin blue outline marks the pane that will take files you drag from another app.

### Changed

- In `rex-gui`, dropping files on a terminal pane on This Computer types the paths of the files themselves. Before, Rex copied each file and typed the copy's path. Now a program you give the path to works on your own file. If a path has a character that can't be typed safely, Rex still copies the files, up to 16 at a time. If `rex-gui` can't confirm that the pane's server sees the same files, such as in a container, it treats the pane as a remote one.
- In `rex-gui`, files that you drop at a shell prompt on a remote pane now go into the shell's current folder and are typed as `./name`, from Rex API r51. Nothing there is replaced: if a name is taken, the copy gets a number. Before, they went into Rex's own storage and were typed as full paths. In a running program they still do.

### Fixed

- In `rex-gui`, choosing a file of 8 GiB or more for **Upload to Pane Folder…** says that it is over the limit. Before, the card showed an internal error.
- In `rex-gui`, files you drop right after typing are no longer ignored when the pointer hasn't moved over the window in between.
- In `rex-gui`, **Focus Next Pane** and **Focus Previous Pane** reach panes that a zoomed pane hides while a tab or pane is in its own window, and in the Quick Terminal. Moving to a hidden pane ends the zoom, as it already did in the ordinary window. Before, the commands skipped hidden panes, or did nothing if no other pane was showing.

## [1.9.0] - 2026-12-23

### Added

- `rex-gui` draws Nerd Font icons in terminal panes, tab titles and pane titles without installing a font. Icons in your own fonts come first. Terminal icons fit inside their cell at cursor, selection, Find and background edges, and their underlines and strikethroughs stay on the cell.
- Hover over a pane's icon or title in `rex-gui` to see the full title, its folder, and the host label for a pane on another host. The card leaves out a folder or host label that the title already ends with.
- In `rex-gui`, drag a file or folder from Rex's file browser onto a shell in the same tab to type its quoted path there. Nothing is copied and Enter is not sent. This needs Rex API r55 or later, and both panes must run on the server's own machine.
- The first time you open `rex-gui`, a short opening plays before the walkthrough: the Rex Ox robot lights up in the dark, and his outline opens onto the first page. It takes 1.2 seconds, or up to 2 seconds longer while the page loads, and plays once. Any click or key ends it, and so does a message, an error or a question. It doesn't play if you have used `rex-gui` before, while a screen reader is connected, with **Animation style** set to **Off**, with animations turned off on the desktop, or if the desktop takes more than about 300 ms to say whether it allows them.
- Every step of the walkthrough in `rex-gui` works from the keyboard. Tab goes through its controls, and the arrow keys pick a color scheme, a toolbar layout, a theme or an agent. Before, Tab reached only the buttons under the first two steps.
- In `rex-gui`, **Move Tab to Session…** in the tab menu and **Command Palette** moves a tab and its running programs to a session you choose on the same host.
- In `rex-gui`, **Move Tab to Previous Session**, **Move Tab to Next Session** and **Move Tab to Session…** can move a session's only tab. With **Closing last tab** set to **Close session**, the empty session then closes unless the app finds other work in it or another client is attached to it. **Undo Close** can't bring that session back. A held shortcut moves only the tab it started with, and stops if the move isn't confirmed.
- In `rex-gui`, with **Toolbar layout** set to **Left** or **Right**, you can drag a tab from any expanded session on the current host into another session. A line shows where the tab will land. Dropping it on the session's name adds it to the end. You can drag a session's only tab, too. **Closing last tab** applies to the session it leaves. The window shows the moved tab once Rex confirms the move.

### Changed

- Both clients now offer Rex API revisions r20 to r69. They use r69 with Rex 1.1.0-preview.4, and stable Rex Server 1.0.1 still uses r31. At r69 in `rex-gui`, a file browser action bound to a single key in `init.lua` works only in the browser, and the key types normally in other panes. **Settings > Shortcuts** lists these keys. Key sequences and mode keys can still run from any pane.
- In `rex-gui`, a session with no tabs says "Nothing open in" and its name under a raised figure of the Rex Ox robot, and **New Tab** shows its shortcut.
- In the main `rex-gui` workspace, you can drag an eligible tiled pane by its title or its icon, including the focused pane. Hovering over either shows one pill around both. With **Toolbar layout** set to **Left** or **Right**, dragging the pill moves the pane and dragging empty header space moves the window.
- `rex-gui` shows a folder icon instead of the terminal icon for panes running Rex's file browser, and tab hover cards list them as **File Browser** instead of **Terminal**.
- In `rex-gui`, the walkthrough moves between steps instead of switching pages. The picture, the heading and **Continue** travel to their new places while the rest fades, in both directions, and the new step takes clicks and keys at once. The robot is the picture on every step, **Back** is a round arrow button beside **Continue**, and picking a theme scrolls it to the middle of the row. The appearance step no longer has **Choose Theme…**, since its row already holds every theme, and one of your themes that shares its name with another says **Custom**. The **Color scheme** and **Toolbar layout** choices, there and in **Settings > Interface**, are small drawings of a window. The last page uses the names in **Settings > Shortcuts**.
- **Open Onboarding Session** in `rex-gui` starts at the walkthrough's first page. Before, it returned to the step you had left.
- In `rex-gui`, **Close Session** on a session with no tabs asks in the dialog **Always ask** uses, whether you choose it in the command palette, in the session's menu or on the empty session's page. It warns that anything still running in the session will stop, and no longer asks you to discard held panes. For 0.3 seconds after it opens, Enter, Space and clicks do nothing, so a quick second press can't close the session. Escape cancels. A close that takes one item says "1 item" instead of "1 items".
- In `rex-gui`, links, chips, badges, check marks, error messages, tinted button labels, shell icons and update icons in the theme's accent or danger color are darkened or lightened where they would fall below 4.5:1 contrast with what is behind them, such as the **Reconnecting** chip and **What's new** in light mode. This applies to dark themes too. Pane header buttons and tabs dimmed because they are open in another window are unchanged. Fills, borders, focus rings, the cursor and program output keep the theme's own colors.
- In `rex-gui`, **Settings** calls the app Rex Ox instead of `rex-gui`, and the descriptions of **Label** and **Reopen the last session on launch** are shorter. The message about tab changes that cannot be saved and the comment in **Copy Shortcuts as Lua** also say Rex Ox. Commands, file paths and **Copy Version Info** still say `rex-gui`.
- In `rex-gui`, **Settings > Themes** shows **Following Ghostty** only when your Ghostty configuration supplies colors for that mode. Otherwise the theme under **Default** is selected until you choose one, and selecting it yourself saves that choice. A theme you chose that the strip does not list, such as a dark theme in Light Mode, has its own tile under **Current**. If you remove Ghostty's theme and colors while `rex-gui` is open, the modes that followed them change to Paper and Kiln after about two seconds. A Ghostty color that `rex-gui` cannot read keeps the last colors instead. If you change or remove the chosen theme's file, opening **Settings > Themes** updates its tile and every window together.
- In `rex-gui`, picking a theme for the mode in use, in the walkthrough or with **Change Light Theme** or **Change Dark Theme**, no longer shows a message naming it. A theme that cannot be saved still says why.

### Fixed

- In `rex-gui`, empty **Activity** messages and other faint popover text are easier to read.
- In `rex-gui`, **Diagnostics > Rex Server** keeps **Endpoint** on one line. Hover over a shortened value to read it in full.
- In `rex-gui`, the font sample in **Settings > Terminal** fits in a narrow window.
- In `rex-gui`, with **Toolbar layout** set to **Left** or **Right**, closing a tab under the pointer no longer shows the next tab's **Close Tab** tooltip until you move the pointer.
- In `rex-gui`, long notices in tab and pane windows wrap so **Dismiss** stays inside the window.
- In `rex-gui`, **Settings > Themes** stops showing **Following Ghostty** as soon as it detects that the Ghostty configuration is missing, even while the last colors are still in use.
- In `rex-gui`, AltGr text typed in a tab or pane window keeps repeating while it waits for Rex to confirm a pane move.
- In `rex-gui`, a forwarded shortcut refused while the main window is waiting for input to settle no longer sends repeats after the wait.
- In `rex-gui`, if you paste, click another pane and keep typing, a letter is no longer lost while the window refreshes to show the pane you clicked.
- In `rex-gui`, when you drop a pane into a new tab on a slow connection, keys you type while the window still shows the old tab no longer go to the moved pane. Typing now pauses from when Rex makes the tab until the window shows the pane there, and keys typed during the pause are discarded, as they are when you switch tabs. The pause ends if Rex refuses the drop, and after 30 seconds at the latest if Rex doesn't answer, though typing can still wait for the session to refresh. If Rex stops answering partway through, a key can still reach a pane the window doesn't show. The pause doesn't apply to tab and pane windows. While one is open, typing in the main window is paused for the whole drop, without the 30-second limit.
- In `rex-gui`, changing **Toolbar layout** puts the toolbar or sidebar and the pane area in their new places on the first frame. Visible tabs and the walkthrough page move with them. Terminal text follows **Smooth terminal resizing**, and **Toggle Sidebar** still animates.
- In `rex-gui`, clicking a pane header can only activate a button that was drawn there. Double-clicking a tiled pane title while **Find** is open closes **Find** and opens the rename field.
- `rex-gui` now starts when none of the fonts it knows by name, such as DejaVu Sans, Noto Sans or Ubuntu, is installed. Before, it crashed before a window opened, even with other fonts such as Liberation Sans installed. It now uses another installed font that can draw text. If there is none, it exits with a message that asks you to install one.
- In `rex-gui`, clicking the dimmed area around a `rex open` question such as **Open this link?** no longer reaches the pane behind it.
- In `rex-gui`, a click in the walkthrough selects its pane. Before, the keys you typed next could still go to a terminal beside it.
- In `rex-gui`, picking a **Toolbar layout** in **Settings > Interface** with the arrow keys scrolls to the choice if it is out of view.
- In `rex-gui`, typing while Rex confirms a move of the front tab shows a notice instead of sending keys to the tab left behind.
- In `rex-gui`, with **Toolbar layout** set to **Left** or **Right**, a tab dragged slowly onto another session's name in the sidebar now moves there. When `rex-gui` can tell as you drop the tab that the move isn't allowed, a notice says why and the move isn't requested.
- In `rex-gui`, cancelling the switch after moving the only tab no longer repeats an unanswered request to attach to the destination when the empty session closes.
- In `rex-gui`, with **Closing last tab** set to **Close session**, an empty session now stays open after its last program exits if another client is attached to it. Closing it could end a program that client could still bring back with **Undo Close**.
- In `rex-gui`, if you finish the walkthrough and the switch to your next session fails or you choose another place first, a later switch no longer closes the walkthrough's session, along with anything running there.
- In `rex-gui`, you can drag the shown session's only tab out of the sidebar to show it in its own window.
- In `rex-gui`, **Reconnecting** and **Connected** appear at the top center of the pane area when the toolbar can't show them, including in **Quick Terminal**. The terminal stays the same size.
- In `rex-gui`, with **Toolbar layout** set to **Left** or **Right**, reconnecting to Rex no longer keeps **Install updates automatically** from restarting the app.
- In `rex-gui`, relaunching during **Welcome** no longer flashes another session before the walkthrough opens.
- In `rex-gui`, the **Welcome** text stays in place while the icon loads.
- In `rex-gui`, finishing **Welcome** during a session switch closes its session only after you land in a session that still exists and Rex confirms there is no other work or client using the walkthrough session.
- In `rex-gui`, if a question is open when a switch to another host finishes, the keys you press no longer go to the new terminal behind it. A question about closing something on the old host then goes away by itself, and nothing is closed.
- In `rex-gui`, when a tab, pane or session can't be closed, the message says what wasn't closed in plain words instead of naming a Rex API method. If something changed after you confirmed, it names the command to choose again.
- In `rex-gui`, Powerline separators join prompt colors without gaps, even when you increase **Line height**. The app draws them itself, even if your font has them.
- In `rex-gui`, with **Fill with program colors** set to **Automatic**, the cursor in the file browser's rename field no longer stretches to the bottom of the pane. Colors in a full-screen program's top and bottom rows now fill the padding above and below only when they cover the whole row, and the sides still follow each row. **Always** fills from every row, as before.

## [1.8.0] - 2026-12-22

### Added

- When Rex reports that a pane runs on another server, both clients show that host's label beside the pane title, or **Another host** when the label is unavailable. In `rex-gui`, it appears in pane headers, accessible names, pane window titles, and toolbar and sidebar tab hover cards. Sidebar previews from a different Rex server show **Another host** until you switch to that server. In `rex-tui`, click the label to focus the pane. Local panes look the same. This needs Rex API r48 or later.

### Changed

- Both clients now offer Rex API revisions r20 to r57, up from r20 to r52. They use r57 with Rex 1.1.0-preview.1, 1.1.0-snapshot.3518 and 1.1.0-snapshot.3555, and r55 with Rex 1.0.2-snapshot.3468. Stable Rex Server 1.0.1 still uses r31. **Copy Version Info** shows "API r20–r57".
- In `rex-gui`, **Close Other Tabs** and **Close Other Panes** close without asking under **Standard undo** and **Longer undo**. **Ask if busy** and **Always ask** still ask. One **Undo Close** tries to reopen the whole group and reports how many Rex confirmed, even if a reply is lost. Focus returns to the tab or pane you started from when Rex can do so.
- In the main `rex-gui` window, with no tab or pane window open, keys you type during a group **Undo Close** wait and go to the pane you started from. If Rex cannot confirm a safe return, the keys are discarded.
- In `rex-gui`, the install and restart confirmations in **About Rex Ox** end with "Your sessions keep running." and no longer mention `rex-tui`.

### Fixed

- In `rex-gui`, **Focus Pane Left**, **Focus Pane Right**, **Focus Pane Up** and **Focus Pane Down** now move between tiled and floating panes in a tab window, the Quick Terminal, and the main window while a tab or pane window is open. In those places and in pane windows, **Focus Pane Down** in a single row moves to the pane beside the current one instead of doing nothing, and a move from a zoomed pane can reach a hidden tile. If the destination in a tab or pane window becomes unavailable first, the window asks you to select a pane. These moves follow the rule newer Rex servers use, so with Rex Server 1.0.1 some ties and wraps land on a different pane than in the main window on its own. `rex-tui` predicts moves with the same rule.
- In `rex-gui`, keys you type right after one of those moves wait until Rex confirms the new pane, then go there. Before, a tab or pane window dropped them. The wait also covers **Focus Next Pane** and **Focus Previous Pane** in the Quick Terminal, and in the main window while a tab or pane window is open. If Rex focuses a different pane or does not confirm the move within 6 seconds, or if you paste during the wait, the keys are discarded and a notice says so. You can then type in the pane shown, after any newer view from Rex appears. In a pane window, you may need to select a pane first.
- In `rex-tui`, keys you type right after **Focus pane left**, **Focus pane right**, **Focus pane up**, **Focus pane down**, **Next pane**, **Next window** or **Previous window** wait until Rex confirms the focused pane, then go there in order. Before, with Kitty keyboard reporting, they could reach a different pane on Rex Server 1.0.1. If Rex refuses the move or does not confirm it within 3 seconds, or the connection drops, the keys are discarded and the status line says so. A paste during the wait is not sent.
- When a client receives a close caused by the server's device policy, it stops reconnecting and says why. Once the listener is available again, use **Switch Host** or click the current host's sidebar row in `rex-gui`, or rerun the same command in `rex-tui`.
- In `rex-gui`, clicking the current host's sidebar row reconnects it after you disconnect it.
- In `rex-gui`, the reason for a final disconnect now appears above the panes with the toolbar set to **Hidden** or **Show on hover**, in the sidebar layouts, and in the Quick Terminal. If the reason is too long to fit, its tooltip shows the full text.
- On Wayland, **Toggle Visibility** reports immediately when it cannot submit a window activation request, instead of waiting two seconds. It still waits for focus after a successful request.
- In `rex-gui`, with **Toolbar layout** set to **Left** or **Right**, sidebar tab and session rows no longer leave an 8 px gap for a hidden scroll bar. The scroll bar shows over the end of the list without covering a row's close button or shortcut. In the **Left** layout, only the scroll thumb takes clicks and drags; elsewhere on the row's end, you select or drag the tab. The sidebar's **Activity** list lines up with the rows and gets the same scroll bar.
- In `rex-gui`, a tab's **Close Tab** tooltip disappears with the tab, even if the tab closes while the pointer rests on its close button or before the tooltip appears.

## [1.7.0] - 2026-12-19

### Added

- `rex-tui` shows the Rex Server version and negotiated API revision in **Local commands**, the Ctrl+] then `?` help overlay. It says when the server reports no version or does not answer the request.
- The one-line installer has a `--terminal-only` option that installs only `rex-tui` per user, with no desktop app, launcher or icons. Updates keep the install terminal-only.
- When no Rex server is listening on a local socket, `rex-tui` says to start one with `rex server start`, and the **Could not connect** card in `rex-gui` says the same.
- When a Rex server reports that a pane is unavailable, for example because the plugin that provides it stopped, both clients show "Pane unavailable" in it with the server's reason, and restore it in place when the server reports it back. Typing meant for that pane is discarded while it is unavailable. This needs Rex API r42 or later.
- **Settings > Server** lists paired devices, shows a device waiting to pair, and lets you remove a paired device after confirmation.
- **Pair Device with QR Code…** offers **Use a Pairing Link Instead**, shows a device's comparison code, and lets you approve or reject it. The link works through a tunnel operated by Superlogical.

### Changed

- With Rex API r47 or newer, both clients show a pane as a terminal when the server lists `terminal` among the interfaces it offers, whatever the pane's creator calls itself. A pane that offers only interfaces the clients cannot show gets a placeholder that names them. Older servers keep the flavor rule.
- Both clients now offer Rex API revisions r20 to r52, up from r20 to r41. They use r52 with Rex 1.0.2-snapshot.3468, r50 with 1.0.2-snapshot.3416 and r47 with 1.0.2-snapshot.3317. Stable Rex Server 1.0.1 still uses r31. **Copy Version Info** shows "API r20–r52".

### Fixed

- When two panes are equally near in the direction of **Focus Pane Left**, **Focus Pane Right**, **Focus Pane Up** or **Focus Pane Down** in a separate pane window, the Quick Terminal, or the main window while a pane window is open, `rex-gui` moves to the one focused most recently, as the server already does for the main window and `rex-tui`.
- In `rex-gui`, bar and underline cursors keep square ends, the character under a block cursor stays readable with **Improve text contrast** on when a program sets a cursor color close to the background, and a cursor in a selection of its own color gets a contrasting edge.
- When the server lists file copying or port forwarding but has stopped it, both clients say it isn't available right now instead of starting an action that fails. `rex-gui` also updates its shortcuts and the actions it offers when the server reloads its configuration.
- When two `rex-gui` processes show the same session on one desktop, a finished program sends one notification and plays one sound, and a terminal alert sends one notification, instead of one per process.

## [1.6.0] - 2026-12-18

### Added

- In the main window or a separate pane window, press the Menu key in a focused terminal to open the pane menu. Existing key bindings take priority.
- Use `sh install.sh --update --package` to update only the installed Debian or RPM package. A separate tarball install keeps its current and previous versions.
- If a session still fails to refresh after automatic retries, choose **Retry** in `rex-gui` or reopen the current session in `rex-tui`. After **Retry**, you can type in the refreshed terminal without clicking it first.
- In **Filter Tabs**, Shift+Delete closes the selected tab, or asks first, as **Closing work** says. Screen readers can find each sidebar tab's close button, named after the tab, without the pointer over the row.

### Changed

- A tab's close button now closes the tab on the first click. **Undo Close** restores it. **Existing safeguards** in **Closing work** is now **Standard undo**; **Ask if busy** and **Always ask** still ask.
- In `rex-gui`, a click on a tab's × selects the tab until 150 ms after the × starts to appear under the pointer, and the second click of a double-click also goes to the tab. A click aimed at the end of a tab's title no longer starts a close when the × comes out under it. Enter on a focused × and screen reader clicks still act at once.
- With **Toolbar layout** set to **Left** or **Right**, a sidebar tab's title runs to the end of its row. The close button appears over the end of the title while the pointer is over the row, so the title no longer stops short at rest.

### Fixed

- In `rex-gui`, a queued paste stays with the pane you clicked even if another client changes focus. If `rex-gui` can’t confirm the destination, it cancels the paste.
- Screen readers can follow the selected program in **Activity** above or below the panes while you type in the filter.
- The pane menu exposes its highlighted item to screen readers.
- **About Rex Ox** can check for updates and offer **Use previous version** after a reboot changes the filesystem device number for a verified tarball pair.
- Switching hosts repeatedly in `rex-gui` no longer leaves memory from each earlier workspace in use.
- On one-line tarball installs, background downloads and **Install update** in **About Rex Ox** work when your home directory is a symlink.
- If you disconnect a host while `rex-gui` is switching to it, the current workspace stays open.
- In `rex-tui`, **Name session** and **Name window** reject a rename if you switched sessions or reconnected while editing the name.
- On X11, `rex-gui` can show a program’s reply sooner as you type. Enter also clears the selection even if the program prints nothing.
- **Find…** keeps the query, match count and buttons visible in narrow split panes.
- When you resize a terminal, **Find…** keeps the same match selected if it survives the resize.
- If Rex refuses a pane switch or leaves it unanswered, `rex-gui` discards keys waiting for that switch, including Enter after a paste.
- In `rex-tui`, delayed paste markers keep multiline text behind the paste prompt, and split UTF-8 characters reach the pane intact.
- If you switch sessions or hosts during a paste, `rex-tui` discards the whole paste.
- In `rex-gui`, **Snappy** tab switches skip extra redraws after the slide and fade finish on tabs without floating panes.
- Ctrl+F3 and Shift+F3 reach programs in `rex-tui` when the host uses legacy key sequences.
- In `rex-gui`, notices and copy confirmations stay still and selections no longer flash when animations are off or the desktop requests **Reduced Motion**.
- When another client changes focus, both clients keep typing on the visible pane or pause input until the new pane appears. `rex-gui` keeps input paused through the new pane’s first frame. Both clients retry failed session view reads and discard keys and pastes entered during the pause.
- For a Debian or RPM package, **Copy update command** and **About Rex Ox** now target the package even when you also have a tarball install.
- In **Settings > Terminal**, the font controls wrap in narrow windows so both **Line height** buttons and the percentage stay visible.
- While Tailscale is starting, `rex-gui` no longer sends a failure notification or labels an `error` from the server as "Tailscale error:" in **Settings > Server**.

## [1.5.0] - 2026-12-15

### Added

- In **Settings > Interface**, turn on **Cycle sessions across visible hosts** to follow the sidebar with **Next Session** and **Previous Session**.
- **Settings > Shortcuts** shows the active host, shortcut sources, sequences and mode bindings.
- In `rex-gui`, Ctrl+Click a location such as `src/worker.rs:42:7` to copy it or reveal the file in the pane’s host browser.
- In `rex-gui`, screen readers can announce file transfer results and the outcome of session switches on the same host. Announcements omit private error details. **Dismiss Notice** can also close a finished file transfer card.
- In **Go to Anything…**, press Ctrl+Enter on a tab to pin or unpin it. Pinned tabs appear first when the search field is empty.
- In **Settings > Terminal > Advanced font settings**, choose **Bold weight** to adjust bold and bold italic text independently of the regular face. **Automatic** keeps the existing appearance.
- In **Settings > Interface > Customize tabs**, turn on **Show tab numbers** to see each tab’s position in the current session, even while filtering the sidebar.
- On x86-64 Arch Linux, build a local `rex-ox-bin` package to manage both clients with pacman.
- The installer page shows how to open a session on the desktop, switch hosts and return to the same work in `rex-tui`.
- In **Settings > Interface > Closing tabs**, **Ask if busy** checks the foreground program before closing a pane or tab. It can miss background jobs and shell built-ins.
- Slow tab switches show the destination and pause terminal input. Use **Cancel** or Escape while the switch is still queued.
- One-line tarball installs have **Install updates automatically** in **Settings > General > App Version**, off by default. Turn it on to install verified updates and reopen workspaces after all windows stay hidden for ten seconds.
- Use `rex-gui --hold -e COMMAND` or `xdg-terminal-exec --hold COMMAND` to keep the output available for copying after the command exits.
- Use `rex-gui --app-id=ID` to match a new terminal window by its Wayland app ID or X11 window class. `xdg-terminal-exec` accepts the same option.
- Choose **Relaunch when Idle** to accept one tarball update. Like **Install updates automatically**, it waits for the **Undo Close** period to end and all windows to stay hidden for ten seconds. You can cancel in **About Rex Ox**.
- On a one-line tarball install, choose **Install Update and Relaunch** in the **Command Palette**. If the new desktop app fails before its windows are ready, Rex Ox can restore both previous clients offline and then tries to reopen your workspaces once.
- **Settings > Interface > Closing tabs** offers **Always ask** before closing work and **Longer undo** for unprompted closes on servers that support it.
- In `rex-gui`, right-click a pane and choose **Copy Block ID** to copy its ID even when another pane has focus.
- In a left or right sidebar, **Activity** opens below the session tree. Scroll the lists separately, expand **Activity** to fill the sidebar, or choose a program with Up, Down and Enter.
- **Download new updates when available** in **Settings > General > App Version** prepares stable updates in the background. It is on by default for new stable one-line tarball installs. Choose **Install update** in **About Rex Ox** to switch versions.
- When opening another session takes more than a moment, `rex-gui` shows its name and a **Cancel** button. Press Escape or choose **Cancel** to keep the current session.
- The sidebar and **Change Session…** show the focused pane’s local folder and Git branch when available.
- `rex-gui` and `rex-tui` ask before pasting line breaks or control characters other than tabs when the program hasn't turned on bracketed paste.
- A **Settings** button with a gear icon, at the end of the toolbar or of the sidebar's bottom row, opens **Settings**.
- **Focus Toolbar Tabs** moves keyboard focus from the terminal to the selected toolbar tab. Copy confirmations expose a dismiss button to screen readers.
- Choose the Quick Terminal's **Host** and whether it hides when it loses focus in **Settings > Interface**. If that host is offline, paused or disconnected, or doesn't answer a short check, Quick Terminal opens on **This Computer**. If the saved choice is no longer valid, it opens there and asks you to choose **Host** again.
- **Toggle Quick Terminal** opens a floating window on the listed `quick-terminal` session. Its programs and split panes survive closing the window.
- **Settings > Remote Hosts** marks saved and synced `http://` and `ws://` addresses as **Not encrypted**. Loopback addresses, `localhost`, `*.localhost`, `*.ts.net` and Tailscale ranges (except 4via6) are exempt. On the first workspace attachment to a marked address or a bare host's plain HTTP fallback, `rex-gui` schedules a notice. After delivery, a successful settings save normally prevents another notice for the same canonical address across launches.

### Changed

- On Wayland, `rex-gui` waits 16 ms before hiding the pointer when you start typing in an idle window under it. This can show the first reply sooner on GNOME.
- To force headless mode in `rex-gui`, set `GPUI_HEADLESS` instead of `ZED_HEADLESS`.
- The Nix recipe packages Rex Ox 1.4.0.
- The sidebar redraws faster after you scroll down a long list of tabs.
- Tabs and **Activity** show a pause symbol for programs waiting for input and an exclamation mark for failures. Finished and unread tabs keep their dot.
- On one-line tarball installs, **Install update** in **About Rex Ox** installs only the version you chose. It checks SHA-256 only, even if Cosign is installed. You can reuse a saved download offline. After an interruption, About shows the selected version or says it cannot confirm that version.
- When all tabs and panes share one window, ordinary output in hidden tabs no longer redraws the selected tab. Terminal title changes still update the tab bar.
- The sidebar spends less time preparing tab icons and status marks when several sessions are open.
- The tab bar redraws faster in sessions with many tabs.
- `rex-gui` shows shortcut keys in separate keycaps without plus signs between them. A wider gap separates steps in a sequence. Enter uses a return arrow.
- The **Command Palette** shows command icons and shortcut labels in a wider card. The palette, session switcher, tab menu and activity panel open and close sooner and follow your animation preference.
- `rex-gui` loads a saved theme faster when you have many theme files.
- Both clients split large pastes into server requests faster.
- **Restart Rex Ox** warns that restarting clears **Undo Close** history. It tries to reopen each workspace on its original host and session when both versions support workspace restore, even with **Reopen the last session on launch** off.
- **About Rex Ox** asks you to close other desktop processes using the same one-line install before you restart. You can leave `rex-tui` running.
- The tarball installer starts fewer shell processes when it checks directory permissions.
- Rex Ox copies using the same profile can share update checks. A saved request postpones the next automatic check by at least four hours with background downloads on, or a day with them off. A GitHub rate limit can extend that wait. **Check for updates** in **About Rex Ox** honors saved retry deadlines when Rex Ox can lock and read the profile. In that case, it can also reuse a successful answer less than five minutes old unless a later saved request failed. Reusing an answer does not restart the five-minute offer.
- Terminal programs redraw sooner after you resize a window in Rex Ox. During a drag, Rex Ox groups further size changes until you pause.
- `rex-gui` opens the first window faster on Linux by looking for Vulkan adapters while it loads fonts. On X11, it also skips building graphics pipelines for an unused opaque background.
- `rex-gui` wakes less often while a terminal is idle. It watches the attention state file instead of checking it every second, and it stops cursor-blink timers while you type, while the cursor is hidden and while the window is in the background.

### Fixed

- **Close Other Tabs** and **Close Other Panes** keep their confirmed targets when the layout changes before the close.
- The **Activity** popover keeps the selected row in view when you use the arrow keys or make the window shorter. If you scroll away from the selection, resizing preserves your position.
- Narrow pane headers show the title in place of the icon when there is too little room for both. Shortened titles keep combined characters together.
- The tab bar keeps the selected or keyboard-focused tab in view when you narrow the window. If you scrolled away from that tab, narrowing the window preserves your scroll position.
- **About Rex Ox** can confirm a rollback after you update in the app and then in a terminal. If a newer check stops an update, About discards the matching download and asks you to check again.
- While a session switch waits for a reply on a live connection, `rex-gui` warns you if you type or paste into the old terminal. It discards that input. Wait for the session to open before trying again.
- **What's new** in **About Rex Ox** and **Settings** opens the changelog at the running version.
- Ctrl+Home and Ctrl+End select the first and last results in the **Command Palette** while the search field has focus. Home and End still move the caret.
- `rex-tui` escapes `&`, `<` and `>` in the summary and body of terminal notifications (OSC 9 and OSC 777) before calling `notify-send`. On direct D-Bus delivery, `rex-gui` escapes both fields when the notification daemon advertises `body-markup` or its capabilities are unknown. `rex-tui` drops further notifications from the same pane for two seconds after accepting one.
- `rex-gui` ignores Unix socket addresses in host lists and save replies received over TCP or SSH. It reserves **This Computer** on every synced list. **Settings** rejects that name for shared hosts. When you change a host's address, the GUI keeps unrelated addresses and removes duplicates of the new one.
- **Remote Control** and actions from a server's scripts can no longer change **SSH Agent** or **SSH Agent Socket**. A server's key binding can set a value only when **Settings > Shortcuts** binds the same key and value. Change both settings in **Settings > Remote Hosts**, the **Command Palette** or **Settings > Shortcuts**.
- A bracketed paste can no longer end early. Pasted text that hid one end marker inside another could close the paste and run the rest as typed commands. The fix covers `rex-gui` and `rex-tui`.
- A server can no longer exhaust memory in `rex-gui` or `rex-tui` by sizing one terminal to tens of thousands of columns or rows. Each pane's copy of a terminal now takes at most 4096 columns, 4096 rows and 2,097,152 cells. Rex Ox ignores a larger resize from the server, and a snapshot of a larger terminal shows an error in its pane.
- When `XDG_RUNTIME_DIR` is unset, `ssh://` hosts no longer keep their sockets in a folder under `/tmp` that another user on the computer could create first. Rex Ox uses `/run/user/UID` or `~/.local/state/rex-ox/ssh` instead. It refuses a socket folder that is a link, belongs to another user or is open to other users. Without `XDG_RUNTIME_DIR`, `rex-gui` now also asks for SSH passwords and passphrases in the window.

## [1.4.0] - 2026-12-12

### Added

- Rex Ox follows the desktop’s **High Contrast** preference in its interface without changing terminal colors.
- `rex-gui --version` and `rex-tui --version` end with the libghostty-vt version the client is built with, as in `rex-gui 1.4.0 (a488720) libghostty-vt 1.1.0`, and **About Rex Ox** shows it under the client version.
- Run `install.sh --uninstall` offline to remove a one-line tarball install and its saved rollback release. It keeps settings and state stored outside the release store.
- `init.lua` can bind **Show Key Hints** (`client.key_hints.show`) inside a key sequence, such as `rex.bind("ctrl+b>shift+/", "client.key_hints.show")`, to list the keys that can come next. **Highlight Next List Row** and **Highlight Previous List Row** (`client.list.next`, `client.list.previous`) move the highlight in the **Command Palette**, its lists and pickers, **Change Session…** and the **Activity** popover's filter. **Vim motions in list search fields** in **Settings > Interface > Keyboard and trackpad** makes Ctrl+J and Ctrl+K do the same; it is off by default.
- **Move Tab to Previous Session** and **Move Tab to Next Session** move the tab in front, with its running programs, to the neighboring session in the sidebar and show it there. They are palette rows and bindable actions under the Mac's names, `client.tab.move_to_previous_session` and `client.tab.move_to_next_session`, and need Rex API r22.
- **Settings > Terminal > New Sessions > Default folder** sets the starting folder for the first terminal in a session you create on This Computer. If the folder is unavailable, the session opens in the server's default folder and shows a notice.
- The [accessibility guide](docs/desktop-app.md#accessibility) explains screen reader support, keyboard controls, and reduced motion.
- **Change Theme** and **Settings > Themes** offer 28 bundled themes beside Kiln and Paper, so a desktop without Ghostty has a choice: Catppuccin, GitHub (including two high-contrast themes), Gruvbox, Nord, Rose Pine, TokyoNight, One Half, Everforest, Kanagawa, Tomorrow and Selenized, in light and dark versions. They use Ghostty's names and colors. A theme file of the same name in a Ghostty theme folder, such as `/usr/share/ghostty/themes`, or in `rex-gui/themes` still takes precedence, so a theme chosen from an installed Ghostty keeps its colors.
- `rex-gui -e COMMAND [ARGUMENT...]` opens a new window whose first terminal runs the command on This Computer, `--dir=FOLDER` starts that terminal in a folder, and `--title=TITLE` names the session. The desktop entry declares these options, so `xdg-terminal-exec` and desktops that follow it can use Rex Ox as the default terminal. A window opened this way closes when its session closes. With **Closing last tab** set to **Close session**, it can also close when its program's exit leaves the host's only session empty, and that session stays on the server.
- `init.lua` and **Remote Control** can scroll the focused pane by any number of rows with `client.scroll.lines` and by part of a page with `client.scroll.pages`, under the Mac's names and arguments, such as `rex.bind("ctrl+shift+k", "client.scroll.lines", { count = -1 })`. A held key repeats them.
- Release candidates are now published as GitHub prereleases. Testers can install one as a per-user tarball with `install.sh --tarball --version vX.Y.Z-rc.N`. Without `--version`, the installer still selects the latest stable release, including when **About Rex Ox** runs it.
- A sign-in link that `rex open` sends from a remote host with Rex 1.0.2-snapshot.3126 or newer now completes in the browser when the program that receives the redirect already listens in the same terminal. `rex-gui` always asks, then listens on the redirect's port on this computer, forwards it to the program on the host and opens the link unchanged. The forward is listed in **Forward Port…** and closes shortly after the browser's callback, or after 10 minutes. A port in use here shows an error and opens nothing. `rex open` also no longer fails with `unknown properties "forward.address", "forward.pid"` in that case.
- **Start Server** in **Settings > Server** starts a stopped Rex server on an `ssh://` host whose address names no socket, after a check reports **No server** and you confirm. One SSH command first checks the host: a Linux host, nothing at the default socket and no server still listening there, a private runtime folder, logind not ending a login's processes when it closes, a trusted `rex` launcher, and a Linux build qualified for Start. **Start Server** stays unavailable if the host can't read its socket table. It works after a reboot, when the socket folder is gone. On hosts with `flock`, a lock on that folder keeps two starts apart. A window that couldn't reach the server now says so and points to **Settings > Server**.
- **Bold text uses bright colors** in **Settings > Terminal > Colors** draws bold text in the eight standard ANSI colors in their bright versions, as many programs expect. Choose **Always**, or **For light themes** or **For dark themes**. It is **Off** by default, and the `client.setting.terminal.colors.bold_bright` action changes it.
- With **Toolbar layout** set to **Left** or **Right**, you can drag a pane by the handle in its header onto a tab's row in the sidebar to move the pane into that tab. The row is outlined while the pane is over it, and after a moment the window shows that tab, as over a tab in the tab strip. The row's close button is not a drop target.

### Changed

- Typing in **Filter or create…** in **Change Session…** keeps only the sessions whose names contain the text, ignoring case. Host names alone no longer match or add rows. Matching sessions stay in order, and Enter opens the first one you can open. Escape clears the field before it closes the picker or returns to the **Command Palette**. Create a session on another configured host with `name on Host` or `Host: name`. Matching sessions stay listed even if the host is loading, offline, paused or not connected. In that case, the list shows the host's status instead of a create row. If several hosts match, the list names them. If the host already has the session name, the list says so.
- When a pane's program exits and the pane stays open, the note at its top right is now a filled capsule in the interface font with an icon. It reads **Exited** with a check, or **Exited 3** with an X in the theme's danger color. It reads **Terminated** when the server reported, while the window was open, that a signal ended the program. The capsule sits below a pane header that slides in on hover, and clicking it focuses the pane. The note for a terminal error in the same place uses the same capsule.
- Set **Content opacity** and **Surface opacity** independently for inactive panes in **Settings > Interface > Customize panes > Inactive Panes**. Existing fade settings migrate with their appearance, and the Mac opacity and trackpad gesture action names work on Linux.
- Both clients now offer Rex API revisions r20 to r41, up from r20 to r39. With Rex 1.0.2-preview.3 and 1.0.2-snapshot.3133 they use r41, and with 1.0.2-snapshot.3126 they use r40. Stable Rex Server 1.0.1 still uses r31. **Copy Version Info** shows "API r20–r41".
- `scripts/install-local.sh --status` and `python3 scripts/release_ownership.py` are removed. **About Rex Ox** shows how the running copy was installed. When a file the source installer does not own blocks the install, the installer names the file instead of printing package update advice or commands to move files aside.
- **About Rex Ox** follows the Mac app's About window: the version and Rex Server version under the icon, a **What's new** link, and one update card with a short title, the next step as a button at its right, and the reason under **Restart Rex Ox** when it is unavailable. The window takes its content's height. The commit and API revisions are no longer shown; **Copy Version Info** and **Copy Debug Info** still include them. The **Project changelog** link in About and **Settings** is now **What's new**.
- The Nix recipe packages Rex Ox 1.3.1.
- `rex-gui` and `rex-tui` build on libghostty-vt 1.1.0. With shell integration that redraws the prompt (OSC 133 `redraw=last`, as in bash), narrowing a pane no longer leaves a stale copy of the command line in `rex-gui`. When a running command clears the screen, the client no longer adds the erased screen to scrollback. A program that tracks mouse motion (modes 1002 and 1003) gets one motion report per cell, as in xterm, including right after a button press.

### Fixed

- Palette row titles no longer overlap their details, including **Stop Forwarding** in **Forward Port…**. The detail shortens first, and titles that still don't fit end in an ellipsis.
- Rex Ox follows the desktop's **Reduced Motion** preference and GNOME's separate animations switch without restarting.

## [1.3.1] - 2026-12-10

### Changed

- The update notice and **About Rex Ox** no longer offer **Copy update command** to exact-tag tarball installs. The installer moves only `v1.1.0` and `v1.2.0` exact-tag installs to the one-line layout, so for a later one Rex Ox now says to update it the same way you installed it.

### Fixed

- With a Cosign older than 2.4.2 on `PATH`, the installer and **About Rex Ox** say that Cosign is too old and ask for 3.1.6 or newer. They used to report that the release manifest signature did not verify, which read like a tampered download.
- `rex open` with a sign-in link opens the link in `rex-gui` with Rex 1.0.2-snapshot.3126 and newer. Those servers' `rex open` adds a `forward` argument that `rex-gui` did not declare, so the command failed. On a remote host the link opens as with older servers, without forwarding the redirect back.

## [1.3.0] - 2026-12-10

### Added

- **About Rex Ox** can update a tarball install made with the one-line installer. **Check for updates** reads the latest release from GitHub. **Install update** runs `install.sh --update` for that install with the copy of `install.sh` built into Rex Ox, and **Use previous version** runs `install.sh --rollback` offline. The installer checks the release's SHA-256, and checks its signature when `cosign` is installed. About says when the signature wasn't checked. While the installer runs, About shows the version it is downloading and installing. A failed install shows the installer's reason and offers **Copy update command**.
- An update from **About Rex Ox** keeps running when you close the window while another Rex Ox window is open, and reopening About shows its progress. If About is the only window, closing it quits Rex Ox and the install keeps running. The update notice offers **Install update…** on installs About can update.
- If the updated `rex-gui` doesn't open after **Restart Rex Ox**, the **Rex Ox update** window offers **Use previous version**. It runs the installer's `--rollback` offline and opens the earlier version. **Copy rollback command** stays in the window in case the switch is refused.
- **Start Server** in **Settings > Server** starts a stopped Rex server for This Computer after you confirm. It is offered only at the default socket after **Refresh** reports **No listener**, and only with a Rex build qualified for it (1.0.1, 1.0.2-preview.2 or 1.0.2-snapshot.3099). It never replaces anything already at the socket path.

### Changed

- Releases no longer include `install-release.sh`. Run `install.sh --update` with your existing bin and data roots to move a `v1.1.0` or `v1.2.0` exact-tag tarball install to the one-line installer. There is no previous version to roll back to until the next update. To verify a download before installing, use Cosign and `jq` as described in [Verify a Sigstore release offline](https://github.com/zzwong/rex-ox/blob/v1.3.0/docs/releasing.md#verify-a-sigstore-release-offline).
- `rex-gui` and `rex-tui` offer Rex API revisions r20 to r39, up from r20 to r31. They use r39 with Rex 1.0.2-snapshot.3099 and r37 with 1.0.2-preview.2, and still use r31 with stable 1.0.1. **Undo Close** keeps working on these servers: from r33 the clients ask Rex to hold a closed pane, tab or session for 60 seconds in the form those revisions expect.
- Scroll bars in `rex-gui` stay hidden until you scroll, then fade out about a second after scrolling stops. Move the pointer to a list's edge to show its scroll bar and drag it. With **Animation style** set to **Off**, scroll bars disappear without fading.
- The window's **Minimize**, **Maximize** and **Close** buttons now line up with the pane header buttons: the same size, the same distance from the window edge, and the same row when they sit beside a pane header. Hovering the window's **Close** shows the same red wash as a pane's **Close**.
- Hovering a tab's close button, in the toolbar or the sidebar, now turns it red like a pane's **Close** button. The **Close?** confirmation is unchanged.
- **About Rex Ox** explains how to update your copy and what to do when an install stops or Rex Ox can't check for updates.
- The Nix recipe downloads a hash-pinned release tarball without requiring Cosign or a signature file.
- `rex-gui` uses GPUI 0.3.16. Building from source needs Rust 1.100.1, which `rustup` installs from `rust-toolchain.toml`.
- The automatic update check keeps its lock in `/run/user/<uid>` instead of `/var/tmp`, where another local user could create it first and block your checks.

### Fixed

- You can move **About Rex Ox** by dragging its top strip on desktops where Rex Ox draws its own window frame, such as GNOME on Wayland.
- After **Close Session** and **Undo Close**, tabs and panes you didn't rename show the running program and folder again, such as "sh ~", instead of "Tab 2" and "Terminal".
- Program icons in tabs, the sidebar, pane headers and **Go to Anything** look the same size. Marks with open shapes or wide wordmarks, such as Antigravity, Go and Nuxt, no longer look smaller than their neighbors, and solid square marks no longer look larger. A program's icon also keeps its size when its color artwork loads and when **Use color for tab icons** is off.
- `rex-gui` no longer crashes when the Rex server reports a malformed activity or server start time, such as one with a non-ASCII character in its time zone offset. It ignores that time instead.
- Running the one-line installer again over a tarball install now works like `install.sh --update`. It keeps the current release for `--rollback` and refuses an older release, instead of installing the requested release and deleting the saved previous one.

## [1.2.0] - 2026-12-09

### Added

- Rex Ox recognizes 126 more terminal programs. Program icons use wide, rounded tiles in tabs, the sidebar, pane headers, and **Go to Anything**. **Use color for tab icons** gives each program its own gradient and switches to a neutral tile when color is off.
- Tabs and panes show distinct shell icons for common commands such as `man`, `top`, and `wget`.
- Hover over a sidebar tab to see live program status and nested tasks by pane in a status popover. Panes without status reports still show the program and working directory.
- Rex Ox shows a notice when a newer release is available, with **What's new** and, for copies from the one-line installer or the Debian or RPM package, **Copy update command**. To stop these checks, turn off **Check for updates automatically** in **Settings > General > App Version**.
- Install or upgrade both clients with the one-line installer in the README.
- Run `install.sh --update` to upgrade an existing install. For tarballs, it keeps the previous release so you can switch back offline with `install.sh --rollback`.
- The one-line installer uses native packages on AArch64 Ubuntu, Debian, and Fedora. Fedora Atomic and older AArch64 releases without a native package still use a per-user tarball.
- Choose **Keep session** under **Closing last tab** in **Settings > Interface > Closing tabs** to leave a session open when you close its last tab or its program exits. **Close session** remains the default.

### Fixed

- Toolbar tab cards and the **Activity** card no longer open offset from their tab or row in unmaximized windows.
- The exact-tag installer can install a fresh tarball on Fedora beside an empty dpkg database. It refuses to install if a system package owns `rex-gui` or `rex-tui`.

## [1.1.0] - 2026-12-08

### Added

- `rex-gui` shows marks for PHP, Ruby, Deno, Perl, Python, and Elixir's interactive shell when it cannot identify the program they run. It also shows marks for lazygit, K9s, fzf, Yazi, Zellij, Vim, and GNU Emacs.
- `rex-gui` shows marks for 60 more terminal programs in tabs, the sidebar, and pane headers.
- `rex-gui` shows the herdr mark in tabs, the sidebar, and pane headers when it recognises herdr running in a pane.
- Build both clients offline with the local x86-64 Nix recipe from a release tarball, its signed manifest and Sigstore bundle, and the pinned Cosign binary. The recipe verifies a private copy of the tarball inside the Nix sandbox using `scripts/install-release.sh --verify-only` from the exact release tag. The installer accepts `--snapshot-dir DIR` for sandboxes without `/var/tmp`. The recipe keeps separate arguments for older OpenSSH inputs. Signed-input qualification on NixOS waits for the first signed release.
- Maintainers can approve an unpublished Linux release draft when draft creation is enabled, after the workflow verifies all 14 attachments. Rehearsals show the proposed notes and attachments without creating a release. The signing job also creates GitHub build provenance attestations for the four packages. For published binaries, GitHub's immutable release attestation adds an asset check without replacing the signed manifests. Release notes remain editable.
- Verify a downloaded amd64 `.deb` offline against its own Sigstore-signed manifest before installing it.
- Maintainers can approve keyless Sigstore signatures for the three Linux release manifests. Approval does not publish a release.
- Download `scripts/install-release.sh` (unsigned) over HTTPS from the exact release tag in the GitHub repository. It replaces the checksum installer. It verifies a Sigstore-signed manifest before a fresh tarball install and verifies downloaded tarballs, RPMs, and `.deb` packages offline with `--verify-only`. Starting on 2027-06-01 (00:00 UTC), it stops new installs and package verification. Keep the script from the tag you installed to check status or recover a prepared first install offline.

### Changed

- `rex-gui` and `rex-tui` now select Rex API r31 with stable Rex Server 1.0.1. `REX_OX_API_REVISION` can still lower the offered revision.
- `rex-gui` and `rex-tui` offer hybrid post-quantum key exchange (`X25519MLKEM768`) first over TLS. The server or TLS proxy chooses the group, so a connection uses hybrid key exchange only when that peer selects it. Both clients still connect to peers that support only classical key exchange.
- The desktop app now uses **Rex Ox** in your launcher, window titles, and notifications, and renames **About Rex**, **Rex Diagnostics**, and **Quit Rex** to **About Rex Ox**, **Rex Ox Diagnostics**, and **Quit Rex Ox**.

### Fixed

- **About Rex Ox**, the detail pane and target picker in **Rex Ox Diagnostics**, the workspace sidebar, **Activity**, and onboarding show draggable scrollbars when content does not fit. The light and dark theme strips in onboarding scroll horizontally.
- **Rex API** in **Rex Ox Diagnostics** refuses Program Resume details lookups, including wrapped actions, and hides them from completions. Both clients also refuse these lookups when a key binding, palette row or other generic request sends them, and show a refusal instead. **Show Program Resume** and **Inspect Program Resume** discard environment data before a reply reaches the view.
- **Settings** shows draggable scrollbars where content does not fit, including in the page and sidebar.
- The sidebars in **Settings** and **Rex Ox Diagnostics** follow the rounded window corners when Rex Ox draws the window frame. The dim background behind **Settings** dialogs stays inside all four rounded corners.
- The local Nix recipe now builds with the Nix sandbox enabled. Signature verification now writes its temporary signature copy in the sandbox build directory instead of `/var/tmp`.

## [1.0.0] - 2026-12-07

### Added

- On Linux, the terminal shows color emoji with Fedora's COLRv1 Noto Color Emoji font and keeps them visible across display scales.
- Select **Following Ghostty** in **Settings > Themes** to return either the light or dark theme to live Ghostty colors.
- Enroll a compatible v1 test tarball in place from the trusted installer with `--enroll-installed vX.Y.Z`. The installer verifies the exact release and preserves its bytes. The installed GUI can check for and install a verified update. Newer status helpers and installers recognize earlier reviewed offline recovery scripts.
- Install a verified update from **About Rex** on enrolled test tarballs. Choose **Restart Rex**, then **Restart now**, without stopping your sessions or a running `rex-tui`. Restart waits for transfers to finish. If another installer switches versions after you quit, Rex opens the selected version. If an earlier version cannot restart automatically, close Rex and reopen it from your launcher. Try both clients before keeping the version.
- Open **About Rex** from **Settings > General > App Version > Updates**. Enrolled test tarballs can check for a signed Linux release without downloading or installing it. Use Enter on **Cancel check** or press Escape to close the window while a check runs. Only one Rex process can check the same install at a time, even when launched from different environments. If the selected release changes during a check, **About Rex** discards the old result. If **About Rex** cannot show a verified result within two seconds of the final local check, it asks you to check again.
- See how to update the copy you opened in **About Rex**, including offline recovery guidance. If the previous release is missing or changed, **About Rex** does not offer rollback. Opening **About Rex** does not check for a new release.
- Bind a discovery policy to a fresh test tarball install and reject signed releases at or below its replay floor, even after rollback.
- Rehearse offline recovery of a fresh, exact-tag Linux tarball install with test-only Sigstore enrollment.
- Rehearse offline verification of signed Linux release manifests before the installer unpacks or runs either client. Production signing is not enabled.
- Rehearse checking a newer signed Linux release without downloading its package or changing the install. Production update checks remain disabled.
- Check how a running `rex-gui` was installed with `scripts/release_install_status.py`, without relying on `PATH` or changing any install files.
- Drag a floating pane’s header outside the main window to show the pane in its own window without moving its card.
- Drag a tab chip or sidebar row outside the window and release to show that tab in its own window without moving it to another session.
- Open several floating cards in their own windows. Split cards can open from the menu, palette, or a header drag, and keep their pane controls. Resizing a divider in a dragged-out card resumes terminal sizing there.
- Click a localhost link in a remote terminal to forward the port and open it on this computer.
- Drop up to 16 files onto a local or remote terminal pane to insert their paths without pressing Enter. Drops that include a folder still ask before copying to a remote pane's folder.
- Show a tab in its own window from the tab menu or palette, and restore it without moving the tab or closing its programs.
- Use Show Pane in Its Own Window from the pane menu or palette to show a floating terminal in a separate desktop window. Use Restore to This Window or close the window to return the pane without stopping its program.
- Use Float Tab from the tab menu or palette to move a tab into a floating card without restarting its programs. A split tab keeps its panes and layout together. If the move stops partway, the app reports how many panes moved.
- New windows, splits, and floats in rex-tui start in the focused shell's working directory when Rex can report it.
- Rex shows desktop notifications in Flatpak without extra permissions. Click an alert to go to its pane while Rex is running.
- Find third-party source licences and credits in the checkout and source archive.
- Relaunch Rex to raise the last focused workspace on the same desktop and profile without attaching a second client.
- Show the Rex icon for workspace, Settings, About, and Diagnostics windows in X11 task switchers.
- Find announces the current match or no matches to screen readers and exposes Find Previous, Find Next, and Done.
- Clear the Change Session or Settings search in one click and keep typing in the same field.
- With a screen reader, hear which files are checked, where they will go, what can be replaced, and which transfer choice Enter will pick.
- In Settings, press Tab to reach the page list, use the arrow keys and Enter to open a page or narrow search results, and use Back and Forward from the keyboard.
- Screen readers announce the highlighted session and its host in Change Session without leaving the filter field.
- The source installer prints the commands to move an unrecognized older install aside.
- Review and forward loopback URLs from `rex open` in rex-tui, then copy the local URL from the forwards list.
- Show the source commit in both clients' version output when built from a Git source archive.
- Choosing a Settings search result highlights its row and moves keyboard focus to the control without changing its value.
- Tab and Shift+Tab scroll the focused Settings detail control into view.
- Review and save files from `rex open` to the machine running rex-tui.
- Create and stop loopback port forwards from the rex-tui listener picker, which shows the actual local endpoint.
- Configure rex-tui's local prefix and shortcuts, and filter and run commands from the help menu.
- Create, raise, move, resize, and close floating shells from the keyboard in rex-tui.
- In rex-tui, press Ctrl+] then `<` or `>` to go back or forward through pane visits across tabs and sessions.
- Use `rex-tui attach` to require an existing session, `rex-tui create` to start a new one, and `rex-tui ls --json` to list IDs and labels in scripts.
- Reopen a pane, window, or session you closed in rex-tui with Ctrl+] then U.
- A focused text field shows a 3 px accent ring that meets 3:1 contrast against its surroundings and hides while the window is inactive.
- Keep HTTP and HTTPS hyperlinks clickable in rex-tui on direct Ghostty sessions when the target passes validation.
- Focus and activate the Above and Below toolbar controls with a screen reader, including tab selection and tab close confirmation.
- Press Ctrl+] then `s` and `/` in rex-tui to search the current host for sessions, windows and panes.
- Show a waiting rex-tui script question alongside other status notices when space permits.
- Add a local x86-64 Nix recipe for both clients from a verified signed tarball. Guest qualification is pending.
- Build a local amd64 Debian package for both clients from an authenticated
  release tarball.
- Resize the focused tiled pane in rex-tui with Ctrl+] then Shift+arrows or `H` `J` `K` `L`.
- Review HTTP and HTTPS links from `rex open` in rex-tui and copy them to the outer terminal's clipboard.
- Swap, move and balance tiled panes in rex-tui with Ctrl+] then `w`, `M` or `B`.
- Preview followed Ghostty palettes without catalog entries in Settings and the theme picker.
- Check install ownership with `scripts/install-local.sh --status` and record
  the files owned by new source installs. The checksum installer leaves
  receipt-managed destinations alone, requires read permission on both install
  directories to lock them, and does not offer recoverable updates.
- Record one sidebar host observer's connection status and scheduled retries in Rex Diagnostics.
- See refused, unconfirmed and discarded terminal input in the local connection receipt.
- Swipe sideways with two fingers over a pane to show or hide the sidebar in the Left and Right layouts. Choose Swipe, Alt-swipe or Off in Settings > Interface > Window.
- Upload and download files or folders in rex-tui with explicit paths, confirmation, and progress.
- Press Ctrl+] then `a` in rex-tui to find reported program activity and jump to its pane across sessions on the current host.
- Inspect the focused pane's TCP listeners in rex-tui with Ctrl+] then f.
- Inspect the focused pane's Program Resume records in rex-tui with Ctrl+] then r.
- In rex-tui, press Ctrl+] then g to open saved hosts and switch to an existing session on another Rex server.
- See program activity, progress, and unseen outcomes on rex-tui tabs.
- Open and answer Rex script questions from approved hosts in rex-tui.
- Preserve underline variants, underline colors and overlines in rex-tui on Ghostty terminals.
- Hold Ctrl+Shift to see the shortcuts for tabs in the current session.
- See attachment replies, unconfirmed leases and failed host switches in the local connection receipt.
- See terminal stream stalls, resumes and snapshot restarts in the local connection receipt.
- Open workspaces and Settings follow local Ghostty palette changes. A missing or invalid update keeps the last valid colors.
- Record and copy a local connection receipt from Rex Diagnostics, even while disconnected.
- Build and install a local x86-64 Flatpak from the verified release tarball.
- Find and open sessions and tabs the sidebar has already seen on other hosts in Go to Anything.
- Choose **Restore Generated Name** in Rename Session to bring back the name Rex generated.
- On GNOME Wayland, set a desktop shortcut to show or hide the last workspace.
- Get desktop alerts when This Computer's Rex server needs Tailscale sign-in, device approval, or reports a failure.
- Server Details shows the server's reported listeners and bound addresses.
- Linux tarballs and RPMs include third-party notices in `share/doc/rex-ox/`.
- Spread two fingers over a pane to zoom it, and pinch to restore it. Turn
  it off with Settings > Interface > Gestures > Use trackpad gestures.
- On x86-64 Arch Linux, build a local `pacman` package for both clients
  from the tested release tarball.

### Changed

- Enter a host name without a scheme or port in either Linux client. The client tries HTTPS on ports 443 and 7297, then plain HTTP on port 7297 when both ends are on the same machine or on a Tailscale network.
- rex-gui shows when a saved host uses port 7297 and warns on the first plain HTTP connection to that host.
- rex-tui shows port 7297 in the host picker when it is in use and warns when a session first opens over the plain HTTP fallback.
- Connect to Rex Server 1.0.1 using API revision 30 in both Linux clients; no settings changes are needed. Older supported servers still connect at their highest shared revision.
- Build both clients from source without a Rex server, and open the project changelog from About Rex or Settings.
- Linux packages no longer include the KDE Blur protocol bindings, and the RPM licence no longer lists LGPL-2.1-or-later. Windows look the same.
- Onboarding looks like Settings: the app icon on the first and last pages, picture tiles for the color scheme, a segmented control for the toolbar layout, per-agent rows on the agent skill step, and Back and Continue stay in view in small windows.
- Onboarding's migration step shows each agent's logo on its brand color and offers Antigravity (`agy`) when it is on `PATH`.
- On Ubuntu with RPM installed, the source installer can suggest backup commands for unowned files even when `PATH` omits the system tools.
- Show the first restored terminal snapshot sooner when attaching with rex-tui.
- rex-tui uses less memory while idle on large machines.
- Both clients use less memory when terminal panes are idle.
- Keep listener rows visible in a four-line rex-tui terminal.
- Screen readers can identify the sidebar tab filter and follow its highlighted result.
- Settings refreshes the Themes catalog when a followed Ghostty theme becomes available.
- rex-tui sends smaller updates for localized changes and groups small redraws on terminals that support synchronized output.
- Settings > Server and its sidebar distinguish a missing or refused Unix socket from a failed status check.
- Command-line help and the remote host address error show a placeholder address instead of one that looks real.
- Screen readers can report whether session rows and other disclosures are expanded or collapsed.
- On connections negotiated at Rex API r26 or newer, creates carry a
  one-time key; at r27 or newer, Program Resume labels records as Detected
  when Rex reports that source.
- Program Resume shows where each record came from when the server supplies
  it, why a record isn't trusted, and which arguments the server kept or
  received after you choose Show Arguments.
- Copy Debug Info names the kind of connection instead of the server's
  address, and adds the GPU and driver when they are known.

### Fixed

- Both clients use `serde_json` 1.0.157, which fixes a stack overflow when parsing a `Value` from untrusted input (RUSTSEC-2026-0650) and skipped JSON validation when deserializing a `RawValue` from a `Map` (RUSTSEC-2026-0649).
- Opening a tab menu cancels a pending **Show Program Resume**, so a late focus reply cannot open the card over the menu.
- On Linux, variable fallback fonts draw CJK text at the requested weight in the terminal and desktop interface.
- Offline recovery shows the selected release, any unfinished switch, and which version future updates must exceed. Status offers only actions that leave an intact release selected. Rollback keeps the recovery journal if the release it would select is missing or changed. You can still roll back to an intact release when an older installation is damaged.
- **Forward Port** in rex-gui and the listener picker in rex-tui show the
  full list when Rex provides a stored copy of a truncated scan.
- Both clients now decline unsupported cross-server callbacks without
  waiting for Rex to time out. rex-tui also declines unrecognized actions.
  If an unrecognized action reaches rex-gui, it returns `not_supported`
  even when Remote Control is off.
- See why a script shortcut or answer failed. In rex-gui, the question keeps the submitted text and highlighted choice unchanged while sending. You can edit and resubmit a rejected answer while its question is still open.
- Oversized **Rex API** requests no longer disconnect the workspace. Failed replies show a plain-language summary and selectable server error details with sensitive messages redacted.
- Both clients reread state when Rex reports a missed update. In rex-tui,
  **Switch session**, **Saved hosts**, and **Activity** stay current while open.
  In rex-gui, **Forward Port** refreshes the matching pane's listener
  suggestions without starting a forward. Tailscale notifications resume
  after the next valid status update if the refresh fails.
- Press Escape while dragging a floating pane by its header to return it to its starting position. Neither Escape nor the rest of the cancelled drag reaches a terminal.
- Pane apps in rex-tui can read the host background color when GNU screen returns it after the first paint on attach or resume.
- rex-tui preserves typed keys and pastes while the outer terminal negotiates colors on attach or resume. Fragmented terminal replies stay out of the pane.
- Pane apps in rex-tui pick up terminal color changes even while a script question is open.
- Host-switch progress stays visible until the switch finishes and returns on a repeat click. Reconnecting from a session, tab, or pane selection keeps that exact destination.
- In rex-tui, the prefix hint shows while a window opens, and typing stays in a pane clicked right before Ctrl+] c.
- In rex-gui, a terminal pane that leaves the view and returns with the same ID no longer briefly shows an error or reconnects because of output queued before it left.
- rex-tui shows when a shell is opening and holds layout commands until it settles. Keep typing in the source pane or click another pane to work there. Detach still works immediately.
- rex-tui drops a queued paste rather than sending it to a different pane after a reconnect. The status line tells you to paste again.
- rex-gui keeps a session closed when it is closed again, for example from another window, before Undo Close finishes reopening it.
- Accented letters and emoji stay intact in rex-tui's file transfer paths and filters. Press Backspace once to remove a whole character there or in a name field.
- A tab dragged past the window edge and back before release stays in its original slot.
- Composed text stays intact when you name a window or session in rex-tui, including when you create a session.
- Opening a dialog in rex-tui ends a text selection or divider drag immediately, so the pane stops scrolling behind the dialog and the next click focuses the pane under the pointer instead of copying from the old pane.
- In rex-tui, Enter creates a session only after the new session prompt appears. You can still start typing the name right after pressing `n`.
- After rex-tui reconnects, panes fit the current terminal size without another resize.
- Connect to Rex servers that send a minimal welcome without a revision range or client ID.
- `rex-tui ls` writes a backslash in a session label or ID as `\\`, so a label containing the text `\u{a}` no longer looks like one holding a newline.
- rex-tui keeps keyboard focus in the current pane when a split will not fit and prompts you to enlarge the terminal.
- On X11, reopen a workspace at its last normal size after maximizing or using full screen, fitted to the monitor where it opens. Resizes are also remembered if Settings takes focus or another process briefly delays saving.
- rex-gui and rex-tui refuse web addresses with a user name or password, and web or SSH addresses with a query, fragment or percent-encoded host, before any lookup. Refused saved hosts stay visible so you can fix them.
- Opening several Rex windows on the same display uses less memory with software rendering.
- Rex gives back unused startup memory after the first workspace opens.
- `rex-tui ls` keeps a session name or ID that contains control characters, a bidi override or a line separator on one line and in order, writing those characters as visible escapes. A very long name no longer pushes the other rows across the terminal.
- When you use Undo Close in a shared tab, the reopened terminal fits your window instead of the other window.
- Rex sends a desktop alert to the replacement notification service if the previous one disappears during delivery. You can still click Focus on alerts the previous service already displayed.
- In Settings, when a control you reached with Tab goes away, such as the sidebar text size reset or the last fallback font, focus moves to a nearby control instead of restarting from the top of the page. Screen readers can identify which fallback font or trusted link each Remove button affects.
- On X11, closing a tab menu with a key still held no longer adds an accent to the next letter you type in the terminal.
- rex-tui keeps Undo available after you close a session while the connection drops and comes back twice.
- Relaunch raises the last focused workspace, even if it was briefly unresponsive and you switched back to the launcher.
- Open Onboarding Session opens the Onboarding session that another app or window created a moment earlier instead of making a second one.
- Changing the desktop's title-bar buttons no longer resizes the terminal while the sidebar toolbar is hidden. Open windows keep their buttons while desktop settings restart, then pick up the new layout or use the default if none is set.
- rex-tui says what is wrong with a server address it can't use, such as a path, query or bad port, without repeating the address, so a token copied from a service URL doesn't reach stderr.
- In Appearance onboarding, Tab leaves focus in place while you use Compose. When you finish composing, Tab and Shift+Tab move between Back and Continue.
- In Welcome onboarding, Tab leaves focus in place while you use Compose. When you finish composing, Tab and Shift+Tab move between Continue and Skip for now.
- In rex-tui, an arrow on the divider points to the split pane that receives input, even when both programs hide the cursor.
- Find in rex-tui uses the current session's displayed window names while keeping raw labels and IDs searchable.
- If a server sends an unknown icon name with a script question, rex-tui and rex-gui name the item and icon when the question opens. rex-gui also logs the warning.
- Keep Restore Generated Name available in Rename Session on qualified connections, including API revisions 28, 29 and 30.
- When the last shell exits, rex-tui shows your shortcuts for opening a new window or choosing another session.
- Port forwards from another client keep working when you open, switch, or reconnect to a session in rex-gui or rex-tui.
- Diagnostics keeps device pairing details out of API Console replies and directs you to the Rex command line to manage devices.
- Without IBM Plex Sans, rex-gui uses a sans-serif font with real bold for headings when one is available, even if the system lists a semibold-only option first.
- Onboarding keeps all Appearance choices reachable in narrow panes, shows hover feedback on selected choices, and distinguishes a partial Rex Agent Skill install from a complete one.
- Open Onboarding Session shows the walkthrough again after finishing with the migration agent's pane open, adding it back as a tab beside the agent, and finds it in a renamed session.
- rex-gui no longer repeats a desktop alert when the desktop is slow to confirm it. Earlier alerts still open their panes.
- Window buttons in the workspace, Settings, and Diagnostics follow your desktop's title-bar layout, without restarting rex-gui.
- Keep the selected sidebar tab in view when a host above it finishes loading its tabs for the first time.
- Tab and session menus keep their keys when the shown session closes, and local Compose started in a menu does not carry into the pane after dismissal, even if you hold the Compose key.
- rex-gui follows and migrates Ghostty `config-file` and `theme` paths that start with `~/`, such as the include Omarchy writes, so Omarchy theme switches recolor open windows.
- rex-gui names the key that answers a `rex.ui` question after its `confirm` label, so a single pick says what Enter does instead of Choose.
- rex-tui answers an empty pick and lists up to 2,000 items, draws each item's icon in a column of its own,
  and shows how many rows are ticked beside the confirm label.
- On X11, middle-click pastes selected text even when the selection also contains an image.
- rex-gui shows a notice when the desktop can't open Rex Help, a terminal link, or a link or file from `rex open`.
- rex-gui and rex-tui reclaim temporary files left by an interrupted download on the next download to that folder.
- Show the saved download path in rex-gui and rex-tui as soon as the file is in place, even if Rex's cleanup reply is delayed.
- Enable Reconnect for a remote host only after it has been manually disconnected.
- If terminal output returns before Rex can accept keystrokes, rex-gui and rex-tui tell you that the key was not sent and when to try again.
- Keep the cancel shortcut visible in rex-tui's file transfer status on short terminals.
- Reject remote host addresses with an empty network host before testing or saving them.
- Keep a local host edit open with its draft and an error when Settings cannot save it.
- Settings shows when an open window's remote host loses its connection and when it reconnects.
- Keep the shared host list current when a save finishes after you close Edit Remote Host or Settings.
- Keep remote host tests out of Rex window action targets in rex-gui.
- rex-gui ignores an incomplete copy from a terminal program instead of putting partial text on the clipboard.
- Copies from terminal programs work right after the Rex server restarts.
- Keep Filter Shortcuts visible while you scroll, and show matches from the top when you change the filter.
- Preserve the final upload result across a Rex disconnect and show when to check the destination before trying again.
- Use the arrow keys in Settings dropdowns to highlight a choice, Enter or Space to save it, or Escape to leave it unchanged.
- Download from Pane in rex-gui saves only the selected files, even when a file or parent directory name contains `*`, `?`, or brackets.
- Uploads in rex-gui show when Rex is finishing the upload and keep waiting for the receipt after cancellation is no longer possible.
- Tab and Shift+Tab move out of Startup command in Settings without changing the draft. Press Enter on Apply to save it.
- Tab reaches more Settings actions, including Refresh, Stop Server, and shortcut keycaps. Use the arrow keys to choose a remote host icon.
- Connect to bracketed IPv6 SSH addresses in both clients, including addresses with a custom port.
- Settings keeps your shared-host draft and blocks Save when it sees the shared list change before sending the edit.
- rex-tui waits briefly for Rex to close a cancelled file transfer before exiting.
- Preserve pane and interface colors in rex-tui when `NO_COLOR` is set.
- rex-gui exits with a diagnostic if opening its first window returns an error. If opening a later window returns an error, rex-gui shows a notice and leaves existing windows open.
- rex-gui no longer hangs at startup when its settings file is not a regular file.
- Close Pane leaves detached programs running when you close the last visible pane. Undo Close brings the pane back.
- Paste into a pane uses the clipboard from when you pressed Paste, not a later copy, even while an earlier paste is still sending.
- The left and right sidebars scroll only enough to show the tab you open or switch to, without undoing manual scrolling.
- Drag the strip above the panes to move the window in left and right sidebar layouts, even with the sidebar collapsed.
- Tab and session menus keep Enter and typing out of the shell. Use Up or Down to highlight an item, Enter to choose it, or Escape to dismiss the menu. If the tab or session goes away, Enter only dismisses the menu.
- Desktop notifications show messages and tab names as written, including `<`, `>` and `&`.
- A slow terminal copy no longer replaces text from a newer rex-gui Copy action, even in another window.
- A slow terminal copy no longer replaces text you copied or cut from a rex-gui text field.
- Settings shows an outline around the control you reach with Tab or Shift+Tab.
- Searching for a key in Settings > Shortcuts shows what runs in the workspace, including shortcuts from your configuration file.
- Right-clicking inside a terminal pane opens its menu without moving keyboard focus or clearing another pane's selection.
- Choosing a Settings search result leaves its row in its normal colors and briefly dims the sidebar and the rest of the page. With motion off or reduced, the row still gets a brief tint.
- Closing a window or quitting rex-gui waits briefly for the server to confirm a pending file transfer block so it can be closed.
- When you collapse the left or right sidebar, the window buttons line up with Toggle Sidebar.
- rex-gui remembers the last active workspace window size. Wayland also restores maximized and full screen mode; X11 reopens at the last known normal size.
- Keep `rex-tui ls --json` errors concise even when Rust backtraces are enabled.
- rex-tui refuses host-terminal pastes over 1 MiB in full and resumes typing after the paste's closing marker.
- rex-tui accepts program clipboard copies only from the focused pane on screen. Incomplete, oversized, and superseded copies leave the clipboard alone.
- Deliver Kitty key repeats and releases to the pane where the key was pressed in rex-tui.
- rex-tui resumes live output when another client restores a pane with Undo Close.
- Keep pane IDs and navigation hints visible in narrow rex-tui Activity pickers.
- rex-tui sends pastes to the clicked pane in order and keeps mouse buttons paired across overlapping clicks and reconnects.
- Bound rex-tui's queued pane output when the outer terminal reads slowly, and keep retired streams from changing a reopened pane.
- Refresh the followed theme row when system appearance changes with the theme picker open.
- Wrap Program Resume refusal reasons in narrow terminals.
- Tab and Shift+Tab reach the receipt subject picker in Rex Diagnostics.
- The local connection receipt records discarded terminal keys even when the input queue advances at the same time.
- Diagnostics receipts keep a terminal snapshot refusal when the control connection drops during the same handshake.
- Switching sessions no longer briefly shows a pane that another client closed.
- Waiting sidebar hosts can refresh sooner when a configured Unix socket reappears or the network path changes.
- The sidebar refreshes tabs sooner when a recently reachable host comes back after a short outage.
- Linux packages include the uucode license texts and modified dependency credits, and the RPM reports the documented license terms for its contents.
- If Rex reconnects while you're splitting a pane or opening a window or session, rex-tui asks you to check the session and try again. After a switch, it checks for extra attachments on reconnect and warns when cleanup can't be confirmed. At startup and during `probe`, it reports an unanswered session creation after 15 seconds.
- rex-tui restores the host terminal after setup errors, termination and suspension. Bring it back to the foreground to resume the same Rex session.
- If a host disconnects before its sessions appear, the session picker says "Connection lost" and offers Retry instead of saying "Incompatible server".
- If a reply is lost while adding, editing, or removing a shared host, Remote Hosts checks the server's list and reports what it found.
- On X11, scrolling in another window during a pointer grab no longer makes the next scroll jump.
- The focused pane no longer briefly fades when you return to a suspended workspace on Wayland.
- When rex-gui is killed or crashes, the process it uses to follow the desktop text size no longer keeps running.
- Rex Diagnostics selects the workspace you opened it from without making you choose a host first.
- Screen readers report unavailable commands, Settings controls, and pane header buttons as disabled. A highlighted unavailable command still gives its reason.
- Enter no longer picks a replacement when a palette refresh removes the selected result. Select a row or edit the search to continue.
- If the connection drops during a session switch, unsent keys and pastes reach the shown pane in order after it reconnects.
- Go to Anything stays on your current tab and shows a notice if the tab you chose has closed or moved.
- Closing the last tab keeps the session open if a program is still running outside that tab or the layout changes during the close.
- Sidebar text size follows the desktop with System and also offers 14 pt and 15 pt.
- When you launch rex-gui with a session name or ID suffix that matches several sessions, it asks you to use a full session ID instead of opening whichever session is listed first.
- Screen readers can read Settings controls and the selected page. Dialogs
  are announced when they open and keep keyboard focus until they close.
- Typing and switching tabs stay responsive while Rex saves mute and unread marks. Rex tells you if it couldn't save a change.
- `rex open` asks before opening links or forwarding ports from a remote host unless Remote Control is on and that host is allowed.
- Copy mode reaches distant search matches faster when you enter a large count such as `9999n`.
- A lost reply during New Session on a host that stays offline, a file
  transfer, or `rex open` now shows a notice instead of a generic failure.
- Close identified detached file transfer blocks on the server when rex-gui or rex-tui reconnects to the same server instance after an unsent close; closes with an unknown outcome are not retried.
- Forward Port keeps suggestions tied to the chosen pane, shows distinct listener addresses, and updates the open list without selecting a replacement when a listener disappears.
- Insert File stops when its target changes before sending, limits each
  selection to 16 files, and times out stalled writes.
- Partially visible plain-text links no longer open a fragment.
- Path and transfer pickers flag partial listings and search the server by name prefix to find entries beyond the first reply.
- Rex bindings accept Character Spacing values like `2 px` or `5%`, as the
  command palette does.
- Screen readers can read the command palette results and which one is
  highlighted, the toolbar, the sidebar, and the window buttons drawn on
  Wayland.
- Screen readers can read pane titles and activate the visible pane header buttons.
- Activity rows have space between them and name the program. Reports
  from the same program in one pane show its most urgent state and time.
- When the connection drops before Rex confirms a new session, tab, pane or
  port forward, the app doesn't create it again on reconnect or at startup.
  It tells you what may have been created and where to check. If Rex
  refuses a create, the notice shows Rex's reason.
- The sidebar's rows sit the same distance from the window edge as from
  the panes.
## [0.1.11] - 2026-11-29

### Added

- Drag panes between tabs, and drag tabs between sessions in the sidebar.
- Resize floating panes from their edges.
- Show site hints when you Ctrl-hover terminal links.

### Changed

- Fresh profiles start with active pane edges, cursor trail, and Copy on
  Selection off, autobalanced splits and ligatures on, 6 px vertical
  padding, and idle processes included in Activity.
- Limit Remote Control to hosts you have explicitly allowed.
- Align toolbar, sidebar, and copy animations with the selected motion
  style and copy-animation setting.
- Speed up startup by skipping unused GPU pipelines and compiling them
  concurrently on RADV.

### Fixed

- Keep the session picker from covering the destination terminal and stop
  tab motion glitches when switching sessions.
- Resize terminals properly when entering or leaving fullscreen.
- Preserve recent files in Insert Path, and fix the foreground check in
  Go to Directory.
- Prevent stalls when pasting images into X11 panes, and keep mouse
  reports from overtaking a pending paste or dropping releases during a
  disconnect.
- Show accurate host labels on script questions, and keep script questions
  from interrupting an active pane drop.
- Show a notice when Review Host Key is clicked while a host test is
  already running.
- Apply valid Rex records up to 1 MiB cleanly whether they arrive whole or
  in chunks.

## [0.1.10] - 2026-11-29

### Added

- Drag tiled pane headers onto other panes to split or swap them.
- Add Show in Folder to download cards.
- Add the Antigravity program mark and show known program marks in
  Integrations.

### Changed

- Skip record scanning for plain terminal output to reduce overhead.

### Fixed

- Fix mixed clipboard pastes into Wayland panes and OSC 52 copies from the
  focused pane.
- Fix spacing between host groups in the sidebar.

## [0.1.9] - 2026-11-28

### Added

- Show recovery options (Retry, Change Host, Edit Host) when a startup
  connection fails.
- List tailnet machines in Add Remote Host.
- Add per-host permissions for script questions.

### Changed

- Replace the app icon with the new logo and remove unnecessary ellipses
  from labels.

### Fixed

- Block OSC 52 clipboard writes from background panes.
- Make Navigate Back follow the server's focus history.

## [0.1.8] - 2026-11-28

### Added

- Support `rex open` for URLs and remote files, qualifying Rex API r25.
- Add Upload to Pane Folder, Download from Pane, and desktop file drop
  onto panes over bounded file transfers.
- Paste clipboard images into terminal panes.
- Add Smooth Scrolling and Smooth Terminal Resizing with local pane reflow.
- Migrate themes, colors, and fonts from your Ghostty config, edit
  extended theme palettes, tint with theme, and choose selection
  foreground and background colors.
- Add Links That Open Apps and Trusted Links to control non-web link
  schemes.
- Add a dock launcher badge for unseen program activity.
- Add Restart Server, Startup Command for new local terminals, Scroll to
  Top/Bottom, Resize Pane, Send Key, Dismiss Notice, View Activity, and
  one-shot key modes.
- Add a corner for minimized floating windows, program colors on pane
  padding and headers, Prefer Generated Titles, configurable icon finish,
  and an App Version section in Settings > General.
- List installed font faces in Font Style, add action keywords to palette
  search, and add theme tiles and an agent chooser to onboarding.
- Add palette arguments for settings, themes, appearance mode, Mute Tab,
  Mark as Unread, Focus Pane wrap, and session collapse actions.
- Add Fedora x86-64 RPM packages and Linux AArch64 tarballs.

### Changed

- Raise the minimum supported Rex API revision to r20.
- Mark a tab done when its program exits, and let each of the four status
  activity switches control tabs, Activity, progress, and alerts.
- Expand Sound Volume to 0-200% with presets, add step chips to
  confirmations and script questions, and remove duplicate root host rows
  from the palette.
- Remove the sliding pane outline, fade selection paper in inactive panes,
  and show the local host label on the toolbar session chip.
- Make Install Rex for Agents local-only and add the New quick switcher
  option under Settings > Developer.
- Reduce per-glyph terminal redraw cost.

### Fixed

- Fix keyboard and mouse input issues: Alt layout characters, AltGr
  bindings, Num Lock keypad navigation, kitty key-up events, held shortcut
  repeats, `init.lua` physical key names, SGR pixel mouse coordinates,
  wheel scrolling, overlapping mouse buttons, slow-connection drags, and
  copy-mode key routing.
- Fix desktop notifications: deduplicate across windows, respect focus
  across windows, raise the window on Wayland when clicked, and keep
  clicks working after switching hosts.
- Fix connection and transfer issues: system TLS certificate trust,
  stalled terminal streams, queued input across reconnects, forwarded TCP
  hangs, SSH reconnect observer wake, stale SSH agent status, symlinks in
  folder transfers, and dropping transfers on close.
- Fix UI and Settings issues: Wayland startup tokens, X11 minimum window
  sizes, focus after Move Tab to New Window, Find bar arrows and Find Next
  direction, tab layout and sidebar behavior, Kitty image tile seams,
  theme and shortcut saving, and `rex-tui` leaving `wl-copy` running.

## [0.1.7] - 2026-11-27

### Added

- Add the Theme editor with live preview, revert, and import for Ghostty
  and iTerm `.itermcolors` files.
- Add the Rex Diagnostics window (`Ctrl+Shift+Alt+D`) with binary details,
  server facts, and an API console.
- Add Show Program Resume on API r24 servers to inspect saved pane records.
- Reorder tabs by dragging them in the toolbar or sidebar.
- Redesign Settings > Terminal with a searchable font picker, numeric
  weight, and Advanced Font Settings preview.
- Add step chips, presets, and host lists to secondary palette steps.

### Changed

- Align sidebar, split, close, zoom, and tab animation timings.

### Fixed

- Apply remote host title, process, and status updates in the sidebar
  without extra reads, recover faster after SSH forward rebuilds, and land
  on a tab picked during a session switch.

## [0.1.6] - 2026-11-27

### Added

- Search all controls and shortcuts in Settings with page filtering and
  scroll-to-row highlights.
- Filter sidebar hosts with All Hosts, Online Hosts, or per-host
  checkboxes; hidden hosts stop background watching.
- Add hover cards and context menus to Activity rows, and show Mark as
  Read on tabs with done or unread marks.
- Add per-status notification pages with enable, sound, and volume
  controls.
- Rework Customize panes with dual padding steppers, highlight color
  swatches, opacity slider, and Surface/Content inactive fade choices.

### Changed

- Fade the active pane highlight by default instead of sliding it.

### Fixed

- Show the chosen host icon in the sidebar header and update it on edit,
  match sidebar top pane padding to the sides and bottom, and display real
  agent marks in Settings > Integrations.

## [0.1.5] - 2026-11-26

### Added

- Redesign the sidebar with resizable width, hover actions, pill selection,
  host rows with session actions, Move Session Up/Down, and bottom New
  Session and Add Remote Host buttons.
- Add Move Tab to New Window (API r22+), Move into Current Tab, and tab
  hover cards listing each pane's program and directory.
- Move Change Session, Rename Pane, and Add Remote Host into palette
  steps, let `Esc` clear the query first, and bind `Ctrl+Enter` to edit a
  row's shortcut.
- Redesign Settings > Shortcuts with multi-key bindings, key filtering,
  Lua export, and new defaults (`F11` Full Screen, `Ctrl+Shift+.`
  Activity, `Ctrl+Alt+[`/`]` Focus Previous/Next Pane).
- Group Activity rows under Blocked, Error, Working, and Done, and let the
  Activity button swap the sidebar list.
- Add tooltips with shortcut hints, empty-toolbar context menus, remote
  host drag reordering and disconnect/reconnect, and updated Interface,
  Tabs, Integrations, and Developer settings.

### Changed

- Clicking a session label in the sidebar collapses it; click a tab to
  switch sessions.
- Remove the breadcrumb row above panes in sidebar layouts, and turn
  Developer Mode off by default.

## [0.1.4] - 2026-11-26

### Added

- Add Undo Close (`Shift+Super+T` or `Ctrl+Alt+Shift+T`) to restore the
  last closed pane, tab, or session on API r20+ servers.
- List every connected host's sessions and tabs in the sidebar without
  triggering automatic SSH logins.
- Show compact program status dots, progress pies, and working dots on
  tabs without shifting tab width.
- Dim non-matching text in Find, show a `1/4` match counter, move the copy
  mode badge to the bottom right, and open Find with `/` in copy mode.
- Add Quit Rex (`Ctrl+Shift+Q`), Rex Help, About Rex, Copy Version Info,
  and Copy Debug Info.
- Reorganize Settings > General and remember the last open page, add
  Server Version and live uptime to Settings > Server, and offer New
  Session when a session picker filter has no match.

### Changed

- Skip close confirmations on API r20+ servers where Undo Close is
  available, and stop marking tabs on background bells.

## [0.1.3] - 2026-11-26

### Added

- Support Rex API r20 through r24 servers, including zoomed tiled panes
  behind floating panes and tabs moved between sessions.
- Redesign the tab strip so only the active tab is raised and tabs shrink
  before scrolling, and show pane header controls on focus or hover with
  `Ctrl+Alt+Enter` (Float/Dock) and `Ctrl+Shift+M` (Minimize).
- Group command palette results with one row per setting value, add
  per-host New Session buttons and `Ctrl+1`-`Ctrl+9` numbering in the
  session picker, and show a globe and host name for remote sessions in
  the toolbar.

### Changed

- Make `Ctrl+Shift+S` toggle between toolbar and sidebar layouts, and let
  user shortcuts override conflicting defaults.

### Fixed

- Show an error immediately for a corrupt snapshot instead of leaving the
  pane loading.

## [0.1.2] - 2026-11-26

### Added

- Draw Kitty graphics images placed with Unicode placeholders (such as
  `kitten icat --unicode-placeholder`, yazi, and tmux).

### Changed

- Decode pane snapshots once instead of per chunk, reducing scrollback
  attach time, idle VRAM usage, and full-screen redraw CPU.

## [0.1.1] - 2026-11-26

### Added

- Draw inline Kitty graphics images in `rex-gui` panes.
- Add a session context menu in the sidebar and session picker, close a
  session when its last tab closes, and show New Tab and Close Session on
  empty sessions.
- Add `scripts/install-release.sh` to install releases without building.

### Fixed

- Fix selection highlight lag in the session switcher, Activity popover,
  and context menus.

## [0.1.0] - 2026-11-25

### Added

- Initial release of `rex-gui` and `rex-tui` (renamed from rex-linux).
- Reopen the last host and session on launch, add `--version`, and support
  `session.select` with an optional `window_id`.
- Add Go to Anything across all sessions, tabs, panes, and programs, expose
  every setting as a palette row and action, and display `init.lua` key
  bindings in the palette.
- Add Mute Tab, Mark as Unread, persistent done/failed tab marks, progress
  pies in sidebar tabs, and Activity percentages.
- Add bottom and right toolbar layouts, sidebar text size, Back and
  Forward buttons, and copy mode search and selection in both `rex-gui`
  and `rex-tui`.
- Add settings for Focus follows mouse, Autobalance splits, Ligatures,
  Font weight (including variable fonts), Render bold and italic, active
  pane highlight, shadows, progress bars, padding, inactive-window fade,
  blink interval, selection corners, copy shine, recent paths, and
  blocked-tab motion.

### Fixed

- Fix sidebar highlight alignment at fractional display scales, tiled pane
  highlights under floating panes, sidebar menus on other sessions' tabs,
  Shift on symbol keys, shortcut hints, `rex.ui` prompt truncation and
  matching, unknown block placeholders, and `rex-tui` modified keys and
  floating pane frames.

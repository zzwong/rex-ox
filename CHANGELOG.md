# Changelog

User-visible changes in `rex-gui` and `rex-tui`, newest first. The public
launch is source only; older entries describe development before that launch.

## [Unreleased]

### Added

- Drag a floating pane’s header outside the main window to show the pane in its own window without moving its card.
- Drag a tab chip or sidebar row outside the window and release to show that tab in its own window without moving it to another session.
- Open several floating cards in their own windows. Split cards can open from the menu, palette, or a header drag, and keep their pane controls. Resizing a divider in a dragged-out card resumes terminal sizing there.
- Click a localhost link in a remote terminal to forward the port and open it on this computer.
- Drop up to 16 files onto a local or remote terminal pane to insert their paths without pressing Enter. Drops that include a folder still ask before copying to a remote pane's folder.
- Show a tab in its own window from the tab menu or palette, and restore it without moving the tab or closing its programs.
- Use Show Pane in Its Own Window from the pane menu or palette to show a floating terminal in a separate desktop window. Use Restore to This Window or close the window to return the pane without stopping its program.
- Use Float Tab from the tab menu or palette to move a tab into a floating card without restarting its programs. A split tab keeps its panes and layout together. If the move stops partway, the app reports how many panes moved.
- New windows, splits, and floats in rex-tui start in the focused shell's working directory when Rex can report it.
- Rex shows desktop notifications in Flatpak without extra permissions. Click an alert to go to its pane while Rex is running (#1222).
- Document what to keep private in public contributions and how to share synthetic lab screenshots and clips (#1272).
- Find third-party source licences and credits in the checkout and source archive.
- Relaunch Rex to raise the last focused workspace on the same desktop and profile without attaching a second client (#1220).
- Stage the hardware test kit locally by default. To copy it, choose an SSH target with its own lab server (#1262).
- Hardware staging checks the destination before sending the kit, so a missing lab server or a `~/.local/share` (or ancestor) owned by another user or writable by others without the sticky bit is refused without copying anything (#1295).
- Show the Rex icon for workspace, Settings, About, and Diagnostics windows in X11 task switchers (#1224).
- Find announces the current match or no matches to screen readers and exposes Find Previous, Find Next, and Done (#1139).
- Clear the Change Session or Settings search in one click and keep typing in the same field (#1114).
- With a screen reader, hear which files are checked, where they will go, what can be replaced, and which transfer choice Enter will pick (#1133).
- In Settings, press Tab to reach the page list, use the arrow keys and Enter to open a page or narrow search results, and use Back and Forward from the keyboard (#1136).
- Screen readers announce the highlighted session and its host in Change Session without leaving the filter field (#1137).
- The source installer prints the commands to move an unrecognised older install aside (#1104).
- Document Kitty and WezTerm host terminal checks for rex-tui (#792).
- Record focus, pointer entry, and scroll input in the laptop qualification kit so a missing swipe is distinguishable from a rejected one (#912).
- Review and forward loopback URLs from `rex open` in rex-tui, then copy the local URL from the forwards list (#785).
- Compare verified launch, first usable input, and memory for both release clients with the lab's `perf` command, and check a comparison across server pins with `perf-verdict` (#1090).
- Show the source commit in both clients' version output when built from a Git source archive (#744).
- Choosing a Settings search result highlights its row and moves keyboard focus to the control without changing its value (#1071).
- Tab and Shift+Tab scroll the focused Settings detail control into view (#1071).
- Document rex-tui host color queries, a foot suspend and resume, and a loopback SSH terminal check (#792).
- Review and save files from `rex open` to the machine running rex-tui (#785).
- Create and stop loopback port forwards from the rex-tui listener picker, which shows the actual local endpoint (#787).
- Configure rex-tui's local prefix and shortcuts, and filter and run commands from the help menu (#776).
- Create, raise, move, resize, and close floating shells from the keyboard in rex-tui (#779).
- In rex-tui, press Ctrl+] then `<` or `>` to go back or forward through pane visits across tabs and sessions (#777).
- Use `rex-tui attach` to require an existing session, `rex-tui create` to start a new one, and `rex-tui ls --json` to list IDs and labels in scripts (#780).
- Reopen a pane, window, or session you closed in rex-tui with Ctrl+] then U (#774).
- Check that a local amd64 Debian package installs, upgrades, runs both clients, and removes cleanly on Ubuntu 24.04 and Debian 13 (#735).
- Check that installed copies of rex-gui and rex-tui can run a command at a shell prompt on a private Rex server (#735).
- A focused text field shows a 3 px accent ring that meets 3:1 contrast against its surroundings and hides while the window is inactive (#1072).
- Document collecting and reviewing a local connection receipt before sharing it (#922).
- Keep HTTP and HTTPS hyperlinks clickable in rex-tui on direct Ghostty sessions when the target passes validation (#790).
- Focus and activate the Above and Below toolbar controls with a screen reader, including tab selection and tab close confirmation (#738).
- Press Ctrl+] then `s` and `/` in rex-tui to search the current host for sessions, windows and panes (#775).
- Show a waiting rex-tui script question alongside other status notices when space permits (#981).
- Add a local x86-64 Nix recipe for both clients from a verified signed tarball. Guest qualification is pending (#737).
- Build a local amd64 Debian package for both clients from an authenticated
  release tarball (#735).
- Resize the focused tiled pane in rex-tui with Ctrl+] then Shift+arrows or `H` `J` `K` `L` (#778).
- Review HTTP and HTTPS links from `rex open` in rex-tui and copy them to the outer terminal’s clipboard (#785).
- Swap, move and balance tiled panes in rex-tui with Ctrl+] then `w`, `M` or `B` (#778).
- Preview followed Ghostty palettes without catalog entries in Settings and the theme picker (#949).
- Check install ownership with `scripts/install-local.sh --status` and record
  the files owned by new source installs. The checksum installer leaves
  receipt-managed destinations alone and requires read permission on both
  install directories to lock them (#734).
- Rehearse switching both signed tarball clients together and rolling back offline; the shipped installer does not offer recoverable updates (#734).
- Record one sidebar host observer's connection status and scheduled retries in Rex Diagnostics (#922).
- Document additional rex-tui outer-terminal and nested tmux checks (#792).

- See refused, unconfirmed and discarded terminal input in the local connection receipt (#922).
- Swipe sideways with two fingers over a pane to show or hide the sidebar in the Left and Right layouts. Choose Swipe, Alt-swipe or Off in Settings > Interface > Window (#912).
- Upload and download files or folders in rex-tui with explicit paths, confirmation, and progress (#786).

- Press Ctrl+] then `a` in rex-tui to find reported program activity and jump to its pane across sessions on the current host (#782).
- Inspect the focused pane’s TCP listeners in rex-tui with Ctrl+] then f (#787).
- Inspect the focused pane’s Program Resume records in rex-tui with Ctrl+] then r (#783).
- In rex-tui, press Ctrl+] then g to open saved hosts and switch to an existing session on another Rex server (#788).
- See program activity, progress, and unseen outcomes on rex-tui tabs (#781).
- Open and answer Rex script questions from approved hosts in rex-tui (#784).
- Preserve underline variants, underline colors and overlines in rex-tui on Ghostty terminals (#790).
- Hold Ctrl+Shift to see the shortcuts for tabs in the current session (#895).
- See attachment replies, unconfirmed leases and failed host switches in the local connection receipt (#922).
- See terminal stream stalls, resumes and snapshot restarts in the local connection receipt (#922).
- Open workspaces and Settings follow local Ghostty palette changes. A missing or invalid update keeps the last valid colors (#904).
- Record and copy a local connection receipt from Rex Diagnostics, even while disconnected (#922).
- Build and install a local x86-64 Flatpak from the verified release tarball (#756).
- Find and open sessions and tabs the sidebar has already seen on other hosts in Go to Anything (#831).
- Choose **Restore Generated Name** in Rename Session to bring back the name Rex generated (#834).
- On GNOME Wayland, set a desktop shortcut to show or hide the last workspace (#808).
- Get desktop alerts when This Computer's Rex server needs Tailscale sign-in, device approval, or reports a failure (#809).
- Server Details shows the server's reported listeners and bound addresses (#810).
- Linux tarballs and RPMs include third-party notices in `share/doc/rex-ox/`
  (#743).
- Spread two fingers over a pane to zoom it, and pinch to restore it. Turn
  it off with Settings > Interface > Gestures > Use trackpad gestures
  (#727).
- On x86-64 Arch Linux, build a local `pacman` package for both clients
  from the tested release tarball (#736).

### Changed

- Enter a host name without a scheme or port in either Linux client. The client tries HTTPS on ports 443 and 7297, then plain HTTP on port 7297 when both ends are on the same machine or on a Tailscale network.
- rex-gui shows when a saved host uses port 7297 and warns on the first plain HTTP connection to that host.
- rex-tui shows port 7297 in the host picker when it is in use and warns when a session first opens over the plain HTTP fallback.
- Connect to Rex Server 1.0.1 using API revision 30 in both Linux clients. Older supported servers still connect at their highest shared revision (#1317).
- Both Linux clients are tested with stable Rex Server 1.0.1. No changes to your settings are needed to connect (#1311).
- Replace borrowed prose in the vendored text-wrapping example with original sample text.
- Build both clients from source without a Rex server, and open the project changelog from About Rex or Settings.
- Linux packages no longer include the KDE Blur protocol bindings, and the RPM licence no longer lists LGPL-2.1-or-later. Windows look the same.
- Onboarding looks like Settings: the app icon on the first and last pages, picture tiles for the color scheme, a segmented control for the toolbar layout, per-agent rows on the agent skill step, and Back and Continue stay in view in small windows (#1247).
- Onboarding's migration step shows each agent's logo on its brand colour and offers Antigravity (`agy`) when it is on PATH (#1246).
- Fork and same-repository pull requests run their checks on GitHub-hosted Ubuntu. Maintainers run release packaging separately.
- Run hosted Linux x86-64 package previews manually. They can reuse dependencies built on `main` and test packages from the selected revision.
- On Ubuntu with RPM installed, the source installer can suggest backup commands for unowned files even when `PATH` omits the system tools.
- Show the first restored terminal snapshot sooner when attaching with rex-tui (#1095).

- rex-tui uses less memory while idle on large machines (#1091).
- Both clients use less memory when terminal panes are idle (#1092).
- Keep listener rows visible in a four-line rex-tui terminal (#977).
- Screen readers can identify the sidebar tab filter and follow its highlighted result (#738).
- Clarify that the server-start lab's API revision cap also applies to unlinked-listener status probes (#1006).

- Settings refreshes the Themes catalog when a followed Ghostty theme becomes available (#972).

- Document initial rex-tui checks in Ghostty and Alacritty and the remaining terminal qualification gaps (#792).
- rex-tui sends smaller updates for localized changes and groups small redraws on terminals that support synchronized output (#789).
- Settings > Server and its sidebar distinguish a missing or refused Unix socket from a failed status check (#832).
- Command-line help and the remote host address error show a placeholder address instead of one that looks real (#915).
- Screen readers can report whether session rows and other disclosures are expanded or collapsed (#875).
- rex-ox uses Rex API r26 and r27 when the server offers them. Creates
  carry a one-time key from r26, and on r27 Program Resume shows records
  Rex detected on its own as Detected (#728, #729).
- Program Resume shows where each record came from when the server supplies
  it, why a record isn't trusted, and which arguments the server kept or
  received after you choose Show Arguments (#793).
- Copy Debug Info names the kind of connection instead of the server's
  address, and adds the GPU and driver when they are known (#762).

### Fixed

- Press Escape while dragging a floating pane by its header to return it to its starting position. Neither Escape nor the rest of the cancelled drag reaches a terminal.
- Pane apps in rex-tui can read the host background color when GNU screen returns it after the first paint on attach or resume.
- rex-tui preserves typed keys and pastes while the outer terminal negotiates colors on attach or resume. Fragmented terminal replies stay out of the pane.
- Pane apps in rex-tui pick up terminal color changes even while a script question is open.
- Host-switch progress stays visible until the switch finishes and returns on a repeat click. Reconnecting from a session, tab, or pane selection keeps that exact destination.
- In rex-tui, the prefix hint shows while a window opens, and typing stays in a pane clicked just before Ctrl+] c.
- In rex-gui, a terminal pane that leaves the view and returns with the same ID no longer briefly shows an error or reconnects because of output queued before it left.
- rex-tui shows when a shell is opening and holds layout commands until it settles. Keep typing in the source pane or click another pane to work there. Detach still works immediately.
- rex-tui shows when a shell is opening and holds commands until its layout is ready. Typing still goes to the source pane while you wait.
- rex-tui drops a queued paste rather than sending it to a different pane after a reconnect. The status line tells you to paste again.
- rex-gui keeps a session closed when it is closed again, for example from another window, before Undo Close finishes reopening it.
- Accented letters and emoji stay intact in rex-tui’s file transfer paths and filters. Press Backspace once to remove a whole character there or in a name field.
- A tab dragged past the window edge and back before release stays in its original slot.
- Composed text stays intact when you name a window or session in rex-tui, including when you create a session.
- Opening a dialog in rex-tui ends a text selection or divider drag immediately, so the pane stops scrolling behind the dialog.
- In rex-tui, Enter creates a session only after the new session prompt appears. You can still start typing the name right after pressing `n`.
- After rex-tui reconnects, panes fit the current terminal size without another resize.
- Connect to Rex servers that send a minimal welcome without a revision range or client ID.
- `rex-tui ls` writes a backslash in a session label or ID as `\\`, so a label containing the text `\u{a}` no longer looks like one holding a newline (#1392).
- The vendor verifier reports a text-wrapping example mismatch without printing the example. Check the example and its patch, then rerun the verifier. (#1336)
- rex-tui keeps keyboard focus in the current pane when a split will not fit and prompts you to enlarge the terminal.
- On X11, reopen a workspace at its last normal size after maximizing or using full screen, fitted to the monitor where it opens. Resizes are also remembered if Settings takes focus or another process briefly delays saving (#1284).
- rex-gui and rex-tui refuse web addresses with a user name or password, and web or SSH addresses with a query, fragment or percent-encoded host, before any lookup. Refused saved hosts stay visible so you can fix them.
- rex-gui and rex-tui refuse web server addresses that contain a user name, password or query string before any lookup. Saved hosts with these addresses stay visible so you can fix them (#1358).
- Opening several Rex windows on the same display uses less memory with software rendering (#1216).
- Rex gives back unused startup memory after the first workspace opens (#1215).
- `rex-tui ls` keeps a session name or ID that contains control characters, a bidi override or a line separator on one line and in order, writing those characters as visible escapes. A very long name no longer pushes the other rows across the terminal. (#1128)
- When you use Undo Close in a shared tab, the reopened terminal fits your window instead of the other window (#1365).
- Rex sends a desktop alert to the replacement notification service if the previous one disappears during delivery. You can still click Focus on alerts the previous service already displayed (#1194).
- In Settings, when a control you reached with Tab goes away, such as the sidebar text size reset or the last fallback font, focus moves to a nearby control instead of restarting from the top of the page. Screen readers can identify which fallback font or trusted link each Remove button affects.
- On X11, closing a tab menu with a key still held no longer adds an accent to the next letter you type in the terminal (#1281).
- Opening the session picker in rex-tui ends a selection or divider drag, so the next click focuses the pane under the pointer instead of copying from the old pane (#1228).
- rex-tui keeps Undo available after you close a session while the connection drops and comes back twice (#1339).
- Relaunch raises the last focused workspace, even if it was briefly unresponsive and you switched back to the launcher (#1282).
- Open Onboarding Session opens the Onboarding session that another app or window created a moment earlier instead of making a second one (#1301).
- Changing the desktop’s title-bar buttons no longer resizes the terminal while the sidebar toolbar is hidden. Open windows keep their buttons while desktop settings restart, then pick up the new layout or use the default if none is set.
- rex-tui says what is wrong with a server address it can't use, such as a path, query or bad port, without repeating the address, so a token copied from a service URL doesn't reach stderr (#1129).
- In Appearance onboarding, Tab leaves focus in place while you use Compose. When you finish composing, Tab and Shift+Tab move between Back and Continue (#1298).
- In Welcome onboarding, Tab leaves focus in place while you use Compose. When you finish composing, Tab and Shift+Tab move between Continue and Skip for now (#1360).
- In rex-tui, an arrow on the divider points to the split pane that receives input, even when both programs hide the cursor.
- Find in rex-tui uses the current session's displayed window names while keeping raw labels and IDs searchable.
- If a server sends an unknown icon name with a script question, rex-tui and rex-gui name the item and icon when the question opens. rex-gui also logs the warning. No qualified Rex server sends unknown icon names, including Rex Server 1.0.1 (#1241).
- Keep Restore Generated Name available in Rename Session on qualified connections, including API revisions 28, 29 and 30. The default connection range is unchanged.
- When the last shell exits, rex-tui shows your shortcuts for opening a new window or choosing another session (#1232).
- Port forwards from another client keep working when you open, switch, or reconnect to a session in rex-gui or rex-tui.
- Diagnostics keeps device pairing details out of API Console replies and directs you to the Rex command line to manage devices (#1315).
- Without IBM Plex Sans, rex-gui uses a sans-serif font with real bold for headings when one is available, even if the system lists a semibold-only option first.
- Onboarding keeps all Appearance choices reachable in narrow panes, shows hover feedback on selected choices, and distinguishes a partial Rex Agent Skill install from a complete one.
- Open Onboarding Session shows the walkthrough again after finishing with the migration agent's pane open, adding it back as a tab beside the agent, and finds it in a renamed session (#1249).
- rex-gui no longer shows a second desktop alert when the desktop is slow to confirm the first one (#1218).
- rex-gui no longer repeats a desktop alert when the desktop is slow to confirm it. Earlier alerts still open their panes (#1218).
- Window buttons in the workspace, Settings, and Diagnostics follow your desktop’s title-bar layout, without restarting rex-gui (#1223).
- Keep the selected sidebar tab in view when a host above it finishes loading its tabs for the first time (#1209).
- Tab and session menus keep their keys when the shown session closes, and local Compose started in a menu does not carry into the pane after dismissal (#1198).
- Tab and session menus keep their keys when the shown session closes, and local Compose started in a menu does not carry into the pane after dismissal, even if you hold the Compose key (#1198).
- rex-gui follows and migrates Ghostty `config-file` and `theme` paths that start with `~/`, such as the include Omarchy writes, so Omarchy theme switches recolor open windows (#1251).
- rex-gui names the key that answers a `rex.ui` question after its `confirm` label, so a single pick says what Enter does instead of Choose (#1238).
- rex-tui answers an empty pick and lists up to 2,000 items, draws each item's icon in a column of its own,
  and shows how many rows are ticked beside the confirm label (#1239, #1240, #1242, #1243).
- On X11, middle-click pastes selected text even when the selection also contains an image (#1217).
- rex-gui shows a notice when the desktop can't open Rex Help, a terminal link, or a link or file from `rex open` (#1219).
- rex-gui and rex-tui reclaim temporary files left by an interrupted download on the next download to that folder (#1151).
- Show the saved download path in rex-gui and rex-tui as soon as the file is in place, even if Rex's cleanup reply is delayed (#1153).
- Enable Reconnect for a remote host only after it has been manually disconnected (#1152).
- If terminal output returns before Rex can accept keystrokes, rex-gui and rex-tui tell you that the key was not sent and when to try again (#1189).
- Keep the cancel shortcut visible in rex-tui's file transfer status on short terminals (#1154).

- Reject remote host addresses with an empty network host before testing or saving them (#1157).
- Keep a local host edit open with its draft and an error when Settings cannot save it (#1158).
- Settings shows when an open window’s remote host loses its connection and when it reconnects (#1146).
- Keep the shared host list current when a save finishes after you close Edit Remote Host or Settings (#1156).
- Keep remote host tests out of Rex window action targets in rex-gui (#1148).
- rex-gui ignores an incomplete copy from a terminal program instead of putting partial text on the clipboard (#1127).
- Copies from terminal programs work right after the Rex server restarts (#1118).
- Correct the shortcut, Undo Close, paste and link review guides (#1126).
- Keep Filter Shortcuts visible while you scroll, and show matches from the top when you change the filter (#1113).
- Preserve the final upload result across a Rex disconnect and show when to check the destination before trying again (#1144).
- Use the arrow keys in Settings dropdowns to highlight a choice, Enter or Space to save it, or Escape to leave it unchanged (#1135).
- Download from Pane in rex-gui saves only the selected files, even when a file or parent directory name contains `*`, `?`, or brackets (#1142).
- Uploads in rex-gui show when Rex is finishing the upload and keep waiting for the receipt after cancellation is no longer possible (#1150).
- Tab and Shift+Tab move out of Startup command in Settings without changing the draft. Press Enter on Apply to save it (#1140).
- Tab reaches more Settings actions, including Refresh, Stop Server, and shortcut keycaps. Use the arrow keys to choose a remote host icon (#1138).
- Connect to bracketed IPv6 SSH addresses in both clients, including addresses with a custom port (#1143).
- Settings keeps your shared-host draft and blocks Save when it sees the shared list change before sending the edit (#1141).
- rex-tui waits briefly for Rex to close a cancelled file transfer before exiting (#1147).
- Preserve pane and interface colors in rex-tui when `NO_COLOR` is set (#1101).
- rex-gui exits with a graphics error if it cannot open its first window, and shows an error without closing existing windows if a later window fails (#1107).
- rex-gui exits with a diagnostic if opening its first window returns an error. If opening a later window returns an error, rex-gui shows a notice and leaves existing windows open (#1107).
- rex-gui no longer hangs at startup when its settings file is not a regular file (#1131).
- Close Pane leaves detached programs running when you close the last visible pane. Undo Close brings the pane back (#1115).
- Paste into a pane uses the clipboard from when you pressed Paste, not a later copy, even while an earlier paste is still sending (#1116).
- The left and right sidebars scroll just enough to show the tab you open or switch to, without undoing manual scrolling (#1111).
- Drag the strip above the panes to move the window in left and right sidebar layouts, even with the sidebar collapsed (#1124).
- Tab and session menus keep Enter and typing out of the shell. Use Up or Down to highlight an item, Enter to choose it, or Escape to dismiss the menu (#1109).
- Tab and session menus keep Enter and typing out of the shell. Use Up or Down to highlight an item, Enter to choose it, or Escape to dismiss the menu. If the tab or session goes away, Enter only dismisses the menu (#1109).
- Desktop notifications show messages and tab names as written, including `<`, `>` and `&` (#1130).
- A slow terminal copy no longer replaces text you copied more recently in a rex-gui workspace (#1117).
- A slow terminal copy no longer replaces text from a newer rex-gui Copy action, even in another window (#1117).
- A slow terminal copy no longer replaces text you copied or cut from a rex-gui text field (#1191).
- Settings shows an outline around the control you reach with Tab or Shift+Tab (#1134).
- Searching for a key in Settings → Shortcuts shows what runs in the workspace, including shortcuts from your configuration file (#1112).
- Right-clicking inside a terminal pane opens its menu without moving keyboard focus or clearing another pane’s selection (#1110).
- Choosing a Settings search result leaves its row in its normal colors and briefly dims the sidebar and the rest of the page. With motion off or reduced, the row still gets a brief tint (#1084).
- Closing a window or quitting Rex waits briefly for the server to confirm a pending file transfer block so it can be closed (#1145).
- When you collapse the left or right sidebar, the window buttons line up with Toggle Sidebar (#1089).
- rex-gui remembers the last active workspace window size. Wayland also restores maximized and full screen mode; X11 reopens at the last known normal size (#1221).
- Keep `rex-tui ls --json` errors concise even when Rust backtraces are enabled (#780).
- rex-tui refuses host-terminal pastes over 1 MiB in full and resumes typing after the paste's closing marker (#769).
- rex-tui accepts program clipboard copies only from the focused pane on screen. Incomplete, oversized, and superseded copies leave the clipboard alone (#768).
- Deliver Kitty key repeats and releases to the pane where the key was pressed in rex-tui (#767).
- rex-tui resumes live output when another client restores a pane with Undo Close (#1017).
- Keep pane IDs and navigation hints visible in narrow rex-tui Activity pickers (#978).
- Keep concurrent builds in separate worktrees from queueing behind unrelated
  Kache cache misses for the same crate (#1059).
- rex-tui sends pastes to the clicked pane in order and keeps mouse buttons paired across overlapping clicks and reconnects (#771).
- Bound rex-tui's queued pane output when the outer terminal reads slowly, and keep retired streams from changing a reopened pane (#772).
- Refresh the followed theme row when system appearance changes with the theme picker open (#1044).
- Wrap Program Resume refusal reasons in narrow terminals (#976).
- Tab and Shift+Tab reach the receipt subject picker in Rex Diagnostics (#1036).
- Restore lab X11 recording and frame analysis with FFmpeg 9 (#1029).

- The local connection receipt records discarded terminal keys even when the input queue advances at the same time (#1005).
- Diagnostics receipts keep a terminal snapshot refusal when the control connection drops during the same handshake (#971).
- Switching sessions no longer briefly shows a pane that another client just closed (#921).
- Waiting sidebar hosts can refresh sooner when a configured Unix socket reappears or the network path changes (#944).
- The sidebar refreshes tabs sooner when a recently reachable host comes back after a short outage (#943).
- Linux packages include the missing uucode license texts and modified dependency credits, and the RPM reports the documented license terms for its contents (#913).
- If Rex reconnects while you're splitting a pane or opening a window or session, rex-tui asks you to check the session and try again. After a switch, it checks for extra attachments on reconnect and warns when cleanup can't be confirmed. At startup and during `probe`, it reports an unanswered session creation after 15 seconds instead of 17 (#802).
- rex-tui restores the host terminal after setup errors, termination and suspension. Bring it back to the foreground to resume the same Rex session (#770).
- If a host disconnects before its sessions appear, the session picker says “Connection lost” and offers Retry instead of saying “Incompatible server” (#927).
- If a reply is lost while adding, editing, or removing a shared host, Remote Hosts checks the server’s list and reports what it found (#933).
- On X11, scrolling in another window during a pointer grab no longer makes the next scroll jump (#910).
- The focused pane no longer briefly fades when you return to a suspended workspace on Wayland.
- When rex-gui is killed or crashes, the process it uses to follow the desktop text size no longer keeps running (#902).
- Rex Diagnostics selects the workspace you opened it from without making you choose a host first (#894).
- Screen readers report unavailable commands, Settings controls, and pane header buttons as disabled. A highlighted unavailable command still gives its reason (#874).
- Enter no longer picks a replacement when a palette refresh removes the selected result. Select a row or edit the search to continue (#853).
- If the connection drops during a session switch, unsent keys and pastes reach the shown pane in order after it reconnects (#867).
- Go to Anything stays on your current tab and shows a notice if the tab you chose has closed or moved (#841).
- Closing the last tab keeps the session open if a program is still running outside that tab or the layout changes during the close (#826).
- Sidebar text size follows the desktop with System and also offers 14 pt and 15 pt (#833).
- When you launch rex-gui with a session name or ID suffix that matches several sessions, it asks you to use a full session ID instead of opening whichever session is listed first (#829).
- Screen readers can read Settings controls and the selected page. Dialogs
  are announced when they open and keep keyboard focus until they close
  (#738).
- Typing and switching tabs stay responsive while Rex saves mute and unread marks. Rex tells you if it couldn't save a change (#828).
- `rex open` asks before opening links or forwarding ports from a remote host unless Remote Control is on and that host is allowed (#827).
- Copy mode reaches distant search matches faster when you enter a large count such as `9999n` (#830).
- A lost reply during New Session on a host that stays offline, a file
  transfer, or `rex open` now shows a notice instead of a generic failure
  (#801).
- Reclaim interrupted file transfers' detached blocks when rex-gui or rex-tui reconnects to the same server instance (#1149).
- Forward Port keeps suggestions tied to the chosen pane, shows distinct listener addresses, and updates the open list without selecting a replacement when a listener disappears (#807).
- Insert File stops when its target changes before sending, limits each
  selection to 16 files, and times out stalled writes (#804).
- Partially visible plain-text links no longer open a fragment (#805).
- Path and transfer pickers flag partial listings and search the server by name prefix to find entries beyond the first reply (#806).
- Rex bindings accept Character Spacing values like `2 px` or `5%`, as the
  command palette does (#811).
- Screen readers can read the command palette results and which one is
  highlighted, the toolbar, the sidebar, and the window buttons drawn on
  Wayland (#738).
- Screen readers can read pane titles and activate the visible pane header buttons (#738).
- Activity rows have space between them and name the program. Reports
  from the same program in one pane show its most urgent state and time
  (#795).
- When the connection drops before Rex confirms a new session, tab, pane or
  port forward, the app doesn't create it again on reconnect or at startup.
  It tells you what may have been created and where to check. If Rex
  refuses a create, the notice shows Rex's reason (#728).
- The sidebar's rows sit the same distance from the window edge as from
  the panes (#724).

## [0.1.11] - 2026-11-29

### Added

- Drag panes between tabs, and drag tabs between sessions in the sidebar
  (#676, #685).
- Resize floating panes from their edges (#697).
- Show site hints when you Ctrl-hover terminal links (#684).

### Changed

- Fresh profiles start with active pane edges, cursor trail, and Copy on
  Selection off, autobalanced splits and ligatures on, 6 px vertical
  padding, and idle processes included in Activity (#713).
- Limit Remote Control to hosts you have explicitly allowed (#715).
- Align toolbar, sidebar, and copy animations with the selected motion
  style and copy-animation setting (#712).
- Speed up startup by skipping unused GPU pipelines and compiling them
  concurrently on RADV (#687, #708).

### Fixed

- Keep the session picker from covering the destination terminal and stop
  tab motion glitches when switching sessions (#691, #695).
- Resize terminals properly when entering or leaving fullscreen (#699).
- Preserve recent files in Insert Path, and fix the foreground check in
  Go to Directory (#702, #706).
- Prevent stalls when pasting images into X11 panes, and keep mouse
  reports from overtaking a pending paste or dropping releases during a
  disconnect (#694, #707, #711).
- Show accurate host labels on script questions, and keep script questions
  from interrupting an active pane drop (#690, #693).
- Show a notice when Review Host Key is clicked while a host test is
  already running (#698).
- Apply valid Rex records up to 1 MiB cleanly whether they arrive whole or
  in chunks (#700).

## [0.1.10] - 2026-11-29

### Added

- Drag tiled pane headers onto other panes to split or swap them (#659).
- Add Show in Folder to download cards (#675).
- Add the Antigravity program mark and show known program marks in
  Integrations (#662, #663).

### Changed

- Skip record scanning for plain terminal output to reduce overhead
  (#661).

### Fixed

- Fix mixed clipboard pastes into Wayland panes and OSC 52 copies from the
  focused pane (#658, #686).
- Fix spacing between host groups in the sidebar (#665).

## [0.1.9] - 2026-11-28

### Added

- Show recovery options (Retry, Change Host, Edit Host) when a startup
  connection fails (#651).
- List tailnet machines in Add Remote Host (#648).
- Add per-host permissions for script questions (#650).

### Changed

- Replace the app icon with the new logo and remove unnecessary ellipses
  from labels (#652, #654).

### Fixed

- Block OSC 52 clipboard writes from background panes (#646).
- Make Navigate Back follow the server's focus history (#647).

## [0.1.8] - 2026-11-28

### Added

- Support `rex open` for URLs and remote files, qualifying Rex API r25
  (#362, #370).
- Add Upload to Pane Folder, Download from Pane, and desktop file drop
  onto panes over bounded file transfers (#403, #425, #477, #576).
- Paste clipboard images into terminal panes (#636).
- Add Smooth Scrolling and Smooth Terminal Resizing with local pane reflow
  (#436, #559, #568, #571).
- Migrate themes, colors, and fonts from your Ghostty config, edit
  extended theme palettes, tint with theme, and choose selection
  foreground and background colors (#369, #411, #417, #426, #539, #562).
- Add Links That Open Apps and Trusted Links to control non-web link
  schemes (#421, #476).
- Add a dock launcher badge for unseen program activity (#422, #560).
- Add Restart Server, Startup Command for new local terminals, Scroll to
  Top/Bottom, Resize Pane, Send Key, Dismiss Notice, View Activity, and
  one-shot key modes (#373, #375, #408, #459, #461, #484, #508, #509).
- Add a corner for minimized floating windows, program colors on pane
  padding and headers, Prefer Generated Titles, configurable icon finish,
  and an App Version section in Settings > General (#372, #404, #406,
  #409, #424, #541).
- List installed font faces in Font Style, add action keywords to palette
  search, and add theme tiles and an agent chooser to onboarding (#474,
  #551, #567, #587, #591).
- Add palette arguments for settings, themes, appearance mode, Mute Tab,
  Mark as Unread, Focus Pane wrap, and session collapse actions (#398,
  #405, #462, #464, #481, #491).
- Add Fedora x86-64 RPM packages and Linux AArch64 tarballs (#397, #418).

### Changed

- Raise the minimum supported Rex API revision to r20 (#364, #381).
- Mark a tab done when its program exits, and let each of the four status
  activity switches control tabs, Activity, progress, and alerts (#356,
  #407).
- Expand Sound Volume to 0-200% with presets, add step chips to
  confirmations and script questions, and remove duplicate root host rows
  from the palette (#355).
- Remove the sliding pane outline, fade selection paper in inactive panes,
  and show the local host label on the toolbar session chip (#376, #457,
  #512).
- Make Install Rex for Agents local-only and add the New quick switcher
  option under Settings > Developer (#475, #572).
- Reduce per-glyph terminal redraw cost (#415).

### Fixed

- Fix keyboard and mouse input issues: Alt layout characters, AltGr
  bindings, Num Lock keypad navigation, kitty key-up events, held shortcut
  repeats, `init.lua` physical key names, SGR pixel mouse coordinates,
  wheel scrolling, overlapping mouse buttons, slow-connection drags, and
  copy-mode key routing (#465, #488, #522, #544, #577, #614, #617, #618,
  #622, #627, #628, #633).
- Fix desktop notifications: deduplicate across windows, respect focus
  across windows, raise the window on Wayland when clicked, and keep
  clicks working after switching hosts (#454, #463, #467, #482, #483,
  #510).
- Fix connection and transfer issues: system TLS certificate trust,
  stalled terminal streams, queued input across reconnects, forwarded TCP
  hangs, SSH reconnect observer wake, stale SSH agent status, symlinks in
  folder transfers, and dropping transfers on close (#359, #453, #460, #590,
  #592, #593, #595, #597, #645).
- Fix UI and Settings issues: Wayland startup tokens, X11 minimum window
  sizes, focus after Move Tab to New Window, Find bar arrows and Find Next
  direction, tab layout and sidebar behavior, Kitty image tile seams,
  theme and shortcut saving, and `rex-tui` leaving `wl-copy` running
  (#358, #400, #458, #468, #469, #470, #471, #480, #485, #487, #511,
  #513, #514, #515, #516, #517, #518, #519, #520, #521, #523, #524, #526,
  #538, #540, #543, #545, #546, #547, #548, #550, #552, #561, #566, #570,
  #588, #589, #594, #615, #616, #619, #620, #623, #624, #625, #626, #630).

## [0.1.7] - 2026-11-27

### Added

- Add the Theme editor with live preview, revert, and import for Ghostty
  and iTerm `.itermcolors` files (#351).
- Add the Rex Diagnostics window (`Ctrl+Shift+Alt+D`) with binary details,
  server facts, and an API console (#343).
- Add Show Program Resume on API r24 servers to inspect saved pane records
  (#342, #347, #353).
- Reorder tabs by dragging them in the toolbar or sidebar (#346).
- Redesign Settings > Terminal with a searchable font picker, numeric
  weight, and Advanced Font Settings preview (#345).
- Add step chips, presets, and host lists to secondary palette steps
  (#344).

### Changed

- Align sidebar, split, close, zoom, and tab animation timings (#349).

### Fixed

- Apply remote host title, process, and status updates in the sidebar
  without extra reads, recover faster after SSH forward rebuilds, and land
  on a tab picked during a session switch (#348).

## [0.1.6] - 2026-11-27

### Added

- Search all controls and shortcuts in Settings with page filtering and
  scroll-to-row highlights (#338).
- Filter sidebar hosts with All Hosts, Online Hosts, or per-host
  checkboxes; hidden hosts stop background watching (#331).
- Add hover cards and context menus to Activity rows, and show Mark as
  Read on tabs with done or unread marks (#336).
- Add per-status notification pages with enable, sound, and volume
  controls (#333).
- Rework Customize panes with dual padding steppers, highlight color
  swatches, opacity slider, and Surface/Content inactive fade choices
  (#335).

### Changed

- Fade the active pane highlight by default instead of sliding it (#337).

### Fixed

- Show the chosen host icon in the sidebar header and update it on edit,
  match sidebar top pane padding to the sides and bottom, and display real
  agent marks in Settings > Integrations (#337, #339).

## [0.1.5] - 2026-11-26

### Added

- Redesign the sidebar with resizable width, hover actions, pill selection,
  host rows with session actions, Move Session Up/Down, and bottom New
  Session and Add Remote Host buttons (#315, #317, #323).
- Add Move Tab to New Window (API r22+), Move into Current Tab, and tab
  hover cards listing each pane's program and directory (#312, #324,
  #326).
- Move Change Session, Rename Pane, and Add Remote Host into palette
  steps, let `Esc` clear the query first, and bind `Ctrl+Enter` to edit a
  row's shortcut (#310, #316).
- Redesign Settings > Shortcuts with multi-key bindings, key filtering,
  Lua export, and new defaults (`F11` Full Screen, `Ctrl+Shift+.`
  Activity, `Ctrl+Alt+[`/`]` Focus Previous/Next Pane) (#321).
- Group Activity rows under Blocked, Error, Working, and Done, and let the
  Activity button swap the sidebar list (#318, #319).
- Add tooltips with shortcut hints, empty-toolbar context menus, remote
  host drag reordering and disconnect/reconnect, and updated Interface,
  Tabs, Integrations, and Developer settings (#313, #314, #322, #325).

### Changed

- Clicking a session label in the sidebar collapses it; click a tab to
  switch sessions.
- Remove the breadcrumb row above panes in sidebar layouts, and turn
  Developer Mode off by default.

## [0.1.4] - 2026-11-26

### Added

- Add Undo Close (`Shift+Super+T` or `Ctrl+Alt+Shift+T`) to restore the
  last closed pane, tab, or session on API r20+ servers (#300).
- List every connected host's sessions and tabs in the sidebar without
  triggering automatic SSH logins (#295).
- Show compact program status dots, progress pies, and working dots on
  tabs without shifting tab width (#306).
- Dim non-matching text in Find, show a `1/4` match counter, move the copy
  mode badge to the bottom right, and open Find with `/` in copy mode
  (#309).
- Add Quit Rex (`Ctrl+Shift+Q`), Rex Help, About Rex, Copy Version Info,
  and Copy Debug Info (#307).
- Reorganize Settings > General and remember the last open page, add
  Server Version and live uptime to Settings > Server, and offer New
  Session when a session picker filter has no match (#304, #305, #308).

### Changed

- Skip close confirmations on API r20+ servers where Undo Close is
  available, and stop marking tabs on background bells.

## [0.1.3] - 2026-11-26

### Added

- Support Rex API r20 through r24 servers, including zoomed tiled panes
  behind floating panes and tabs moved between sessions (#251).
- Redesign the tab strip so only the active tab is raised and tabs shrink
  before scrolling, and show pane header controls on focus or hover with
  `Ctrl+Alt+Enter` (Float/Dock) and `Ctrl+Shift+M` (Minimize) (#297,
  #298).
- Group command palette results with one row per setting value, add
  per-host New Session buttons and `Ctrl+1`-`Ctrl+9` numbering in the
  session picker, and show a globe and host name for remote sessions in
  the toolbar (#249, #253, #296).

### Changed

- Make `Ctrl+Shift+S` toggle between toolbar and sidebar layouts, and let
  user shortcuts override conflicting defaults.

### Fixed

- Show an error immediately for a corrupt snapshot instead of leaving the
  pane loading (#252).

## [0.1.2] - 2026-11-26

### Added

- Draw Kitty graphics images placed with Unicode placeholders (such as
  `kitten icat --unicode-placeholder`, yazi, and tmux).

### Changed

- Decode pane snapshots once instead of per chunk, reducing scrollback
  attach time, idle VRAM usage, and full-screen redraw CPU.

## [0.1.1] - 2026-11-26

### Added

- Draw inline Kitty graphics images in `rex-gui` panes (#227).
- Add a session context menu in the sidebar and session picker, close a
  session when its last tab closes, and show New Tab and Close Session on
  empty sessions.
- Add `scripts/install-release.sh` to install releases without building.

### Fixed

- Fix selection highlight lag in the session switcher, Activity popover,
  and context menus.

## [0.1.0] - 2026-11-25

### Added

- Initial release of `rex-gui` and `rex-tui` (renamed from rex-linux)
  (#128).
- Reopen the last host and session on launch, add `--version`, and support
  `session.select` with an optional `window_id` (#133, #165, #166).
- Add Go to Anything across all sessions, tabs, panes, and programs, expose
  every setting as a palette row and action, and display `init.lua` key
  bindings in the palette (#157, #162, #168, #172).
- Add Mute Tab, Mark as Unread, persistent done/failed tab marks, progress
  pies in sidebar tabs, and Activity percentages (#150, #171, #175).
- Add bottom and right toolbar layouts, sidebar text size, Back and
  Forward buttons, and copy mode search and selection in both `rex-gui`
  and `rex-tui` (#153, #174, #191).
- Add settings for Focus follows mouse, Autobalance splits, Ligatures,
  Font weight (including variable fonts), Render bold and italic, active
  pane highlight, shadows, progress bars, padding, inactive-window fade,
  blink interval, selection corners, copy shine, recent paths, and
  blocked-tab motion (#145, #154, #173, #184, #200).

### Fixed

- Fix sidebar highlight alignment at fractional display scales, tiled pane
  highlights under floating panes, sidebar menus on other sessions' tabs,
  Shift on symbol keys, shortcut hints, `rex.ui` prompt truncation and
  matching, unknown block placeholders, and `rex-tui` modified keys and
  floating pane frames (#131, #143, #144, #147, #149, #156, #167, #185,
  #186, #190, #193, #194, #197, #198, #201, #202).

# Dragging a local file into another app

On Wayland or local X11, drag one file from Rex's file browser beyond the
window and release it over an app that accepts file copies. This needs
**This Computer** and Rex API r55 or later. Wait for the file name to
appear before leaving the window. If the checks haven't finished at the
first crossing, Rex Ox makes no offer. A late reply can't start a drag.

Rex Ox offers the file's local path as a `text/uri-list` with the copy
action only. It doesn't move, upload or download the file. On Wayland the
receiving app can request the URI before you release the button. On X11
Rex Ox waits for release and acceptance. The URI names a path, not a
snapshot: if someone replaces the file after handoff, the recipient can
open the replacement.

If the app can't take the drop, drag a local copy from your file manager.
For a remote file, first use **Download from Pane…** in a terminal pane on
that host. [Dragging a path into a shell](desktop-app.md#dragging-a-path-from-the-file-browser)
is a separate operation and works on both display backends.

## Which files qualify

- The pane must be a `com.superlogical.fs.browser` created by
  `com.superlogical.fs` on the configured local Unix server. The pane must
  advertise dragging and have the server's nonempty host ID. Guest panes,
  TCP and SSH connections don't qualify.
- The client asks `com.superlogical.fs.drag` about the pressed cell only
  after Rex accepts the press. The reply must name one file in the folder
  shown on screen. A `~` prefix must expand to the client's home folder.
  Truncated names, ambiguous rows, unsafe path components and link targets
  don't qualify. The client never opens a source `ref`.
- Before inspecting the path, the client checks who owns the connected
  Unix socket's other end. The PID from `server.status` must hold that
  socket and share the client's account, filesystem root and mount
  namespace. A matching host ID alone doesn't establish this.
- The file must be readable, owned by your account and have one link. Rex Ox
  rejects symlinks anywhere in the path, special files, set-ID files and
  files writable by other accounts. Folders must belong to you or root and
  exclude other writers, except for root-owned sticky directories. The
  filesystem check accepts ext, XFS, Btrfs, tmpfs, overlay, F2FS and ZFS.
  Unknown filesystem types and unavailable kernel checks fail closed.

## When the desktop takes over

The first held motion outside the window checks the original native press,
connection, painted focus, grid, cell, folder and row. The background check
has a one-second budget. You have up to 30 seconds from the start of that
check to leave the window. The client checks the server again and compares
the path with the open file's identity and timestamps before handoff. It
requires a cached lookup with `openat2` and rejects stale results.

If the desktop takes the drag, the label disappears. Returning to a Rex Ox
window doesn't turn the export into an incoming file drop. A trailing
release can't type a path into a shell. If the platform refuses the
handoff, the original in-window gesture keeps its usual release and
cancellation rules.

The Wayland source uses the original surface and left-button press serial.
It answers only `text/uri-list` requests for the active source and gesture.
Completion or cancellation retires that source once, even with a modal
open. Closing the source window also retires it.

## X11 limits

X11 needs a Unix socket to the display and a held left button on the same
XInput pointer that started the drag. Rex Ox checks the window under the
pointer and offers only copy to direct XDND targets, version 3 or later.
Returning to a Rex Ox window cancels the export. Press Esc to cancel.

Rex Ox uses `XdndSelection`, never the clipboard or primary selection.
The window that accepted the release position can request the URI once,
with the drop timestamp. For a helper window, the X Resource extension
must confirm it belongs to the same X connection. Apps that need a proxy
or the URI during hover won't receive the file. Rex Ox stops after two
seconds without a status or finish reply, or 30 seconds in total.

Use a trusted X display. X11 can't authenticate the app behind a window
or distinguish all injected input from physical input. Other clients on
the display can observe window properties. Once the recipient has the
URI, cancelling the drag can't take it back.

# Client scripts (`client.set_script`)

What a client's own Lua scripts do on a Rex server, observed on 2026-11-25
against isolated servers. Neither client calls `client.set_script` today.
This page records what rex-gui or rex-tui would get from such a script.

| Server | Build | Negotiated revision |
| --- | --- | --- |
| Historical build | 0.0.1793420730-g6d0d9a | r9 |
| Preview at the time | 0.1.0-preview.23 | r19 |

The two servers gave the same answer to every question below. The probe
used two clients, A and B, and two sessions, `s1` and `s2`. A attached to
`s1` only; B attached to both. A's script was:

```lua
rex.on("window_created", function(ctx, ev)
  rex.session.set_label{ session_id = ctx.session_id, label = "A-saw-" .. tostring(ev.window_id) }
end)
rex.bind("ctrl+g", function(ctx, ev)
  rex.session.set_label{ session_id = ctx.session_id, label = "A-ctrl-g" }
  return true
end)
```

Each handler check opened a window and waited up to 4 s for the session's
label to name that window, so a late run from an earlier check can't pass
for a new one.

## Answers

**Loading.** `rex.on` and `rex.bind` load without diagnostics. The result
lists `ctrl+g` in `bindings`. A `rex.action{…}` loads with the warning
"1 action defined here is not offered anywhere. Actions in a client script
run from a later version of Rex", so neither tested build offered those
client-script actions.

**1. Handlers run.** A's `window_created` handler ran when B opened a window
in `s1`, where A was attached, even though B caused the event.

**2. A's script stays A's.**

- B's `ctrl+g` in `s1` came back `handled: false`, and `ctrl+g` isn't in
  B's `client.keymap`.
- A's `ctrl+g` came back `handled: true` and ran the function.
- A window B opened in `s2`, where A isn't attached, didn't run A's handler.

**3. Lifetime.** On both builds the script followed the client ID, not the
connection.

| What happened to A | Handler | A's binding |
| --- | --- | --- |
| Transport dropped without a close frame, still within the server's 60 s hold | ran | — |
| Resumed (`resumed: true`) | ran | kept |
| Dropped for 70 s, then the resume refused (`resumed: false`, a new client) | didn't run once the hold expired | gone |
| Server restarted, old token sent (`resumed: false`) | — | gone |

A client that gets `resumed: false` has to load its scripts again.

**4. Replacing.**

- A replacement with a syntax error fails with `bad_request` ("bad.lua at
  EOF: syntax error"), and the scripts already loaded keep running.
- `scripts: []` succeeds with an empty result and unloads them: the handler
  stopped and the binding left `client.keymap`.

**5. Revision comparison.** No difference between r9 and r19 on any of the above.

## Still unknown

- Whether client-script actions arrive in a later revision, and how they'll
  be offered: in the palette, through `client.keymap`, or to other clients.
- How a client script's errors at run time reach the client. The probe saw
  only load-time diagnostics.
- Scripts run on the server, as the server's account, on whichever host the
  client is connected to. Nothing here was tested across a remote host.

The probe and its raw results are not part of the repository.

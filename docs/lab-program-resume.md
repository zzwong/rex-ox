# Check Program Resume across a Rex server restart

Use a disposable lab, not the installed Rex server. This exercise needs Linux
Rex preview.25, an r24-capable rex-gui, Bash, and Python 3. Start with fresh
state and restore **on**; only the lab's trust rule is changed. The server, not
the client, decides whether to run a record. The synthetic fixture only appends
one line to `restored.count` if the server runs its resume invocation.

For the released Pi binary, see [Program Resume with Pi v1.7.0](lab-program-resume-pi.md).

## Set up the lab

From the repository root, set `REX24` to the preview.25 binary and run:

```sh
export TMPDIR=/var/tmp
scratch=$(mktemp -d "$TMPDIR/rex-ox-resume.XXXXXXXX")
export TMPDIR="$scratch" SHELL=/bin/bash
lab() { python3 -I -B tools/lab/lab.py resume-a "$@"; }
d=$(lab path)
mkdir -p "$d/home/bin"
# On Linux Rex checks the executable of the reporting process, not the name
# of an interpreted script. Give a lab-local copy of Python a synthetic name.
install -m 755 "$(realpath "$(command -v python3)")" "$d/home/bin/resume-demo"
export PATH="$d/home/bin:$PATH"
cat > "$d/init.lua" <<'LUA'
rex.set("resume.defaults", false)
rex.set("resume.trust.resume_demo", {
  command = { "resume-demo", "-I", "fixture.py", "--restored" },
  dir = "~",
})
LUA
workspace() {
    mkdir -p "$1"
    cp tools/lab/program_resume_fixture.py "$1/fixture.py"
    touch "$1/.resume-demo-workspace"
}
workspace "$d/home"
lab server start --rex "$REX24" --restore
lab rex config check "$d/init.lua"
lab rex version
target/debug/rex-gui --version
lab session eligible -- /bin/bash --noprofile --norc -i
lab rex send -s eligible "resume-demo -I fixture.py$(printf '\r')"
lab relay start --audit-resume
lab x11 start
lab gui start --bin target/debug/rex-gui --session eligible --relay
```

`reporter.pid` and `osc-supported` appear in the workspace; expect `1` for
OSC support. Retain only whether the PID survived, not its value. Run test CLI
commands without `--relay`, so `logs/relay.log` counts only rex-gui. In the
GUI, open **Show Program Resume** from the palette (Ctrl+Shift+P) or the focused
pane's context menu. Opening the card triggers a lookup on r24 or later;
keep it closed for the reconnect and restart measurements.

## Check the client-only reconnect and live events

1. Record the line count of `"$d/logs/relay.log"`, then use `lab gui stop` and
   the same `gui start` command. Read `reporter.pid` again and check that the same
   PID is still alive. `restored.count` must still be absent. Inspect the new
   relay traffic for the welcome revision and the request counts. There must
   be no program or pane launch, terminal input, or records lookup. In
   particular, distinguish `block.method/resize` from `block.method/write`.
2. `lab relay hold com.superlogical.terminal.program_resume_records 5000`.
   After the relay logs the setting, open the card. While its reply is held,
   `touch "$d/home/report"`. The card must show `resume-demo`, **Chosen** and
   **Trusted** without waiting for the records reply. `touch "$d/home/clear"`
   must change it to **Nothing to resume**. The relay's `report` and `clear`
   events must have the same block tag as the deliberate read and report
   `commands=0`. When the held reply is released, the cleared card must not
   change back. Confirm that the relay held and released the response on
   the same connection that requested details for that block. Use Esc to
   dismiss the card and `touch "$d/home/report"` to retain an eligible record
   again. Capture the card before restarting and close it.

## Restart the server with all four outcomes

```sh
for case in cleared declined closing; do workspace "$d/home/$case"; done
for case in cleared declined; do
    lab session "$case" -- /bin/bash --noprofile --norc -i
    lab rex send -s "$case" "cd $case; resume-demo -I fixture.py$(printf '\r')"
done
lab rex split -s eligible --label closing -- /bin/bash --noprofile --norc -i
lab rex send -s eligible -b closing "cd closing; resume-demo -I fixture.py$(printf '\r')"
```

Wait for all three reporters and their `report` events. Open the card in the
closing pane to verify its record; its lookup must have that pane's block tag,
not the original pane's. Close it with `lab rex block close -s eligible closing`.
The relay must show `block_closed` for that tag and the card must dismiss.
`touch "$d/home/cleared/clear"` and wait for the empty snapshot. Check that
`declined` has a chosen, trusted record before moving its working directory
with `mv "$d/home/declined" "$d/home/declined-moved"`.

Record the log offsets, leave the GUI and relay running, and restart on the
same state directory:

```sh
lab server stop
lab server start --rex "$REX24" --restore
```

After the GUI reattaches, count the new relay requests before opening any
card; again expect no launch, terminal input or records lookup. Expect the
eligible reporter PID to be gone, `restored.count` to have one line in its
workspace, and no marker in the cleared, closing or moved workspaces. Check
that `eligible` has only its original pane. The server log should show one
saved program resumed and one declined with `reason=dir_gone`. The cleared
and declined panes should have shells, and their cards should say **Nothing
to resume**. The eligible pane also shows an empty card after its marker-only
program exits without reporting. Capture that card: it is not a receipt for a
successful restore. Move the declined directory back and restart again without
reporting in those panes. The declined marker must still be absent and the
eligible marker must still have just one line.

For either measured operation, set `before=$(wc -l < "$d/logs/relay.log")`
just before the stop. Set `after=$(wc -l < "$d/logs/relay.log")` once the
workspace is usable again, before opening a card. Count only that slice:

```sh
awk -v lo="$before" -v hi="$after" \
    'NR > lo && NR <= hi && /control up request/ {print $7}' "$d/logs/relay.log" |
    sort | uniq -c
```

Investigate any `other` or `block.method/other` entries before claiming a
zero count. Inspect server logs locally; retain only scrubbed counts,
reasons, version/profile metadata, and synthetic screenshots.

## Check another host, a timeout, and unsupported revisions

- For a mixed-revision host switch, the second server must top out at r20
  through r23 (for example, snapshot.2564 at r21, if available). The client
  cap applies to all hosts, so it cannot simulate this mix in one client.
  Set up a second lab with a separate state directory and relay. Give it a
  distinct session and start its relay with `--audit-resume`. Set `toolbar_layout` to `left` in the
  first lab's `gui start --settings`, and add the second relay to
  `remote_hosts`: `[{"id":"lab-b","name":"Lab B","address":"unix://<second relay socket>"}]`.
  Start a new eligible reporter on the first host, hold its one records
  reply for about six seconds, and select the second host's tab in the
  sidebar before the hold expires. Open the card on the second host: the
  unsupported line must remain once the relay releases or drops the old
  reply. In the lab, the switch closed the old workspace connection, so the
  relay dropped the reply. Expect no argument reveal or records request on
  the second host. Identical block IDs on
  different hosts and out-of-order events are covered by the core model's
  tests; do not copy a server's state to force identical IDs.
- On the r24 pane, hold a deliberate lookup for 19 seconds. Wait past the
  15-second deadline with the card open; it should show **Details unavailable**.
  When the reply is released, it should stay unavailable and send no new
  lookup. No restore outcome or arguments should appear.
- In a fresh preview.25 lab, use `--api-revision 23` on `gui start`.
  Check that the GUI negotiates r23, shows **This server doesn't report
  Program Resume**, and sends zero records lookups. This pins the client
  connection, not the server's OSC support.

Finish with `lab down` and `lab check` for each lab, then delete the private
scratch directory. Never attach a log, state directory, or token-bearing
capture. Attach only checked screenshots of the synthetic GUI.

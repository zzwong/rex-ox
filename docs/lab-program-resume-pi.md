# Program Resume with Pi v1.7.0

The Linux x86-64 release of Pi v1.7.0 reported and resumed both the plain
and read-only fixtures on Rex 0.1.0-snapshot.2683 with restore enabled.
A report with an unmatched tool selection left a shell after restart.
rex-gui 0.1.7 (`273ff3d`) negotiated r25 on X11.

The [official Pi archive][release] was `pi-linux-x64.tar.gz`. Its verified
SHA-256 was `42f7ed67e83f727fe51dd2746d50dc45c7d1784159a9518296a282402ac68f4a`
and the extracted executable printed `1.7.0` from `pi --version`.

## Receipts

Each case had its own Rex state, Pi profile, and working directory. In the
table, `<id>` stands for that case's synthetic Pi session UUID. The before
and after card observations are from deliberately opening **Show Program
Resume** with arguments hidden.

| Case | Pi report before restart | Rex admission | Process and session after restart | rex-gui card before → after |
| --- | --- | --- | --- | --- |
| Plain | `pi --session <id>` | Trusted by `pi_plain` | Rex logged one saved-program launch. A new Pi process opened the same session ID and file in the fixture directory with `read`, `bash`, `edit`, and `write` active. Pi reported the same command again. | **pi · Chosen · Trusted** → **pi · Chosen · Trusted** |
| Read-only | `pi --session <id> -t read,grep,find,ls` | Trusted by the literal `pi_readonly` rule | Rex logged one saved-program launch. A new Pi process opened the same session ID and file in the fixture directory with exactly `read`, `grep`, `find`, and `ls` active. Pi reported the same restricted command again. | **pi · Chosen · Trusted** → **pi · Chosen · Trusted** |
| Unmatched restriction | `pi --session <id> -t read` | Report present and chosen, trust declined with `flags_differ` in the server log | Rex restored a zsh shell in the fixture directory. Zero saved-program launches and zero Pi startups after restart. The fixture file still contained its original message. | **pi · Chosen · Not trusted** → **Nothing to resume** |
| Untouched prompt | No report or persisted session file | No record to evaluate | Rex restored a zsh shell in the fixture directory. Zero saved-program launches, Pi startups, and persisted Pi sessions after restart. | **Nothing to resume** → **Nothing to resume** |

The server restored the same Rex session and pane in each case. The original
Pi process exited. The recovered Pi processes used the released executable,
matched the fixture session ID and file, and displayed the inert message.
The seeded entries remained intact. Pi appended startup metadata. The
tool check read Pi's active selection without submitting a prompt or
invoking a tool.

The relay saw 18, 18, 17, and 17 GUI requests, respectively, between
server shutdown and reattachment, before the deliberate card lookup.
None launched anything, sent terminal input, or read the Program Resume
records. The card's **Chosen** and **Trusted** labels describe the current
report. The server log and the new Pi process establish the restart
outcome.

## Flags-table comparison

A fifth lab used only a rule with the prefix `pi --session <id>`, a dropped
`--session` flag with one value, and a kept `-t` flag with one value. It
launched Pi with `-t read,grep,find,ls`. The released Linux executable's
`/proc/<pid>/cmdline` retained the session and tool arguments both before
and after restart. Rex trusted the report under `pi_flags`, logged one
saved-program launch, and reopened the same Pi session with the same four
active tools. The card showed **pi · Chosen · Trusted** both times with
arguments hidden. The relay saw 17 GUI requests during restart and zero
launch, input, or resume-lookup requests.

The [upstream implementation report][pi-flags] observed overwritten
arguments with its Node build. The flags-table result here applies to the
packaged Linux x64 binary with snapshot.2683. The primary restricted case
used a literal rule that names the exact permitted tool selection.

## Repeat the qualification

1. Use a private scratch directory under `/var/tmp`, a lab server binary,
   and the [release checksums][checksums]. Verify the archive before
   extracting it. Put its directory first in the lab's clean `PATH` so
   Rex resolves the reported `pi` to the same binary on restart. Run
   `pi --version` with a disposable HOME.
2. Start each lab with a clean environment, `PI_OFFLINE=1`, and no
   provider credentials or inherited Pi profile overrides. For both server
   starts, this run put the lab server in a loopback-only network namespace
   with `unshare --user --map-current-user --net`; lab clients connected
   over its filesystem Unix socket. Use the lab's default
   `$HOME/.pi/agent` for Pi, where `HOME` is the lab's disposable home.
3. For each persisted case, seed a [v3 JSONL session][format] in the default
   profile's `sessions/<encoded-cwd>/` directory. Pi encodes a Linux
   working directory by removing its leading slash, replacing remaining
   slashes and colons with hyphens, and wrapping it in `--`. Give the
   file a UUID session header with the fixture directory as `cwd` and one
   inert user message with a null parent. Use the same directory to launch
   Pi. The untouched-prompt control starts without a file or session flag.
4. Disable built-in trust rules with `rex.set("resume.defaults", false)`.
   Add the two literal rules below to the lab's `init.lua`, substituting
   the fixture UUID and directory locally. Start the lab with
   `lab server start --rex "$REX25" --restore` and check the rules with
   `lab rex config check "$labdir/init.lua"`.

   ```lua
   rex.set("resume.trust.pi_plain", {
     command = { "pi", "--session", "<fixture-id>" },
     dir = "<fixture-directory>",
   })
   rex.set("resume.trust.pi_readonly", {
     command = { "pi", "--session", "<fixture-id>", "-t", "read,grep,find,ls" },
     dir = "<fixture-directory>",
   })
   ```

5. Create one shell pane in the fixture directory. Start the relay with
   `lab relay start --audit-resume`, then start X11 and run
   `lab gui start --bin target/debug/rex-gui --session "$case" --relay`.
   Use `exec` in the pane to launch Pi with the case's arguments. Read
   `lab rex block call -s "$case" program_resume_records` locally and open
   the card with **Show Program Resume**. Keep it closed during the restart
   and leave the GUI and relay running.
6. Stop the lab server and start it again with `--restore` on the same
   state. Check the saved-program launch count and rule in the server log.
   Use `lab rex block call -s "$case" process` for the pane's foreground
   process and working directory. For Pi identity and tools, this run
   loaded a startup observer from the disposable profile's `extensions`
   directory. It compared `ctx.sessionManager.getSessionId()`,
   `ctx.sessionManager.getSessionFile()`, and `process.cwd()` locally and
   read the active tool names with `pi.getActiveTools()`. It registered
   no tools and added no launch arguments.
7. Once the GUI reattaches, open the card again. Keep only scrubbed
   outcomes and cropped screenshots with arguments hidden. Run `lab down`
   and `lab check` for each lab, then remove the disposable state.

[release]: https://github.com/earendil-works/pi/releases/tag/v1.7.0
[checksums]: https://github.com/earendil-works/pi/releases/download/v1.7.0/SHA256SUMS
[format]: https://github.com/earendil-works/pi/blob/v1.7.0/packages/coding-agent/docs/session-format.md
[pi-flags]: https://github.com/earendil-works/pi/pull/12602

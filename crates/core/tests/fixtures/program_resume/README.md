# Program Resume fixtures

## Events

`preview.25.json` contains the event sequence received by `rex-core` from a
Linux Rex **0.1.0-preview.25** lab negotiated at **r24**. The disposable lab
used a fresh server state directory and `--restore=true`; with the lab default
`--restore=false`, the terminal did not expose `OSC7577_TOKEN` and there were no
Program Resume events. Nothing was restored or launched from the records.

The synthetic program reported two harmless records, replaced one, and cleared
both. The fixture preserves the actual field names, types, nesting, omission
of false flags, and empty array. It wraps the `seq` and event payload received
from `rex-core` in the normal control `event` envelope. Session and block IDs,
owner values, and timestamps were replaced with synthetic values. It contains
no command or token.

The [terminal events reference][events] defines `report`, `clear`, `rejected`,
`owner_exited`, and `rules_changed`. Only `report` and `clear` were captured;
the other reasons and a `trusted: true` record are covered by synthetic tests.
The reference lists the record's `owner`, `program`, `cwd`, `reported_at`,
`chosen`, `trusted`, `rule`, and `untrusted_reason` fields, with false or empty
fields omitted. The decoder limits snapshots to eight records (the documented
records-method limit) and projects bounded bare program names, source, a
fixed refusal category, a validated report or detection time, and independent
chosen and trust verdicts.

## Records reply

`preview.25-records-reply.json` is the full successful control response to
`com.superlogical.terminal.program_resume_records` on Linux Rex
**0.1.0-preview.25**, negotiated at **r24** in a separate lab with fresh state
and `--restore=true`. The request named the terminal's `session_id` and
`block_id` and omitted `args`. The response has `type: "response"`, `id`,
`seq`, and `payload`; the array is directly at `payload.records`, with no
additional wrapper. A query before either report returned `payload.records: []`.

Two POSIX processes in the same terminal made valid OSC 7577 reports. The
populated reply matched the two-record `program_resume_changed` event except
that each reply record includes `command`, an array of argument strings with
the program first. The fixture retains the server's record order and omitted
flags. Owner PIDs, owner names, and report timestamps were replaced; the
commands and working directory were synthetic from the start. No command was
run from either record, and the fixture contains no token.

## Detection and refusal pairs

`snapshot.2742-r{24,25,27}.json` are minimized event and lookup payload pairs
based on lab observations. The pairs omit transport IDs, owner and
working directory, replace times and rule names, and use synthetic commands.
A detected event carries `source` at all three pins; the matching lookup
includes it only at r27. A report with changed arguments has `reported_command`
in the r25 lookup but not the r24 lookup. The r27 pair also shows an OSC
report that was chosen but not trusted.

## Stable replies with retained environment values

`stable-1.0.1-r31.json` contains scrubbed shapes from a Linux Rex Server
1.0.1 lab with a synthetic trusted report. `direct_reply` is the r31
response payload. At r30 the same call omits `env`. `action_reply` is the
`client.action` response payload for the qualified lookup name. It has
`result.records` with the same `env` at both r30 and r31. `live_event` is the
control event envelope. The event omits both `command` and `env` at both
pins. The IDs, owner, path and timestamp are synthetic. The environment
and arguments are test data. Decoder tests use the r31 shape without
raising the revision the clients offer.

[events]: https://www.superlogical.com/rex/docs/reference/events#terminal-events

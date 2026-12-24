"""Allowlisted wire metadata for the Program Resume lab, not a packet log."""

import hashlib
from uuid import UUID

RECORDS = "com.superlogical.terminal.program_resume_records"
RECORD_NAMES = frozenset({"program_resume_records", RECORDS})
REQUESTS = frozenset({
    "client.key", "client.keymap", "client.perform", "client.reply", "data.connect", "hosts.list", "hosts.put",
    "server.version",
    "session.attach", "session.attach_all", "session.bootstrap", "session.list", "session.view",
    "session.create", "session.new_window", "session.new_block", "session.new_tiled_block",
    "session.focus_block", "session.focus_window", "session.own_block", "session.disown_block", "block.close",
    "com.superlogical.fs.download_begin", "com.superlogical.fs.upload_begin",
    "com.superlogical.terminal.upload_begin", "com.superlogical.terminal.drop",
})
BLOCK_METHODS = frozenset({
    "write", "resize", "snapshot", "title", "process", "set_theme", "program_status", "program_status_records",
    "program_resume_records", RECORDS,
})
REASONS = frozenset({"report", "clear", "rejected", "owner_exited", "rules_changed", "detected"})


def block_tag(value):
    if isinstance(value, str) and value.startswith("block:"):
        try:
            return hashlib.sha256(UUID(value[6:]).bytes).hexdigest()[:12]
        except ValueError:
            pass
    return "-"


def known(value, allowed):
    return value if isinstance(value, str) and value in allowed else "other"


def obj(value):
    return value if isinstance(value, dict) else {}


def resume_name(value):
    name = value.strip().lower() if isinstance(value, str) else None
    return name if name in RECORD_NAMES else None


def record_counts(records):
    chosen = sum(obj(record).get("chosen") is True for record in records)
    trusted = sum(obj(record).get("trusted") is True for record in records)
    commands = sum(bool({"command", "reported_command"} & obj(record).keys()) for record in records)
    # Count field presence even for malformed env; never read its names or values.
    env = sum("env" in obj(record) for record in records)
    return f"records={len(records)} chosen={chosen} trusted={trusted} commands={commands} env={env}"


def summary(message, upward):
    message = obj(message)
    payload = obj(message.get("payload"))
    kind = message.get("type")
    if upward and kind == "hello":
        client = obj(message.get("client"))
        observer = client.get("kind") == "other" and client.get("name") == "rex-gui-sidebar"
        return "hello sidebar" if observer else "hello other"
    if upward and kind == "request":
        method = message.get("method")
        normalized = method.strip().lower() if isinstance(method, str) else None
        if resume_name(method):
            method = resume_name(method)
        elif normalized == "block.method":
            inner = resume_name(payload.get("method")) or known(payload.get("method"), BLOCK_METHODS)
            method = f"block.method/{inner}"
        elif normalized == "client.action":
            method = f"client.action/{resume_name(payload.get('action')) or 'other'}"
        else:
            method = known(method, REQUESTS)
        line = f"request {method} block={block_tag(payload.get('block_id'))}"
        if method == "session.new_window":
            return f"{line} key={'present' if 'idempotency_key' in payload else 'absent'}"
        return line
    if not upward and kind == "response":
        # These are shape summaries, not attribution to a preceding request.
        records = payload.get("records", obj(payload.get("result")).get("records"))
        if isinstance(records, list):
            return f"records_reply {record_counts(records)}"
    if not upward and kind == "welcome":
        revision = message.get("api_revision")
        if type(revision) is int and 0 <= revision <= 1000:
            return f"welcome r{revision}"
    if not upward and kind == "event" and payload.get("type") == "session_event":
        event = obj(obj(payload.get("payload")).get("event"))
        block = obj(event.get("payload"))
        tag = block_tag(block.get("block_id"))
        if event.get("type") == "block_closed":
            return f"block_closed block={tag}"
        if (event.get("type") == "block_event" and block.get("creator_name") == "com.superlogical.terminal"
                and block.get("name") == "program_resume_changed"):
            resume = obj(block.get("payload"))
            reason = known(resume.get("reason"), REASONS)
            records = resume.get("records")
            if isinstance(records, list):
                return f"program_resume_changed {reason} block={tag} {record_counts(records)}"
    if not upward and kind == "event" and payload.get("type") == "client_prompt_requested":
        return "client_prompt_requested"
    return None

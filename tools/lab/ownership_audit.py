"""Recording-only metadata for the two-workspace relay, scoped to one socket."""

import hashlib
import re
import socket
import struct

from resume_audit import block_tag, obj


def identity_tag(value):
    if isinstance(value, str) and 0 < len(value) <= 128:
        return hashlib.sha256(value.encode()).hexdigest()[:24]
    return "-"


def block_list(value):
    if not isinstance(value, list) or not value:
        return "-"
    return ",".join(block_tag(item) for item in value)


def workspace_welcomes(log):
    pattern = r"conn (\d+) control down welcome r(\d+) client=([a-f0-9]+) pid=(\d+) (fresh|resumed|invalid)$"
    return [(int(c), int(r), tag, int(pid), state) for c, r, tag, pid, state in re.findall(pattern, log, re.M)]


class OwnershipAudit:
    def __init__(self, pid):
        self.pid = pid
        self.undo_id = None

    @classmethod
    def from_socket(cls, sock):
        # Rex sees the relay PID. The accepted Unix socket identifies the GUI.
        pid, _, _ = struct.unpack("3i", sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        return cls(pid)

    def __call__(self, message, upward):
        message = obj(message)
        payload = obj(message.get("payload"))
        if not upward and message.get("type") == "welcome":
            revision = message.get("api_revision")
            if type(revision) is int and 0 <= revision <= 1000:
                client = obj(message.get("client"))
                resumed = client.get("resumed", False)
                state = "invalid"
                if type(resumed) is bool:
                    state = "resumed" if resumed else "fresh"
                return f"welcome r{revision} client={identity_tag(client.get('id'))} pid={self.pid} {state}"
        if (not upward and message.get("type") == "response" and self.undo_id is not None
                and message.get("id") == self.undo_id):
            self.undo_id = None
            error = message.get("error")
            if error is None:
                return "undo ok"
            return "undo not_found" if obj(error).get("code") == "not_found" else "undo error"
        if not upward and message.get("type") == "event" and payload.get("type") == "session_event":
            session = obj(payload.get("payload"))
            event = obj(session.get("event"))
            rev = obj(event.get("payload")).get("revision")
            if event.get("type") == "session_view_changed" and type(rev) is int and 0 <= rev < 2**64:
                return f"view session={identity_tag(session.get('session_id'))} revision={rev}"
        if upward and message.get("type") == "request":
            method = message.get("method")
            if method == "client.undo_close":
                self.undo_id = message.get("id") if isinstance(message.get("id"), str) else None
            if method in ("session.attach", "session.detach", "session.own_block", "session.disown_block",
                          "session.view", "session.list_blocks", "session.new_window", "session.destroy",
                          "session.close_window", "session.close_layer", "session.close",
                          "session.set_layer_state", "block.close"):
                line = f"request {method} session={identity_tag(payload.get('session_id'))}"
                if method in ("session.own_block", "session.disown_block"):
                    line += " blocks=" + block_list(payload.get("block_ids"))
                return line
            if method in ("session.move_block", "session.float_block"):
                line = f"request {method} block={block_tag(payload.get('block_id'))}"
                if method == "session.move_block":
                    line += " anchor=" + block_tag(payload.get("anchor_block_id"))
                return line
            if method in ("client.key", "session.focus_block"):
                return f"request {method} block={block_tag(payload.get('block_id'))}"
            if method == "session.new_split":
                anchor = block_tag(payload.get("anchor_id"))
                axis = payload.get("direction")
                axis = axis if axis in ("horizontal", "vertical") else "other"
                return f"request session.new_split anchor={anchor} axis={axis}"
            if method == "session.resize_pane":
                before = block_tag(payload.get("before_block_id"))
                after = block_tag(payload.get("after_block_id"))
                return f"request session.resize_pane before={before} after={after}"
            if method == "client.undo_close":
                return f"request {method}"
            if method == "block.method" and payload.get("method") in ("resize", "set_theme", "write"):
                line = f"request block.method/{payload['method']} block={block_tag(payload.get('block_id'))}"
                if payload["method"] == "resize":
                    args = obj(payload.get("args"))
                    grid = [args.get(key) for key in ("columns", "rows")]
                    if all(type(n) is int and 0 < n <= 65535 for n in grid):
                        return f"{line} grid={grid[0]}x{grid[1]}"
                return line
        return None


class RequestAudit(OwnershipAudit):
    """Compare all request names without retaining any arguments or input."""

    def __call__(self, message, upward):
        message = obj(message)
        if upward and message.get("type") == "request":
            name = self.name(message.get("method"))
            if name == "block.method":
                name += "/" + self.name(obj(message.get("payload")).get("method"))
            return "request-name " + name
        return super().__call__(message, upward)

    @staticmethod
    def name(value):
        return value if isinstance(value, str) and re.fullmatch(r"[a-z][a-z0-9_.]{0,63}", value) else "unknown"


class SizeRequestAudit(RequestAudit):
    """Keep every request name and just the approved sizing arguments."""

    def __call__(self, message, upward):
        line = super().__call__(message, upward)
        if line in ("request-name session.own_block", "request-name block.method/resize"):
            detail = OwnershipAudit.__call__(self, message, upward)
            return f"{line} {detail.split(' ', 2)[2]}"
        return line

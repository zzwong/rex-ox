"""Identify a last-tab Close Tab preflight on one workspace control socket."""

from resume_audit import obj
from ownership_audit import identity_tag


HOLD_METHOD = {"close-tab/attach": "session.attach", "close-tab/inventory": "session.list_blocks",
               "close-tab/final-view": "session.view"}
SELECTORS = frozenset(HOLD_METHOD)
PREFLIGHT = ("session.attach", "session.list", "session.list_blocks", "session.view")
CLOSE = ("session.destroy", "session.close_window")


UNDO_KEYS = ("undoable", "undoable_for_secs")


def undo_note(args):
    """Name the Undo Close argument a close sent, so a probe can compare it with the selected revision's."""
    # r20–r32 take the boolean. From r33 the server ignores it without an error, so
    # accepting either form would let a close that cannot be undone pass.
    sent = [f"{key}={args[key]!r}" for key in UNDO_KEYS if key in args]
    return " ".join(sent) or "undoable=None"


def tagged_rows(rows, key):
    return " ".join(sorted(identity_tag(obj(row).get(key)) for row in rows)) if isinstance(rows, list) else "-"


def layout_tags(windows):
    if not isinstance(windows, list):
        return "-"
    tabs = []
    for window in map(obj, windows):
        layers = window.get("layers")
        if not isinstance(layers, list) or any(not isinstance(obj(layer).get("blocks"), list) for layer in layers):
            return "-"
        blocks = [block for layer in layers for block in layer["blocks"]]
        tabs.append(f"{identity_tag(window.get('window_id'))}:{tagged_rows(blocks, 'block_id')}")
    return " ".join(sorted(tabs))


def summary(method, payload):
    if method == "session.list":
        return "sessions=" + tagged_rows(payload.get("sessions"), "session_id")
    if method == "session.list_blocks":
        blocks = payload.get("blocks")
        if not isinstance(blocks, list):
            return "blocks=-"
        placements = [(identity_tag(obj(row).get("block_id")), identity_tag(obj(row).get("window_id"))) for row in blocks]
        return "blocks=" + " ".join(f"{block}:{tab}" for block, tab in sorted(placements))
    view = obj(payload.get("view", payload))
    revision = view.get("revision")
    rev = revision if type(revision) is int and 0 <= revision < 2**64 else "-"
    return (f"session={identity_tag(view.get('session_id'))} revision={rev} "
            f"tabs={layout_tags(view.get('windows'))}")


class ClosePreflight:
    def __init__(self, selector, session, note):
        self.hold = HOLD_METHOD[selector]
        self.reads = PREFLIGHT[:1] if selector == "close-tab/attach" else PREFLIGHT
        self.session = session
        self.note = note
        self.step = 0
        self.pending = None
        self.invalid = False

    def request(self, method, request_id, payload):
        if not isinstance(payload, dict):
            return False
        if self.step < len(self.reads):
            if method != self.reads[self.step]:
                return False
            if method == "session.list":
                if payload:
                    return False
            elif set(payload) != {"session_id"} or identity_tag(payload["session_id"]) != self.session:
                return False
        elif self.step != len(self.reads) or identity_tag(payload.get("session_id")) != self.session:
            return False
        elif method not in CLOSE:
            # With the attach gate, the legacy policy could see the new work in its
            # inventory read and fall back to an addressed close. Don't count that as Keep session.
            if self.hold == "session.attach" and method == "session.list_blocks":
                self.note("unexpected request " + method)
            return False
        if self.pending:
            self.note("ambiguous " + method)
            self.invalid = True
            return False
        self.pending = (method, request_id)
        if method in CLOSE:
            keys = {"session_id", "window_id"} if method == "session.close_window" else {"session_id"}
            if set(payload) not in (keys | {key} for key in UNDO_KEYS):
                self.note("unexpected payload " + method)
            self.note(f"request {method} {undo_note(payload)} "
                      f"tab={identity_tag(payload.get('window_id'))}")
        return method == self.hold

    def response(self, request_id, message):
        if not self.pending or request_id != self.pending[1]:
            return
        method, _ = self.pending
        self.pending = None
        error = message.get("error") is not None
        if method in CLOSE:
            self.note(f"reply {method} " + ("rejected" if error else "accepted"))
        elif error:
            self.note("error " + method)
            self.invalid = True
        else:
            self.note(f"reply {method} " + summary(method, obj(message.get("payload"))))
        self.step += 1

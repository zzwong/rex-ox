"""Keep the kit's scratch paths short enough for the Rex fixture."""

import os

CHECK_PREFIX = "q-"
DEFAULT_SCRATCH = "scratch"
LAB_NAME = "hw"


def require_socket_room(scratch):
    # Budget for tempfile's eight random characters and the longer Rex login socket.
    login_socket = scratch / f"{CHECK_PREFIX}00000000/rex-lab/{LAB_NAME}/rex-run/login-server.sock"
    if len(os.fsencode(login_socket)) > 107:
        raise ValueError("The kit's scratch path is too long. "
                         "Move the kit to a shorter path or use a shorter --scratch path inside it.")

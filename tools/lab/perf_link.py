"""Private transport fixtures for the launch and residency trials."""

import json
import os
import socket
import stat
import struct
import subprocess

from lab import endpoint
from perf_checks import require, same_process
from perf_wire import attachment_proof, process_peers
from terminal_link import BenchRelay, ControlSocket


class RevisionProbe(ControlSocket):
    def accept_welcome(self, message):
        self.negotiated = message.get("api_revision")
        require(message.get("type") == "welcome" and self.negotiated == self.revision,
                "The server did not use the requested API revision. Check the server build and --api-revision.")


def validate_peer(path, pid):
    info = path.lstat()
    require(stat.S_ISSOCK(info.st_mode) and info.st_uid == os.getuid(),
            "The test socket is not owned by the lab.")
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(3)
        conn.connect(str(path))
        peer_pid, uid, _ = struct.unpack('3i', conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        require((peer_pid, uid) == (pid, os.getuid()), "The test socket does not belong to the selected process.")


def network_namespace(outside):
    require(outside and os.readlink("/proc/self/ns/net") != outside and {name for _, name in socket.if_nameindex()} == {"lo"},
            "Loopback testing requires a new network namespace with no other interfaces.")


def private_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def certificates(lab):
    root = lab.dir / "tls"
    root.mkdir(mode=0o700)
    (root / "empty").mkdir()
    (root / "leaf.ext").write_text("subjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n"
                                   "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
                                   "authorityKeyIdentifier=keyid\nsubjectKeyIdentifier=hash\n")

    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=root, env=lab.env(), check=True, timeout=15,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem",
            "-subj", "/CN=Perf Lab CA", "-days", "1", "-addext", "basicConstraints=critical,CA:TRUE",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "leaf.key", "-out", "leaf.req", "-subj", "/CN=127.0.0.1")
    openssl("x509", "-req", "-in", "leaf.req", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
            "-out", "leaf.pem", "-days", "1", "-extfile", "leaf.ext")
    (root / "ca.key").unlink()
    return root


class Link:
    def __init__(self, lab, args, outside_net):
        self.lab, self.args = lab, args
        self.tls = None
        self.requested_delay = args.delay_ms if args.link == "delay" else 0
        self.audit_log = lab.dir / "logs" / "relay.log"
        validate_peer(lab.sock, lab.children["server"].pid)
        with RevisionProbe(lab.sock, args.api_revision, "lab-perf", expected_pid=lab.children["server"].pid):
            pass
        port = None
        if args.link in ("loopback", "tls"):
            network_namespace(outside_net)
            port = private_port()
        if args.link == "tls":
            self.tls = certificates(lab)
        self.relay = BenchRelay(lab, tcp_port=port, audit_perf=True, tls_dir=self.tls)
        self.start()
        scheme = "https" if self.tls else "http"
        self.target = endpoint(lab, True) if port is None else f"{scheme}://127.0.0.1:{port}"

    def start(self):
        self.relay.delay(2 * self.requested_delay)
        self.delay = self.relay.delay_ms
        require(self.delay == self.requested_delay, "The relay did not apply the requested delay.")
        if self.relay.tcp_port is None:
            validate_peer(self.lab.relay_sock, self.lab.children["relay"].pid)

    def mark(self):
        return self.audit_log.stat().st_size

    def tail(self, offset):
        with self.audit_log.open() as stream:
            stream.seek(offset)
            return stream.read()

    def prove(self, offset, session, pid, binary, reply, *, distinct=False):
        require(same_process(pid, binary), "The process was not the selected client. Check the executable path.")
        rows = json.loads(self.lab.rex("api", "call", "session.list_clients",
                                       json.dumps({"session_id": session.sid})))["clients"]
        peers = process_peers(pid, tcp=self.relay.tcp_port is not None)
        proof = attachment_proof(self.tail(offset), rows, peers, self.args.api_revision, reply, distinct=distinct)
        require(proof, "The selected client did not prove its workspace revision and live fixture data path.")
        return proof

    def environment(self, env, trial):
        # An explicit link is the only route to the fixture, even if the client tries This Computer.
        runtime = trial / "no-local-server"
        env["REX_RUNTIME_DIR"] = str(runtime)
        runtime.mkdir()
        if self.tls:
            env["SSL_CERT_DIR"] = str(self.tls / "empty")
            env["SSL_CERT_FILE"] = str(self.tls / ("empty.pem" if self.args.untrusted else "ca.pem"))

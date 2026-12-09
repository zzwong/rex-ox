"""Provide the headless GUI tests with a recording helper and synthetic install."""

import json
from pathlib import Path
import sys
from urllib.parse import urlsplit

FIXTURES = Path(__file__).resolve().parent
sys.path[:0] = [str(FIXTURES), str(FIXTURES.parent)]
from release_manifest import manifest_name
from release_status_bundle import status_program
from release_update_feed import DOWNLOAD, LATEST
from update_feed_fixture import Response, listing, recorder


def endpoint(url):
    parts = urlsplit(url)
    return parts.hostname, parts.path


def helper(status, server):
    inputs = {"sigstore-policy-v1.json": (FIXTURES / "release-proof-policy.json").read_bytes(),
              "discovery-policy.json": (FIXTURES / "discovery-proof-policy.json").read_bytes(),
              "discovery-identity.json": json.dumps(status["identity"]["enrollment"]["discovery"]).encode(),
              "discovery-root.json": b"unused by the recording verifier"}
    program = server.embed_transport(status_program(inputs))
    before, marker, after = program.partition(b'sys.modules["release_install_status"].embedded_main')
    assert marker
    # Only the local install classification, transport socket and proof are
    # synthetic. Use the real helper entry point, check and HTTP decoder.
    fixtures = f'''
import json
_fixture_status = json.loads({json.dumps(status)!r})
_status = sys.modules["release_install_status"]
_feed = sys.modules["release_update_feed"]
_status.inspect = _feed.inspect = lambda *args, **kwargs: _fixture_status
def reject_fixture_proof(*args, **kwargs):
    raise ValueError("unsigned test metadata")
_feed.verify_discovered_release = reject_fixture_proof
'''
    return (before + fixtures.encode() + marker + after).decode()


def main():
    status = json.loads(sys.stdin.readline())
    with recorder() as server:
        version, arch = "1.2.5", status["identity"]["effective_floor"]["arch"]
        tag = f"v{version}"
        manifest = manifest_name(version, arch)
        proof = manifest + ".sigstore.json"
        server.routes[endpoint(LATEST)] = listing(tag, [f"rex-ox-{version}-linux-{arch}.tar.gz", manifest, proof])
        for name in (manifest, proof):
            server.routes[endpoint(f"{DOWNLOAD}/{tag}/{name}")] = Response(body=b"unsigned fixture")
        print(json.dumps(helper(status, server)), flush=True)
        # The GUI drains its tasks before asking for the next snapshot.
        for line in sys.stdin:
            assert line == "requests\n"
            requests = server.drain_requests()
            print(json.dumps([(method, host, path) for host, path, _, method in requests]), flush=True)
    assert not server.requests, f"Unexpected release requests after the last snapshot: {server.requests!r}"


if __name__ == "__main__":
    main()

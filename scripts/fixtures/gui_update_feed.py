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


def helper(status, server, available):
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
    if available:
        fixtures += '''
from contextlib import ExitStack
import copy
from release_discovery_trust import DiscoveredRelease, PolicyIdentity

def offer(tag, arch, *args, **kwargs):
    return DiscoveredRelease(tag, 'c' * 40, arch, 'e' * 64,
                             f'rex-ox-{tag[1:]}-linux-{arch}.tar.gz', 'f' * 64, '2.17',
                             PolicyIdentity(**_fixture_status['identity']['enrollment']['discovery']))

def inspect(fd, *, compare_release=None, capture_publication=None, **inputs):
    if compare_release is not None:
        compare_release(None, None, None, None, None)
        with ExitStack() as roots:
            capture_publication(_fixture_status, roots)
    return _fixture_status

def apply(fd, request, *, retain, cancelled, **inputs):
    assert request['identity'] == _fixture_status['identity']
    tag, arch = request['offer']['tag'], request['offer']['arch']
    assert request['offer'] == _feed.asdict(offer(tag, arch))
    _feed.Feed().tag_metadata(tag, arch)
    status = copy.deepcopy(_fixture_status)
    status.update(reason='stale_running_generation', selected_version=tag[1:],
                  pending='unconfirmed', actions=['--confirm', '--rollback'])
    status['capabilities']['update'] = False
    status['identity'].update(selected_object='b' * 32, selected_admission_sha256='b' * 64,
                              effective_floor=dict(version=tag[1:], arch=arch, commit='c' * 40,
                                                   manifest_sha256='e' * 64, archive_sha256='f' * 64))
    with ExitStack() as locks:
        retain(locks)
    return {'kind': 'installed', 'status': status}

_feed.inspect = inspect
_feed.verify_discovered_release = offer
_feed.compare_discovered = lambda *args: 'available'
sys.modules['release_apply_update'].apply = apply
'''
    return (before + fixtures.encode() + marker + after).decode()


def main():
    status = json.loads(sys.stdin.readline())
    arch = status["identity"]["effective_floor"]["arch"]
    with recorder() as server:
        def publish(version):
            tag = f"v{version}"
            manifest = manifest_name(version, arch)
            proof = manifest + ".sigstore.json"
            server.routes[endpoint(LATEST)] = listing(tag, [f"rex-ox-{version}-linux-{arch}.tar.gz", manifest, proof])
            for name in (manifest, proof):
                server.routes[endpoint(f"{DOWNLOAD}/{tag}/{name}")] = Response(body=b"unsigned fixture")

        publish("1.2.5")
        print(json.dumps(helper(status, server, "--available" in sys.argv)), flush=True)
        # The GUI drains its tasks before asking for the next snapshot.
        for line in sys.stdin:
            if line.startswith("publish "):
                publish(line.split()[1])
                print("null", flush=True)
            else:
                assert line == "requests\n"
                requests = server.drain_requests()
                print(json.dumps([(method, host, path) for host, path, _, method in requests]), flush=True)
    assert not server.requests, f"Unexpected release requests after the last snapshot: {server.requests!r}"


if __name__ == "__main__":
    main()

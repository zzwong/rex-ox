#!/usr/bin/env -S python3 -I
"""Prepare update candidates for check_about_update.py.

`prepare` makes a disposable signing authority, the enrolled fixture
installer, and the status helper to build into each dev-profile rex-gui
with REX_OX_TEST_STATUS_HELPER. The helper reaches the release listing and
downloads through a loopback stand-in on PORT instead of GitHub. While
OUT/free-space-bytes exists, the helper's free-space check reads the
install's free space from it instead of the filesystem, so a lab can
report a full disk without mounting one. The helper's dpkg ownership query
reads an empty database in OUT/dpkg, because a host that isn't Debian can
have dpkg installed with a database the helper refuses to trust. RPM and
pacman queries use the host's databases. With --rehearsal, the helper
verifies updates with the rehearsal discovery profile: the public Sigstore
root and the release workflow's rehearsal-linux-<digits> tags.

`add` packages two clients as a candidate tarball and signs its manifest
with the disposable authority. `add --broken` makes a candidate whose
clients report their version but never open. `import` copies a candidate
the release workflow built and signed. `check` verifies an imported
candidate's proof against the rehearsal profile, as the helper will.

Nothing here is a release input. Do not publish these files.
"""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import subprocess
import sys

KIT = Path(__file__).resolve().parent
SCRIPTS = KIT.parents[1] / "scripts"
sys.path[:0] = [str(SCRIPTS / "fixtures"), str(SCRIPTS)]

TAG = re.compile(r"v(?:0|[1-9][0-9]{0,9})(?:\.(?:0|[1-9][0-9]{0,9})){2}")
COMMIT = re.compile(r"[0-9a-f]{40}")
FIXTURE_REPOSITORY = "release-fixture/rex-ox"
FIXTURE_WORKFLOW = ".github/workflows/sign-release.yml"
RELEASES = "https://release.example.invalid/download"
# The restart verifier looks for this in a candidate's rex-gui before running it.
RESTART_PROTOCOL = r"\0rex-ox-update-restart-lock-v1\0rex-update-ui-ready-v1\n"
BROKEN_CLIENT = r'''
#include <stdio.h>
#include <string.h>
static const char protocol[] = "%s";
int main(int argc, char **argv) {
    const char *client = strrchr(argv[0], '/') ? strrchr(argv[0], '/') + 1 : argv[0];
    if (argc == 2 && !strcmp(argv[1], "--version")) {
        printf("%%s %%s (%%.7s)\n", client, VERSION, COMMIT);
        return 0;
    }
    fprintf(stderr, "lab candidate %%s does not open%%.0s\n", VERSION, protocol);
    return 19;
}
'''
MAIN = b'sys.modules["release_install_status"].embedded_main'
LAB_HOOKS = '''
_generations = sys.modules["release_generations"]
_require_space = _generations.Install.require_space

def _lab_require_space(self, needed):
    try:
        with open({path!r}) as stream:
            free = int(stream.read())
    except FileNotFoundError:
        return _require_space(self, needed)
    if free < needed:
        raise _generations.InsufficientSpace(needed, free, self.bin)

_generations.Install.require_space = _lab_require_space
_status = sys.modules["release_install_status"]
_status.PACKAGE_DATABASES["dpkg"] = (_status.Path({dpkg!r}),)
'''
CURL = '''#!/bin/sh
set -eu
[ "$1 $2 $3 $4 $5 $6 $7 $8 $9" = '--disable --fail --silent --show-error --location --proto =https --proto-redir =https' ]
shift 9
[ "$#" -eq 2 ] && [ "$1" = -- ]
case $2 in
    {releases}/*/*)
        path=${{2#{releases}/}}
        tag=${{path%%/*}} name=${{path#*/}}
        case $tag$name in *[!a-zA-Z0-9_.-]*) exit 2 ;; esac
        exec cat -- "{root}/release/$tag/$name"
        ;;
    *) exit 2 ;;
esac
'''


def arch():
    machine = platform.machine()
    if machine not in ("x86_64", "aarch64"):
        sys.exit("Candidates are built for x86_64 or aarch64 Linux only.")
    return machine


def load(out):
    return json.loads((out / "candidates.json").read_text())


def save(out, state):
    (out / "candidates.json").write_text(json.dumps(state, indent=2, sort_keys=True) + "\n")


def private_directory(path):
    if not path.is_absolute() or str(path).startswith("/tmp/"):
        sys.exit("Use a new absolute directory outside /tmp.")
    path.mkdir(mode=0o700)
    return path


def prepare(args):
    from release_proof_fixture import Authority, canonical, trusted_root
    from update_feed_fixture import Recorder

    out = private_directory(args.out)
    if not TAG.fullmatch(args.initial) or not COMMIT.fullmatch(args.commit):
        sys.exit("Give the first candidate's exact vX.Y.Z tag and full commit.")
    authority = Authority(out / "authority")
    root = trusted_root(authority)
    (out / "bootstrap-root.json").write_bytes(root)
    bootstrap = json.loads((SCRIPTS / "fixtures/release-proof-policy.json").read_bytes())
    bootstrap.update(tags={args.initial: args.commit}, trusted_root_sha256=sha256(root).hexdigest())
    (out / "bootstrap-policy.json").write_bytes(canonical(bootstrap))
    if args.rehearsal:
        discovery = (SCRIPTS / "fixtures/rehearsal-discovery-policy.json").read_bytes()
        discovery_root = (SCRIPTS / "release/sigstore-trusted-root.json").read_bytes()
    else:
        template = json.loads((SCRIPTS / "fixtures/discovery-proof-policy.json").read_bytes())
        discovery = canonical(template | {"trusted_root_sha256": sha256(root).hexdigest()})
        discovery_root = root
    (out / "discovery-policy.json").write_bytes(discovery)
    (out / "discovery-root.json").write_bytes(discovery_root)
    subprocess.run([sys.executable, "-I", "-B", SCRIPTS / "make-release-installer.py", "--enroll-test-tarball",
                    "--sigstore-policy", out / "bootstrap-policy.json", "--trusted-root", out / "bootstrap-root.json",
                    "--discovery-policy", out / "discovery-policy.json",
                    "--discovery-trusted-root", out / "discovery-root.json",
                    "--approved-discovery-sha256", sha256(discovery).hexdigest(),
                    "--test-status-helper", out / "unrouted-helper.py", out / "installer.sh"], check=True)
    with Recorder(args.port) as transport:
        program = transport.embed_transport((out / "unrouted-helper.py").read_bytes())
    (out / "dpkg").mkdir()
    (out / "dpkg/status").touch()
    hooks = LAB_HOOKS.format(path=str(out / "free-space-bytes"), dpkg=str(out / "dpkg"))
    program = program.replace(MAIN, hooks.encode() + MAIN)
    (out / "unrouted-helper.py").unlink()
    (out / "status-helper.py").write_bytes(program)
    tools = out / "tools"
    tools.mkdir()
    (tools / "curl").write_text(CURL.format(releases=RELEASES, root=out))
    (tools / "curl").chmod(0o700)
    (out / "release").mkdir()
    save(out, {"arch": arch(), "port": args.port, "initial": args.initial, "rehearsal": args.rehearsal,
               "candidates": {}})
    print(out / "status-helper.py")


def client_identity(path, client):
    result = subprocess.run([path, "--version"], capture_output=True, timeout=10, check=True)
    line = re.fullmatch(rb"([a-z-]+) ([0-9.]+) \(([0-9a-f]{7,40})\)\n", result.stdout)
    if not line or line[1] != client.encode():
        sys.exit(f"{path} does not report a clean {client} version. Build it from a committed tree.")
    return line[2].decode(), line[3].decode()


def broken_clients(out, tag, commit):
    directory = out / "broken" / tag
    directory.mkdir(parents=True)
    for client in ("rex-gui", "rex-tui"):
        subprocess.run(["cc", "-x", "c", "-", f'-DVERSION="{tag[1:]}"', f'-DCOMMIT="{commit}"',
                        "-o", directory / client], input=BROKEN_CLIENT % RESTART_PROTOCOL, text=True, check=True)
    return directory / "rex-gui", directory / "rex-tui"


def add(args):
    from release_proof_fixture import Authority, canonical

    out = args.out
    state = load(out)
    tag = args.tag
    if not TAG.fullmatch(tag) or tag in state["candidates"] or not COMMIT.fullmatch(args.commit):
        sys.exit("Give a new exact vX.Y.Z tag and the full commit its clients were built from.")
    if state["rehearsal"] and tag != state["initial"]:
        sys.exit("A rehearsal helper takes later candidates only from the release workflow. Use import.")
    if args.broken:
        gui, tui = broken_clients(out, tag, args.commit)
    elif args.gui and args.tui:
        gui, tui = args.gui, args.tui
    else:
        sys.exit("Give --gui and --tui, or --broken.")
    for path, client in ((gui, "rex-gui"), (tui, "rex-tui")):
        version, commit = client_identity(path, client)
        if version != tag[1:] or not args.commit.startswith(commit):
            sys.exit(f"{client} reports {version} ({commit}), not {tag[1:]} from {args.commit}.")
    payload = runpy.run_path(str(SCRIPTS / "test-release-payload.py"))["ReleasePayloadTests"].fixture
    write_asset = runpy.run_path(str(SCRIPTS / "test-release-generations.py"))["write_asset"]
    files = payload(state["arch"])
    files["bin/rex-gui"] = (0o755, Path(gui).read_bytes())
    files["bin/rex-tui"] = (0o755, Path(tui).read_bytes())
    basename = f"rex-ox-{tag[1:]}-linux-{state['arch']}"
    release = out / "release" / tag
    release.mkdir()
    archive = release / f"{basename}.tar.gz"
    write_asset(archive, basename, files)
    digest = sha256(archive.read_bytes()).hexdigest()
    document = {"schema": 1, "product": "rex-ox", "version": tag[1:], "commit": args.commit, "arch": state["arch"],
                "assets": [{"kind": "tar", "name": archive.name, "sha256": digest, "min_glibc": "2.17"},
                           # The schema lists an RPM beside each tarball. No check here downloads it.
                           {"kind": "rpm", "name": f"rex-ox-{tag[1:]}-1.{state['arch']}.rpm", "sha256": "c" * 64,
                            "min_glibc": "2.17"}]}
    manifest = canonical(document) + b"\n"
    (release / f"{basename}.manifest-v1.json").write_bytes(manifest)
    claims = {12: f"ASN1:UTF8String:https://github.com/{FIXTURE_REPOSITORY}", 13: f"ASN1:UTF8String:{args.commit}",
              14: f"ASN1:UTF8String:refs/tags/{tag}"}
    authority = Authority.__new__(Authority)
    authority.path = out / "authority"
    bundle = authority.bundle(manifest, tag, repo=FIXTURE_REPOSITORY, workflow=FIXTURE_WORKFLOW, commit=args.commit,
                              fulcio_claims=claims)
    (release / f"{basename}.manifest-v1.json.sigstore.json").write_bytes(canonical(bundle))
    state["candidates"][tag] = {"commit": args.commit, "broken": args.broken, "signed_by": "fixture"}
    save(out, state)
    print(release)


def import_signed(args):
    out = args.out
    state = load(out)
    tag = args.tag
    if not TAG.fullmatch(tag) or tag in state["candidates"]:
        sys.exit("Give a new exact vX.Y.Z tag: the workspace version the rehearsal tag built.")
    basename = f"rex-ox-{tag[1:]}-linux-{state['arch']}"
    names = (f"{basename}.tar.gz", f"{basename}.manifest-v1.json", f"{basename}.manifest-v1.json.sigstore.json")
    release = out / "release" / tag
    release.mkdir()
    for name in names:
        shutil.copyfile(args.source / name, release / name)
    state["candidates"][tag] = {"commit": json.loads((release / names[1]).read_bytes())["commit"], "broken": False,
                                "signed_by": "release workflow"}
    save(out, state)
    print(release)


def check(args):
    import release_rehearsal_trust  # noqa: F401  # The helper's rehearsal signer.
    from release_discovery_trust import DiscoveryTrust, verify_discovered_release

    state = load(args.out)
    policy = (args.out / "discovery-policy.json").read_bytes()
    trust = DiscoveryTrust("rehearsal", policy, (args.out / "discovery-root.json").read_bytes(),
                           sha256(policy).hexdigest())
    basename = f"rex-ox-{args.tag[1:]}-linux-{state['arch']}.manifest-v1.json"
    release = args.out / "release" / args.tag
    verified = verify_discovered_release(args.tag, state["arch"], (release / basename).read_bytes(),
                                         (release / f"{basename}.sigstore.json").read_bytes(), trust=trust,
                                         scratch_parent=os.environ.get("TMPDIR"))
    print(f"Verified {args.tag} from the release workflow at {verified.commit} with the rehearsal profile.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("prepare", help="make the authority, installer and status helper")
    p.add_argument("out", type=Path, help="new private directory for the candidates")
    p.add_argument("--port", type=int, required=True, help="loopback port for the listing and download stand-in")
    p.add_argument("--initial", required=True, help="the first candidate's vX.Y.Z tag")
    p.add_argument("--commit", required=True, help="the full commit the first candidate is built from")
    p.add_argument("--rehearsal", action="store_true", help="verify updates with the rehearsal profile")
    a = sub.add_parser("add", help="package and sign a candidate with the disposable authority")
    a.add_argument("out", type=Path)
    a.add_argument("tag")
    a.add_argument("--commit", required=True)
    a.add_argument("--gui", type=Path)
    a.add_argument("--tui", type=Path)
    a.add_argument("--broken", action="store_true", help="clients that report the version but never open")
    i = sub.add_parser("import", help="copy a candidate the release workflow signed")
    i.add_argument("out", type=Path)
    i.add_argument("tag")
    i.add_argument("source", type=Path, help="directory with the tarball, manifest and proof")
    c = sub.add_parser("check", help="verify an imported candidate with the rehearsal profile")
    c.add_argument("out", type=Path)
    c.add_argument("tag")
    args = parser.parse_args()
    {"prepare": prepare, "add": add, "import": import_signed, "check": check}[args.command](args)


if __name__ == "__main__":
    main()

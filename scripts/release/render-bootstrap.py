#!/usr/bin/env python3
"""Render an installer and policy from a detached, reviewed release tag."""

import argparse
from datetime import date
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib


SOURCE = Path(__file__).resolve().parents[2]
REMOTE = "https://github.com/zzwong/rex-ox.git"
NUMBER = r"(?:0|[1-9][0-9]{0,9})"
TAG = rf"v{NUMBER}\.{NUMBER}\.{NUMBER}"
POLICY = "sigstore-policy-v1.json"
INSTALLER = "rex-ox-install.sh"
ROOT = "scripts/release/sigstore-trusted-root.json"
INPUTS = (
    "scripts/install-release.in.sh", "scripts/make-release-installer.py", "scripts/recovery-release.in.sh",
    "scripts/recovery-pins-v1.txt", "scripts/recovery_release.py", "scripts/release_discovery_trust.py",
    "scripts/release_enrollment.py", "scripts/release_generations.py", "scripts/release_install_status.py",
    "scripts/release_manifest.py", "scripts/release_ownership.py", "scripts/release_payload.py",
    "scripts/release_status_bundle.py", "scripts/release_verify.py", "scripts/release/sigstore-discovery-v1.json", ROOT,
)


def git(root, *args, status=0, anonymous=False):
    if anonymous:
        # Git's HTTPS transport can consult netrc independently of credential helpers.
        env = {"PATH": os.defpath, "HOME": "/dev/null", "XDG_CONFIG_HOME": "/dev/null", "NETRC": "/dev/null"}
    else:
        env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_TERMINAL_PROMPT="0",
               GIT_ASKPASS="/bin/false", GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1")
    result = subprocess.run(["git", "-C", root, *args], env=env, capture_output=True, timeout=30, stdin=subprocess.DEVNULL)
    if result.returncode != status:
        raise ValueError("Could not check the exact release tag and source commit. Use a full detached checkout.")
    return result.stdout


def check_source(root, tag, commit):
    if not re.fullmatch(TAG, tag) or tag == "v1.0.0" or not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("Use an exact numeric binary release tag and its full lowercase commit SHA.")
    ref = f"refs/tags/{tag}"
    git(root, "symbolic-ref", "--quiet", "HEAD", status=1)
    if (git(root, "rev-parse", "--is-shallow-repository") != b"false\n"
            or git(root, "rev-parse", "--verify", "HEAD") != f"{commit}\n".encode()
            or git(root, "rev-parse", "--verify", ref + "^{commit}") != f"{commit}\n".encode()):
        raise ValueError("The detached checkout and local tag must resolve to the approved commit.")
    version = tomllib.loads(git(root, "show", f"{commit}:Cargo.toml").decode())["workspace"]["package"]["version"]
    if tag != f"v{version}":
        raise ValueError("The workspace version does not match the release tag.")

    # Use no configuration from the checkout and never send credentials to the public remote.
    live = git("/", "-c", "credential.helper=", "-c", "http.followRedirects=false", "ls-remote", REMOTE,
               f"refs/heads/{tag}", ref, ref + "^{}", anonymous=True)
    refs = {}
    for line in live.decode("ascii").splitlines():
        oid, _, name = line.partition("\t")
        if name not in (ref, ref + "^{}") or name in refs or not re.fullmatch(r"[0-9a-f]{40}", oid):
            raise ValueError("Unexpected public ref data. Check that no branch shares the release tag name.")
        refs[name] = oid
    if ref not in refs or refs.get(ref + "^{}", refs[ref]) != commit:
        raise ValueError("The live release tag does not resolve to the approved commit.")


def render_from_commit(root, tag, commit, expires, output):
    if output.is_symlink() or not output.is_dir() or any(output.iterdir()):
        raise ValueError("Choose an existing, empty output directory.")
    if not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", expires):
        raise ValueError("Use the approved UTC expiry date (YYYY-MM-DD).")
    date.fromisoformat(expires)
    with tempfile.TemporaryDirectory(prefix=".bootstrap-", dir=output) as directory:
        stage = Path(directory)
        # Read code and trust inputs from the approved Git tree, never from worktree files or import overrides.
        for name in INPUTS:
            dest = stage / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(git(root, "show", f"{commit}:{name}"))
        trusted_root = stage / ROOT
        root_digest = sha256(trusted_root.read_bytes()).hexdigest()
        policy = {"schema": 1, "profile": "production", "expires": expires, "repository": "zzwong/rex-ox",
                  "workflows": [".github/workflows/release-linux.yml"], "tags": {tag: commit},
                  "trusted_root_sha256": root_digest}
        data = (json.dumps(policy, indent=2, sort_keys=True) + "\n").encode("ascii")
        policy_sha = sha256(data).hexdigest()
        (stage / POLICY).write_bytes(data)
        subprocess.run([sys.executable, "-I", "-B", stage / "scripts/make-release-installer.py", stage / INSTALLER,
                        "--sigstore-policy", stage / POLICY, "--trusted-root", trusted_root,
                        "--approved-policy-sha256", policy_sha], check=True)
        installer = (stage / INSTALLER).read_bytes()
        subprocess.run(["sh", "-n", stage / INSTALLER], check=True)
        for name, content in ((POLICY, data), (INSTALLER, installer)):
            with (output / name).open("xb") as stream:
                stream.write(content)
    for name, content in ((POLICY, data), (INSTALLER, installer)):
        print(f"{sha256(content).hexdigest()}  {name}")
    print(f"{root_digest}  {Path(ROOT).name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--tag", required=True, help="exact release tag (vX.Y.Z)")
    parser.add_argument("--commit", required=True, help="full approved source commit SHA")
    parser.add_argument("--expires", required=True, help="approved UTC expiry date (YYYY-MM-DD, exclusive)")
    parser.add_argument("--output-dir", type=Path, required=True, help="existing, empty output directory")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        check_source(SOURCE, args.tag, args.commit)
        render_from_commit(SOURCE, args.tag, args.commit, args.expires, args.output_dir)
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"render-bootstrap: {error}")


if __name__ == "__main__":
    main()

#!/usr/bin/env bash
# Exercise the host driver without running Podman, apt or a Rex server.
set -euo pipefail
umask 077
here=$(dirname -- "$(realpath -e -- "$0")")
work=$(mktemp -d -- "${TMPDIR:-/var/tmp}/test-deb-qualify.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work"/{source/scripts,bin,packages,fixtures,tmp}
export TMPDIR=$work/tmp PATH="$work/bin:$PATH"
export SOURCE=$work/source
export UBUNTU=docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486
export DEBIAN=docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9
export OLD=0.9.2 NEW=1.1.0
export GITHUB_RUN_ID=67890 GITHUB_RUN_ATTEMPT=2
worker=$SOURCE/scripts/qualify-linux-deb.sh
cp -- "$here/qualify-linux-deb.sh" "$worker"

meta=io.github.zzwong.RexOx.metainfo.xml
mkdir -p "$SOURCE/packaging/linux"
git -C "$SOURCE" init -q
for version in "$OLD" "$NEW"; do
    xml=$SOURCE/packaging/linux/$meta
    printf '<component><name>Fixture %s</name></component>\n' "$version" > "$xml"
    git -C "$SOURCE" add packaging
    git -C "$SOURCE" -c user.name=Qualification -c user.email=fixture@example.invalid \
        -c commit.gpgsign=false commit -qm "Fixture $version"
    if [[ $version == "$OLD" ]]; then git -C "$SOURCE" tag --no-sign "v$OLD"; fi
    pkg=$work/$version
    mkdir -p "$pkg/DEBIAN" "$pkg/usr/share/metainfo"
    chmod 755 "$pkg/DEBIAN"
    printf 'Package: rex-ox\nVersion: %s-1\nArchitecture: amd64\nMaintainer: QA <qa@example.invalid>\nDescription: inert fixture\n' \
        "$version" > "$pkg/DEBIAN/control"
    cp -- "$xml" "$pkg/usr/share/metainfo/$meta"
    dpkg-deb --root-owner-group --build "$pkg" "$work/packages/rex-ox_${version}-1_amd64.deb" >/dev/null
    printf 'Tarball digest fixture %s\n' "$version" > "$work/packages/rex-ox-$version-linux-x86_64.tar.gz"
done
old_sha=$(git -C "$SOURCE" rev-parse "refs/tags/v$OLD^{commit}")
new_sha=$(git -C "$SOURCE" rev-parse HEAD)
git -C "$SOURCE" tag --no-sign v0.9.3 "$new_sha"
export OLD_SHA=$old_sha NEW_SHA=$new_sha

for name in rex lab_grid; do
    printf 'Fixture %s\n' "$name" > "$work/fixtures/$name"
    chmod +x "$work/fixtures/$name"
done
export FIXTURES=$work/fixtures
tee "$SOURCE/scripts/fetch-linux-smoke-fixture.sh" >/dev/null <<'STUB'
#!/usr/bin/env bash
set -eu
[[ $* == '--pins amd64' ]]
rex=$(sha256sum < "$FIXTURES/rex")
archive=$(printf 'Fixture archive\n' | sha256sum)
printf '1.0.1\t31\t%s\t%s\n' "${archive%% *}" "${rex%% *}"
STUB
tee "$work/bin/podman" >/dev/null <<'STUB'
#!/usr/bin/env python3
import hashlib
import os
from pathlib import Path
import sys

operation, *args = sys.argv[1:]
env = os.environ
scenario = env["SCENARIO"]
images = {env["UBUNTU"]: "ubuntu", env["DEBIAN"]: "debian"}
image = next(arg for arg in args if arg in images)
suite = images[image]
if operation == "pull":
    assert args == ["--platform", "linux/amd64", image], args
    assert scenario not in ("prepulled", "prepulled-wrong-pin", "prepulled-wrong-platform")
    print(f"Pulled {image}")
    sys.exit(0)
if operation == "image":
    if args[0] == "exists":
        assert args == ["exists", image], args
        sys.exit(1 if scenario == "missing-local" else 0)
    assert args[0] == "inspect", args
    print("linux/arm64" if scenario in ("image-platform", "prepulled-wrong-platform") else "linux/amd64")
    if scenario not in ("image-pin", "prepulled-wrong-pin"):
        print(image)
    sys.exit(0)
assert operation == "run"
index = args.index(image)
command = args[index + 1:]
mounts = {}
for i, arg in enumerate(args[:index]):
    if arg == "-v":
        source, target, _mode = args[i + 1].split(":")
        mounts[target] = Path(source)
if "/out" in mounts:
    (mounts["/out"] / "Packages").write_text(f"Index for {suite}\n")
    sys.exit(0)
if any(arg.endswith("/test-smoke-linux-deb.sh") for arg in command):
    print("PASS: all Debian smoke regression checks.")
    sys.exit(0)
mode = "fresh" if "--fresh" in command else "upgrade"
assert "--network=none" in args[:index] and "--rm" in args[:index]
if scenario == "failed-row" and (suite, mode) == ("debian", "upgrade"):
    sys.exit(7)
evidence = mounts["/evidence"]
arcs = []
for version in ([env["OLD"]] if mode == "upgrade" else []) + [env["NEW"]]:
    arcs += [f"/packages/rex-ox_{version}-1_amd64.deb", f"/packages/rex-ox-{version}-linux-x86_64.tar.gz"]
with (evidence / "inputs.sha256").open("w") as stream:
    for name in arcs + ["/fixtures/rex", "/fixtures/lab_grid", "/pool/Packages"]:
        source = mounts["/pool"] / "Packages" if name == "/pool/Packages" else mounts[name]
        print(f"{hashlib.sha256(source.read_bytes()).hexdigest()}  {name}", file=stream)
files = ["dpkg-config.txt", "remove-paths.txt", "base-packages.txt", "app-packages.txt", "smoke-packages.txt",
         "prompts/clients.txt", "prompts/gui-capture.txt", "prompts/tui-capture.txt", "prompts/shots/gui-before.png",
         "prompts/shots/gui-after.png", "prompts/tui.last-grid.json", "prompts/tui.raw", "prompts/tui.txt"]
for label in ["new", "prompt"] + (["old"] if mode == "upgrade" else []):
    files += [f"{label}-{kind}.txt" for kind in ("paths", "owners", "payload-sha256", "verify")]
if mode == "fresh":
    files += ["tui-before-tools/capture.txt", "tui-before-tools/transcript.raw", "tui-before-tools/server.log",
              "prompts/gui-maps.txt", "gui-closure.tsv", "gui-mapped-libraries.tsv"]
for name in files:
    dest = evidence / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text("Synthetic evidence\n")
if scenario != "missing-marker":
    print("PASS: Remove and purge left no package files, server or configuration. Private user files were unchanged.")
else:
    print("The row did not report purge")
STUB
tee "$work/bin/uname" >/dev/null <<'STUB'
#!/usr/bin/env bash
[[ $* == '-m' ]] || exit 1
printf '%s\n' x86_64
STUB
chmod +x "$work/bin/podman" "$work/bin/uname" "$SOURCE/scripts/fetch-linux-smoke-fixture.sh"

run() {
    local scenario=$1 tag=${2:-v$OLD}
    local -a opts=()
    case $scenario in prepulled*|missing-local) opts+=(--reuse-images) ;; esac
    mkdir "$work/$scenario"
    SCENARIO=$scenario bash "$worker" "${opts[@]}" "$work/packages" "$tag" "$old_sha" "$NEW" "$new_sha" \
        "$FIXTURES" "$work/$scenario" > "$work/$scenario.log" 2>&1
}
rejects() {
    local scenario=$1 diagnostic=$2
    shift 2
    if run "$scenario" "$@" || [[ -e $work/$scenario/qualification.json ]] ||
        ! grep -Fq -- "$diagnostic" "$work/$scenario.log"; then
        printf 'FAIL: expected %s to reject with %s\n' "$scenario" "$diagnostic" >&2
        grep . "$work/$scenario.log" >&2 || :
        exit 1
    fi
    printf 'PASS: %s rejected without a qualification record\n' "$scenario"
}

run record || { grep . "$work/record.log" >&2; exit 1; }
python3 -I -B - "$work" "$here/release/package-receipt.py" <<'PY'
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys

root = Path(sys.argv[1])
path = root / "record/qualification.json"
r = json.loads(path.read_bytes())
assert path.stat().st_size < 32 * 1024 and str(root) not in path.read_text()
assert (r["schema"], r["tag"], r["commit"]) == (1, "v" + os.environ["NEW"], os.environ["NEW_SHA"])
assert (r["github_run_id"], r["github_run_attempt"]) == (67890, 2)
assert (r["baseline"]["tag"], r["baseline"]["commit"]) == ("v" + os.environ["OLD"], os.environ["OLD_SHA"])
assert r["fixture"]["rex_server_version"] == "1.0.1"
assert r["fixture"]["expected_api_revision"] == 31
candidate = r["candidate"]
for kind in ("deb", "tar"):
    assert candidate[f"{kind}_sha256"] == hashlib.sha256((root / "packages" / candidate[kind]).read_bytes()).hexdigest()
assert [(row["suite"], row["mode"]) for row in r["rows"]] == [
    (suite, mode) for suite in ("ubuntu", "debian") for mode in ("fresh", "upgrade")
]
for row in r["rows"]:
    assert row["status"] == "pass"
    assert row["image"] == os.environ[row["suite"].upper()]
    assert row["deb_sha256"] == candidate["deb_sha256"] and row["tar_sha256"] == candidate["tar_sha256"]
assert r["regression"]["status"] == "pass"

# Check the actual producer output against the receipt's field and evidence contract.
# Only the pinned byte fixtures differ in this test; use the production guest and evidence rules.
spec = importlib.util.spec_from_file_location("package_receipt", sys.argv[2])
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)
receipt.BASELINE_TAG, receipt.BASELINE_COMMIT = r["baseline"]["tag"], r["baseline"]["commit"]
receipt.REX_FIXTURE |= {
    "archive_sha256": hashlib.sha256(b"Fixture archive\n").hexdigest(),
    "elf_sha256": hashlib.sha256((root / "fixtures/rex").read_bytes()).hexdigest(),
}
source = dict(version=os.environ["NEW"], commit=os.environ["NEW_SHA"], build_run=os.environ["GITHUB_RUN_ID"],
              build_attempt=os.environ["GITHUB_RUN_ATTEMPT"])
digests = {candidate[kind]: hashlib.sha256((root / "packages" / candidate[kind]).read_bytes()).hexdigest()
           for kind in ("deb", "tar")}
receipt.verify_deb_qualification(path.read_bytes(), source, digests)
PY
printf '%s\n' 'PASS: the receipt verifier accepts the produced qualification record'
for scenario in prepulled missing-local; do
    run "$scenario" || { grep . "$work/$scenario.log" >&2; exit 1; }
done
for spec in "ubuntu:$UBUNTU" "debian:$DEBIAN"; do
    suite=${spec%%:*} image=${spec#*:}
    grep -Fxq "Pulled $image" "$work/record/$suite-pull.log"
    grep -Fxq "Using local $image" "$work/prepulled/$suite-pull.log"
    grep -Fxq "Pulled $image" "$work/missing-local/$suite-pull.log"
done
printf '%s\n' 'PASS: standalone and missing images pull; hosted qualification can reuse local images'
rejects prepulled-wrong-pin 'Pinned reference is missing from RepoDigests'
rejects prepulled-wrong-platform 'Unexpected platform for ubuntu'
rejects baseline-tag 'does not peel to the baseline build commit' v0.9.3
rejects image-pin 'Pinned reference is missing from RepoDigests'
rejects image-platform 'Unexpected platform for ubuntu'
rejects failed-row 'debian upgrade exited with status 7'
rejects missing-marker 'missing completion marker'

# Keep the candidate package identity but substitute the baseline XML.
cp -- "$work/$OLD/usr/share/metainfo/$meta" "$work/$NEW/usr/share/metainfo/$meta"
wrong_xml="rex-ox_${NEW}-1_amd64.deb"
dpkg-deb --root-owner-group --build "$work/$NEW" "$work/packages/$wrong_xml" >/dev/null
rejects appstream-mismatch "$wrong_xml: AppStream XML bytes differ from the producing commit"

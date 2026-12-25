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
export ARCH=x86_64 DEB_ARCH=amd64
export REAL_DPKG
REAL_DPKG=$(command -v dpkg)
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
    for platform in amd64:x86_64 arm64:aarch64; do
        deb_arch=${platform%:*} arch=${platform#*:}
        pkg=$work/$version-$deb_arch
        mkdir -p "$pkg/DEBIAN" "$pkg/usr/share/metainfo"
        chmod 755 "$pkg/DEBIAN"
        printf 'Package: rex-ox\nVersion: %s-1\nArchitecture: %s\nMaintainer: QA <qa@example.invalid>\nDescription: inert fixture\n' \
            "$version" "$deb_arch" > "$pkg/DEBIAN/control"
        cp -- "$xml" "$pkg/usr/share/metainfo/$meta"
        dpkg-deb --root-owner-group --build "$pkg" "$work/packages/rex-ox_${version}-1_$deb_arch.deb" >/dev/null
        printf 'Tarball digest fixture %s %s\n' "$version" "$arch" > "$work/packages/rex-ox-$version-linux-$arch.tar.gz"
    done
done
old_sha=$(git -C "$SOURCE" rev-parse "refs/tags/v$OLD^{commit}")
new_sha=$(git -C "$SOURCE" rev-parse HEAD)
git -C "$SOURCE" tag --no-sign v0.9.3 "$new_sha"
export OLD_SHA=$old_sha NEW_SHA=$new_sha
mkdir "$SOURCE/scripts/release"
cp -- "$here"/release/{deb_baseline,sigstore}.py "$SOURCE/scripts/release/"
cp -- "$here"/{release_verify,release_manifest,release_payload}.py "$SOURCE/scripts/"
python3 -I -B - "$work" <<'PY'
import hashlib
import json
import os
from pathlib import Path
import sys

root = Path(sys.argv[1])
old = os.environ["OLD"]
pins = dict(tag=f"v{old}", commit=os.environ["OLD_SHA"])
for deb_arch, arch in (("amd64", "x86_64"), ("arm64", "aarch64")):
    assets = dict(deb=f"rex-ox_{old}-1_{deb_arch}.deb", tar=f"rex-ox-{old}-linux-{arch}.tar.gz")
    for kind in ("deb", "tar"):
        assets[f"{kind}_sha256"] = hashlib.sha256((root / "packages" / assets[kind]).read_bytes()).hexdigest()
    pins[deb_arch] = assets
(root / "source/scripts/release/deb-baseline-v2.json").write_text(json.dumps(pins))
PY

for name in rex lab_grid; do
    printf 'Fixture %s\n' "$name" > "$work/fixtures/$name"
    chmod +x "$work/fixtures/$name"
done
export FIXTURES=$work/fixtures
tee "$SOURCE/scripts/fetch-linux-smoke-fixture.sh" >/dev/null <<'STUB'
#!/usr/bin/env bash
set -eu
[[ $* == "--pins $DEB_ARCH" ]]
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
arch, deb_arch = env["ARCH"], env["DEB_ARCH"]
platform = f"linux/{deb_arch}"
if operation == "pull":
    assert args[args.index("--platform") + 1] == platform
    sys.exit(0)
if operation == "image":
    print("linux/other" if scenario == "image-platform" else platform)
    if scenario != "image-pin":
        print(image)
    sys.exit(0)
assert operation == "run"
index = args.index(image)
assert args[args.index("--platform") + 1] == platform
command = args[index + 1:]
mounts = {}
for i, arg in enumerate(args[:index]):
    if arg == "-v":
        source, target, _mode = args[i + 1].split(":")
        mounts[target] = Path(source)
old_deb, new_deb = (f"/packages/rex-ox_{env[key]}-1_{deb_arch}.deb" for key in ("OLD", "NEW"))
old_tar, new_tar = (f"/packages/rex-ox-{env[key]}-linux-{arch}.tar.gz" for key in ("OLD", "NEW"))
package_mounts = {target for target in mounts if target.startswith("/packages/")}
if "/out" in mounts:
    release = "24.04" if suite == "ubuntu" else "13"
    assert command[4:] == [f"{suite}:{release}", deb_arch, arch, old_deb, new_deb]
    assert package_mounts == {old_deb, new_deb}
    (mounts["/out"] / "Packages").write_text(f"Index for {suite}\n")
    sys.exit(0)
assert "--network=none" in args[:index] and "--rm" in args[:index]
if any(arg.endswith("/test-smoke-linux-deb.sh") for arg in command):
    assert suite == "ubuntu" and not package_mounts
    if scenario == "failed-regression":
        sys.exit(7)
    print("PASS: all Debian smoke regression checks.")
    sys.exit(0)
mode = "fresh" if "--fresh" in command else "upgrade"
baseline_args = [old_deb, old_tar, env["OLD_SHA"]] if mode == "upgrade" else ["--fresh"]
assert command == ["/src/scripts/smoke-linux-deb.sh", *baseline_args, new_deb, new_tar, env["NEW_SHA"],
                   "/fixtures/rex", "/fixtures/lab_grid", "/evidence"]
arcs = ([old_deb, old_tar] if mode == "upgrade" else []) + [new_deb, new_tar]
assert package_mounts == set(arcs)
if (scenario, suite, mode) in (("failed-row", "debian", "upgrade"), ("arm-failed-row", "debian", "fresh")):
    sys.exit(7)
evidence = mounts["/evidence"]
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
printf '%s\n' "$ARCH"
STUB
tee "$work/bin/dpkg" >/dev/null <<'STUB'
#!/usr/bin/env bash
if [[ $* == '--print-architecture' ]]; then printf '%s\n' "$DEB_ARCH"; else exec "$REAL_DPKG" "$@"; fi
STUB
chmod +x "$work/bin/"{podman,uname,dpkg} "$SOURCE/scripts/fetch-linux-smoke-fixture.sh"

run() {
    local scenario=$1
    shift
    if (( $# == 0 )); then set -- "$work/packages" "v$OLD" "$old_sha"; fi
    mkdir "$work/$scenario"
    SCENARIO=$scenario bash "$worker" "$@" "$NEW" "$new_sha" \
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

verify_record() {
    local scenario=$1
    SCENARIO=$scenario python3 -I -B - "$work" "$here/release/package-receipt.py" <<'PY'
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys

root = Path(sys.argv[1])
path = root / os.environ["SCENARIO"] / "qualification.json"
r = json.loads(path.read_bytes())
assert path.stat().st_size < 32 * 1024 and str(root) not in path.read_text()
assert (r["schema"], r["tag"], r["commit"]) == (1, "v" + os.environ["NEW"], os.environ["NEW_SHA"])
assert (r["github_run_id"], r["github_run_attempt"]) == (67890, 2)
arch, deb_arch = os.environ["ARCH"], os.environ["DEB_ARCH"]
assert (r["execution"], r["host_arch"], r["platform"]) == ("native", arch, f"linux/{deb_arch}")
assert (r["baseline"]["tag"], r["baseline"]["commit"]) == ("v" + os.environ["OLD"], os.environ["OLD_SHA"])
assert r["baseline"]["provenance"] == "published signed release"
assert r["fixture"]["rex_server_version"] == "1.0.1"
assert r["fixture"]["expected_api_revision"] == 31
candidate = r["candidate"]
for kind in ("deb", "tar"):
    for package in (candidate, r["baseline"]):
        assert package[f"{kind}_sha256"] == hashlib.sha256((root / "packages" / package[kind]).read_bytes()).hexdigest()
assert [(row["suite"], row["mode"]) for row in r["rows"]] == [
    (suite, mode) for suite in ("ubuntu", "debian") for mode in ("fresh", "upgrade")
]
for row in r["rows"]:
    assert row["status"] == "pass"
    if row["mode"] == "upgrade":
        assert row["baseline_commit"] == os.environ["OLD_SHA"]
    assert row["image"] == os.environ[row["suite"].upper()]
    assert row["deb_sha256"] == candidate["deb_sha256"] and row["tar_sha256"] == candidate["tar_sha256"]
assert r["regression"]["status"] == "pass"

# Check the actual producer output against the receipt's field and evidence contract.
# Only the pinned byte fixtures differ in this test; use the production guest and evidence rules.
spec = importlib.util.spec_from_file_location("package_receipt", sys.argv[2])
receipt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(receipt)
import deb_baseline

deb_baseline.PIN_FILE = root / "source/scripts/release/deb-baseline-v2.json"
fixture = receipt.REX_FIXTURE if deb_arch == "amd64" else receipt.ARM_REX_FIXTURE
fixture.update(archive_sha256=hashlib.sha256(b"Fixture archive\n").hexdigest(),
               elf_sha256=hashlib.sha256((root / "fixtures/rex").read_bytes()).hexdigest())
source = dict(version=os.environ["NEW"], commit=os.environ["NEW_SHA"], arch=arch, build_run=os.environ["GITHUB_RUN_ID"],
              build_attempt=os.environ["GITHUB_RUN_ATTEMPT"])
digests = {candidate[kind]: hashlib.sha256((root / "packages" / candidate[kind]).read_bytes()).hexdigest()
           for kind in ("deb", "tar")}
receipt.verify_deb_qualification(path.read_bytes(), source, digests)
PY
    printf 'PASS: the receipt verifier accepts the produced %s qualification record\n' "$DEB_ARCH"
}

run record || { grep . "$work/record.log" >&2; exit 1; }
verify_record record
for suite in ubuntu debian; do
    run "$suite" --suite "$suite" "$work/packages" "v$OLD" "$old_sha"
    [[ ! -e $work/$suite/qualification.json ]]
done
python3 -I -B - "$work" <<'PY'
import json
from pathlib import Path
import sys

root = Path(sys.argv[1])
record = json.loads((root / "record/qualification.json").read_bytes())
for suite in ("ubuntu", "debian"):
    partial = json.loads((root / suite / f"{suite}.json").read_bytes())
    rows = [row for row in record["rows"] if row["suite"] == suite]
    assert partial == record | dict(rows=rows, regression=record["regression"] if suite == "ubuntu" else None)
PY
rejects amd-fresh-only 'Usage: qualify-linux-deb.sh' --fresh-only "$work/packages"
rejects baseline-tag 'does not peel to the baseline source commit' "$work/packages" v0.9.3 "$old_sha"
rejects image-pin 'Pinned reference is missing from RepoDigests'
rejects image-platform 'Unexpected platform for ubuntu'
rejects failed-row 'debian upgrade exited with status 7'
rejects missing-marker 'missing completion marker'

# Keep the baseline filename but substitute bytes outside the pin.
old_tar="$work/packages/rex-ox-$OLD-linux-x86_64.tar.gz"
cp -- "$old_tar" "$work/original-baseline-tarball"
printf 'Different fixture bytes\n' > "$old_tar"
rejects baseline-digest 'The baseline inputs do not match the published release pins.'
mv -- "$work/original-baseline-tarball" "$old_tar"

# Refuse unpinned .deb bytes before dpkg-deb parses them.
old_deb="$work/packages/rex-ox_${OLD}-1_amd64.deb"
cp -- "$old_deb" "$work/original-baseline-deb"
printf 'Not a Debian package\n' > "$old_deb"
rejects baseline-deb 'The baseline inputs do not match the published release pins.'
if grep -Fq 'dpkg-deb:' "$work/baseline-deb.log"; then
    printf '%s\n' 'FAIL: dpkg-deb parsed the unpinned baseline package.' >&2
    exit 1
fi
mv -- "$work/original-baseline-deb" "$old_deb"

# Keep the candidate package identity but substitute the baseline XML.
cp -- "$work/$OLD-amd64/usr/share/metainfo/$meta" "$work/$NEW-amd64/usr/share/metainfo/$meta"
wrong_xml="rex-ox_${NEW}-1_amd64.deb"
dpkg-deb --root-owner-group --build "$work/$NEW-amd64" "$work/packages/$wrong_xml" >/dev/null
rejects appstream-mismatch "$wrong_xml: AppStream XML bytes differ from the producing commit"

# Exercise the hosted two-pool path, including failures on either side of the join.
export RELEASE_PARALLEL_SUITES=true
export ARCH=aarch64 DEB_ARCH=arm64
export UBUNTU=docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f
export DEBIAN=docker.io/library/debian@sha256:5f7804931eafcc35b5b18ed000c1858c88a5773ff78e1316e6bb6d10d0615fa0
run arm-record || { grep . "$work/arm-record.log" >&2; exit 1; }
verify_record arm-record
rejects arm-fresh-only 'Usage: qualify-linux-deb.sh' --fresh-only "$work/packages"
rejects arm-failed-row 'debian fresh exited with status 7'
rejects failed-regression 'ubuntu regression exited with status 7'

# The amd64 baseline cannot stand in for a missing or substituted arm64 package.
arm_deb="$work/packages/rex-ox_${OLD}-1_arm64.deb"
rm -- "$arm_deb"
rejects arm-baseline-missing "Missing nonempty regular input: ${arm_deb##*/}."
cp -- "$old_deb" "$arm_deb"
rejects arm-baseline-wrong 'The baseline inputs do not match the published release pins.'

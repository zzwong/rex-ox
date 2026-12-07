#!/usr/bin/env bash
# Exercise the host driver without running Podman, apt or a Rex server.
set -euo pipefail
umask 077
unset GITHUB_RUN_ID GITHUB_RUN_ATTEMPT
here=$(dirname -- "$(realpath -e -- "$0")")
scratch=$(realpath -e -- "${TMPDIR:-/var/tmp}")
[[ $scratch != /tmp && $scratch != /tmp/* ]] || { echo 'Use TMPDIR outside /tmp.' >&2; exit 1; }
work=$(mktemp -d -- "$scratch/test-deb-qualify.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir -p "$work"/{source/scripts,bin,seed/packages,seed/fixtures,tmp}
export TMPDIR=$work/tmp
export PATH="$work/bin:$PATH"
export TEST_SRC=$work/source
export TEST_SEED=$work/seed
export METAINFO=io.github.zzwong.RexOx.metainfo.xml
export OWNED_CID=1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef
export OLD_SHA=ad9f78ac9eac94176e8522a954ba1880a4fe69b3
export NEW_SHA=1234567890abcdef1234567890abcdef12345678
export UBUNTU=docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486
export DEBIAN=docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9
worker=$TEST_SRC/scripts/qualify-linux-deb.sh

python3 -I - "$work/seed" "$here/qualify-linux-deb.sh" "$worker" <<'PY'
import hashlib
import io
import os
from pathlib import Path
import struct
import subprocess
import sys
import tarfile

seed, original, test = map(Path, sys.argv[1:])
header = b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHI", 3, 62, 1) + bytes(40)
for name in "rex", "lab_grid":
    path = seed / "fixtures" / name
    path.write_bytes(header + name.encode())
    path.chmod(0o755)
xml = {version: f'<component><id>io.github.zzwong.RexOx</id><name>Rex {version}</name></component>\n'.encode()
       for version in ("1.0.0", "1.1.0")}
for version, metadata in xml.items():
    (seed / f"{version}.xml").write_bytes(metadata)
for version, gui, tui, out, metadata in (
        ("1.0.0", b"old gui", b"old tui", "packages", xml["1.0.0"]),
        ("1.1.0", b"new gui", b"new tui", "packages", xml["1.1.0"]),
        ("1.1.0", b"new gui", b"old tui", "same-tui", xml["1.1.0"]),
        ("1.0.0", b"old gui", b"old tui", "candidate-xml", xml["1.1.0"]),
        ("1.1.0", b"new gui", b"new tui", "changed-xml", xml["1.1.0"] + b"\n"),
        ("1.1.0", b"new gui", b"new tui", "missing-xml", None),
        ("1.1.0", b"new gui", b"new tui", "symlink-xml", "../rex.xml")):
    dest = seed / out
    dest.mkdir(exist_ok=True)
    stage = seed / (version + out)
    (stage / "usr/bin").mkdir(parents=True)
    (stage / "DEBIAN").mkdir()
    (stage / "DEBIAN").chmod(0o755)
    (stage / "DEBIAN/control").write_text(f"Package: rex-ox\nVersion: {version}-1\nArchitecture: amd64\n"
                                         "Maintainer: QA <qa@example.invalid>\nDescription: inert test input\n")
    if metadata is not None:
        member = stage / "usr/share/metainfo" / os.environ["METAINFO"]
        member.parent.mkdir(parents=True)
        if isinstance(metadata, str):
            (member.parent / metadata).write_bytes(xml[version])
            member.symlink_to(metadata)
        else:
            member.write_bytes(metadata)
    prefix = f"rex-ox-{version}-linux-x86_64"
    with tarfile.open(dest / f"{prefix}.tar.gz", "w:gz") as archive:
        for name, data in (("rex-gui", gui), ("rex-tui", tui)):
            data = header + data
            (stage / "usr/bin" / name).write_bytes(data)
            member = tarfile.TarInfo(f"{prefix}/bin/{name}")
            member.size = len(data)
            archive.addfile(member, io.BytesIO(data))
    subprocess.run(["dpkg-deb", "--root-owner-group", "--build", stage, dest / f"rex-ox_{version}-1_amd64.deb"],
                   check=True, stdout=subprocess.DEVNULL)
# Exercise the real pin separately. Only the disposable copy accepts the synthetic fixture.
source = original.read_text()
pin = "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f"
assert source.count(pin) == 1
assert "5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac" in source
test.write_text(source.replace(pin, hashlib.sha256((seed / "fixtures/rex").read_bytes()).hexdigest()))
PY

# Avoid relying on local tags or creating history in the test checkout.
tee "$work/bin/git" >/dev/null <<'STUB'
#!/usr/bin/env bash
set -eu
[[ $1 == -C && $2 == "$TEST_SRC" ]]
shift 2
case "$*" in
    'rev-parse HEAD') printf '%s\n' "$NEW_SHA" ;;
    'rev-parse refs/tags/v1.0.0^{commit}')
        if [[ $SCENARIO == wrong-tag ]]; then printf '%s\n' "$NEW_SHA"; else printf '%s\n' "$OLD_SHA"; fi ;;
    "--no-replace-objects show $OLD_SHA:packaging/linux/$METAINFO") cat -- "$TEST_SEED/1.0.0.xml" ;;
    "--no-replace-objects show $NEW_SHA:packaging/linux/$METAINFO") cat -- "$TEST_SEED/1.1.0.xml" ;;
    *) exit 9 ;;
esac
STUB
tee "$work/bin/podman" >/dev/null <<'STUB'
#!/usr/bin/env python3
import hashlib
import io
from pathlib import Path
import os
import subprocess
import sys
import tarfile

E = os.environ
args = sys.argv[1:]
operation = args.pop(0)
state = Path(E["CASE_DIR"])
scenario = E["SCENARIO"]
old_deb, old_tar = "rex-ox_1.0.0-1_amd64.deb", "rex-ox-1.0.0-linux-x86_64.tar.gz"
new_deb, new_tar = "rex-ox_1.1.0-1_amd64.deb", "rex-ox-1.1.0-linux-x86_64.tar.gz"

def log(value):
    with (state / "calls").open("a") as stream:
        print(value, file=stream)

if operation == "pull":
    assert args[:-1] == ["--platform", "linux/amd64"] and args[-1] in (E["UBUNTU"], E["DEBIAN"]), args
    log("pull " + args[-1])
    sys.exit(0)
if operation == "image":
    assert args[:2] == ["inspect", "--format"] and len(args) == 4, args
    image = args[-1]
    assert image in (E["UBUNTU"], E["DEBIAN"]), args
    log("inspect " + image)
    repo, pin = image.split("@")
    # A cached image may also have the index digest, even as its primary Digest.
    index = "sha256:" + "a" * 64
    primary = pin if scenario == "wrong-image-pin" else index
    os_name = "freebsd" if scenario == "wrong-image-os" else "linux"
    arch = "arm64" if scenario == "wrong-image-arch" else "amd64"
    repo_digests = [f"{repo}@{index}"]
    if scenario == "wrong-image-pin":
        repo_digests += [f"other.invalid/{repo}@{pin}", f"{image}0"]
    else:
        repo_digests.append(image)
    template = args[2]
    if template == "{{.Digest}} {{.Os}}/{{.Architecture}}":
        print(primary, f"{os_name}/{arch}")
    else:
        assert template == '{{.Os}}/{{.Architecture}}{{range .RepoDigests}}{{printf "\\n%s" .}}{{end}}', args
        print(f"{os_name}/{arch}", *repo_digests, sep="\n")
    sys.exit(0)
if operation == "rm":
    assert args == ["--force", "--ignore", "--", E["OWNED_CID"]], args
    path = Path((state / "cidfile").read_text())
    if path.exists():
        assert path.read_text() == E["OWNED_CID"] + "\n"
    last_call = (state / "calls").read_text().splitlines()[-1]
    if (last_call == "ubuntu-fresh" and scenario in ("cleanup-failure", "persistent-cleanup-failure")
            or last_call == "cleanup failed" and scenario == "persistent-cleanup-failure"):
        # Lose the CID file on the first failure to exercise retry by owned ID.
        path.unlink(missing_ok=True)
        log("cleanup failed")
        sys.exit(1)
    log("cleanup")
    sys.exit(0)
assert operation == "run", operation
match = [index for index, arg in enumerate(args) if arg in (E["UBUNTU"], E["DEBIAN"])]
assert len(match) == 1, args
index = match[0]
image, command = args[index], args[index + 1:]
suite = "ubuntu" if image == E["UBUNTU"] else "debian"
flags = set()
mounts = {}
options = iter(args[:index])
for arg in options:
    if arg == "-v":
        source, target, mode = next(options).split(":")
        assert target not in mounts, target
        mounts[target] = (Path(source), mode)
    elif arg == "--cidfile":
        cid = Path(next(options))
    elif arg == "--security-opt":
        assert next(options) == "label=disable"
    else:
        assert arg not in flags, arg
        flags.add(arg)
common = {"--rm", "--pull=never", "--http-proxy=false", "--platform", "linux/amd64"}
assert cid.is_relative_to(Path(E["TMPDIR"])) and not cid.exists(), cid
cid.write_text(E["OWNED_CID"] + "\n")
(state / "cidfile").write_text(str(cid))

def package_mounts(names):
    return {f"/packages/{name}": (state / "packages" / name, "ro") for name in names}

if "/out" in mounts:
    assert flags == common | {"--timeout=900"}, flags
    pool, mode = mounts.pop("/out")
    assert pool.name == suite and mode == "rw"
    assert mounts == package_mounts((old_deb, new_deb)), mounts
    assert command[:2] == ["bash", "-euc"], command
    assert command[3:] == ["bash", "ubuntu:24.04" if suite == "ubuntu" else "debian:13",
                           f"/packages/{old_deb}", f"/packages/{new_deb}"], command
    prep = command[2]
    subprocess.run(["bash", "-n", "-c", prep], check=True)
    expected = ['Acquire::AllowInsecureRepositories=false', 'APT::Get::AllowUnauthenticated=false',
                'APT::Update::Error-Mode=any update',
                'Dir::Cache::archives=/pool --download-only --no-install-recommends install',
                '"${download[@]}" "$2"', '"${download[@]}" "$3"',
                '"${download[@]}" python3 python3-apt xvfb imagemagick libxtst6',
                'install -y --no-install-recommends dpkg-dev', 'rm -f /pool/rex-ox_*.deb',
                'dpkg-scanpackages --multiversion . > /out/Packages']
    offsets = [prep.index(item) for item in expected]
    assert offsets == sorted(offsets) and 'ffmpeg' not in prep, prep
    assert not any(pool.iterdir())
    (pool / "Packages").write_text(f"Index for {suite}\n")
    (pool / "dependency_1_amd64.deb").write_text(f"Dependency for {suite}\n")
    (state / f"{suite}-pool").write_text(str(pool))
    log(f"prep {suite}")
    sys.exit(0)

assert flags == common | {"--network=none", "--cpus=2", "--memory=2g", "--pids-limit=512", "--timeout=180"}, flags
assert mounts.pop("/src") == (Path(E["TEST_SRC"]), "ro")
pool = Path((state / f"{suite}-pool").read_text())
assert mounts.pop("/pool") == (pool, "ro")
for fixture in "rex", "lab_grid":
    assert mounts.pop(f"/fixtures/{fixture}") == (state / "fixtures" / fixture, "ro")
evidence, mode = mounts.pop("/evidence")
assert mode == "rw" and not any(evidence.iterdir())
if command[0] == "bash":
    row = "regression"
    assert suite == "ubuntu" and not mounts and command == ["bash", "/src/scripts/test-smoke-linux-deb.sh", "/fixtures/rex"]
else:
    assert command[0] == "/src/scripts/smoke-linux-deb.sh"
    new_args = [f"/packages/{new_deb}", f"/packages/{new_tar}", E["NEW_SHA"], "/fixtures/rex", "/fixtures/lab_grid", "/evidence"]
    if command[1] == "--fresh":
        row = "fresh"
        assert command[2:] == new_args and mounts == package_mounts((new_deb, new_tar))
    else:
        row = "upgrade"
        assert command[1:] == [f"/packages/{old_deb}", f"/packages/{old_tar}", E["OLD_SHA"], *new_args]
        assert mounts == package_mounts((old_deb, old_tar, new_deb, new_tar))
assert evidence == state / "evidence" / f"{suite}-{row}", evidence
log(f"{suite}-{row}")
if scenario == "failed-row" and suite == "debian" and row == "upgrade":
    sys.exit(7)
if row == "regression":
    if scenario == "failed-regression":
        sys.exit(8)
    if scenario == "stale-package":
        with (state / "packages" / new_deb).open("ab") as stream:
            stream.write(b"changed candidate")
    if scenario == "stale-rex":
        (state / "fixtures/rex").write_bytes(b"changed fixture")
    if scenario == "stale-index":
        (pool / "Packages").write_bytes(b"changed index")
    if scenario == "stale-pool-deb":
        (pool / "dependency_1_amd64.deb").write_bytes(b"changed pool package")
    print("PASS: all Debian smoke regression checks.")
    sys.exit(0)
packages = (old_deb, old_tar, new_deb, new_tar) if row == "upgrade" else (new_deb, new_tar)
inputs = [(f"/packages/{name}", mounts[f"/packages/{name}"][0]) for name in packages]
inputs += [(f"/fixtures/{name}", state / "fixtures" / name) for name in ("rex", "lab_grid")]
inputs.append(("/pool/Packages", pool / "Packages"))
with (evidence / "inputs.sha256").open("w") as proof:
    for name, src in inputs:
        digest = hashlib.sha256(src.read_bytes()).hexdigest()
        if scenario == "different-guest-input" and suite == "debian" and row == "upgrade" and name.endswith(new_deb):
            digest = "0" * 64
        print(f"{digest}  {name}", file=proof)
files = ["dpkg-config.txt", "remove-paths.txt", "base-packages.txt", "app-packages.txt", "smoke-packages.txt",
         "prompts/clients.txt", "prompts/gui-capture.txt", "prompts/tui-capture.txt", "prompts/tui.last-grid.json",
         "prompts/tui.raw", "prompts/tui.txt", "prompts/shots/gui-before.png", "prompts/shots/gui-after.png"]
for label in ["new", "prompt"] + (["old"] if row == "upgrade" else []):
    files += [f"{label}-{suffix}.txt" for suffix in ("paths", "owners", "verify", "payload-sha256")]
if row == "fresh":
    files += ["tui-before-tools/capture.txt", "tui-before-tools/transcript.raw", "tui-before-tools/server.log",
              "prompts/gui-maps.txt", "gui-closure.tsv", "gui-mapped-libraries.tsv"]
for name in files:
    if scenario == "missing-evidence" and name == "prompts/tui.last-grid.json":
        continue
    path = evidence / name
    path.parent.mkdir(parents=True, exist_ok=True)
    if scenario == "symlink-evidence" and name == "prompts/tui.last-grid.json":
        path.symlink_to("tui.txt")
    elif name.endswith("verify.txt") or name.endswith("server.log"):
        path.touch()
    elif name.endswith("payload-sha256.txt"):
        deb = old_deb if name.startswith("old-") else new_deb
        payload = subprocess.check_output(["dpkg-deb", "--fsys-tarfile", state / "packages" / deb])
        xml_path = f"usr/share/metainfo/{E['METAINFO']}"
        with tarfile.open(fileobj=io.BytesIO(payload)) as archive:
            xml = archive.extractfile(f"./{xml_path}").read()
        path.write_text(f"{hashlib.sha256(xml).hexdigest()}  /{xml_path}\n")
    else:
        path.write_text(f"Synthetic {suite} {row} evidence: {name}\n")
if scenario == "missing-cleanup-proof":
    print("Synthetic guest log without purge confirmation.")
else:
    print("PASS: Remove and purge left no package files, server or configuration. Private user files were unchanged.")
STUB
chmod +x "$work/bin/git" "$work/bin/podman"

setup() {
    export SCENARIO=$1 CASE_DIR=$work/case-$1
    mkdir -p "$CASE_DIR/evidence"
    cp -R -- "$work/seed/packages" "$work/seed/fixtures" "$CASE_DIR/"
}
run() {
    bash "$worker" "$CASE_DIR/packages" "${1:-1.0.0}" "${2:-$OLD_SHA}" "${3:-1.1.0}" "${4:-$NEW_SHA}" \
        "$CASE_DIR/fixtures" "$CASE_DIR/evidence" > "$CASE_DIR/output" 2>&1
}
rejects() {
    local reason=$1
    shift
    if run "$@" || [[ -e $CASE_DIR/evidence/qualification.json ]] ||
        ! grep -Fq -- "$reason" "$CASE_DIR/output"; then
        printf 'FAIL: expected %s to reject with %s\n' "$SCENARIO" "$reason" >&2
        grep . "$CASE_DIR/output" >&2 || :
        exit 1
    fi
    if [[ $SCENARIO != persistent-cleanup-failure && -n $(ls -A -- "$TMPDIR") ]]; then
        printf 'FAIL: %s left qualification scratch behind\n' "$SCENARIO" >&2
        exit 1
    fi
    printf 'PASS: %s rejected without a qualification record\n' "$SCENARIO"
}
no_container() { [[ ! -e $CASE_DIR/calls ]]; }

setup success
GITHUB_RUN_ID=67890 GITHUB_RUN_ATTEMPT=2 run
python3 -I - "$CASE_DIR" <<'PY'
import hashlib
import json
from pathlib import Path
import os
import struct
import sys

case = Path(sys.argv[1])
root = case / "evidence"
path = root / "qualification.json"
record = json.loads(path.read_text())
assert path.stat().st_size < 32 * 1024 and str(case) not in path.read_text()
assert record["schema"] == 1 and record["platform"] == "linux/amd64"
assert record["tag"] == "v1.1.0" and record["commit"] == os.environ["NEW_SHA"]
assert (record["github_run_id"], record["github_run_attempt"]) == (67890, 2)
assert record["baseline"]["commit"] == os.environ["OLD_SHA"]
assert record["baseline"]["provenance"] == "source-built upgrade fixture"

def hash_file(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

for assets in record["candidate"], record["baseline"]:
    for key in "deb", "tar":
        assert assets[f"{key}_sha256"] == hash_file(case / "packages" / assets[key])
header = b"\x7fELF\x02\x01\x01" + bytes(9) + struct.pack("<HHI", 3, 62, 1) + bytes(40)
for binary, old, new in (("rex_gui", b"old gui", b"new gui"), ("rex_tui", b"old tui", b"new tui")):
    assert record["baseline"][f"{binary}_sha256"] == hashlib.sha256(header + old).hexdigest()
    assert record["candidate"][f"{binary}_sha256"] == hashlib.sha256(header + new).hexdigest()
assert record["fixture"]["expected_api_revision"] == 30
assert record["fixture"]["elf_sha256"] == hash_file(case / "fixtures/rex")
assert record["fixture"]["lab_grid_sha256"] == hash_file(case / "fixtures/lab_grid")
assert record["fixture"]["archive_sha256"] == "5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac"
expected_rows = [(suite, mode) for suite in ("ubuntu", "debian") for mode in ("fresh", "upgrade")]
assert [(row["suite"], row["mode"]) for row in record["rows"]] == expected_rows
for row in record["rows"]:
    for key in "deb_sha256", "tar_sha256":
        assert row[key] == record["candidate"][key]
    assert row["status"] == "pass"
    assert row["rex_sha256"] == record["fixture"]["elf_sha256"]
    assert row["lab_grid_sha256"] == record["fixture"]["lab_grid_sha256"]
    assert row.get("baseline_commit") == (os.environ["OLD_SHA"] if row["mode"] == "upgrade" else None)
    versions = {"new": "1.1.0", "prompt": "1.1.0"}
    if row["mode"] == "upgrade":
        versions["old"] = "1.0.0"
    for label, version in versions.items():
        path = f"{row['suite']}-{row['mode']}/{label}-payload-sha256.txt"
        assert path in row["evidence_sha256"]
        xml_sha = hash_file(Path(os.environ["TEST_SEED"]) / f"{version}.xml")
        assert f"{xml_sha}  /usr/share/metainfo/{os.environ['METAINFO']}" in (root / path).read_text().splitlines()
regression = record["regression"]
assert (regression["suite"], regression["status"]) == ("ubuntu", "pass")
for row in [*record["rows"], regression]:
    suite = row["suite"]
    assert row["image"] == os.environ[suite.upper()] and row["image_digest"] == row["image"].split("@")[1]
    assert row["pool_index_sha256"] == hashlib.sha256(f"Index for {suite}\n".encode()).hexdigest()
    assert row["evidence_sha256"]
    for name, digest in row["evidence_sha256"].items():
        assert hash_file(root / name) == digest, name
calls = []
for suite in "ubuntu", "debian":
    image = os.environ[suite.upper()]
    calls += [f"pull {image}", f"inspect {image}", f"prep {suite}", "cleanup"]
    calls += [f"{suite}-fresh", "cleanup", f"{suite}-upgrade", "cleanup"]
calls += ["ubuntu-regression", "cleanup"]
assert (case / "calls").read_text().splitlines() == calls
assert not any(Path(os.environ["TMPDIR"]).iterdir())
PY
printf '%s\n' 'PASS: four candidate rows, separate suite pools, fifth regression, evidence digests and cleanup'

setup local
run
python3 -I - "$CASE_DIR/evidence/qualification.json" <<'PY'
import json
from pathlib import Path
import sys
record = json.loads(Path(sys.argv[1]).read_text())
assert record["github_run_id"] is record["github_run_attempt"] is None
PY
printf '%s\n' 'PASS: local qualification has no GitHub run identity'

setup wrong-baseline
rejects 'pinned v1.0.0 source baseline' 0.9.0
no_container
setup wrong-baseline-sha
rejects 'pinned v1.0.0 source baseline' 1.0.0 "$NEW_SHA"
no_container
setup wrong-tag
rejects 'local v1.0.0 tag does not match'
no_container
setup non-increasing
rejects 'candidate must sort after the baseline' 1.0.0 "$OLD_SHA" 1.0.0
no_container
setup wrong-candidate-sha
rejects 'checkout does not match the candidate commit' 1.0.0 "$OLD_SHA" 1.1.0 1111111111111111111111111111111111111111
no_container
setup run-without-attempt
GITHUB_RUN_ID=67890 rejects 'Set both GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT'
no_container
setup stale-evidence
printf 'pre-existing\n' > "$CASE_DIR/evidence/qualification.json"
if run || ! grep -Fq 'empty writable evidence root' "$CASE_DIR/output" ||
    [[ $(< "$CASE_DIR/evidence/qualification.json") != pre-existing ]]; then
    printf '%s\n' 'FAIL: a pre-existing qualification record was accepted or changed' >&2
    exit 1
fi
no_container
printf '%s\n' 'PASS: pre-existing evidence rejected without changing its contents'
setup wrong-fixture
cp -- "$here/qualify-linux-deb.sh" "$worker.unmodified"
# Keep the copied script in the same checkout so only the Rex pin differs.
worker=$worker.unmodified
rejects 'pinned stable Rex ELF'
worker=${worker%.unmodified}
no_container
setup mismatch
cp -- "$work/seed/same-tui/rex-ox_1.1.0-1_amd64.deb" "$CASE_DIR/packages/"
rejects 'client ELF bytes differ'
no_container
setup reused-client
cp -- "$work/seed/same-tui/"* "$CASE_DIR/packages/"
rejects 'old and new rex-tui must differ'
no_container

for scenario in candidate-xml changed-xml missing-xml symlink-xml; do
    setup "$scenario"
    cp -- "$work/seed/$scenario/"*.deb "$CASE_DIR/packages/"
    case $scenario in
        candidate-xml) rejects 'rex-ox_1.0.0-1_amd64.deb: AppStream XML bytes differ from the producing commit' ;;
        changed-xml) rejects 'rex-ox_1.1.0-1_amd64.deb: AppStream XML bytes differ from the producing commit' ;;
        missing-xml) rejects 'missing AppStream XML member' ;;
        symlink-xml) rejects 'expected a single regular AppStream XML member' ;;
    esac
    no_container
done

for scenario in wrong-image-pin wrong-image-os wrong-image-arch; do
    setup "$scenario"
    if [[ $scenario == wrong-image-pin ]]; then
        rejects 'Pinned reference is missing from RepoDigests'
    else
        rejects 'Unexpected platform for ubuntu; expected linux/amd64.'
    fi
    [[ $(< "$CASE_DIR/calls") == "pull $UBUNTU"$'\n'"inspect $UBUNTU" ]]
done
setup failed-row
rejects 'debian upgrade exited with status 7'
setup failed-regression
rejects 'ubuntu regression exited with status 8'
setup cleanup-failure
rejects 'Container cleanup failed'
[[ $(tail -n 3 "$CASE_DIR/calls") == $'ubuntu-fresh\ncleanup failed\ncleanup' ]]
setup persistent-cleanup-failure
rejects "Owned container ID: $OWNED_CID"
[[ $(tail -n 3 "$CASE_DIR/calls") == $'ubuntu-fresh\ncleanup failed\ncleanup failed' ]]
cidfile=$(< "$CASE_DIR/cidfile")
[[ $(< "$cidfile") == "$OWNED_CID" ]]
grep -Fq -- "Retained scratch: ${cidfile%/*}" "$CASE_DIR/output"
rm -rf -- "${cidfile%/*}"
setup missing-cleanup-proof
rejects 'missing completion marker'
setup missing-evidence
rejects 'missing or invalid evidence: ubuntu-fresh/prompts/tui.last-grid.json'
setup symlink-evidence
rejects 'missing or invalid evidence: ubuntu-fresh/prompts/tui.last-grid.json'
setup different-guest-input
rejects 'guest input digests do not match for debian-upgrade'
setup stale-package
rejects 'A package, tarball or fixture changed'
setup stale-rex
rejects 'A package, tarball or fixture changed'
setup stale-index
rejects 'ubuntu apt pool changed'
setup stale-pool-deb
rejects 'ubuntu apt pool changed'

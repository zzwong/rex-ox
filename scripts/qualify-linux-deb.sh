#!/usr/bin/env bash
# Qualify exact local Debian packages from a trusted release build handoff.
set -euo pipefail
export LC_ALL=C
umask 077

fail() { printf 'qualify-linux-deb: %s\n' "$*" >&2; exit 1; }
usage() {
    printf '%s\n' 'Usage: qualify-linux-deb.sh PACKAGES_DIR OLD_VERSION OLD_SHA NEW_VERSION NEW_SHA FIXTURE_DIR EVIDENCE_ROOT' \
        'Use the source-built v1.0.0 baseline and exact candidate archives and packages.' \
        'Supply the pinned stable amd64 rex and the candidate lab_grid in FIXTURE_DIR.' \
        'Keep the inputs under exclusive control. EVIDENCE_ROOT must already exist and be empty.'
}
if [[ $# == 1 && $1 == --help ]]; then usage; exit 0; fi
[[ $# == 7 ]] || { usage >&2; exit 2; }

old=$2 old_sha=$3 new=$4 new_sha=$5
baseline_sha=ad9f78ac9eac94176e8522a954ba1880a4fe69b3
rex_archive_sha=5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac
rex_sha=302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f
ubuntu=docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486
debian=docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9
[[ $old == 1.0.0 && $old_sha == "$baseline_sha" ]] || fail 'Use the pinned v1.0.0 source baseline.'
[[ $new =~ ^(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})$ &&
   $new_sha =~ ^[0-9a-f]{40}$ && $new_sha != "$old_sha" ]] || fail 'Give the numeric candidate version and full candidate commit.'
dpkg --compare-versions "$old" lt "$new" || fail 'The candidate must sort after the baseline.'
run_id=${GITHUB_RUN_ID-} run_attempt=${GITHUB_RUN_ATTEMPT-}
if [[ ${GITHUB_RUN_ID+x}${GITHUB_RUN_ATTEMPT+x} ]]; then
    [[ $run_id =~ ^[1-9][0-9]{0,19}$ && $run_attempt =~ ^[1-9][0-9]{0,19}$ ]] ||
        fail 'Set both GITHUB_RUN_ID and GITHUB_RUN_ATTEMPT to positive integers.'
fi

resolve_dir() {
    local path
    path=$(realpath -e -- "$1") && [[ -d $path && $path != *[:$'\n\r\\']* ]] ||
        fail 'Use existing directories without colons, line breaks or backslashes.'
    printf '%s\n' "$path"
}
src=$(resolve_dir "$(dirname -- "${BASH_SOURCE[0]}")/..")
packages=$(resolve_dir "$1")
fixtures=$(resolve_dir "$6")
evidence=$(resolve_dir "$7")
existing=$(ls -A -- "$evidence")
[[ -z $existing && -w $evidence ]] || fail 'Use an empty writable evidence root.'
[[ $(git -C "$src" rev-parse 'refs/tags/v1.0.0^{commit}') == "$old_sha" ]] || fail 'The local v1.0.0 tag does not match the baseline pin.'
[[ $(git -C "$src" rev-parse HEAD) == "$new_sha" ]] || fail 'The checkout does not match the candidate commit.'

old_deb=rex-ox_${old}-1_amd64.deb old_tar=rex-ox-$old-linux-x86_64.tar.gz
new_deb=rex-ox_${new}-1_amd64.deb new_tar=rex-ox-$new-linux-x86_64.tar.gz
inputs=("$packages/$old_deb" "$packages/$old_tar" "$packages/$new_deb" "$packages/$new_tar" "$fixtures/rex" "$fixtures/lab_grid")
snapshot() {
    local path digest
    for path; do
        [[ -f $path && ! -L $path && -s $path ]] || fail "Missing nonempty regular input: ${path##*/}."
        digest=$(sha256sum < "$path") || return
        printf '%s\n' "${digest%% *}"
    done
}
initial=$(snapshot "${inputs[@]}")
mapfile -t hashes <<< "$initial"
[[ ${hashes[4]} == "$rex_sha" && -x $fixtures/rex && -x $fixtures/lab_grid ]] ||
    fail 'Supply the pinned stable Rex ELF and an executable lab_grid.'
for pair in "$old:$old_deb" "$new:$new_deb"; do
    file=$packages/${pair#*:}
    [[ $(dpkg-deb -f "$file" Package) == rex-ox && $(dpkg-deb -f "$file" Architecture) == amd64 &&
       $(dpkg-deb -f "$file" Version) == "${pair%%:*}-1" ]] || fail "Unexpected package identity: ${pair#*:}."
done

# Read member data without extracting paths or executing any input on the host.
elf_hashes=$(python3 -I - "$src" "$old_sha" "$new_sha" "${inputs[@]}" <<'PY'
import hashlib
from pathlib import Path
import struct
import subprocess
import sys
import tarfile

BINARIES = ("rex-gui", "rex-tui")
METAINFO = "io.github.zzwong.RexOx.metainfo.xml"


def amd64_elf(header):
    return (len(header) == 64 and header[:7] == b"\x7fELF\x02\x01\x01"
            and struct.unpack_from("<HHI", header, 16) in ((2, 62, 1), (3, 62, 1)))


def members(archive, prefix, *, xml=None):
    found = {}
    seen_xml = False
    for member in archive:
        name = member.name.removeprefix("./")
        regular = member.type in (tarfile.REGTYPE, tarfile.AREGTYPE)
        if xml is not None and name == f"usr/share/metainfo/{METAINFO}":
            if seen_xml or not regular:
                raise ValueError("expected a single regular AppStream XML member")
            with archive.extractfile(member) as stream:
                if member.size != len(xml) or stream.read() != xml:
                    raise ValueError("AppStream XML bytes differ from the producing commit")
            seen_xml = True
            continue
        if not name.startswith(prefix) or (binary := name[len(prefix):]) not in BINARIES:
            continue
        if binary in found or not regular:
            raise ValueError(f"expected a single regular {binary}")
        with archive.extractfile(member) as stream:
            header = stream.read(64)
            if not amd64_elf(header):
                raise ValueError(f"{binary} is not an amd64 ELF")
            digest = hashlib.sha256(header)
            for block in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(block)
        found[binary] = digest.hexdigest()
    if set(found) != set(BINARIES):
        raise ValueError("missing client ELF in package or tarball")
    if xml is not None and not seen_xml:
        raise ValueError("missing AppStream XML member")
    return found


def check_pair(src, commit, deb, tar):
    xml = subprocess.check_output(["git", "-C", src, "--no-replace-objects", "show",
                                   f"{commit}:packaging/linux/{METAINFO}"])
    with tarfile.open(tar, "r|gz") as archive:
        expected = members(archive, f"{tar.name.removesuffix('.tar.gz')}/bin/")
    with subprocess.Popen(["dpkg-deb", "--fsys-tarfile", deb], stdout=subprocess.PIPE) as process:
        with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
            try:
                actual = members(archive, "usr/bin/", xml=xml)
            except ValueError as error:
                raise ValueError(f"{deb.name}: {error}") from error
        # Drain tar padding so dpkg-deb can report its own exit status.
        for _ in iter(lambda: process.stdout.read(1024 * 1024), b""):
            pass
        if process.wait() != 0:
            raise ValueError(f"could not read {deb.name}")
    if actual != expected:
        raise ValueError(f"client ELF bytes differ between {deb.name} and its tarball")
    return actual


try:
    src, old_sha, new_sha, *paths = sys.argv[1:]
    old_deb, old_tar, new_deb, new_tar, rex, grid = map(Path, paths)
    for fixture in rex, grid:
        with fixture.open("rb") as stream:
            if not amd64_elf(stream.read(64)):
                raise ValueError(f"{fixture.name} is not an amd64 ELF")
    old = check_pair(src, old_sha, old_deb, old_tar)
    new = check_pair(src, new_sha, new_deb, new_tar)
    for binary in BINARIES:
        if old[binary] == new[binary]:
            raise ValueError(f"old and new {binary} must differ")
    print(*(pair[binary] for pair in (old, new) for binary in BINARIES))
except (OSError, EOFError, subprocess.CalledProcessError, tarfile.TarError, ValueError) as error:
    sys.exit(f"qualify-linux-deb: {error}")
PY
)
[[ $(snapshot "${inputs[@]}") == "$initial" ]] || fail 'An input changed during validation.'

scratch=$(resolve_dir "${TMPDIR:-/var/tmp}")
[[ $scratch != /tmp && $scratch != /tmp/* ]] || fail 'Use scratch outside /tmp.'
work=$(mktemp -d -- "$scratch/rex-deb-qualify.XXXXXXXX")
record_tmp=''
owned_cid=''
cleanup_guest() {
    local cidfile=$work/container.cid cid
    if [[ -z $owned_cid && -e $cidfile ]]; then
        cid=$(< "$cidfile") || return
        [[ $cid =~ ^[0-9a-f]{64}$ ]] || return 1
        owned_cid=$cid
    fi
    [[ -n $owned_cid ]] || return 0
    # Keep the ID for the EXIT retry even if Podman removes its CID file.
    podman rm --force --ignore -- "$owned_cid" >/dev/null || return
    rm -f -- "$cidfile" || return
    owned_cid=
}
cleanup() {
    local status=$?
    if [[ -n $work ]]; then
        if cleanup_guest; then
            rm -rf -- "$work" || status=1
        else
            printf 'qualify-linux-deb: Container cleanup failed. Retained scratch: %s\n' "$work" >&2
            if [[ -n $owned_cid ]]; then
                printf 'qualify-linux-deb: Owned container ID: %s\n' "$owned_cid" >&2
                printf '%s\n' "$owned_cid" > "$work/container.cid" || :
            fi
            status=1
        fi
    fi
    if [[ -n $record_tmp ]]; then rm -f -- "$record_tmp" || status=1; fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

common=(--rm --pull=never --http-proxy=false --platform linux/amd64 --cidfile "$work/container.cid")
offline=(--network=none --cpus=2 --memory=2g --pids-limit=512 --timeout=180)
old_mount=(-v "$packages/$old_deb:/packages/$old_deb:ro")
new_mount=(-v "$packages/$new_deb:/packages/$new_deb:ro")
# Avoid relabeling the checkout or artifacts when running on an enforcing host.
if command -v selinuxenabled >/dev/null && selinuxenabled; then common+=(--security-opt label=disable); fi

run_guest() {
    local label=$1 log=$2 status=0
    shift 2
    printf 'Running %s\n' "$label"
    podman run "${common[@]}" "$@" > "$log" 2>&1 || status=$?
    cleanup_guest || fail "Container cleanup failed for $label."
    if ((status != 0)); then
        cat -- "$log" >&2
        fail "$label exited with status $status."
    fi
}

prepare_pool() {
    local suite=$1 release=$2 image=$3 pool=$4 inspected
    if ! podman pull --platform linux/amd64 "$image" > "$evidence/$suite-pull.log" 2>&1; then
        cat -- "$evidence/$suite-pull.log" >&2
        fail "Could not pull the $suite image at its pinned digest."
    fi
    # The primary Digest can be the image index, even when the platform pin is present.
    inspected=$(podman image inspect --format '{{.Os}}/{{.Architecture}}{{range .RepoDigests}}{{printf "\n%s" .}}{{end}}' "$image") ||
        fail "Could not inspect the pinned $suite image."
    [[ ${inspected%%$'\n'*} == linux/amd64 ]] || fail "Unexpected platform for $suite; expected linux/amd64."
    grep -Fxq -- "$image" <<< "$inspected" || fail "Pinned reference is missing from RepoDigests for $suite."
    mkdir -m 755 -- "$pool"
    # shellcheck disable=SC2016
    run_guest "$suite pool preparation" "$evidence/$suite-pool.log" --timeout=900 \
        "${old_mount[@]}" "${new_mount[@]}" -v "$pool:/out:rw" "$image" \
        bash -euc '
            . /etc/os-release
            [[ $ID:$VERSION_ID == "$1" && $(dpkg --print-architecture) == amd64 && $(uname -m) == x86_64 ]]
            export DEBIAN_FRONTEND=noninteractive
            mkdir -m 755 /pool
            apt=(apt-get -o Acquire::AllowInsecureRepositories=false -o Acquire::AllowDowngradeToInsecureRepositories=false
                 -o Acquire::AllowWeakRepositories=false -o APT::Get::AllowUnauthenticated=false)
            "${apt[@]}" -o APT::Update::Error-Mode=any update
            download=("${apt[@]}" -o Dir::Cache::archives=/pool --download-only --no-install-recommends install -y)
            "${download[@]}" "$2"
            "${download[@]}" "$3"
            "${download[@]}" python3 python3-apt xvfb imagemagick libxtst6
            "${apt[@]}" install -y --no-install-recommends dpkg-dev
            # Local build inputs must never become part of the distro dependency pool.
            rm -f /pool/rex-ox_*.deb
            cd /pool
            install -m 644 -- ./*.deb /out/
            dpkg-scanpackages --multiversion . > /out/Packages
            chmod 644 /out/Packages
        ' bash "$release" "/packages/$old_deb" "/packages/$new_deb"
}

run_row() {
    local suite=$1 row=$2 image=$3 dir=$evidence/$1-$2
    shift 3
    mkdir -- "$dir"
    run_guest "$suite $row" "$dir.log" "${offline[@]}" \
        -v "$src:/src:ro" -v "$work/$suite:/pool:ro" \
        -v "$fixtures/rex:/fixtures/rex:ro" -v "$fixtures/lab_grid:/fixtures/lab_grid:ro" \
        -v "$dir:/evidence:rw" "$@" "$image" "${command[@]}"
}

snapshot_pool() { snapshot "$work/$1/Packages" "$work/$1/"*.deb; }

declare -A pools
new_args=("/packages/$new_deb" "/packages/$new_tar" "$new_sha" /fixtures/rex /fixtures/lab_grid /evidence)
new_tar_mount=(-v "$packages/$new_tar:/packages/$new_tar:ro")
for suite in ubuntu debian; do
    if [[ $suite == ubuntu ]]; then image=$ubuntu release=ubuntu:24.04; else image=$debian release=debian:13; fi
    prepare_pool "$suite" "$release" "$image" "$work/$suite"
    pools[$suite]=$(snapshot_pool "$suite")
    command=(/src/scripts/smoke-linux-deb.sh --fresh "${new_args[@]}")
    run_row "$suite" fresh "$image" "${new_mount[@]}" "${new_tar_mount[@]}"
    command=(/src/scripts/smoke-linux-deb.sh "/packages/$old_deb" "/packages/$old_tar" "$old_sha" "${new_args[@]}")
    run_row "$suite" upgrade "$image" "${old_mount[@]}" -v "$packages/$old_tar:/packages/$old_tar:ro" \
        "${new_mount[@]}" "${new_tar_mount[@]}"
done
command=(bash /src/scripts/test-smoke-linux-deb.sh /fixtures/rex)
run_row ubuntu regression "$ubuntu"
for suite in ubuntu debian; do
    [[ $(snapshot_pool "$suite") == "${pools[$suite]}" ]] || fail "The $suite apt pool changed."
done
[[ $(snapshot "${inputs[@]}") == "$initial" && -x $fixtures/rex && -x $fixtures/lab_grid ]] ||
    fail 'A package, tarball or fixture changed during qualification.'

# The signing handoff contains only bounded fields, never a raw guest log or a host path.
record_tmp=$(mktemp -- "$evidence/.qualification.XXXXXXXX")
python3 -I - "$evidence" "$old" "$old_sha" "$new" "$new_sha" "$run_id" "$run_attempt" "$(uname -m)" \
    "$ubuntu" "${pools[ubuntu]%%$'\n'*}" "$debian" "${pools[debian]%%$'\n'*}" "$rex_archive_sha" \
    "$old_deb" "$old_tar" "$new_deb" "$new_tar" "$initial" "$elf_hashes" > "$record_tmp" <<'PY'
import hashlib
import json
from pathlib import Path
import re
import sys

(root, old, old_sha, new, new_sha, run_id, attempt, host_arch, ubuntu, ubuntu_index, debian, debian_index,
 rex_archive_sha, old_deb, old_tar, new_deb, new_tar, inputs, clients) = sys.argv[1:]
root = Path(root)
old_deb_sha, old_tar_sha, new_deb_sha, new_tar_sha, rex_sha, grid_sha = inputs.splitlines()
old_gui, old_tui, new_gui, new_tui = clients.split()


def evidence_digest(path, *, empty=False, marker=None):
    file = root / path
    if (any(p.is_symlink() for p in (file, *file.parents) if root in p.parents)
            or not file.is_file() or (not empty and file.stat().st_size == 0)):
        raise ValueError(f"missing or invalid evidence: {path}")
    with file.open("rb") as stream:
        if marker is not None:
            stream.seek(max(0, file.stat().st_size - 4096))
            if stream.read().rstrip().splitlines()[-1:] != [marker]:
                raise ValueError(f"missing completion marker: {path}")
            stream.seek(0)
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_guest_inputs(name, index, *, upgrade):
    inputs = [(new_deb_sha, f"/packages/{new_deb}"), (new_tar_sha, f"/packages/{new_tar}"),
              (rex_sha, "/fixtures/rex"), (grid_sha, "/fixtures/lab_grid"), (index, "/pool/Packages")]
    if upgrade:
        inputs[:0] = [(old_deb_sha, f"/packages/{old_deb}"), (old_tar_sha, f"/packages/{old_tar}")]
    proof = f"{name}/inputs.sha256"
    digest = evidence_digest(proof)
    expected = "".join(f"{sha}  {path}\n" for sha, path in inputs).encode()
    if hashlib.sha256(expected).hexdigest() != digest:
        raise ValueError(f"guest input digests do not match for {name}")
    return digest


def assets(version, commit, deb, deb_sha, tar, tar_sha, gui_sha, tui_sha):
    return {"version": version, "commit": commit, "deb": deb, "deb_sha256": deb_sha,
            "tar": tar, "tar_sha256": tar_sha, "rex_gui_sha256": gui_sha, "rex_tui_sha256": tui_sha}


try:
    if not re.fullmatch(r"[a-zA-Z0-9_]{1,32}", host_arch):
        raise ValueError("unexpected host architecture")
    baseline = assets(old, old_sha, old_deb, old_deb_sha, old_tar, old_tar_sha, old_gui, old_tui)
    baseline.update(tag="v" + old, provenance="source-built upgrade fixture")
    fixture = {"version": "1.0.1", "expected_api_revision": 30, "archive_sha256": rex_archive_sha,
               "elf_sha256": rex_sha, "lab_grid_sha256": grid_sha}
    rows = []
    for suite, release, image, index in (("ubuntu", "24.04", ubuntu, ubuntu_index),
                                          ("debian", "13", debian, debian_index)):
        context = {"suite": suite, "release": release, "image": image, "image_digest": image.split("@")[1],
                   "pool_index_sha256": index, "rex_sha256": rex_sha}
        for mode in "fresh", "upgrade":
            name = f"{suite}-{mode}"
            required = ["dpkg-config.txt", "remove-paths.txt", "base-packages.txt", "app-packages.txt",
                        "smoke-packages.txt", "new-paths.txt", "new-owners.txt", "new-payload-sha256.txt",
                        "prompt-paths.txt", "prompt-owners.txt", "prompt-payload-sha256.txt", "prompts/clients.txt",
                        "prompts/gui-capture.txt",
                        "prompts/tui-capture.txt", "prompts/shots/gui-before.png", "prompts/shots/gui-after.png",
                        "prompts/tui.last-grid.json", "prompts/tui.raw", "prompts/tui.txt"]
            may_be_empty = ["new-verify.txt", "prompt-verify.txt"]
            row = dict(context, mode=mode, status="pass", deb_sha256=new_deb_sha, tar_sha256=new_tar_sha,
                       lab_grid_sha256=grid_sha)
            if mode == "fresh":
                required += ["tui-before-tools/capture.txt", "tui-before-tools/transcript.raw", "prompts/gui-maps.txt",
                             "gui-closure.tsv", "gui-mapped-libraries.tsv"]
                may_be_empty += ["tui-before-tools/server.log"]
            else:
                row["baseline_commit"] = old_sha
                required += ["old-paths.txt", "old-owners.txt", "old-payload-sha256.txt"]
                may_be_empty += ["old-verify.txt"]
            evidence = {f"{name}/{path}": evidence_digest(f"{name}/{path}") for path in required}
            evidence.update({f"{name}/{path}": evidence_digest(f"{name}/{path}", empty=True) for path in may_be_empty})
            evidence[f"{name}/inputs.sha256"] = verify_guest_inputs(name, index, upgrade=mode == "upgrade")
            evidence[f"{name}.log"] = evidence_digest(f"{name}.log", marker=(
                b"PASS: Remove and purge left no package files, server or configuration. Private user files were unchanged."))
            row["evidence_sha256"] = evidence
            rows.append(row)
        if suite == "ubuntu":
            regression = dict(context, status="pass", evidence_sha256={"ubuntu-regression.log": evidence_digest(
                "ubuntu-regression.log", marker=b"PASS: all Debian smoke regression checks.")})
    record = {"schema": 1, "purpose": "debian-package-qualification", "platform": "linux/amd64", "host_arch": host_arch,
              "execution": "native" if host_arch == "x86_64" else "emulated", "tag": "v" + new, "version": new,
              "commit": new_sha, "github_run_id": int(run_id) if run_id else None,
              "github_run_attempt": int(attempt) if attempt else None, "baseline": baseline,
              "candidate": assets(new, new_sha, new_deb, new_deb_sha, new_tar, new_tar_sha, new_gui, new_tui),
              "fixture": fixture, "rows": rows, "regression": regression}
    result = json.dumps(record, indent=2) + "\n"
    if len(result) > 32 * 1024:
        raise ValueError("qualification record exceeds 32 KiB")
    sys.stdout.write(result)
except (OSError, ValueError) as error:
    sys.exit(f"qualify-linux-deb: {error}")
PY

rm -rf -- "$work" || fail 'Could not remove qualification scratch.'
work=
mv -nT -- "$record_tmp" "$evidence/qualification.json" && [[ ! -e $record_tmp ]] ||
    fail 'Could not publish qualification.json without overwriting it.'
record_tmp=
printf '%s\n' 'PASS: Four Debian package rows and the Ubuntu regression passed. See qualification.json.'

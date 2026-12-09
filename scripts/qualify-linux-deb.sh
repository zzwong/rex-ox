#!/usr/bin/env bash
# Qualify a local Debian package candidate in offline Podman guests.
set -euo pipefail
export LC_ALL=C
umask 077

fail() { printf 'qualify-linux-deb: %s\n' "$*" >&2; exit 1; }
usage() {
    printf '%s\n' 'Usage: qualify-linux-deb.sh PACKAGES_DIR BASELINE_TAG OLD_SHA NEW_VERSION NEW_SHA FIXTURE_DIR EVIDENCE_ROOT' \
        '   or: qualify-linux-deb.sh --fresh-only PACKAGES_DIR NEW_VERSION NEW_SHA FIXTURE_DIR EVIDENCE_ROOT' \
        'On amd64, supply the verified baseline tarball and .deb and fetch the baseline tag locally.' \
        'On arm64, use --fresh-only; there is no published arm64 upgrade baseline.' \
        'Put the candidate tarball and .deb in PACKAGES_DIR, and the pinned native Rex and candidate lab_grid in FIXTURE_DIR.' \
        'Keep the inputs under your exclusive control. EVIDENCE_ROOT must already exist and be empty.'
}
if [[ $# == 1 && $1 == --help ]]; then usage; exit 0; fi
baseline_tag='' old_sha=''
fresh_only=false
if [[ ${1:-} == --fresh-only ]]; then
    fresh_only=true
    shift
else
    [[ $# == 7 ]] || { usage >&2; exit 2; }
    baseline_tag=$2 old_sha=$3
    set -- "$1" "${@:4}"
fi
[[ $# == 5 ]] || { usage >&2; exit 2; }

host_arch=$(uname -m) deb_arch=$(dpkg --print-architecture)
case "$host_arch:$deb_arch" in
    x86_64:amd64)
        ! $fresh_only || fail 'amd64 qualification requires the published baseline.'
        ubuntu=docker.io/library/ubuntu@sha256:b7521181b30c566b297c6b60a0a59124213353c05552c67c76285ffef2866486
        debian=docker.io/library/debian@sha256:1c2fd3096624441883bc13fd646c376664b3ee8a990fde0f6246e567349512e9 ;;
    aarch64:arm64)
        $fresh_only || fail 'Use --fresh-only; there is no published arm64 upgrade baseline.'
        ubuntu=docker.io/library/ubuntu@sha256:0441d7a15b4d567b3e581c598cea45bd2f38cb2834c3b706550c8bebf075064f
        debian=docker.io/library/debian@sha256:5f7804931eafcc35b5b18ed000c1858c88a5773ff78e1316e6bb6d10d0615fa0 ;;
    *) fail 'Use a native amd64 or arm64 Debian-family host.' ;;
esac
new=$2 new_sha=$3
version_pattern='(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})\.(0|[1-9][0-9]{0,9})'
[[ $new =~ ^${version_pattern}$ && $new_sha =~ ^[0-9a-f]{40}$ && $new_sha != "$old_sha" ]] ||
    fail 'Give the numeric candidate version and a full candidate commit distinct from the baseline.'
old=
if ! $fresh_only; then
    [[ $baseline_tag =~ ^v${version_pattern}$ && $old_sha =~ ^[0-9a-f]{40}$ ]] ||
        fail 'Give a vX.Y.Z baseline tag and its full source commit.'
    old=${baseline_tag#v}
    dpkg --compare-versions "$old" lt "$new" || fail 'The candidate must sort after the baseline.'
fi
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
fixtures=$(resolve_dir "$4")
evidence=$(resolve_dir "$5")
existing=$(ls -A -- "$evidence")
[[ -z $existing && -w $evidence ]] || fail 'Use an empty writable evidence root.'
if ! $fresh_only; then
    [[ $(git -C "$src" --no-replace-objects rev-parse --verify "refs/tags/$baseline_tag^{commit}" 2>/dev/null) == "$old_sha" ]] ||
        fail "The local $baseline_tag tag does not peel to the baseline source commit."
fi
[[ $(git -C "$src" rev-parse HEAD) == "$new_sha" ]] || fail 'The checkout does not match the candidate commit.'

pins=$("$src/scripts/fetch-linux-smoke-fixture.sh" --pins "$deb_arch")
IFS=$'\t' read -r rex_server_version api_revision rex_archive_sha rex_sha <<< "$pins"
[[ $rex_server_version =~ ^${version_pattern}$ && $api_revision =~ ^[1-9][0-9]{0,2}$ &&
   $rex_archive_sha =~ ^[0-9a-f]{64}$ && $rex_sha =~ ^[0-9a-f]{64}$ ]] || fail "Invalid $deb_arch Rex fixture pins."

new_deb=rex-ox_${new}-1_$deb_arch.deb new_tar=rex-ox-$new-linux-$host_arch.tar.gz
digest_input() {
    local path=$1 digest
    [[ -f $path && ! -L $path && -s $path ]] || fail "Missing nonempty regular input: ${path##*/}."
    digest=$(sha256sum < "$path") || return
    printf '%s\n' "${digest%% *}"
}
new_deb_sha=$(digest_input "$packages/$new_deb")
new_tar_sha=$(digest_input "$packages/$new_tar")
rex_input_sha=$(digest_input "$fixtures/rex")
grid_sha=$(digest_input "$fixtures/lab_grid")
[[ $rex_input_sha == "$rex_sha" && -x $fixtures/rex && -x $fixtures/lab_grid ]] ||
    fail 'Supply the pinned stable Rex ELF and an executable lab_grid.'
old_deb='' old_tar='' old_deb_sha='' old_tar_sha=''
old_mount=() old_pool_args=() old_identity=() old_appstream=()
if ! $fresh_only; then
    old_deb=rex-ox_${old}-1_$deb_arch.deb old_tar=rex-ox-$old-linux-$host_arch.tar.gz
    old_deb_sha=$(digest_input "$packages/$old_deb")
    old_tar_sha=$(digest_input "$packages/$old_tar")
    python3 -I -B - "$src" "$baseline_tag" "$old_sha" "$old_deb" "$old_deb_sha" "$old_tar" "$old_tar_sha" <<'PY'
from pathlib import Path
import sys

src, tag, commit, deb, deb_sha, tar, tar_sha = sys.argv[1:]
sys.path.insert(0, str(Path(src) / "scripts/release"))
from deb_baseline import load_pins

try:
    if load_pins() != dict(tag=tag, commit=commit, deb=deb, deb_sha256=deb_sha, tar=tar, tar_sha256=tar_sha):
        raise ValueError("The baseline inputs do not match the published release pins.")
except (OSError, ValueError) as error:
    sys.exit(f"qualify-linux-deb: {error}")
PY

    old_mount=(-v "$packages/$old_deb:/packages/$old_deb:ro")
    old_pool_args=("/packages/$old_deb")
    old_identity=("$old:$old_deb")
    old_appstream=("$old_sha" "$packages/$old_deb")
fi

for pair in "${old_identity[@]}" "$new:$new_deb"; do
    file=$packages/${pair#*:}
    [[ $(dpkg-deb -f "$file" Package) == rex-ox && $(dpkg-deb -f "$file" Architecture) == "$deb_arch" &&
       $(dpkg-deb -f "$file" Version) == "${pair%%:*}-1" ]] || fail "Unexpected package identity: ${pair#*:}."
done

# The guests compare tarball files; AppStream XML is only in the .deb, so check it against Git here.
python3 -I -B - "$src" "${old_appstream[@]}" "$new_sha" "$packages/$new_deb" <<'PY'
from pathlib import Path
import subprocess
import sys
import tarfile

METAINFO = "io.github.zzwong.RexOx.metainfo.xml"


def check_appstream(src, commit, deb):
    xml = subprocess.check_output(["git", "-C", src, "--no-replace-objects", "show",
                                   f"{commit}:packaging/linux/{METAINFO}"])
    seen = False
    with subprocess.Popen(["dpkg-deb", "--fsys-tarfile", deb], stdout=subprocess.PIPE) as process:
        with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
            for member in archive:
                if member.name.removeprefix("./") != f"usr/share/metainfo/{METAINFO}":
                    continue
                if seen or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE):
                    raise ValueError("expected a single regular AppStream XML member")
                with archive.extractfile(member) as stream:
                    if member.size != len(xml) or stream.read() != xml:
                        raise ValueError("AppStream XML bytes differ from the producing commit")
                seen = True
        # Drain tar padding so dpkg-deb can report its own exit status.
        for _ in iter(lambda: process.stdout.read(1024 * 1024), b""):
            pass
        if process.wait() != 0:
            raise ValueError("could not read package payload")
    if not seen:
        raise ValueError("missing AppStream XML member")


src, *inputs = sys.argv[1:]
for commit, deb in zip(inputs[::2], inputs[1::2], strict=True):
    try:
        check_appstream(src, commit, deb)
    except (OSError, EOFError, subprocess.CalledProcessError, tarfile.TarError, ValueError) as error:
        sys.exit(f"qualify-linux-deb: {Path(deb).name}: {error}")
PY

scratch=$(resolve_dir "${TMPDIR:-/var/tmp}")
[[ $scratch != /tmp && $scratch != /tmp/* ]] || fail 'Use a scratch directory outside /tmp.'
work=$(mktemp -d -- "$scratch/rex-deb-qualify.XXXXXXXX")
record_tmp=''
cleanup() {
    local status=$?
    if [[ -n $work ]]; then rm -rf -- "$work" || status=1; fi
    if [[ -n $record_tmp ]]; then rm -f -- "$record_tmp" || status=1; fi
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

platform=linux/$deb_arch
common=(--rm --pull=never --http-proxy=false --platform "$platform")
offline=(--network=none --cpus=2 --memory=2g --pids-limit=512 --timeout=180)
new_mount=(-v "$packages/$new_deb:/packages/$new_deb:ro")
# Avoid relabeling the checkout or artifacts when running on an enforcing host.
if command -v selinuxenabled >/dev/null && selinuxenabled; then common+=(--security-opt label=disable); fi

run_guest() {
    local label=$1 log=$2 status=0
    shift 2
    printf 'Running %s\n' "$label"
    podman run "${common[@]}" "$@" > "$log" 2>&1 || status=$?
    if ((status != 0)); then
        cat -- "$log" >&2
        fail "$label exited with status $status."
    fi
}

prepare_pool() {
    local suite=$1 release=$2 image=$3 pool=$4 inspected
    if ! podman pull --platform "$platform" "$image" > "$evidence/$suite-pull.log" 2>&1; then
        cat -- "$evidence/$suite-pull.log" >&2
        fail "Could not pull the $suite image at its pinned digest."
    fi
    # The primary Digest can be the image index, even when the platform pin is present.
    inspected=$(podman image inspect --format '{{.Os}}/{{.Architecture}}{{range .RepoDigests}}{{printf "\n%s" .}}{{end}}' "$image") ||
        fail "Could not inspect the pinned $suite image."
    [[ ${inspected%%$'\n'*} == "$platform" ]] || fail "Unexpected platform for $suite; expected $platform."
    grep -Fxq -- "$image" <<< "$inspected" || fail "Pinned reference is missing from RepoDigests for $suite."
    mkdir -m 755 -- "$pool"
    # shellcheck disable=SC2016
    run_guest "$suite pool preparation" "$evidence/$suite-pool.log" --timeout=900 \
        "${old_mount[@]}" "${new_mount[@]}" -v "$pool:/out:rw" "$image" \
        bash -euc '
            . /etc/os-release
            [[ $ID:$VERSION_ID == "$1" && $(dpkg --print-architecture) == "$2" && $(uname -m) == "$3" ]]
            shift 3
            export DEBIAN_FRONTEND=noninteractive
            mkdir -m 755 /pool
            apt=(apt-get -o Acquire::AllowInsecureRepositories=false -o Acquire::AllowDowngradeToInsecureRepositories=false
                 -o Acquire::AllowWeakRepositories=false -o APT::Get::AllowUnauthenticated=false)
            "${apt[@]}" -o APT::Update::Error-Mode=any update
            download=("${apt[@]}" -o Dir::Cache::archives=/pool --download-only --no-install-recommends install -y)
            for package in "$@"; do "${download[@]}" "$package"; done
            "${download[@]}" python3 python3-apt xvfb imagemagick libxtst6
            "${apt[@]}" install -y --no-install-recommends dpkg-dev
            # Local build inputs must never become part of the distro dependency pool.
            rm -f /pool/rex-ox_*.deb
            cd /pool
            install -m 644 -- ./*.deb /out/
            dpkg-scanpackages --multiversion . > /out/Packages
            chmod 644 /out/Packages
        ' bash "$release" "$deb_arch" "$host_arch" "${old_pool_args[@]}" "/packages/$new_deb"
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

declare -A pool_indexes
new_args=("/packages/$new_deb" "/packages/$new_tar" "$new_sha" /fixtures/rex /fixtures/lab_grid /evidence)
new_tar_mount=(-v "$packages/$new_tar:/packages/$new_tar:ro")
for suite in ubuntu debian; do
    if [[ $suite == ubuntu ]]; then image=$ubuntu release=ubuntu:24.04; else image=$debian release=debian:13; fi
    prepare_pool "$suite" "$release" "$image" "$work/$suite"
    pool_indexes[$suite]=$(digest_input "$work/$suite/Packages")
    command=(/src/scripts/smoke-linux-deb.sh --fresh "${new_args[@]}")
    run_row "$suite" fresh "$image" "${new_mount[@]}" "${new_tar_mount[@]}"
    if ! $fresh_only; then
        command=(/src/scripts/smoke-linux-deb.sh "/packages/$old_deb" "/packages/$old_tar" "$old_sha" "${new_args[@]}")
        run_row "$suite" upgrade "$image" "${old_mount[@]}" -v "$packages/$old_tar:/packages/$old_tar:ro" \
            "${new_mount[@]}" "${new_tar_mount[@]}"
    fi
done
command=(bash /src/scripts/test-smoke-linux-deb.sh /fixtures/rex)
run_row ubuntu regression "$ubuntu"

# The qualification record contains only bounded fields, never a raw guest log or a host path.
record_tmp=$(mktemp -- "$evidence/.qualification.XXXXXXXX")
python3 -I - "$evidence" "$baseline_tag" "$old" "$old_sha" "$new" "$new_sha" "$run_id" "$run_attempt" "$host_arch" "$platform" \
    "$ubuntu" "${pool_indexes[ubuntu]}" "$debian" "${pool_indexes[debian]}" \
    "$rex_server_version" "$api_revision" "$rex_archive_sha" "$rex_sha" "$grid_sha" \
    "$old_deb" "$old_deb_sha" "$old_tar" "$old_tar_sha" "$new_deb" "$new_deb_sha" "$new_tar" "$new_tar_sha" > "$record_tmp" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

(root, baseline_tag, old, old_sha, new, new_sha, run_id, attempt, host_arch, platform,
 ubuntu, ubuntu_index, debian, debian_index,
 rex_server_version, api_revision, rex_archive_sha, rex_sha, grid_sha,
 old_deb, old_deb_sha, old_tar, old_tar_sha, new_deb, new_deb_sha, new_tar, new_tar_sha) = sys.argv[1:]
root = Path(root)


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


def assets(version, commit, deb, deb_sha, tar, tar_sha):
    return {"version": version, "commit": commit, "deb": deb, "deb_sha256": deb_sha,
            "tar": tar, "tar_sha256": tar_sha}


try:
    baseline = None
    if baseline_tag:
        baseline = assets(old, old_sha, old_deb, old_deb_sha, old_tar, old_tar_sha)
        baseline.update(tag=baseline_tag, provenance="published signed release")
    fixture = {"rex_server_version": rex_server_version, "expected_api_revision": int(api_revision),
               "archive_sha256": rex_archive_sha, "elf_sha256": rex_sha, "lab_grid_sha256": grid_sha}
    rows = []
    for suite, release, image, index in (("ubuntu", "24.04", ubuntu, ubuntu_index),
                                          ("debian", "13", debian, debian_index)):
        context = {"suite": suite, "release": release, "image": image, "image_digest": image.split("@")[1],
                   "pool_index_sha256": index, "rex_sha256": rex_sha}
        for mode in "fresh", "upgrade":
            if mode == "upgrade" and baseline is None:
                rows.append(dict(suite=suite, release=release, mode=mode, status="skipped",
                                 reason="No published arm64 Debian upgrade baseline."))
                continue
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
    record = {"schema": 1, "purpose": "debian-package-qualification", "platform": platform, "host_arch": host_arch,
              "execution": "native", "tag": "v" + new, "version": new,
              "commit": new_sha, "github_run_id": int(run_id) if run_id else None,
              "github_run_attempt": int(attempt) if attempt else None, "baseline": baseline,
              "candidate": assets(new, new_sha, new_deb, new_deb_sha, new_tar, new_tar_sha),
              "fixture": fixture, "rows": rows, "regression": regression}
    result = json.dumps(record, indent=2) + "\n"
    if len(result) > 32 * 1024:
        raise ValueError("qualification record exceeds 32 KiB")
    sys.stdout.write(result)
except (OSError, ValueError) as error:
    sys.exit(f"qualify-linux-deb: {error}")
PY

rm -rf -- "$work" || fail 'Could not remove the qualification scratch directory.'
work=
mv -nT -- "$record_tmp" "$evidence/qualification.json" && [[ ! -e $record_tmp ]] ||
    fail 'Could not write qualification.json without overwriting an existing file.'
record_tmp=
if $fresh_only; then
    printf '%s\n' 'PASS: Both fresh installs and the Ubuntu regression passed. No published arm64 Debian upgrade baseline. See qualification.json.'
else
    printf 'PASS: Four Debian package rows and the Ubuntu regression passed with baseline %s. See qualification.json.\n' "$baseline_tag"
fi

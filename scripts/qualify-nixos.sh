#!/usr/bin/env bash
# Check a Linux package in a fresh NixOS desktop VM.
set -euo pipefail
umask 077
export LC_ALL=C

usage() {
    printf '%s\n' \
        'Usage: scripts/qualify-nixos.sh [--disposable-host] (--archive /abs/tarball | --release-tag vX.Y.Z) [--nixpkgs /abs/tree] [--rex /abs/fixture]' \
        '       scripts/qualify-nixos.sh [--disposable-host] --preflight' \
        'The full rehearsal needs a disposable Ubuntu 24.04 x86-64 host with no existing /nix.' \
        'Use --disposable-host only on a disposable local machine set up like the hosted runner.' \
        'On a hosted runner or with --disposable-host, rex-nix-builder must be the sole member of rex-nix-build and have /dev/kvm access for --preflight.' \
        '--preflight never provisions Nix. Without --disposable-host on a local host, it probes KVM as the current user.'
}
fail() { printf 'qualify-nixos: %s\n' "$*" >&2; exit 1; }
blocked() { fail "Blocked: $*"; }

archive='' release_tag='' tree='' rex='' preflight=false provision=false
if [[ ${1:-} == --help || ${1:-} == -h ]]; then
    [[ $# == 1 ]] || fail 'Use --help by itself.'
    usage
    exit 0
fi
while (($#)); do
    case $1 in
        --disposable-host) provision=true; shift; continue ;;
        --preflight) preflight=true; shift; continue ;;
        --archive|--nixpkgs|--rex) [[ ${2:-} == /* ]] || fail "$1 needs an absolute path." ;;
        --release-tag) [[ ${2:-} =~ ^v(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}$ ]] || fail '--release-tag needs a tag in the form vX.Y.Z.' ;;
        *) fail "Unknown option: $1. See --help." ;;
    esac
    case $1 in
        --archive) [[ -z $archive ]] || fail 'Supply one archive.'; archive=$2 ;;
        --release-tag) [[ -z $release_tag ]] || fail 'Supply one release tag.'; release_tag=$2 ;;
        --nixpkgs) [[ -z $tree ]] || fail 'Supply one Nixpkgs tree.'; tree=$2 ;;
        --rex) [[ -z $rex ]] || fail 'Supply one Rex fixture.'; rex=$2 ;;
    esac
    shift 2
done
if $preflight; then
    [[ -z $archive && -z $release_tag && -z $tree && -z $rex ]] || fail 'Use --preflight without package or fixture inputs.'
elif [[ -n $archive && -n $release_tag || -z $archive && -z $release_tag ]]; then
    fail 'Supply either --archive or --release-tag. See --help.'
fi

[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || blocked 'use a Linux x86-64 host.'
[[ -c /dev/kvm ]] || blocked '/dev/kvm is not a character device.'
if [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
    provision=true
fi
if $provision; then
    # shellcheck disable=SC1091
    . /etc/os-release
    [[ $ID == ubuntu && $VERSION_ID == 24.04 && $EUID != 0 ]] || blocked 'use an unprivileged account on a disposable Ubuntu 24.04 host.'
fi
$preflight || $provision || blocked 'use a hosted runner or opt in on a disposable local host with --disposable-host.'

check_tools() {
    for tool; do command -v "$tool" >/dev/null || blocked "install $tool on this host."; done
}
check_tools python3 timeout
builder='rex-nix-builder'
build_group='rex-nix-build'
as_builder=()
if $provision; then
    check_tools sudo getent
    sudo -n true || blocked 'provisioning needs passwordless sudo.'
    entry=$(getent group "$build_group") || blocked "create the dedicated $build_group group."
    [[ ${entry##*:} == "$builder" && $(id -u "$builder") != 0 && $(id -gn "$builder") == "$build_group" ]] ||
        blocked "make $builder a non-root user with primary group $build_group and its sole member."
    as_builder=(sudo -n -u "$builder" --)
fi

if $provision; then
    # The root namespace opens files by name under this directory.
    parent=/var/tmp
    [[ ! -L $parent && -k $parent && $(stat -c %u -- "$parent") == 0 ]] ||
        blocked 'provisioning needs a root-owned, sticky /var/tmp.'
else
    parent=$(realpath -e -- "${TMPDIR:-/var/tmp}") || blocked 'create the scratch directory first.'
fi
[[ -d $parent && -w $parent ]] || blocked 'the scratch directory is not writable.'
space=$(df -Pk -- "$parent" | awk 'NR == 2 {print $4}')
memory=$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)
[[ $space =~ ^[0-9]+$ && $space -ge $((18 * 1024 * 1024)) ]] || blocked 'the scratch filesystem needs at least 18 GiB free for Nix and the VM.'
[[ $memory =~ ^[0-9]+$ && $memory -ge $((6 * 1024 * 1024)) ]] || blocked 'the host needs at least 6 GiB of available memory for the 4 GiB guest and Nix.'
printf 'Host preflight: %s MiB free on scratch, %s MiB available memory.\n' "$((space / 1024))" "$((memory / 1024))"

# KVM_CREATE_VM is _IO(KVMIO, 0x01) in linux/kvm.h. Close the VM without booting it.
read -r -d '' kvm_probe <<'PY' || true
import fcntl
import os
import sys

try:
    with open('/dev/kvm', 'r+b', buffering=0) as kvm:
        os.close(fcntl.ioctl(kvm, 0xAE01, 0))
except OSError as error:
    sys.exit(f'KVM_CREATE_VM: {error}')
PY
if $preflight; then
    "${as_builder[@]}" timeout 15s /usr/bin/python3 -I -B -c "$kvm_probe" ||
        blocked 'could not create a KVM VM. Check /dev/kvm access and nested virtualization.'
    if $provision; then
        printf 'KVM preflight: the Nix builder created a VM.\n'
    else
        printf 'KVM preflight: the current user created a VM; Nix builder access was not checked.\n'
    fi
    exit 0
fi

scratch=$(mktemp -d -- "$parent/rex-nixos.XXXXXXXX")
export TMPDIR=$scratch
nix_mountpoint=false
cleanup() {
    local status=$?
    if $nix_mountpoint; then
        sudo -n rm -rf --one-file-system -- "$scratch/nix" "$scratch/root-home" && sudo -n rmdir -- /nix || status=1
    fi
    rm -rf -- "$scratch" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

check_tools curl git readelf ssh-keygen tar sha256sum unshare mount
repo=$(git -C "$(dirname -- "$0")/.." rev-parse --show-toplevel)
desktop=$repo/packaging/nix/tests/desktop.nix
[[ -f $desktop ]] || fail 'The NixOS desktop test is missing.'
release_source=''
recipe_repo=$repo
if [[ -n $release_tag ]]; then
    /usr/bin/python3 -I -B "$repo/scripts/prepare-nixos-release.py" "$release_tag" "$scratch"
    release_source=$scratch/release-source
    recipe_repo=$release_source
else
    status=$(git -C "$repo" status --porcelain=v1 --untracked-files=all --ignore-submodules=none)
    [[ -z $status ]] || fail 'Build the preview from a clean checkout before signing it.'
fi

fetch() {
    curl --disable --fail --silent --show-error --location --proto =https --proto-redir =https \
        --connect-timeout 15 --max-time 300 --output "$2" -- "$1"
}
check_sha() {
    local actual
    actual=$(sha256sum <"$2")
    [[ ${actual%% *} == "$1" ]]
}

if [[ -z $tree ]]; then
    rev=$(awk -F '"' '/^[[:space:]]*rev = / {print $2}' "$recipe_repo/packaging/nix/pins.nix")
    [[ $rev =~ ^[0-9a-f]{40}$ ]] || fail 'The Nixpkgs revision pin is invalid.'
    mkdir "$scratch/nixpkgs"
    fetch "https://codeload.github.com/NixOS/nixpkgs/tar.gz/$rev" "$scratch/nixpkgs.tar.gz" ||
        fail 'Could not download the pinned Nixpkgs source.'
    tar -xzf "$scratch/nixpkgs.tar.gz" -C "$scratch/nixpkgs" --strip-components=1 --no-same-owner
    rm -- "$scratch/nixpkgs.tar.gz"
    tree=$scratch/nixpkgs
fi
# desktop.nix imports this tree with the fixed NAR hash from pins.nix.
tree=$(realpath -e -- "$tree") || fail 'The Nixpkgs tree is missing.'
[[ -d $tree && -f $tree/default.nix && ! -e $tree/.git && ! -L $tree/.git ]] ||
    fail 'Use an unpacked Nixpkgs source tree without .git.'

if [[ -n $rex ]]; then
    [[ -f $rex && -x $rex ]] || fail 'The supplied Rex fixture must be an executable file.'
    install -m 755 -- "$rex" "$scratch/rex"
else
    "$repo/scripts/fetch-linux-smoke-fixture.sh" amd64 "$scratch/rex"
fi
prepare_preview() {
    local inputs=$scratch/inputs commit version keydir
    commit=$(git -C "$repo" rev-parse --verify 'HEAD^{commit}')
    version=$("$repo/scripts/package-linux.sh" --version)
    mkdir "$inputs" "$scratch/staged"
    python3 -I -B - "$repo/scripts" "$archive" "$inputs" "$scratch/staged" "$version" "$commit" <<'PY'
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, sys.argv[1])
from release_manifest import parse_manifest
from release_payload import CHUNK_BYTES, MAX_ARCHIVE_BYTES, stage_payload
from release_verify import open_regular

archive, inputs, staged = map(Path, sys.argv[2:5])
version, commit = sys.argv[5:]
name = f"rex-ox-{version}-linux-x86_64.tar.gz"
try:
    digest = hashlib.sha256()
    with open_regular(archive) as src, (inputs / name).open("xb+") as dest:
        size = 0
        while data := src.read(CHUNK_BYTES):
            size += len(data)
            if size > MAX_ARCHIVE_BYTES:
                raise ValueError("The preview archive exceeds the release size limit.")
            digest.update(data)
            dest.write(data)
        root = stage_payload(dest, staged, version=version, arch="x86_64")
    # Measure the ELF symbol floor as in package-linux.sh without running the clients.
    versions = subprocess.check_output(
        ["readelf", "--version-info", root / "bin/rex-gui", root / "bin/rex-tui"], text=True
    )
    floors = re.findall(r"\bGLIBC_([0-9]+(?:\.[0-9]+)+)\b", versions)
    if not floors:
        raise ValueError("No glibc symbol versions found in the preview clients.")
    def version_parts(value):
        return tuple(map(int, value.split(".")))

    floor = max(floors, key=version_parts)
    if version_parts(floor) > (2, 39):
        raise ValueError(f"Expected a glibc floor at or below 2.39; got {floor}.")
    sha = digest.hexdigest()
    release = {"schema": 1, "product": "rex-ox", "version": version, "commit": commit, "arch": "x86_64",
               "assets": [{"kind": "tar", "name": name, "sha256": sha, "min_glibc": floor},
                          # The v1 x86-64 schema requires an RPM row. This rehearsal has no RPM.
                          {"kind": "rpm", "name": f"rex-ox-{version}-1.x86_64.rpm", "sha256": "0" * 64,
                           "min_glibc": floor}]}
    data = (json.dumps(release, sort_keys=True, indent=2) + "\n").encode()
    parse_manifest(data, version=version, arch="x86_64", commit=commit)
    (inputs / "manifest.json").write_bytes(data)
    (inputs / "release-pins.json").write_text(json.dumps({"version": version, "arch": "x86_64", "sha256": sha}) + "\n")
    print(f"Preview: {name}, commit {commit}, SHA-256 {sha}, glibc {floor}.")
except (OSError, ValueError, subprocess.CalledProcessError) as exc:
    sys.exit(f"qualify-nixos: {exc}")
PY
    rm -rf -- "$scratch/staged"
    keydir=$(mktemp -d -- "$scratch/signer.XXXXXXXX")
    ssh-keygen -q -t ed25519 -N '' -C '' -f "$keydir/test"
    printf 'rex-ox-release namespaces="rex-ox-release-v1" %s\n' "$(<"$keydir/test.pub")" >"$inputs/allowed-signers"
    ssh-keygen -Y sign -f "$keydir/test" -n rex-ox-release-v1 "$inputs/manifest.json" 2>"$keydir/sign.log" ||
        fail 'Could not sign the preview manifest.'
    rm -rf -- "$keydir"
    ssh-keygen -Y verify -f "$inputs/allowed-signers" -I rex-ox-release -n rex-ox-release-v1 \
        -s "$inputs/manifest.json.sig" <"$inputs/manifest.json" >/dev/null
}
if [[ -z $release_tag ]]; then
    prepare_preview
fi
rehearsal_id=$(python3 -I -B -c 'import secrets; print(secrets.token_hex(16))')

# The upstream cache signs this exact binary distribution as
# wqdxm0z1r4kdf9cmiqyiczbqk27v8vza-nix-binary-tarball-2.35.6. Verify the
# release archive digest before unpacking any bootstrap code.
nix_version=2.35.6
nix_bundle=nix-$nix_version-x86_64-linux
fetch "https://releases.nixos.org/nix/nix-$nix_version/$nix_bundle.tar.xz" "$scratch/nix.tar.xz" ||
    fail 'Could not download the pinned Nix closure.'
check_sha b12ab64a291e41846b9da37b7f56eafa7683deaa267bafb2ed43440ab2f45f13 "$scratch/nix.tar.xz" ||
    fail 'The Nix closure SHA-256 does not match its pin.'
tar -xJf "$scratch/nix.tar.xz" -C "$scratch" --no-same-owner --same-permissions
rm -- "$scratch/nix.tar.xz"

# Do not use a host daemon, store, channels, profiles, or user configuration.
# The runner's /nix is only an empty mount point outside this namespace.
sudo -n mkdir -m 0755 -- /nix || blocked 'the rehearsal needs an unused /nix mount point.'
nix_mountpoint=true
mkdir "$scratch"/{conf,home}
runner=$(id -un)
cat >"$scratch/conf/nix.conf" <<EOF
sandbox = true
sandbox-fallback = false
build-users-group = $build_group
system-features = benchmark big-parallel kvm nixos-test
extra-sandbox-paths = /dev/kvm
builders =
max-jobs = 1
cores = 2
allowed-users = root $runner
trusted-users = root
substituters = https://cache.nixos.org/
trusted-public-keys = cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=
require-sigs = true
EOF

# Leave time for the fresh tarball build and cleanup within the 90-minute job.
build_budget=50m
# The PID namespace also tears down the daemon and any surviving guest on exit.
if ! sudo -n /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C \
    /usr/bin/timeout --kill-after=20s "$build_budget" /usr/bin/unshare --mount --propagation private \
    --pid --fork --kill-child --mount-proc /bin/bash -s -- \
    "$scratch" "$nix_bundle" "$nix_version" "$runner" "$desktop" "$tree" "$rehearsal_id" "$builder" "$kvm_probe" "$release_source" <<'BASH'
set -euo pipefail
umask 022
scratch=$1 bundle=$2 version=$3 runner=$4 desktop=$5 tree=$6 nonce=$7 builder=$8 kvm_probe=$9 release_source=${10}
mkdir -m 0700 -- "$scratch/root-home"
export TMPDIR=$scratch HOME=$scratch/root-home XDG_CACHE_HOME=$scratch/root-home/.cache
export NIX_CONF_DIR=$scratch/conf NIX_USER_CONF_FILES=/dev/null
export NIX_SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
# Use the same kernel device without depending on a mutable host ACL during the build.
[[ -c /dev/kvm ]]
read -r major minor <<< "$(stat -Lc '%t %T' /dev/kvm)"
mknod -m 0600 "$scratch/kvm" c "$((16#$major))" "$((16#$minor))"
chown "$builder" "$scratch/kvm"
mount --bind "$scratch/kvm" /dev/kvm
sudo -n -u "$builder" -- timeout 15s /usr/bin/python3 -I -B -c "$kvm_probe"
printf 'Nix host: the builder created a VM through the private KVM device.\n'
mkdir -m 0755 -- "$scratch/nix"
mount --bind "$scratch/nix" /nix
mv -- "$scratch/$bundle/store" /nix/store
chown -R root:root /nix/store
chmod 0755 /nix/store
nix_bins=(/nix/store/*-nix-"$version"/bin)
[[ ${#nix_bins[@]} == 1 && -x ${nix_bins[0]}/nix ]] || exit 1
bin=${nix_bins[0]}
[[ $("$bin/nix" --version) == "nix (Nix) $version" ]] || exit 1
"$bin/nix-store" --store local --load-db <"$scratch/$bundle/.reginfo"
"$bin/nix-daemon" --store local </dev/null &
daemon=$!
for ((i = 0; i < 100; i++)); do
    [[ ! -S /nix/var/nix/daemon-socket/socket ]] || break
    kill -0 "$daemon" || exit 1
    sleep 0.1
done
[[ -S /nix/var/nix/daemon-socket/socket ]] || exit 1
printf 'Nix host: Nix %s, sandbox enabled with no fallback.\n' "$version"
cd "$scratch/home"
sudo -n -u "$runner" -- /usr/bin/env -i PATH="$bin:$PATH" LC_ALL=C HOME="$scratch/home" TMPDIR="$TMPDIR" \
    NIX_CONF_DIR="$NIX_CONF_DIR" NIX_USER_CONF_FILES=/dev/null NIX_SSL_CERT_FILE="$NIX_SSL_CERT_FILE" NIX_REMOTE=daemon \
    "$bin/nix-build" "$desktop" --no-out-link \
    --argstr nixpkgsPath "$tree" --argstr inputsDir "$scratch/inputs" \
    --argstr rexFixture "$scratch/rex" --argstr rehearsalId "$nonce" --argstr releaseSource "$release_source"
BASH
then
    fail "The sandboxed NixOS desktop build failed or exceeded its $build_budget budget."
fi
printf 'NixOS desktop qualification passed for %s.\n' "${release_tag:-the unsigned preview}"

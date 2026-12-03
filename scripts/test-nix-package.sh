#!/usr/bin/env bash
# Run on an offline disposable Nix guest with the build inputs preloaded.
set -euo pipefail

if [[ $# != 6 ]]; then
    echo "usage: $0 NIXPKGS_TREE RELEASE_PINS ARCHIVE MANIFEST SIGNATURE TRUSTED_SIGNERS" >&2
    exit 2
fi

for arg in "$@"; do
    [[ $arg == /* ]] || { echo 'Use absolute paths for all inputs.' >&2; exit 2; }
done
nixpkgs=$1 pins=$2 archive=$3 manifest=$4 signature=$5 signers=$6
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/var/tmp}/rex-ox-nix-package.XXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
export TMPDIR=$scratch
export LC_ALL=C
unset NIX_PATH NIX_REMOTE

build() {
    local archive_input=$1 signature_input=$2 release_pins=$3
    shift 3
    nix-build "$repo/packaging/nix/default.nix" \
        --option sandbox true --option sandbox-fallback false \
        --option substitute false --option builders "" --option max-jobs 1 \
        --no-out-link --argstr nixpkgsPath "$nixpkgs" --argstr releasePins "$release_pins" \
        --argstr archive "$archive_input" --argstr manifest "$manifest" \
        --argstr signature "$signature_input" --argstr allowedSigners "$signers" "$@"
}

expect_failure() {
    local message=$1
    shift
    if build "$@" >"$scratch/rejected.log" 2>&1 || ! grep -Fq "$message" "$scratch/rejected.log"; then
        cat "$scratch/rejected.log" >&2
        printf 'Expected Nix build to fail with %s\n' "$message" >&2
        exit 1
    fi
}

out=$(build "$archive" "$signature" "$pins")
nar_hash=$(nix-store --query --hash "$out")
rebuilt=$(build "$archive" "$signature" "$pins" --check)
[[ $rebuilt == "$out" && $(nix-store --query --hash "$rebuilt") == "$nar_hash" ]]
printf 'Output %s\nNAR hash %s\n' "$out" "$nar_hash"
cat "$repo/packaging/nix/pins.nix" "$pins"
printf '\nRuntime closure\n'
nix-store --query --requisites "$out"

version=$(python3 -I -B -c 'import json, sys; print(json.load(sys.stdin)["version"])' <"$pins")
python3 -I -B "$repo/scripts/release_verify.py" "$version" x86_64 tar \
    "$manifest" "$signature" "$archive" --allowed-signers "$signers"
commit=$(python3 -I -B -c 'import json, sys; print(json.load(sys.stdin)["commit"])' <"$manifest")
mkdir -m 700 "$scratch/staged"
source_tree=$(python3 -I -B "$repo/scripts/release_payload.py" \
    "$version" x86_64 "$archive" "$scratch/staged")
diff -r -- "$source_tree/share" "$out/share"
test ! -e "$out/bin/rex"

mkdir -m 700 "$scratch"/{home,config,data,cache,state,run,rex-run}
for client in rex-gui rex-tui; do
    elf="$out/bin/.$client-wrapped"
    interpreter=$(readelf -lW "$elf" | sed -n 's/^.*Requesting program interpreter: \(.*\)]$/\1/p')
    [[ $interpreter == /nix/store/* && -x $interpreter ]]
    runpath=$(readelf -dW "$elf" | sed -n 's/^.*(\(RPATH\|RUNPATH\)).*\[\(.*\)\]$/\2/p')
    [[ -n $runpath ]]
    IFS=: read -r -a dirs <<<"$runpath"
    for dir in "${dirs[@]}"; do
        [[ $dir == /nix/store/* && -d $dir ]]
    done
    printf '%s interpreter %s\n%s search path %s\n' "$client" "$interpreter" "$client" "$runpath"

    actual=$(timeout -k 5s 30s env -i HOME="$scratch/home" TMPDIR="$scratch" \
        XDG_CONFIG_HOME="$scratch/config" XDG_DATA_HOME="$scratch/data" XDG_CACHE_HOME="$scratch/cache" \
        XDG_STATE_HOME="$scratch/state" XDG_RUNTIME_DIR="$scratch/run" REX_RUNTIME_DIR="$scratch/rex-run" \
        PATH= LD_BIND_NOW=1 "$out/bin/$client" --version)
    if [[ ! $actual =~ ^"$client $version ("([a-f0-9]{7,40})\)$ || $commit != "${BASH_REMATCH[1]}"* ]]; then
        printf 'Unexpected version: %s\n' "$actual" >&2
        exit 1
    fi
    printf '%s\n' "$actual"
done

mkdir "$scratch/tampered" "$scratch/missing"
bad_archive="$scratch/tampered/${archive##*/}"
printf 'not the pinned archive\n' >"$bad_archive"
expect_failure 'local archive name or SHA-256 does not match' "$bad_archive" "$signature" "$pins"
expect_failure 'No such file or directory' "$scratch/missing/${archive##*/}" "$signature" "$pins"
printf 'not a release signature\n' >"$scratch/bad.sig"
expect_failure 'release manifest signature did not verify' "$archive" "$scratch/bad.sig" "$pins"
python3 -I -B -c 'import json, sys; print(json.dumps(dict(json.load(sys.stdin), arch="aarch64")))' \
    <"$pins" >"$scratch/wrong-arch.json"
expect_failure 'release pins must specify x86_64' "$archive" "$signature" "$scratch/wrong-arch.json"
printf 'Archive, signature, architecture, and missing-input rejection checks passed.\n'

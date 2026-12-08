#!/usr/bin/env bash
# Run on an offline disposable Nix guest with the build inputs preloaded.
set -euo pipefail

mode=openssh
if [[ ${1:-} == --sigstore ]]; then
    mode=sigstore
    shift
fi
if [[ $# != 6 || ${1:-} == -* ]]; then
    printf 'Usage: %s --sigstore NIXPKGS_TREE RELEASE_PINS ARCHIVE MANIFEST BUNDLE COSIGN_BINARY\n' "$0" >&2
    printf '       %s NIXPKGS_TREE RELEASE_PINS ARCHIVE MANIFEST SIGNATURE TRUSTED_SIGNERS\n' "$0" >&2
    exit 2
fi

for arg in "$@"; do
    [[ $arg == /* ]] || { echo 'Use absolute paths for all inputs.' >&2; exit 2; }
done
nixpkgs=$1 pins=$2 archive=$3 manifest=$4 proof=$5 trust=$6
manifest_input=$manifest cosign_input=$trust
repo=$(cd -- "$(dirname -- "$0")/.." && pwd)
export LC_ALL=C
unset NIX_PATH NIX_REMOTE

build() {
    local archive_input=$1 proof_input=$2 release_pins=$3
    local -a trust_args
    shift 3
    if [[ $mode == sigstore ]]; then
        trust_args=(--argstr bundle "$proof_input" --argstr cosignBinary "$cosign_input")
    else
        trust_args=(--argstr signature "$proof_input" --argstr allowedSigners "$trust")
    fi
    nix-build "$repo/packaging/nix/default.nix" \
        --option sandbox true --option sandbox-fallback false \
        --option substitute false --option builders "" --option max-jobs 1 --option cores 4 \
        --no-out-link --argstr nixpkgsPath "$nixpkgs" --argstr releasePins "$release_pins" \
        --argstr archive "$archive_input" --argstr manifest "$manifest_input" \
        "${trust_args[@]}" "$@"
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

pin_values=$(python3 -I -B -c '
import json, re, sys
doc = json.load(sys.stdin)
if not isinstance(doc, dict):
    sys.exit("Release pins must be a JSON object.")
v, digest = doc.get("version"), doc.get("sha256")
if (doc.get("arch") != "x86_64" or not isinstance(v, str)
        or not re.fullmatch(r"(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}", v)
        or not isinstance(digest, str) or not re.fullmatch(r"[a-f0-9]{64}", digest)):
    sys.exit("Release pins must specify x86_64, a numeric version and a lowercase SHA-256.")
print(v, digest)' <"$pins")
read -r version expected_digest <<< "$pin_values"
if [[ ! -f $archive || -L $archive ]]; then
    echo 'The local archive must be a regular file.' >&2
    exit 1
fi
digest=$(sha256sum <"$archive")
if [[ ${archive##*/} != "rex-ox-$version-linux-x86_64.tar.gz" || ${digest%% *} != "$expected_digest" ]]; then
    echo 'The local archive name or SHA-256 does not match the release pins.' >&2
    exit 1
fi
# Check the parent before creating scratch or registering recursive cleanup.
scratch=$(python3 -I -B -c '
import sys, tempfile
sys.path.insert(0, sys.argv[1])
from release_verify import _trusted_snapshot_dir
try:
    print(tempfile.mkdtemp(prefix="rex-ox-nix-package.", dir=_trusted_snapshot_dir(sys.argv[2])))
except (OSError, ValueError) as error:
    sys.exit(f"test-nix-package: {error}")' "$repo/scripts" "${TMPDIR:-/var/tmp}")
trap 'rm -rf -- "$scratch"' EXIT
export TMPDIR=$scratch
payload=$repo/scripts/release_payload.py
if [[ $mode == sigstore ]]; then
    # Verify independently before accepting even an already-built output.
    source_tree=$(python3 -I -B "$repo/scripts/stage-nix-release.py" "$version" "$scratch" \
        "$archive" "$manifest" "$proof" "$trust")
    checked_manifest="$scratch/downloads/rex-ox-$version-linux-x86_64.manifest-v1.json"
else
    python3 -I -B "$repo/scripts/release_verify.py" "$version" x86_64 tar \
        "$manifest" "$proof" "$archive" --allowed-signers "$trust" --snapshot-dir "$scratch"
    checked_manifest=$manifest
    mkdir -m 700 "$scratch/staged"
    source_tree=$(python3 -I -B "$payload" "$version" x86_64 "$archive" "$scratch/staged")
fi
commit=$(python3 -I -B -c 'import json, sys; print(json.load(sys.stdin)["commit"])' <"$checked_manifest")

out=$(build "$archive" "$proof" "$pins")
nar_hash=$(nix-store --query --hash "$out")
rebuilt=$(build "$archive" "$proof" "$pins" --check)
if [[ $rebuilt != "$out" || $(nix-store --query --hash "$rebuilt") != "$nar_hash" ]]; then
    echo 'The rebuild changed the output path or NAR hash.' >&2
    exit 1
fi
printf 'Output %s\nNAR hash %s\n' "$out" "$nar_hash"
cat "$repo/packaging/nix/pins.nix" "$pins"
printf '\nRuntime closure\n'
nix-store --query --requisites "$out" | tee "$scratch/requisites"
if grep -Eq '/[0-9a-z]{32}-rex(-server)?-[0-9]' "$scratch/requisites"; then
    echo 'The runtime closure must not include Rex Server.' >&2
    exit 1
fi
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

pin_override() {
    python3 -I -B -c 'import json, sys; print(json.dumps(json.load(sys.stdin) | {sys.argv[1]: sys.argv[2]}))' \
        "$1" "$2" <"$pins"
}

mkdir "$scratch/tampered" "$scratch/missing"
bad_archive="$scratch/tampered/${archive##*/}"
printf 'not the pinned archive\n' >"$bad_archive"
expect_failure 'local archive name or SHA-256 does not match' "$bad_archive" "$proof" "$pins"
expect_failure 'local archive is missing' "$scratch/missing/${archive##*/}" "$proof" "$pins"
pin_override arch aarch64 >"$scratch/wrong-arch.json"
expect_failure 'release pins must specify x86_64' "$archive" "$proof" "$scratch/wrong-arch.json"

wrong_version=0.0.0
if [[ $version == "$wrong_version" ]]; then wrong_version=0.0.1; fi
wrong_archive="$scratch/tampered/rex-ox-$wrong_version-linux-x86_64.tar.gz"
cp -- "$bad_archive" "$wrong_archive"
wrong_digest=$(sha256sum <"$wrong_archive")
# Match the basename and digest to the wrong version so only the tag guard rejects these pins.
printf '{"version":"%s","arch":"x86_64","sha256":"%s"}\n' \
    "$wrong_version" "${wrong_digest%% *}" >"$scratch/wrong-version.json"
expect_failure "Use a checkout of tag v$wrong_version" "$wrong_archive" "$proof" "$scratch/wrong-version.json"

bad_proof=$scratch/tampered/proof
printf 'not a release proof\n' >"$bad_proof"
if [[ $mode == sigstore ]]; then
    digest=$(sha256sum <"$bad_archive")
    pin_override sha256 "${digest%% *}" >"$scratch/new-digest.json"
    expect_failure 'release asset digest does not match' "$bad_archive" "$proof" "$scratch/new-digest.json"
    cp -- "$bad_archive" "$scratch/wrong-name.tar.gz"
    expect_failure 'local archive name or SHA-256 does not match' "$scratch/wrong-name.tar.gz" "$proof" "$scratch/new-digest.json"
    expect_failure 'release proof could not be verified' "$archive" "$bad_proof" "$pins"
    expect_failure 'local Sigstore bundle is missing' "$archive" "$scratch/missing/bundle" "$pins"
    manifest_input="$scratch/missing/manifest" expect_failure 'local manifest is missing' "$archive" "$proof" "$pins"
    cosign_input="$bad_proof" expect_failure 'Cosign binary does not match' "$archive" "$proof" "$pins"
    cosign_input="$scratch/missing/cosign" expect_failure 'local Cosign binary is missing' "$archive" "$proof" "$pins"
    expect_failure 'without mixing them' "$archive" "$proof" "$pins" --argstr allowedSigners "$bad_proof"
    expect_failure 'without mixing them' "$archive" "$proof" "$pins" --argstr signature "$bad_proof"
else
    expect_failure 'release manifest signature did not verify' "$archive" "$bad_proof" "$pins"
    expect_failure 'without mixing them' "$archive" "$proof" "$pins" --argstr bundle "$bad_proof"
fi
printf 'Rejected invalid %s inputs before payload packaging.\n' "$mode"

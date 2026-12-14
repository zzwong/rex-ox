#!/usr/bin/env bash
# Build the pinned release and check both wrapped clients on x86-64 NixOS.
set -euo pipefail

if [[ $# != 1 || $1 != /* ]]; then
    printf 'Usage: %s /absolute/path/to/pinned-nixpkgs\n' "$0" >&2
    exit 2
fi
nixpkgs=$1
recipe_dir=$(cd -- "$(dirname -- "$0")/../packaging/nix" && pwd)
export LC_ALL=C
unset NIX_PATH NIX_REMOTE

scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
args=(--no-out-link --argstr nixpkgsPath "$nixpkgs")
out=$(nix-build "$recipe_dir/default.nix" "${args[@]}")
version=${out##*-rex-ox-}
printf 'Output %s\n' "$out"
nix-store --query --requisites "$out" >"$scratch/requisites"
if grep -Eq '/[0-9a-z]{32}-rex(-server)?-[0-9]' "$scratch/requisites"; then
    echo 'The runtime closure must not include Rex Server.' >&2
    exit 1
fi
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

    actual=$(timeout -k 5s 30s env -i HOME="$scratch/home" TMPDIR="$scratch" \
        XDG_CONFIG_HOME="$scratch/config" XDG_DATA_HOME="$scratch/data" XDG_CACHE_HOME="$scratch/cache" \
        XDG_STATE_HOME="$scratch/state" XDG_RUNTIME_DIR="$scratch/run" REX_RUNTIME_DIR="$scratch/rex-run" \
        PATH= LD_BIND_NOW=1 "$out/bin/$client" --version)
    # The pinned release may predate the libghostty-vt suffix.
    report=$actual
    if [[ $client == rex-gui ]]; then
        report=${report% quiet-restore-v1}
        report=${report% workspace-restore-v1}
    fi
    if [[ ! $report =~ ^"$client $version ("[a-f0-9]{7,40}\)( libghostty-vt [0-9][-+.0-9A-Za-z]*)?$ ]]; then
        printf 'Unexpected version: %s\n' "$actual" >&2
        exit 1
    fi
    printf '%s\n' "$actual"
done

cp -- "$recipe_dir/default.nix" "$scratch/default.nix"
cp -- "$recipe_dir/pins.nix" "$scratch/original-pins.nix"
cat >"$scratch/pins.nix" <<'NIX'
let pins = import ./original-pins.nix;
in pins // {
  release = pins.release // {
    hash = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
  };
}
NIX
if nix-build "$scratch/default.nix" "${args[@]}" >"$scratch/rejected.log" 2>&1 ||
    ! grep -Fq 'hash mismatch in fixed-output derivation' "$scratch/rejected.log"; then
    cat "$scratch/rejected.log" >&2
    echo 'Expected the fetch to fail with a fixed-output hash mismatch.' >&2
    exit 1
fi
printf 'Rejected an incorrect release tarball hash.\n'

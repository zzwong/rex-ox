#!/usr/bin/env bash
# Download the pinned Rex server for an offline Linux smoke test.
set -euo pipefail
umask 077

fail() { printf 'fetch-linux-smoke-fixture: %s\n' "$*" >&2; exit 1; }
usage() {
    printf '%s\n' 'Usage: fetch-linux-smoke-fixture.sh {amd64|arm64} OUTPUT' \
        '       fetch-linux-smoke-fixture.sh --pins {amd64|arm64}' \
        '--pins prints a TSV row: Rex server version, API revision, archive SHA-256, executable SHA-256.' >&2
    exit 1
}

[[ $# == 2 ]] || usage
arch=$1
if [[ $1 == --pins ]]; then arch=$2; fi
rex_server_version=1.0.1
api_revision=31
case $arch in
    amd64)
        archive_sha=5edbd023e837b88cc376b547ac0c8408091930ba61cb941e5b429da1e22a19ac
        exe_sha=302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f
        machine=62 ;;
    arm64)
        archive_sha=8668f9a895c444e18c6df83094e290cdb920c5ae7cbc92eb4d3e12fc10d05cea
        exe_sha=cfaf772e5aeb287a3ed871efe7cdea42ef73829888110de8047df97567486535
        machine=183 ;;
    *) usage ;;
esac
if [[ $1 == --pins ]]; then
    printf '%s\t%s\t%s\t%s\n' "$rex_server_version" "$api_revision" "$archive_sha" "$exe_sha"
    exit 0
fi
output=$2
[[ -n $output && $output != */ ]] || fail 'Specify an output file.'
[[ $output = /* ]] || output=./$output
[[ ! -e $output && ! -L $output ]] || fail "Output already exists: $output"
[[ -d ${output%/*}/ ]] || fail "Create the output directory first: ${output%/*}/"

scratch=''
stage=''
trap 'rm -rf -- "$scratch" "$stage"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
scratch=$(mktemp -d -- "${TMPDIR:-/var/tmp}/rex-smoke-fixture.XXXXXX")
url=https://blob.superlogical.com/download/rex/stable/fd6318a2a8b1aeb29f554dc25d55aaaa8febbdb0/rex-linux-$arch.tar.gz
curl --disable --fail --silent --show-error --location --proto =https --proto-redir =https \
    --max-time 90 --output "$scratch/archive.tar.gz" -- "$url" || fail "Could not download the $arch fixture."

check_sha() {
    (CDPATH='' cd -- "$scratch" && printf '%s  %s\n' "$1" "$2" | sha256sum --check --status)
}
check_sha "$archive_sha" archive.tar.gz || fail "Archive SHA-256 does not match the $arch pin."

# Copy only the member data. Do not apply paths or metadata from the archive.
python3 -I - "$scratch/archive.tar.gz" "$scratch/rex" <<'PY'
import shutil
import sys
import tarfile

try:
    with tarfile.open(sys.argv[1], "r:gz") as archive:
        matches = [member for member in archive if member.name == "rex"]
        if len(matches) != 1 or matches[0].type not in (tarfile.REGTYPE, tarfile.AREGTYPE):
            raise ValueError("expected exactly one regular member named rex")
        with archive.extractfile(matches[0]) as source, open(sys.argv[2], "xb") as dest:
            shutil.copyfileobj(source, dest)
except (OSError, EOFError, tarfile.TarError, ValueError) as error:
    sys.exit(f"fetch-linux-smoke-fixture: Could not extract rex: {error}")
PY

check_sha "$exe_sha" rex || fail "Executable SHA-256 does not match the $arch pin."
# Both fixtures use 64-bit little-endian ELF. The machine ID starts at byte 18.
header=$(od -An -t u1 -N 64 -w64 -- "$scratch/rex")
read -r -a elf <<< "$header"
[[ ${#elf[@]} == 64 && ${elf[*]:0:7} == '127 69 76 70 2 1 1' &&
   ${elf[18]} == "$machine" && ${elf[19]} == 0 ]] || fail "Expected a 64-bit $arch ELF executable."

# Stage beside the output so the final link is atomic even across filesystems.
stage=$(mktemp -d -- "${output%/*}/.rex-smoke-fixture.XXXXXX")
install -m 755 -- "$scratch/rex" "$stage/rex"
ln -T -- "$stage/rex" "$output" || fail "Could not publish $output without overwriting it."

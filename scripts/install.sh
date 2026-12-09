#!/bin/sh
set -eu
export LC_ALL=C

repo=https://github.com/zzwong/rex-ox
guide=$repo/blob/main/docs/releasing.md
app=io.github.zzwong.RexOx
native_bin=/usr/bin
ostree_marker=/run/ostree-booted

say() { printf '%s\n' "$*" >&2; }
die() { say "install: $*"; exit 1; }
need() { command -v "$1" >/dev/null || die "Install $1 and run the installer again."; }
exists() { [ -e "$1" ] || [ -L "$1" ]; }

request() {
    # Do not use curlrc or let curl follow a redirect before we check its host.
    curl -q --silent --show-error --globoff --proto '=https' --tlsv1.2 \
        --connect-timeout 30 --max-time 900 --max-filesize "$1" \
        --output "$2" --write-out '%{http_code} %{redirect_url}' -- "$3"
}

latest_tag() {
    latest=$(request 1048576 /dev/null "$repo/releases/latest") || return 1
    case $latest in
        "302 $repo/releases/tag/"*) printf '%s\n' "${latest#"302 $repo/releases/tag/"}" ;;
        *) return 1 ;;
    esac
}

download() {
    origin=$repo/releases/download/$tag/$1
    asset_url=$origin
    for _ in 1 2 3 4; do
        reply=$(request "$2" "$scratch/$1" "$asset_url") || break
        case $reply in
            '200 ') [ -s "$scratch/$1" ] && return 0; break ;;
            '404 ')
                # A missing release asset differs from a failed CDN download.
                if [ "${3:-}" = allow-missing ] && [ "$asset_url" = "$origin" ]; then return 1; fi
                break ;;
            301\ *|302\ *|303\ *|307\ *|308\ *) asset_url=${reply#* } ;;
            *) break ;;
        esac
        case $asset_url in
            *[![:graph:]]*|*\\*|*\#*) break ;;
            https://release-assets.githubusercontent.com/*|https://objects.githubusercontent.com/*) ;;
            *) break ;;
        esac
    done
    die "Could not download $1 from $tag. Check your connection and the release assets."
}

select_package() {
    stem=rex-ox-$version-linux-$arch
    case $kind in
        deb)
            case $arch in x86_64) manifest_arch=amd64 ;; aarch64) manifest_arch=arm64 ;; esac
            package=rex-ox_${version}-1_$manifest_arch.deb
            manifest=rex-ox-$version-linux-$manifest_arch.deb-manifest-v1.json
            sums=$package.sha256 ;;
        rpm|tar)
            manifest=$stem.manifest-v1.json
            manifest_arch=$arch
            case $kind in
                rpm) package=rex-ox-$version-1.$arch.rpm; sums=$package.sha256 ;;
                tar)
                    package=$stem.tar.gz
                    sums=SHA256SUMS
                    [ "$arch" != aarch64 ] || sums=SHA256SUMS-aarch64 ;;
            esac ;;
    esac
}

use_tarball() {
    say "$tag does not provide $package. Using a per-user tarball."
    kind=tar
    select_package
}

verify_manifest() {
    if command -v cosign >/dev/null; then
        download "$manifest.sigstore.json" 1048576
        write_trusted_root > "$scratch/trusted-root.json"
        cosign verify-blob --bundle "$scratch/$manifest.sigstore.json" \
            --trusted-root "$scratch/trusted-root.json" \
            --certificate-identity "$repo/.github/workflows/release-linux.yml@refs/tags/$tag" \
            --certificate-oidc-issuer https://token.actions.githubusercontent.com \
            "$scratch/$manifest" || die 'The release manifest signature did not verify.'
    else
        say "Signature not checked: cosign is not on PATH. See $guide#verify-a-sigstore-release-offline."
    fi
    record=$(jq -ers --arg version "$version" --arg arch "$manifest_arch" \
        --arg kind "$kind" --arg name "$package" --arg tarball "$stem.tar.gz" '
        def glibc: test("\\A(0|[1-9][0-9]{0,8})(\\.(0|[1-9][0-9]{0,8})){1,2}\\z");
        select(length == 1) | .[0]
        | select(.schema == 1 and .product == "rex-ox" and .version == $version and .arch == $arch)
        | (if $kind == "deb" then [.asset] else .assets end)
        # Only the legacy tar-only layout can justify skipping the RPM.
        | if $kind == "rpm" and $arch == "aarch64" and type == "array" and length == 1
             and .[0].kind == "tar" and .[0].name == $tarball
          then .[0]
          else map(select(.kind == $kind and .name == $name)) | select(length == 1) | .[0]
          end
        | select((.sha256 | test("\\A[0-9a-f]{64}\\z")) and (.min_glibc | glibc))
        | [.kind, .sha256, .min_glibc] | join(" ")' "$scratch/$manifest") ||
        die "The release manifest does not match $package."
    if [ "$kind" = rpm ] && [ "${record%% *}" = tar ]; then use_tarball; fi
    record=${record#* }
}

verify_download() {
    expected=${record% *}
    floor=${record#* }
    if ! awk -v current="$glibc" -v floor="$floor" 'BEGIN {
        split(current, host, "."); split(floor, required, ".")
        for (i = 1; i <= 3; i++) {
            if (host[i]+0 > required[i]+0) exit 0
            if (host[i]+0 < required[i]+0) exit 1
        }
    }'; then
        die "$package needs glibc $floor or newer. This system has glibc $glibc."
    fi
    download "$sums" 65536
    checksum=$(awk -v name="$package" 'NF == 2 && ($2 == name || $2 == "*" name) { print $1 }' "$scratch/$sums")
    [ "$checksum" = "$expected" ] || die "The release checksum does not match the manifest for $package."
    say "Downloading $package from $tag."
    download "$package" 269484032
    actual=$(sha256sum < "$scratch/$package")
    [ "${actual%% *}" = "$expected" ] || die "SHA-256 check failed for $package. Nothing was installed."
}

versions() {
    for client in rex-gui rex-tui; do
        # --version needs no Rex server. Check the selected file, not a copy on PATH.
        if ! output=$("$1/$client" --version </dev/null); then
            say "install: Could not run $client --version. Check the client runtime libraries in $guide#install-a-fresh-tarball."
            return 1
        fi
        case $output in
            "$client $version"|"$client $version "*) printf '%s\n' "$output" ;;
            *) say "install: $client --version did not report $version."; return 1 ;;
        esac
    done
}

warn_native_shadowing() {
    for client in rex-gui rex-tui; do
        resolved=$(command -v "$client") || continue
        if ! [ "$resolved" -ef "$native_bin/$client" ]; then
            say "Warning: $resolved takes precedence over $native_bin/$client on PATH."
        fi
    done
}

install_native() {
    if [ "$uid" != 0 ]; then
        say "Using sudo to install $package with $manager."
        sudo "$manager" install -y "$scratch/$package" </dev/null || die "$manager could not install $package."
    else
        say "Installing $package with $manager."
        "$manager" install -y "$scratch/$package" </dev/null || die "$manager could not install $package."
    fi
    versions "$native_bin"
    warn_native_shadowing
}

# Keep these file destinations and the strict installer's record names in sync
# with release_ownership.py. The two installers do not share a release store.
links() {
    "$1" "$bin/rex-gui" bin/rex-gui
    "$1" "$bin/rex-tui" bin/rex-tui
    "$1" "$data/applications/$app.desktop" "share/applications/$app.desktop"
    for size in 16 24 32 48 64 128 256 512; do
        icon=icons/hicolor/${size}x$size/apps/$app.png
        "$1" "$data/$icon" "share/$icon"
    done
    for legal in doc/rex-ox/THIRD-PARTY-NOTICES.txt licenses/rex-ox/LICENSE; do
        "$1" "$data/$legal" "share/$legal"
    done
}

release_path() {
    case $1 in
        *[[:cntrl:]\\\"\$\`%]*) return 1 ;;
        /*) realpath -ms -- "$1" ;;
        *) return 1 ;;
    esac
}

safe_dir() (
    [ "$1" != / ] || return 0
    parent=${1%/*}
    safe_dir "${parent:-/}"
    exists "$1" || return 0
    [ -d "$1" ] && [ ! -L "$1" ] || die "Expected a directory without symlinks at $1."
    access=$(stat -c '%u %a' -- "$1") || die "Could not check directory permissions at $1."
    owner=${access% *} mode=0${access#* }
    [ "$owner" = "$uid" ] || [ "$owner" = 0 ] || die "Directory belongs to another user: $1"
    if [ "$((mode & 022))" -ne 0 ] && [ "$((mode & 01000))" -eq 0 ]; then
        die "Directory is writable by other users: $1"
    fi
)

user_dir() {
    safe_dir "$1"
    access=$(stat -c '%u %a' -- "$1") || die "Could not check directory permissions at $1."
    mode=0${access#* }
    [ "${access% *}" = "$uid" ] && [ "$((mode & 022))" -eq 0 ] ||
        die "Choose a user-owned directory that other users cannot write: $1"
}

create_dir() (
    if ! exists "$1"; then
        parent=${1%/*}
        create_dir "${parent:-/}"
        # Do not follow a directory or symlink a different user just created.
        (umask g-w,o-w; mkdir -- "$1") || die "Could not create install directory: $1"
    fi
    safe_dir "$1"
)

check_link() {
    case $bin/ in "$1/"*) die "The bin root overlaps an install file: $1" ;; esac
    case $data/ in "$1/"*) die "The data root overlaps an install file: $1" ;; esac
    parent=${1%/*}
    safe_dir "${parent:-/}"
    if exists "$1"; then
        [ -n "$owned" ] && [ "$(readlink -- "$1")" = "$store/current/$2" ] && return 0
        die "Rex Ox files already exist at $1. Keep the existing install or choose empty install roots."
    fi
}

make_link() {
    dest_dir=${1%/*}
    create_dir "$dest_dir"
    user_dir "$dest_dir"
    target=$store/current/$2
    if ! ln -sT -- "$target" "$1" 2>/dev/null; then
        [ "$(readlink -- "$1" || :)" = "$target" ] || die "Could not install the link at $1. Keep the existing file or choose empty install roots."
    fi
}

lock_tarball_roots() {
    for root in "$bin" "$data"; do
        case $root/ in
            //|/bin/*|/boot/*|/dev/*|/etc/*|/lib/*|/lib64/*|/nix/*|/opt/*|/proc/*|/run/*|/sbin/*|/sys/*|/usr/*|/var/lib/*)
                die 'Choose per-user bin and data roots outside system directories.' ;;
        esac
        create_dir "$root"
        user_dir "$root"
    done
    # The exact-tag installer also locks these inodes across different HOME values.
    if ! [ "$bin" -ef "$HOME" ]; then
        exec 7< "$bin"
        flock -n 7 || die 'Another Rex Ox install is using the bin root.'
    fi
    if ! [ "$data" -ef "$HOME" ] && ! [ "$data" -ef "$bin" ]; then
        exec 8< "$data"
        flock -n 8 || die 'Another Rex Ox install is using the data root.'
    fi
    check_roots
}

check_roots() {
    safe_dir "$bin"
    safe_dir "$data"
    if exists "$bin/.rex-ox-releases-v1" || exists "$data/.rex-ox-releases-v1" ||
       exists "$bin/.rex-ox-install-v1.json" || exists "$data/.rex-ox-install-v1.json"; then
        die "These roots have existing Rex Ox install records. Keep that install and check its ownership: $guide#install-a-fresh-tarball."
    fi
    owned='' old=''
    if exists "$store"; then
        user_dir "$store"
        [ -f "$store/bin-root" ] && [ ! -L "$store/bin-root" ] &&
            [ "$(head -n 1 -- "$store/bin-root")" = "$bin" ] ||
            die 'Existing one-line tarball install uses different roots or has missing records. Choose empty install roots.'
        owned=yes
        if exists "$store/current"; then
            old=$(readlink -- "$store/current") || die 'The tarball install pointer is not a symlink.'
            case $old in
                release.*) suffix=${old#release.} ;;
                *) die 'The tarball install pointer is invalid.' ;;
            esac
            case $suffix in *[!a-zA-Z0-9]*) die 'The tarball install pointer is invalid.' ;; esac
            [ "${#suffix}" -eq 8 ] || die 'The tarball install pointer is invalid.'
            [ -d "$store/$old" ] && [ ! -L "$store/$old" ] || die 'The current tarball release is missing.'
            user_dir "$store/$old"
        fi
    fi
    links check_link
}

stage_tarball() {
    # GNU tar lists escaped names. Only regular files and directories below the
    # versioned root may be unpacked. Reject links, special files and dot paths.
    tar -tzvf "$scratch/$package" --quoting-style=escape > "$scratch/members" || die 'Could not read the tarball.'
    awk -v root="$stem" '
        ($1 != "drwxr-xr-x" && $1 != "-rwxr-xr-x" && $1 != "-rw-r--r--") ||
        index($6, root "/") != 1 || NF != 6 || seen[$6]++ ||
        $6 !~ /^[A-Za-z0-9._\/-]+$/ || $6 ~ /(^|\/)\.\.?($|\/)/ ||
        (total += $3) > 268435456 { exit 1 }
        END { if (NR == 0) exit 1 }
        ' "$scratch/members" || die 'The tarball has unexpected archive entries.'
    tar -xzf "$scratch/$package" --strip-components=1 --no-same-owner --no-same-permissions \
        -C "$prepared" || die 'Could not unpack the tarball.'

    desktop=$prepared/share/applications/$app.desktop
    for file in "$prepared/bin/rex-gui" "$prepared/bin/rex-tui" "$desktop" \
        "$prepared/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt" "$prepared/share/licenses/rex-ox/LICENSE"; do
        [ -s "$file" ] && [ -f "$file" ] || die 'The tarball is missing a required file.'
    done
    for size in 16 24 32 48 64 128 256 512; do
        [ -s "$prepared/share/icons/hicolor/${size}x$size/apps/$app.png" ] || die 'The tarball is missing a launcher icon.'
    done
    REX_LAUNCHER=$bin/rex-gui awk '
        /^Exec=rex-gui$/ { $0 = "Exec=\"" ENVIRON["REX_LAUNCHER"] "\""; found++ }
        { print }
        END { if (found != 1) exit 1 }
        ' "$desktop" > "$scratch/desktop" || die 'The tarball launcher is invalid.'
    install -m644 "$scratch/desktop" "$desktop"
}

record_payload() (
    cd "$prepared"
    # Record the verified payload after rewriting the local launcher.
    awk '/^-/ { sub(/^[^/]*\//, "", $6); print $6 }' "$scratch/members" > "$scratch/files"
    while IFS= read -r name; do
        sha256sum -- "$name" || exit 1
    done < "$scratch/files" > .payload.sha256
)

require_payload_record() {
    awk -v file="$2" '$2 == file { count++ } END { exit(count != 1) }' .payload.sha256 || exit 1
}

installed_tarball_ok() (
    [ -n "$old" ] || return 1
    cd "$store/$old" || return 1
    [ -f .payload.sha256 ] && [ ! -L .payload.sha256 ] || return 1
    links require_payload_record
    # Do not follow replaced files before checking the recorded hashes or running clients.
    while IFS=' ' read -r _ name; do
        [ -f "$name" ] && [ "$(realpath -e -- "$name")" = "$PWD/$name" ] || return 1
    done < .payload.sha256
    sha256sum --check --strict --status .payload.sha256
)

install_tarball() {
    if [ -z "$root_locks" ]; then lock_tarball_roots; fi
    # Stage on the data filesystem so publication is a rename and TMPDIR may be noexec.
    prepared=$(mktemp -d "$data/.rex-ox-stage.XXXXXXXX")
    stage_tarball
    record_payload
    say "Checking Rex Ox $version before switching the tarball install."
    versions "$prepared/bin" > /dev/null
    if [ -z "$owned" ]; then
        mkdir -m700 -- "$store"
        printf '%s\n' "$bin" > "$store/bin-root"
    fi
    staged=$(mktemp -d "$store/release.XXXXXXXX")
    mv -Tf -- "$prepared" "$staged"
    prepared=''
    # All public links go through current, even when the bin and data roots differ.
    links make_link
    ln -sT -- "${staged##*/}" "$staged/next"
    mv -Tf -- "$staged/next" "$store/current"
    staged=''
    if [ -n "$old" ]; then rm -rf -- "${store:?}/${old:?}"; fi
    say "Installed Rex Ox $version in $bin."
    versions "$store/current/bin"
}

warn_tarball_path() {
    for client in rex-gui rex-tui; do
        resolved=$(command -v "$client") || resolved=''
        if [ -z "$resolved" ] || ! [ "$resolved" -ef "$bin/$client" ]; then
            say "Put $bin first on PATH to run the installed clients by name."
            return
        fi
    done
}

cleanup() {
    if [ -n "$scratch" ]; then rm -rf -- "$scratch"; fi
    if [ -n "$prepared" ]; then rm -rf -- "$prepared"; fi
    # A signal between rename and clearing staged must not remove the active release.
    if [ -n "$staged" ] && [ "$(readlink -- "$store/current" || :)" != "${staged##*/}" ]; then
        rm -rf -- "$staged"
    fi
}

start_downloads() {
    temp_base=$(realpath -e -- "${TMPDIR:-/var/tmp}") || die 'TMPDIR must be an existing directory.'
    safe_dir "$temp_base"
    [ -d "$temp_base" ] || die 'TMPDIR must be a directory.'
    scratch=$(mktemp -d -- "$temp_base/rex-ox-install.XXXXXXXX") || die 'Could not create a private download directory.'
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
}

need_package_tools() {
    case $kind in
        deb) manager=apt ;;
        rpm) manager=dnf ;;
        tar) for tool in flock tar gzip install mkdir ln mv head readlink; do need "$tool"; done; return ;;
    esac
    need "$manager"
    if [ "$uid" != 0 ]; then need sudo; fi
}

select_arm_package() {
    start_downloads
    if [ "$kind" = deb ]; then
        if ! download "$manifest" 16384 allow-missing; then
            use_tarball
            return
        fi
    else
        download "$manifest" 16384
    fi
    verify_manifest
}

main() {
    tag='' kind='' prepared='' staged='' scratch='' root_locks='' record=''
    while [ "$#" -gt 0 ]; do
        case $1 in
            --help)
                printf '%s\n' 'Usage: sh install.sh [--version vX.Y.Z] [--tarball]' \
                    'Install both Rex Ox clients from the latest GitHub release, or choose an exact tag.' \
                    'Use --tarball to install per user even on a system with a native package.' \
                    'REX_OX_BIN defaults to ~/.local/bin. XDG_DATA_HOME defaults to ~/.local/share.'
                return ;;
            --version) [ "$#" -ge 2 ] && [ -n "$2" ] || die 'Pass an exact tag after --version.'; tag=$2; shift ;;
            --tarball) kind=tar ;;
            *) die "Unknown option: $1. Run with --help." ;;
        esac
        shift
    done
    for tool in uname getconf awk curl grep id jq sha256sum realpath stat mktemp rm; do need "$tool"; done
    if command -v cosign >/dev/null; then need cat; fi
    [ "$(uname -s)" = Linux ] || die 'This installer supports Linux only.'
    arch=$(uname -m)
    case $arch in x86_64|aarch64) ;; *) die 'This installer supports x86-64 and AArch64 only.' ;; esac
    libc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || die 'Rex Ox needs glibc. Musl is not supported.'
    case $libc in 'glibc '*) glibc=${libc#* } ;; *) die 'Rex Ox needs glibc. Musl is not supported.' ;; esac
    uid=$(id -u)
    [ -n "${HOME:-}" ] || die 'Set HOME to your home directory.'
    bin=${REX_OX_BIN:-$HOME/.local/bin}
    data=${XDG_DATA_HOME:-$HOME/.local/share}
    if [ -z "$kind" ]; then
        os=$(awk -F= '$1 == "ID" { gsub(/[\047\042]/, "", $2); print $2; exit }' /etc/os-release 2>/dev/null || :)
        kind=tar
        if [ "$os" = fedora ] && [ -e "$ostree_marker" ]; then
            say 'Fedora Atomic detected. Using a per-user tarball.'
        else
            case $os in ubuntu|debian) kind=deb ;; fedora) kind=rpm ;; esac
        fi
        # Probe the same normalized data path used for installation.
        if probe=$(release_path "$data" 2>/dev/null) && exists "$probe/.rex-ox-installer-v1/current"; then kind=tar; fi
    fi
    if [ "$arch" != aarch64 ] || [ "$kind" = tar ]; then need_package_tools; fi
    [ -n "$tag" ] || tag=$(latest_tag) || die 'Could not find the latest published release on GitHub.'
    case $tag in v1.0.0) die 'v1.0.0 is source only and has no Linux packages.' ;; esac
    case $tag in *[!v0-9.]*) die 'Choose an exact tag (vX.Y.Z).' ;; esac
    printf '%s\n' "$tag" | grep -Eq '^v(0|[1-9][0-9]{0,9})(\.(0|[1-9][0-9]{0,9})){2}$' ||
        die 'Choose an exact tag (vX.Y.Z).'
    version=${tag#v}
    select_package
    if [ "$kind" != tar ] && installed=$(versions "$native_bin" 2>/dev/null); then
        say "Rex Ox $version is already up to date."
        printf '%s\n' "$installed"
        warn_native_shadowing
        return
    fi
    if [ "$arch" = aarch64 ] && [ "$kind" != tar ]; then
        # Older ARM releases need neither a native package manager nor sudo.
        select_arm_package
        need_package_tools
    fi
    if [ "$kind" = tar ]; then
        if [ -z "${REX_OX_BIN:-}" ] || [ -z "${XDG_DATA_HOME:-}" ]; then
            # Fedora Atomic can put the real home under /var/home.
            physical_home=$(realpath -e -- "$HOME") || die 'HOME must be an existing directory.'
            bin=${REX_OX_BIN:-$physical_home/.local/bin}
            data=${XDG_DATA_HOME:-$physical_home/.local/share}
        fi
        path_help='Use an absolute path without control characters, backslashes, double quotes, dollar signs, backticks or percent signs.'
        bin=$(release_path "$bin") || die "Invalid bin path. $path_help"
        data=$(release_path "$data") || die "Invalid data path. $path_help"
        store=$data/.rex-ox-installer-v1
        case "$bin/" in "$store/"*) die 'Choose a bin path outside the tarball release store.' ;; esac
        [ "$bin" != "$data" ] || die 'Choose separate bin and data roots.'
        # Take the same home-directory lock as the strict installer.
        exec 9< "$HOME"
        flock -n 9 || die 'Another Rex Ox install is running for this home directory.'
        check_roots
        if [ -n "$old" ]; then
            lock_tarball_roots
            root_locks=yes
        fi
        if installed_tarball_ok 2>/dev/null && installed=$(versions "$store/$old/bin" 2>/dev/null); then
            links make_link
            say "Rex Ox $version is already up to date."
            printf '%s\n' "$installed"
            warn_tarball_path
            return
        fi
    fi

    if [ -z "$scratch" ]; then start_downloads; fi
    if [ -z "$record" ]; then
        download "$manifest" 16384
        verify_manifest
    fi
    verify_download
    case $kind in tar) install_tarball; warn_tarball_path ;; *) install_native ;; esac
}

write_trusted_root() {
    # Mirror scripts/release/sigstore-trusted-root.json so Cosign needs no trust downloads.
    cat <<'SIGSTORE_TRUSTED_ROOT'
{
  "mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1",
  "tlogs": [
    {
      "baseUrl": "https://rekor.sigstore.dev",
      "hashAlgorithm": "SHA2_256",
      "publicKey": {
        "rawBytes": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwrkBbmLSGtks4L3qX6yYY0zufBnhC8Ur/iy55GhWP/9A/bY2LhC30M9+RYtw==",
        "keyDetails": "PKIX_ECDSA_P256_SHA_256",
        "validFor": {
          "start": "2021-01-12T11:53:27Z"
        }
      },
      "logId": {
        "keyId": "wNI9atQGlz+VWfO6LRygH4QUfY/8W4RFwiT5i5WRgB0="
      }
    },
    {
      "baseUrl": "https://log2025-1.rekor.sigstore.dev",
      "hashAlgorithm": "SHA2_256",
      "publicKey": {
        "rawBytes": "MCowBQYDK2VwAyEAt8rlp1knGwjfbcXAYPYAkn0XiLz1x8O4t0YkEhie244=",
        "keyDetails": "PKIX_ED25519",
        "validFor": {
          "start": "2025-09-23T00:00:00Z"
        }
      },
      "logId": {
        "keyId": "zxGZFVvd0FEmjR8WrFwMdcAJ9vtaY/QXf44Y1wUeP6A="
      }
    }
  ],
  "certificateAuthorities": [
    {
      "subject": {
        "organization": "sigstore.dev",
        "commonName": "sigstore"
      },
      "uri": "https://fulcio.sigstore.dev",
      "certChain": {
        "certificates": [
          {
            "rawBytes": "MIIB+DCCAX6gAwIBAgITNVkDZoCiofPDsy7dfm6geLbuhzAKBggqhkjOPQQDAzAqMRUwEwYDVQQKEwxzaWdzdG9yZS5kZXYxETAPBgNVBAMTCHNpZ3N0b3JlMB4XDTIxMDMwNzAzMjAyOVoXDTMxMDIyMzAzMjAyOVowKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTB2MBAGByqGSM49AgEGBSuBBAAiA2IABLSyA7Ii5k+pNO8ZEWY0ylemWDowOkNa3kL+GZE5Z5GWehL9/A9bRNA3RbrsZ5i0JcastaRL7Sp5fp/jD5dxqc/UdTVnlvS16an+2Yfswe/QuLolRUCrcOE2+2iA5+tzd6NmMGQwDgYDVR0PAQH/BAQDAgEGMBIGA1UdEwEB/wQIMAYBAf8CAQEwHQYDVR0OBBYEFMjFHQBBmiQpMlEk6w2uSu1KBtPsMB8GA1UdIwQYMBaAFMjFHQBBmiQpMlEk6w2uSu1KBtPsMAoGCCqGSM49BAMDA2gAMGUCMH8liWJfMui6vXXBhjDgY4MwslmN/TJxVe/83WrFomwmNf056y1X48F9c4m3a3ozXAIxAKjRay5/aj/jsKKGIkmQatjI8uupHr/+CxFvaJWmpYqNkLDGRU+9orzh5hI2RrcuaQ=="
          }
        ]
      },
      "validFor": {
        "start": "2021-03-07T03:20:29Z",
        "end": "2022-12-31T23:59:59.999Z"
      }
    },
    {
      "subject": {
        "organization": "sigstore.dev",
        "commonName": "sigstore"
      },
      "uri": "https://fulcio.sigstore.dev",
      "certChain": {
        "certificates": [
          {
            "rawBytes": "MIICGjCCAaGgAwIBAgIUALnViVfnU0brJasmRkHrn/UnfaQwCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMjA0MTMyMDA2MTVaFw0zMTEwMDUxMzU2NThaMDcxFTATBgNVBAoTDHNpZ3N0b3JlLmRldjEeMBwGA1UEAxMVc2lnc3RvcmUtaW50ZXJtZWRpYXRlMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE8RVS/ysH+NOvuDZyPIZtilgUF9NlarYpAd9HP1vBBH1U5CV77LSS7s0ZiH4nE7Hv7ptS6LvvR/STk798LVgMzLlJ4HeIfF3tHSaexLcYpSASr1kS0N/RgBJz/9jWCiXno3sweTAOBgNVHQ8BAf8EBAMCAQYwEwYDVR0lBAwwCgYIKwYBBQUHAwMwEgYDVR0TAQH/BAgwBgEB/wIBADAdBgNVHQ4EFgQU39Ppz1YkEZb5qNjpKFWixi4YZD8wHwYDVR0jBBgwFoAUWMAeX5FFpWapesyQoZMi0CrFxfowCgYIKoZIzj0EAwMDZwAwZAIwPCsQK4DYiZYDPIaDi5HFKnfxXx6ASSVmERfsynYBiX2X6SJRnZU84/9DZdnFvvxmAjBOt6QpBlc4J/0DxvkTCqpclvziL6BCCPnjdlIB3Pu3BxsPmygUY7Ii2zbdCdliiow="
          },
          {
            "rawBytes": "MIIB9zCCAXygAwIBAgIUALZNAPFdxHPwjeDloDwyYChAO/4wCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMTEwMDcxMzU2NTlaFw0zMTEwMDUxMzU2NThaMCoxFTATBgNVBAoTDHNpZ3N0b3JlLmRldjERMA8GA1UEAxMIc2lnc3RvcmUwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAT7XeFT4rb3PQGwS4IajtLk3/OlnpgangaBclYpsYBr5i+4ynB07ceb3LP0OIOZdxexX69c5iVuyJRQ+Hz05yi+UF3uBWAlHpiS5sh0+H2GHE7SXrk1EC5m1Tr19L9gg92jYzBhMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRYwB5fkUWlZql6zJChkyLQKsXF+jAfBgNVHSMEGDAWgBRYwB5fkUWlZql6zJChkyLQKsXF+jAKBggqhkjOPQQDAwNpADBmAjEAj1nHeXZp+13NWBNa+EDsDP8G1WWg1tCMWP/WHPqpaVo0jhsweNFZgSs0eE7wYI4qAjEA2WB9ot98sIkoF3vZYdd3/VtWB5b9TNMea7Ix/stJ5TfcLLeABLE4BNJOsQ4vnBHJ"
          }
        ]
      },
      "validFor": {
        "start": "2022-04-13T20:06:15Z"
      }
    }
  ],
  "ctlogs": [
    {
      "baseUrl": "https://ctfe.sigstore.dev/test",
      "hashAlgorithm": "SHA2_256",
      "publicKey": {
        "rawBytes": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEbfwR+RJudXscgRBRpKX1XFDy3PyudDxz/SfnRi1fT8ekpfBd2O1uoz7jr3Z8nKzxA69EUQ+eFCFI3zeubPWU7w==",
        "keyDetails": "PKIX_ECDSA_P256_SHA_256",
        "validFor": {
          "start": "2021-03-14T00:00:00Z",
          "end": "2022-10-31T23:59:59.999Z"
        }
      },
      "logId": {
        "keyId": "CGCS8ChS/2hF0dFrJ4ScRWcYrBY9wzjSbea8IgY2b3I="
      }
    },
    {
      "baseUrl": "https://ctfe.sigstore.dev/2022",
      "hashAlgorithm": "SHA2_256",
      "publicKey": {
        "rawBytes": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEiPSlFi0CmFTfEjCUqF9HuCEcYXNKAaYalIJmBZ8yyezPjTqhxrKBpMnaocVtLJBI1eM3uXnQzQGAJdJ4gs9Fyw==",
        "keyDetails": "PKIX_ECDSA_P256_SHA_256",
        "validFor": {
          "start": "2022-10-20T00:00:00Z"
        }
      },
      "logId": {
        "keyId": "3T0wasbHETJjGR4cmWc3AqJKXrjePK3/h4pygC8p7o4="
      }
    }
  ],
  "timestampAuthorities": [
    {
      "subject": {
        "organization": "sigstore.dev",
        "commonName": "sigstore-tsa-selfsigned"
      },
      "uri": "https://timestamp.sigstore.dev/api/v1/timestamp",
      "certChain": {
        "certificates": [
          {
            "rawBytes": "MIICEDCCAZagAwIBAgIUOhNULwyQYe68wUMvy4qOiyojiwwwCgYIKoZIzj0EAwMwOTEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MSAwHgYDVQQDExdzaWdzdG9yZS10c2Etc2VsZnNpZ25lZDAeFw0yNTA0MDgwNjU5NDNaFw0zNTA0MDYwNjU5NDNaMC4xFTATBgNVBAoTDHNpZ3N0b3JlLmRldjEVMBMGA1UEAxMMc2lnc3RvcmUtdHNhMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE4ra2Z8hKNig2T9kFjCAToGG30jky+WQv3BzL+mKvh1SKNR/UwuwsfNCg4sryoYAd8E6isovVA3M4aoNdm9QDi50Z8nTEyvqgfDPtTIwXItfiW/AFf1V7uwkbkAoj0xxco2owaDAOBgNVHQ8BAf8EBAMCB4AwHQYDVR0OBBYEFIn9eUOHz9BlRsMCRscsc1t9tOsDMB8GA1UdIwQYMBaAFJjsAe9/u1H/1JUeb4qImFMHic6/MBYGA1UdJQEB/wQMMAoGCCsGAQUFBwMIMAoGCCqGSM49BAMDA2gAMGUCMDtpsV/6KaO0qyF/UMsX2aSUXKQFdoGTptQGc0ftq1csulHPGG6dsmyMNd3JB+G3EQIxAOajvBcjpJmKb4Nv+2Taoj8Uc5+b6ih6FXCCKraSqupe07zqswMcXJTe1cExvHvvlw=="
          },
          {
            "rawBytes": "MIIB9zCCAXygAwIBAgIUV7f0GLDOoEzIh8LXSW80OJiUp14wCgYIKoZIzj0EAwMwOTEVMBMGA1UEChMMc2lnc3RvcmUuZGV2MSAwHgYDVQQDExdzaWdzdG9yZS10c2Etc2VsZnNpZ25lZDAeFw0yNTA0MDgwNjU5NDNaFw0zNTA0MDYwNjU5NDNaMDkxFTATBgNVBAoTDHNpZ3N0b3JlLmRldjEgMB4GA1UEAxMXc2lnc3RvcmUtdHNhLXNlbGZzaWduZWQwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAQUQNtfRT/ou3YATa6wB/kKTe70cfJwyRIBovMnt8RcJph/COE82uyS6FmppLLL1VBPGcPfpQPYJNXzWwi8icwhKQ6W/Qe2h3oebBb2FHpwNJDqo+TMaC/tdfkv/ElJB72jRTBDMA4GA1UdDwEB/wQEAwIBBjASBgNVHRMBAf8ECDAGAQH/AgEAMB0GA1UdDgQWBBSY7AHvf7tR/9SVHm+KiJhTB4nOvzAKBggqhkjOPQQDAwNpADBmAjEAwGEGrfGZR1cen1R8/DTVMI943LssZmJRtDp/i7SfGHmGRP6gRbuj9vOK3b67Z0QQAjEAuT2H673LQEaHTcyQSZrkp4mX7WwkmF+sVbkYY5mXN+RMH13KUEHHOqASaemYWK/E"
          }
        ]
      },
      "validFor": {
        "start": "2025-07-04T00:00:00Z"
      }
    }
  ]
}
SIGSTORE_TRUSTED_ROOT
}

# Keep the call last so a truncated download cannot start an install.
main "$@"

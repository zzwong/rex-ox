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
        reply=$(request "$2" "$scratch/$1" "$asset_url") || {
            # curl exits 23 when it cannot write the file, usually because the disk is full.
            [ "$?" != 23 ] || die "Could not save $1 in $temp_base. Check that it has free space."
            break
        }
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
    if [ "$mode" = update ]; then
        die "$tag does not provide $package. Choose a release with a native package to update this install."
    fi
    say "$tag does not provide $package. Using a per-user tarball."
    kind=tar
    select_package
}

check_cosign_version() {
    cosign_version=$(cosign version 2>&1 | awk '$1 == "GitVersion:" { sub(/^v/, "", $2); print $2; exit }')
    # A distribution build may not report a plain X.Y.Z. Let verify-blob decide then.
    valid_version "$cosign_version" || return 0
    # Cosign before 2.4.2 rejects --trusted-root with this bundle.
    if older "$cosign_version" 2.4.2; then
        die "Cosign $cosign_version is too old to check this release. Install Cosign 3.1.6 or newer, or remove cosign from PATH to install with the SHA-256 check only."
    fi
}

verify_manifest() {
    if command -v cosign >/dev/null; then
        check_cosign_version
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
        --arg kind "$kind" --arg name "$package" --arg tarball "$stem.tar.gz" \
        --argjson legacy_arm_tar "$legacy_arm_tar" '
        def glibc: test("\\A(0|[1-9][0-9]{0,8})(\\.(0|[1-9][0-9]{0,8})){1,2}\\z");
        select(length == 1) | .[0]
        | select(.schema == 1 and .product == "rex-ox" and .version == $version and .arch == $arch)
        | (if $kind == "deb" then [.asset] else .assets end)
        | if $arch == "aarch64" then
            select(type == "array")
            | if map(.kind) == ["tar", "rpm"] then .
              else select($legacy_arm_tar and map(.kind) == ["tar"] and .[0].name == $tarball)
              end
          else . end
        # Only the legacy tar-only layout can justify skipping the RPM.
        | if $kind == "rpm" and $arch == "aarch64" and length == 1 then .[0]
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

valid_version() {
    case $1 in *[!0-9.]*) return 1 ;; esac
    printf '%s\n' "$1" | grep -Exq '(0|[1-9][0-9]{0,9})(\.(0|[1-9][0-9]{0,9})){2}'
}

versions() (
    expected=${2:-}
    for client in rex-gui rex-tui; do
        # --version needs no Rex server. Check the selected file, not a copy on PATH.
        if ! output=$("$1/$client" --version </dev/null); then
            say "install: Could not run $client --version. Check the client runtime libraries in $guide#install-a-fresh-tarball."
            return 1
        fi
        number=${output#"$client "}
        number=${number%% *}
        if [ -z "$expected" ]; then expected=$number; fi
        case $output in
            *[!\ -~]*) ;;
            "$client $expected"|"$client $expected "*)
                if valid_version "$expected"; then printf '%s\n' "$output"; continue; fi ;;
        esac
        say "install: $client --version did not report a matching Rex Ox version."
        return 1
    done
)

reported_version() {
    first_line=${1%%'
'*}
    first_line=${first_line#rex-gui }
    printf '%s\n' "${first_line%% *}"
}

older() {
    awk -v first="$1" -v second="$2" 'BEGIN {
        split(first, a, "."); split(second, b, ".")
        for (i = 1; i <= 3; i++) {
            if (b[i]+0 > a[i]+0) exit 0
            if (b[i]+0 < a[i]+0) exit 1
        }
        exit 1
    }'
}

require_newer() {
    if ! older "$1" "$version"; then
        die "Rex Ox $version is not newer than the installed version ($1)."
    fi
}

warn_native_shadowing() {
    for client in rex-gui rex-tui; do
        resolved=$(command -v "$client") || continue
        if ! [ "$resolved" -ef "$native_bin/$client" ]; then
            say "Warning: $resolved takes precedence over $native_bin/$client on PATH."
        fi
    done
}

native_release() {
    case $kind in
        deb)
            # shellcheck disable=SC2016 # dpkg-query expands the format fields.
            entry=$(dpkg-query -W -f='${db:Status-Status}\n${Version}' -- rex-ox) || return 1
            state=${entry%%'
'*}
            case $state in
                installed) printf '%s\n' "${entry#*'
'}" ;;
                unpacked|half-installed|half-configured|triggers-awaited|triggers-pending) return 2 ;;
                *) return 1 ;;
            esac ;;
        rpm) rpm -q --qf '%{VERSION}\n' -- rex-ox ;;
    esac
}

install_native() {
    set -- "$manager" install -y "$scratch/$package"
    if [ "$mode" = update ]; then
        case $kind in
            deb) set -- "$manager" install --only-upgrade -y "$scratch/$package" ;;
            rpm) set -- "$manager" upgrade -y "$scratch/$package" ;;
        esac
    fi
    if [ "$uid" != 0 ]; then
        say "Using sudo to install $package with $manager."
        set -- sudo "$@"
    else
        say "Installing $package with $manager."
    fi
    "$@" </dev/null || die "$manager could not install $package."
    versions "$native_bin" "$version"
    warn_native_shadowing
    if [ "$mode" = update ]; then say "Use $manager to roll back a system package."; fi
}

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

release_path() (
    case $1 in *[[:cntrl:]]*) return 1 ;; esac
    path=$(realpath -ms -- "$1" && printf .) || return 1
    path=${path%'
.'}
    case $path in *[[:cntrl:]]*) return 1 ;; esac
    printf '%s\n' "$path"
)

safe_dir() (
    [ "$1" != / ] || return 0
    parent=${1%/*}
    safe_dir "${parent:-/}"
    exists "$1" || return 0
    [ -d "$1" ] && [ ! -L "$1" ] || die "Expected a directory without symlinks at $1."
    if [ "$mode" = uninstall ] && ! [ -x "$1" ]; then die "Cannot search the directory at $1. Nothing was removed."; fi
    access=$(stat -c '%u %a' -- "$1") || die "Could not check directory permissions at $1."
    owner=${access% *} permissions=0${access#* }
    [ "$owner" = "$uid" ] || [ "$owner" = 0 ] || die "Directory belongs to another user: $1"
    if [ "$((permissions & 022))" -ne 0 ] && [ "$((permissions & 01000))" -eq 0 ]; then
        die "Directory is writable by other users: $1"
    fi
)

user_dir() {
    safe_dir "$1"
    access=$(stat -c '%u %a' -- "$1") || die "Could not check directory permissions at $1."
    permissions=0${access#* }
    [ "${access% *}" = "$uid" ] && [ "$((permissions & 022))" -eq 0 ] ||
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

literal_link() {
    # A trailing newline is part of a symlink target, not a record delimiter.
    [ "$(readlink -n -- "$1" && printf .)" = "$2." ]
}

check_link_path() {
    case $bin/ in "$1/"*) die "The bin root overlaps an install file: $1" ;; esac
    case $data/ in "$1/"*) die "The data root overlaps an install file: $1" ;; esac
    parent=${1%/*}
    if [ -d "$parent" ]; then user_dir "$parent"; else safe_dir "$parent"; fi
}

check_link() {
    check_link_path "$1"
    if exists "$1"; then
        [ -n "$owned" ] && literal_link "$1" "$store/current/$2" && return 0
        [ -n "$legacy_version" ] && literal_link "$1" "$legacy/current/payload/$2" && return 0
        die "Rex Ox files already exist at $1. Keep the existing install or choose empty install roots."
    fi
}

make_link() {
    dest_dir=${1%/*}
    create_dir "$dest_dir"
    user_dir "$dest_dir"
    target=$store/current/$2
    if [ -n "$legacy_version" ] && literal_link "$1" "$legacy/current/payload/$2"; then
        link_tmp=$(mktemp "$dest_dir/.rex-ox-link.XXXXXXXX")
        ln -sfT -- "$target" "$link_tmp"
        literal_link "$1" "$legacy/current/payload/$2" || die "The install link changed at $1."
        mv -Tf -- "$link_tmp" "$1"
        link_tmp=''
    elif ! ln -sT -- "$target" "$1" 2>/dev/null; then
        exists "$1" || die "Could not create the link at $1. Check that $dest_dir has free space."
        literal_link "$1" "$target" || die "Could not install the link at $1. Keep the existing file or choose empty install roots."
    fi
    if [ -n "$legacy_version" ] && [ ! -f "$1" ]; then die "The install link at $1 does not resolve."; fi
}

check_selected_link() {
    literal_link "$1" "$store/current/$2" && [ -f "$1" ] ||
        die "The handoff is incomplete at $1. Rerun --update with the same roots."
}

lock_tarball_roots() {
    for root in "$bin" "$data"; do
        case $root/ in
            //|/bin/*|/boot/*|/dev/*|/etc/*|/lib/*|/lib64/*|/nix/*|/opt/*|/proc/*|/run/*|/sbin/*|/sys/*|/usr/*|/var/lib/*)
                die 'Choose per-user bin and data roots outside system directories.' ;;
        esac
        safe_dir "$root"
        if [ "${1:-}" = create ]; then create_dir "$root"; fi
        if exists "$root"; then user_dir "$root"; fi
    done
    # The exact-tag installer also locks these inodes across different HOME values.
    if [ -d "$bin" ] && [ -z "$bin_locked" ] && ! [ "$bin" -ef "$HOME" ]; then
        exec 7< "$bin"
        flock -n 7 || die 'Another Rex Ox install is using the bin root.'
        bin_locked=yes
    fi
    if [ -d "$data" ] && [ -z "$data_locked" ]; then
        if ! [ "$data" -ef "$HOME" ] && ! [ "$data" -ef "$bin" ]; then
            exec 8< "$data"
            flock -n 8 || die 'Another Rex Ox install is using the data root.'
            data_locked=yes
        elif [ "$mode" = uninstall ]; then
            # Uninstall can prune with the already-held home lock.
            data_locked=yes
        fi
    fi
}

release_name() {
    case $1 in release.*) suffix=${1#release.} ;; *) return 1 ;; esac
    case $suffix in *[!a-zA-Z0-9]*) return 1 ;; esac
    [ "${#suffix}" -eq 8 ]
}

previous_release() (
    [ -n "$old" ] || return 1
    previous=$(readlink -- "$store/$old/.previous") && release_name "$previous" &&
        [ "$previous" != "$old" ] || return 1
    printf '%s\n' "$previous"
)

legacy_refuse() {
    die 'These roots have existing Rex Ox install records that do not match a shipped exact-tag install. Leave them in place and choose empty bin and data roots.'
}

legacy_dir() {
    [ -d "$1" ] && [ ! -L "$1" ] && [ "$(stat -c '%u %a' -- "$1")" = "$uid $2" ] || legacy_refuse
}

private_record() {
    [ -f "$1" ] && [ ! -L "$1" ] && [ "$(stat -c '%u %a %h' -- "$1")" = "$uid $2 1" ] &&
        [ "$(stat -c %s -- "$1")" -le 131072 ]
}

hex_id() {
    [ "${#1}" -eq "$2" ] || return 1
    case $1 in *[!0-9a-f]*) return 1 ;; esac
}

no_store_mounts() {
    mounts=$(findmnt -Jln -o TARGET) && printf '%s\n' "$mounts" | jq -e --arg root "$1" '
        .filesystems | all(.target != $root and (.target | startswith($root + "/") | not))' >/dev/null
}

check_legacy_markers() {
    missing_marker=''
    for root in "$bin" "$data"; do
        if exists "$root/$marker_name"; then
            private_record "$root/$marker_name" 600 || legacy_refuse
            jq -es --argjson marker "$marker" '. == [$marker]' "$root/$marker_name" >/dev/null || legacy_refuse
        else
            missing_marker=yes
        fi
    done
}

check_legacy() {
    if exists "$data/$legacy_name"; then legacy_refuse; fi
    legacy_dir "$legacy" 700
    if private_record "$legacy/enrollment-preparation-v1.json" 400; then
        die 'The exact-tag install did not finish. Run the saved install-release.sh from the original tag with --recover and the same roots, then rerun --update.'
    fi
    exists "$legacy/enrollment-preparation-v1.json" && legacy_refuse
    exists "$legacy/transaction.json" && legacy_refuse
    exists "$legacy/cancelled" && legacy_refuse
    need findmnt
    no_store_mounts "$legacy" || die "Could not rule out mounts in $legacy. Leave it in place and choose empty install roots."

    marker=$(jq -cn --arg bin "$bin" --arg data "$data" '{schema:2, kind:"tarball", bin:$bin, data:$data}')
    check_legacy_markers
    legacy_view=$(readlink -- "$legacy/current") || legacy_refuse
    hex_id "${legacy_view#view-}" 32 || legacy_refuse
    literal_link "$legacy/current" "view-${legacy_view#view-}" || legacy_refuse
    legacy_dir "$legacy/$legacy_view" 500
    payload=$(readlink -- "$legacy/$legacy_view/payload") || legacy_refuse
    object_id=${payload#../object-}
    hex_id "$object_id" 32 || legacy_refuse
    legacy_object=object-$object_id
    literal_link "$legacy/$legacy_view/payload" "../$legacy_object" || legacy_refuse
    legacy_dir "$legacy/$legacy_object" 500
    view_record=$legacy/$legacy_view/receipt.json files=$legacy/$legacy_object/.files.json
    if ! private_record "$view_record" 400 || ! private_record "$files" 400; then legacy_refuse; fi
    legacy_version=$(jq -ern --argjson marker "$marker" --arg arch "$arch" --arg object "$object_id" \
        --slurpfile views "$view_record" --slurpfile objects "$files" '
        select(($views | length) == 1 and ($objects | length) == 1) | $views[0] as $view | $objects[0]
        | select(.arch == $arch and (.version == "1.1.0" or .version == "1.2.0")
                 and (.digest | test("\\A[0-9a-f]{64}\\z")))
        | select($view.install == $marker and $view.object == $object and $view.arch == $arch
                 and ($view | has("undo") and has("confirm")) and $view.undo == null and $view.confirm == null
                 and $view.floor == {version:.version, digest:.digest}) | .version') || legacy_refuse

    if [ -n "$owned" ]; then
        [ -n "$old" ] || legacy_refuse
        private_record "$store/$old/.adopted-from-$legacy_view" 600 || legacy_refuse
        if exists "$store/$old/.previous"; then legacy_refuse; fi
        installed_tarball_ok "$old" || legacy_refuse
        for release in "$store"/release.*; do [ "$release" = "$store/$old" ] || legacy_refuse; done
        # Missing markers are possible only after every public name was switched.
        if [ -n "$missing_marker" ]; then links check_selected_link; fi
    elif [ -n "$missing_marker" ]; then
        legacy_refuse
    fi
}

check_roots() {
    owned='' old='' legacy_version='' legacy_view='' legacy_object=''
    if [ "$bin" = "$data" ] || [ "$bin" -ef "$data" ]; then die 'Choose separate bin and data roots.'; fi
    if exists "$store"; then
        user_dir "$store"
        [ -f "$store/bin-root" ] && [ ! -L "$store/bin-root" ] &&
            [ "$(head -n 1 -- "$store/bin-root")" = "$bin" ] ||
            die 'Existing one-line tarball install uses different roots or has missing records. Choose empty install roots.'
        owned=yes
        if exists "$store/current"; then
            old=$(readlink -- "$store/current") || die 'The tarball install pointer is not a symlink.'
            if ! release_name "$old" || ! literal_link "$store/current" "$old"; then
                die 'The tarball install pointer is invalid.'
            fi
            [ -d "$store/$old" ] && [ ! -L "$store/$old" ] || die 'The current tarball release is missing.'
            user_dir "$store/$old"
        fi
    fi
    if [ "$mode" = uninstall ]; then
        # A data-only receipt can belong to a source install with a different bin root.
        if legacy_records; then die 'Move this exact-tag install to the one-line layout with --update before running --uninstall.'; fi
        if [ -n "$owned" ]; then
            # Another installer can create roots that were absent during lock acquisition.
            [ -n "$data_locked" ] || die 'The data root appeared during uninstall. Rerun with the same roots.'
            if [ -d "$bin" ] && [ -z "$bin_locked" ] && ! [ "$bin" -ef "$HOME" ]; then
                die 'The bin root appeared during uninstall. Rerun with the same roots.'
            fi
            links check_uninstall_link
        fi
        return
    fi
    if legacy_records || exists "$data/$marker_name"; then
        [ "$mode" != rollback ] || die 'Finish adopting this exact-tag install with --update. Adoption does not save a previous version.'
        check_legacy
    fi
    links check_link
}

legacy_records() {
    exists "$legacy" || exists "$data/$legacy_name" || exists "$bin/$marker_name"
}

stage_tarball() {
    # GNU tar lists escaped names. Only regular files and directories below the
    # versioned root may be unpacked. Reject links, special files and dot paths.
    tar -tzvf "$scratch/$package" --quoting-style=escape > "$scratch/members" || die 'Could not read the tarball.'
    awk -v root="$stem" '
        ($1 != "drwxr-xr-x" && $1 != "-rwxr-xr-x" && $1 != "-rw-r--r--") ||
        index($6, root "/") != 1 || NF != 6 || seen[$6]++ ||
        $6 == root "/.payload.sha256" || $6 ~ /^[^/]+\/(\.previous(\/|$)|\.adopted-from-)/ ||
        $6 !~ /^[A-Za-z0-9._\/-]+$/ || $6 ~ /(^|\/)\.\.?($|\/)/ ||
        (total += $3) > 268435456 { exit 1 }
        END { if (NR == 0) exit 1 }
        ' "$scratch/members" || die 'The tarball has unexpected archive entries.'
    tar -xzf "$scratch/$package" --strip-components=1 --no-same-owner --no-same-permissions \
        -C "$prepared" || die "Could not unpack the tarball into $data. Check that it has free space."

    desktop=$prepared/share/applications/$app.desktop
    for file in "$prepared/bin/rex-gui" "$prepared/bin/rex-tui" "$desktop" \
        "$prepared/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt" "$prepared/share/licenses/rex-ox/LICENSE"; do
        [ -s "$file" ] && [ -f "$file" ] || die 'The tarball is missing a required file.'
    done
    for size in 16 24 32 48 64 128 256 512; do
        [ -s "$prepared/share/icons/hicolor/${size}x$size/apps/$app.png" ] || die 'The tarball is missing a launcher icon.'
    done
    REX_LAUNCHER=$bin/rex-gui awk '
        /^Exec=rex-gui$/ {
            path = ENVIRON["REX_LAUNCHER"]
            command = index(path, "%") ? "/usr/bin/env -- " : ""
            $0 = "Exec=" command "\""
            for (i = 1; i <= length(path); i++) {
                char = substr(path, i, 1)
                # The desktop value and Exec argument each unescape backslashes.
                if (char == "\\") $0 = $0 "\\\\\\\\"
                else if (char == "\"" || char == "$" || char == "`") $0 = $0 "\\\\" char
                else if (char == "%") $0 = $0 "%%"
                else $0 = $0 char
            }
            $0 = $0 "\""; found++
        }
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
    [ -n "$1" ] || return 1
    cd "$store/$1" || return 1
    [ -f .payload.sha256 ] && [ ! -L .payload.sha256 ] || return 1
    links require_payload_record
    # Do not follow replaced files before checking the recorded hashes or running clients.
    while IFS=' ' read -r _ name; do
        [ -f "$name" ] && [ "$(realpath -e -- "$name")" = "$PWD/$name" ] || return 1
    done < .payload.sha256
    sha256sum --check --strict --status .payload.sha256
)

switch_tarball() {
    # The selector and the release's rollback record become active together.
    links make_link
    switch_dir=$(mktemp -d "$store/.switch.XXXXXXXX")
    ln -sT -- "$1" "$switch_dir/next"
    mv -Tf -- "$switch_dir/next" "$store/current"
}

prune_releases() {
    # The root locks exclude other installers. Keep only the selector and its rollback target.
    for candidate in "$store"/release.*; do
        unused=${candidate##*/}
        if ! release_name "$unused" || [ "$unused" = "$1" ] || [ "$unused" = "${2:-}" ]; then continue; fi
        [ -d "$candidate" ] && [ ! -L "$candidate" ] || continue
        rm -rf -- "$candidate" || say "Could not remove the unused tarball at $candidate."
    done
}

inventory_entry() { printf '%s %s %s %s\0' "$1" "$uid" "$2" "$3"; }

legacy_member() (
    name=$legacy_object/$2
    case $2 in bin/*) permissions=500 ;; *) permissions=400 ;; esac
    inventory_entry f "$permissions" "$name"
    while [ "$name" != "$legacy_object" ]; do
        name=${name%/*}
        inventory_entry d 500 "$name"
    done
)

legacy_inventory() (
    cd "$1" || return 1
    set -- floor-*.json
    [ "$#" -eq 1 ] && floor_id=${1#floor-} && hex_id "${floor_id%.json}" 64 || return 1
    origin=origin-${legacy_object#object-}
    inventory_entry d 700 ''
    inventory_entry l 777 current
    inventory_entry d 500 "$legacy_view"
    inventory_entry l 777 "$legacy_view/payload"
    inventory_entry f 400 "$legacy_view/receipt.json"
    inventory_entry d 500 "$origin"
    for file in "$1" "admitted-${legacy_object#object-}.json" enrollment-v1.json "$legacy_object/.files.json" \
        "$origin/origin-manifest-v1.json" "$origin/origin-manifest-v1.sigstore.json"; do
        inventory_entry f 400 "$file"
    done
    inventory_entry f 500 recovery-v1.sh
    links legacy_member
    legacy_member '' share/doc/rex-ox/README.md
    legacy_member '' share/doc/rex-ox/CHANGELOG.md
)

legacy_payload_ok() (
    cd "$1/$legacy_object" || return 1
    # Only ask for hashes of paths already checked against the shipped inventory.
    find -P . -xdev -type f ! -name .files.json -printf '%P\n' > "$retired/expected" &&
        jq -er --rawfile names "$retired/expected" '
            .files as $files | $names | split("\n")[:-1][] as $name | $files[$name]
            | if type == "string" and test("\\A[0-9a-f]{64}\\z") then . + "  " + $name
              else error("Missing legacy hash") end' .files.json > "$retired/actual" &&
        sha256sum --check --strict --status "$retired/actual"
)

retire_legacy() {
    check_legacy_markers
    rm -f -- "$bin/$marker_name" "$data/$marker_name"
    retired=$(mktemp -d "$bin/.rex-ox-retired.XXXXXXXX")
    mv -T -- "$legacy" "$retired/store"
    say "Removing the old store at $retired/store."
    rm -f -- "$store/$old/.adopted-from-$legacy_view" || say 'Could not remove the completed handoff marker.'
    # Leave unexpected contents aside without chmod. Even same-device bind mounts
    # must be ruled out before opening up the sealed directories for deletion.
    if no_store_mounts "$retired/store" && legacy_inventory "$retired/store" > "$retired/expected" &&
        find -P "$retired/store" -xdev -printf '%y %U %m %P\0' > "$retired/actual" &&
        sort -zu -o "$retired/expected" "$retired/expected" && sort -z -o "$retired/actual" "$retired/actual" &&
        cmp -s "$retired/expected" "$retired/actual" && legacy_payload_ok "$retired/store" &&
        find -P "$retired/store" -xdev -type d -exec chmod u+w -- {} + &&
        rm -rf --one-file-system -- "$retired/store"; then
        rm -f -- "$retired/expected" "$retired/actual"
        rmdir -- "$retired"
    else
        rm -f -- "$retired/expected" "$retired/actual"
        say "The old store was left at $retired/store. Review its contents before removing it."
    fi
}

finish_adoption() {
    links make_link
    retire_legacy
    say "Adopted the exact-tag install in $bin. There is no previous version yet."
    printf '%s\n' "$1"
}

install_tarball() {
    expected_selection=$owned/$old/$legacy_version/$legacy_view/$legacy_object
    lock_tarball_roots create
    # Stage on the data filesystem so publication is a rename and TMPDIR may be noexec.
    prepared=$(mktemp -d "$data/.rex-ox-stage.XXXXXXXX")
    stage_tarball
    record_payload
    say "Checking Rex Ox $version before switching the tarball install."
    output=$(versions "$prepared/bin" "$version")
    check_roots
    [ "$expected_selection" = "$owned/$old/$legacy_version/$legacy_view/$legacy_object" ] ||
        die 'The install changed during download. Nothing was switched.'
    destination=$store previous=''
    if [ -n "$legacy_version" ]; then
        adoption_stage=$(mktemp -d "$data/.rex-ox-stage.XXXXXXXX")
        destination=$adoption_stage
        # Bind an interrupted handoff to this old view without a separate journal.
        install -m600 -- /dev/null "$prepared/.adopted-from-$legacy_view"
    elif [ "$mode" = update ]; then
        previous=$old
        ln -sT -- "$previous" "$prepared/.previous"
    fi
    if [ -z "$owned" ]; then
        if [ -z "$adoption_stage" ]; then mkdir -m700 -- "$destination"; fi
        printf '%s\n' "$bin" > "$destination/bin-root"
    fi
    staged=$(mktemp -d "$destination/release.XXXXXXXX")
    mv -Tf -- "$prepared" "$staged"
    prepared=''
    selected=${staged##*/}
    if [ -n "$adoption_stage" ]; then
        old=$selected
        ln -sT -- "$old" "$adoption_stage/current"
        mv -Tn -- "$adoption_stage" "$store" || die "Could not publish the store at $store. Nothing was switched."
        if exists "$adoption_stage"; then die "A store appeared at $store. Nothing was switched."; fi
        adoption_stage='' staged=''
        finish_adoption "$output"
        return
    fi
    switch_tarball "$selected"
    staged=''
    prune_releases "$selected" "$previous"
    say "Installed Rex Ox $version in $bin."
    printf '%s\n' "$output"
}

rollback_tarball() {
    [ -n "$old" ] || die 'No one-line tarball install at these roots. Use your package manager to roll back a system package.'
    previous=$(previous_release) && [ -d "$store/$previous" ] && [ ! -L "$store/$previous" ] ||
        die 'No previous tarball is available. Only an update saves the previous release.'
    user_dir "$store/$previous"
    installed_tarball_ok "$previous" || die 'The previous tarball has missing or changed files. Nothing was switched.'
    output=$(versions "$store/$previous/bin") || die 'Could not run the previous tarball. Nothing was switched.'
    # Rollback consumes the saved release even if unused directories cannot be removed.
    rm -f -- "$store/$previous/.previous" || die 'Could not clear the saved rollback record. Nothing was switched.'
    switch_tarball "$previous"
    prune_releases "$previous"
    say "Rolled back to Rex Ox $(reported_version "$output")."
    printf '%s\n' "$output"
}

check_uninstall_link() {
    check_link_path "$1"
    if literal_link "$1" "$store/current/$2" && ! [ -w "${1%/*}" ]; then
        die "Cannot remove the install link at $1. Nothing was removed."
    fi
}

remove_link() {
    check_link_path "$1"
    if literal_link "$1" "$store/current/$2"; then
        rm -f -- "$1" || die "Could not remove the install link at $1."
    elif exists "$1"; then
        say "Left $1 in place: it is not the installer's link."
    fi
}

match_public_profile_link() {
    if [ "${candidate##*/}" = "${1##*/}" ] && [ "${candidate%/*}" -ef "${1%/*}" ] &&
        literal_link "$candidate" "$store/current/$2"; then
        public_link=yes
    fi
}

is_public_profile_link() (
    candidate=$1 public_link=''
    links match_public_profile_link
    [ -n "$public_link" ]
)

check_profile_path() {
    resolved=$(realpath -m -- "$1" && printf .) || die "Could not resolve the profile path at $1."
    resolved=${resolved%'
.'}
    case "$resolved/" in
        "$removal_root/"*)
            # With install roots inside a profile, public install links are not profile data.
            if [ "${2:-}" = allow-public-link ] && is_public_profile_link "$1"; then return 0; fi
            die "The directory at $removal_root contains a settings or state path at $resolved." ;;
    esac
}

check_profile_link_search() {
    case $1 in /*) link_path=$1 ;; *) link_path=./$1 ;; esac
    # find distinguishes dangling links (N) from failed lookups such as EACCES (?).
    link_type=$(find -P "$link_path" -maxdepth 0 -printf '%Y') && [ "$link_type" != '?' ] ||
        die "Cannot search the profile path at $1."
}

check_profile_search() (
    path=$1
    # A directory below an unsearchable ancestor looks absent to the shell.
    while [ -n "$path" ]; do
        if [ -L "$path" ]; then check_profile_link_search "$path"; fi
        if [ -d "$path" ] && ! [ -x "$path" ]; then
            die "Cannot search the profile path at $path."
        fi
        case $path in
            */*) path=${path%/*} ;;
            *) return 0 ;;
        esac
    done
)

check_profile_links() (
    directory=$1
    shift
    # A profile can contain the install root, but installer records inside the removal tree are not profile links.
    if [ "$directory" -ef "$removal_root" ]; then return 0; fi
    # Follow shared profile directories without recursing through a symlink to an ancestor.
    for ancestor do
        if [ "$directory" -ef "$ancestor" ]; then return 0; fi
    done
    [ -r "$directory" ] && [ -x "$directory" ] || die "Cannot inspect the profile directory at $directory."
    for entry in "$directory"/* "$directory"/.[!.]* "$directory"/..?*; do
        if [ -L "$entry" ]; then
            check_profile_link_search "$entry"
            check_profile_path "$entry" allow-public-link
            check_profile_search "$resolved"
        fi
        if [ -d "$entry" ]; then check_profile_links "$entry" "$directory" "$@"; fi
    done
)

check_uninstall_tree() (
    removal_root=$1
    need find
    for profile_root in "${XDG_CONFIG_HOME:-$HOME/.config}" "${XDG_STATE_HOME:-$HOME/.local/state}" \
        "$HOME/.config" "$HOME/.local/state"; do
        check_profile_path "$profile_root"
        check_profile_search "$resolved"
        for profile in "$profile_root/rex-gui" "$profile_root/rex-tui" "$profile_root/rex"; do
            # Check the original path too: realpath can collapse an inaccessible component before '..'.
            check_profile_search "$profile"
            check_profile_path "$profile"
            check_profile_search "$resolved"
            if [ -d "$profile" ]; then check_profile_links "$profile"; fi
        done
    done
    for tool in findmnt jq; do need "$tool"; done
    no_store_mounts "$removal_root" || die "Could not rule out mounts in $removal_root."
    # Refuse permissions that would leave an incomplete tree after recursive deletion.
    [ -w "$data" ] && [ -x "$data" ] || die "Cannot remove the store from $data."
    blocked=$(find -P "$removal_root" -xdev -type d \( ! -readable -o ! -writable -o ! -executable \) -print -quit) ||
        die "Could not check permissions in $removal_root."
    [ -z "$blocked" ] || die "Cannot remove the directory at $blocked."
)

advise_package_removal() {
    kind=deb query_status=0
    native_release >/dev/null 2>&1 || query_status=$?
    case $query_status in
        # An unpacked package is present even if dpkg does not report it as installed.
        0|2) die 'Rex Ox is present as a system package. Run sudo apt remove rex-ox.' ;;
    esac
    kind=rpm
    if native_release >/dev/null 2>&1; then die 'Rex Ox is installed as a system package. Run sudo dnf remove rex-ox.'; fi
}

uninstall_tarball() {
    if [ -n "$owned" ]; then
        check_uninstall_tree "$store"
        # Some filesystems reject a rename even within one mount. Never copy and delete instead.
        if mv --no-copy --version >/dev/null 2>&1; then
            rename_with_mv=yes
        else
            need python3
            rename_with_mv=no
        fi
    elif ! pending_uninstall; then
        # Ordinary install stages do not turn package advice into a removal.
        advise_package_removal
    fi
    prune_stages
    if [ -z "$owned" ]; then
        say 'Nothing to remove at these roots.'
        return
    fi
    # Keep removal stages out of the install and rollback sweep, which does not check mounts.
    trash=$(mktemp -d "$data/.rex-ox-stage.uninstall.XXXXXXXX") || die "Could not stage the store for removal in $data."
    # Keep the store until every public link has been checked and removed or left in place.
    links remove_link
    user_dir "$store"
    # Move the entire store aside before deleting records so a rerun can prune it.
    if [ "$rename_with_mv" = yes ]; then
        mv --no-copy -T -- "$store" "$trash/store"
    else
        python3 -I -B -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$store" "$trash/store"
    fi || die "Could not move the tarball store at $store for removal."
    rm -rf --one-file-system -- "$trash" || die "Could not remove the tarball store at $trash. Rerun --uninstall."
    say "Removed the one-line tarball install at $store and its remaining install links."
    say 'Rex Ox settings and state were kept in XDG_CONFIG_HOME and XDG_STATE_HOME (by default ~/.config and ~/.local/state).'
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
    if [ -n "$adoption_stage" ]; then rm -rf -- "$adoption_stage"; fi
    if [ -n "$link_tmp" ]; then rm -f -- "$link_tmp"; fi
    if [ -n "$switch_dir" ]; then rm -rf -- "$switch_dir"; fi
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
}

need_native_tools() {
    need "$manager"
    if [ "$uid" != 0 ]; then need sudo; fi
}

prepare_tarball_roots() {
    for tool in flock head readlink; do need "$tool"; done
    if [ "$mode" != uninstall ]; then
        for tool in mkdir ln mv; do need "$tool"; done
        if [ "$mode" != rollback ]; then for tool in tar gzip install; do need "$tool"; done; fi
    fi
    [ -d "$HOME" ] || die 'HOME must be an existing directory.'
    case "$bin/" in "$store/"*) die 'Choose a bin path outside the tarball store.' ;; esac
    case "$data/" in "$legacy/"*) die 'Choose a data path outside the old tarball store.' ;; esac
    # Take the same home-directory lock as the strict installer.
    exec 9< "$HOME"
    flock -n 9 || die 'Another Rex Ox install is running for this home directory.'
    lock_tarball_roots
    check_roots
    [ "$mode" != uninstall ] || return 0
    if [ -n "$owned" ] && [ -z "$legacy_version" ]; then prune_switches; fi
    prune_stages
}

stage_dir() {
    release_name "release.${1##*.}" && [ -d "$1" ] && [ ! -L "$1" ]
}

pending_uninstall() (
    [ -n "$data_locked" ] || return 1
    for stage in "$data"/.rex-ox-stage.uninstall.????????; do
        if stage_dir "$stage"; then return 0; fi
    done
    return 1
)

prune_stages() {
    # The data-root lock excludes active stages from other runs.
    [ -n "$data_locked" ] || return 0
    # Match only the reserved names made by mktemp for installer stages.
    for stage in "$data"/.rex-ox-stage.???????? "$data"/.rex-ox-stage.uninstall.????????; do
        case ${stage##*/} in .rex-ox-stage.uninstall.*) [ "$mode" = uninstall ] || continue ;; esac
        stage_dir "$stage" || continue
        if [ "$mode" = uninstall ]; then
            user_dir "$stage"
            resolved_home=$(realpath -e -- "$HOME") || die 'Could not resolve HOME.'
            case "$bin/" in "$stage/"*) die "The bin root overlaps staging directory $stage." ;; esac
            case "$resolved_home/" in "$stage/"*) die "HOME overlaps staging directory $stage." ;; esac
            check_uninstall_tree "$stage"
            set -- "$@" "$stage"
        else
            rm -rf -- "$stage" || say "Could not remove the unused staging directory at $stage."
        fi
    done
    for stage do
        rm -rf --one-file-system -- "$stage" || die "Could not remove the unused staging directory at $stage."
    done
}

prune_switches() {
    for switch in "$store"/.switch.????????; do
        release_name "release.${switch##*.}" || continue
        [ -d "$switch" ] && [ ! -L "$switch" ] || continue
        rm -rf -- "$switch" || say "Could not remove the unused switch directory at $switch."
    done
}

read_native_version() {
    installed_version=''
    case $kind in deb) manager=apt; query=dpkg-query ;; rpm) manager=dnf; query=rpm ;; esac
    if [ "$mode" = update ]; then need "$query"; fi
    if info=$(native_release 2>/dev/null); then
        installed_version=${info%%-*}
        if [ "$mode" = update ] && ! valid_version "$installed_version"; then
            die "Could not read the installed Rex Ox version from $manager."
        fi
    else
        query_status=$?
        if [ "$mode" = update ]; then
            if [ "$query_status" = 2 ]; then
                die 'The Rex Ox package is not fully configured. Finish configuring it with apt or dpkg before updating.'
            fi
            die "No installed Rex Ox package found for $manager. Run without --update to install it."
        fi
    fi
}

select_arm_package() {
    if [ "$kind" = deb ] && [ "$legacy_arm_tar" = true ]; then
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
    tag='' kind='' mode=install prepared='' staged='' scratch='' switch_dir='' record=''
    bin_locked='' data_locked='' adoption_stage='' link_tmp=''
    legacy_name=.rex-ox-releases-v1 marker_name=.rex-ox-install-v1.json
    while [ "$#" -gt 0 ]; do
        case $1 in
            --help)
                printf '%s\n' 'Usage: sh install.sh [--update] [--version vX.Y.Z] [--tarball]' \
                    '       sh install.sh --rollback' \
                    '       sh install.sh --uninstall' \
                    'Install both Rex Ox clients from the latest GitHub release, or choose an exact tag.' \
                    'Use --tarball to install per user even on a system with a native package.' \
                    'Testers can pass --tarball --version vX.Y.Z-rc.N to try a release candidate in test roots.' \
                    'Use --update to upgrade an existing install. For tarballs, it keeps the previous release.' \
                    'Use --rollback offline with the same install roots. Roll back system packages with apt or dnf.' \
                    'Use --uninstall offline with the same install roots. It removes a one-line tarball install and keeps settings.' \
                    'Uninstall uses findmnt and jq. Moving the store requires mv with --no-copy or Python 3.' \
                    'REX_OX_BIN defaults to ~/.local/bin. XDG_DATA_HOME defaults to ~/.local/share.' \
                    'Relative install paths are resolved from the working directory.'
                return ;;
            --update|--rollback|--uninstall)
                [ "$mode" = install ] || die 'Choose only one of --update, --rollback or --uninstall.'
                mode=${1#--} ;;
            --version) [ "$#" -ge 2 ] && [ -n "$2" ] || die 'Pass an exact tag after --version.'; tag=$2; shift ;;
            --tarball) kind=tar ;;
            *) die "Unknown option: $1. Run with --help." ;;
        esac
        shift
    done
    case $mode in
        rollback)
            [ -z "$tag" ] || die '--rollback uses the saved release, not --version.'
            kind=tar ;;
        uninstall)
            [ -z "$tag$kind" ] || die '--uninstall cannot be combined with --version or --tarball.'
            kind=tar ;;
    esac
    # Only an explicit tag can select a candidate. It shares its package version
    # with the final release, so it never replaces a system package.
    rc=${tag##*-rc.}
    if [ "$rc" = "$tag" ]; then
        rc=''
    else
        case $rc in [1-9]|[1-9][0-9]|[1-9][0-9][0-9]) ;; *) die 'Choose an exact release candidate tag (vX.Y.Z-rc.N).' ;; esac
        [ "$kind" = tar ] || die "Pass --tarball to try a release candidate. In empty test roots: REX_OX_BIN=DIR/bin XDG_DATA_HOME=DIR/share sh install.sh --tarball --version $tag"
    fi
    for tool in uname awk grep id sha256sum realpath stat mktemp rm; do need "$tool"; done
    [ "$(uname -s)" = Linux ] || die 'This installer supports Linux only.'
    arch=$(uname -m)
    case $arch in x86_64|aarch64) ;; *) die 'This installer supports x86-64 and AArch64 only.' ;; esac
    uid=$(id -u)
    [ -n "${HOME:-}" ] || die 'Set HOME to your home directory.'
    physical_home=''
    if [ -z "${REX_OX_BIN:-}" ] || [ -z "${XDG_DATA_HOME:-}" ]; then
        # Fedora Atomic can put the real home under /var/home.
        physical_home=$(realpath -e -- "$HOME" 2>/dev/null) || physical_home=''
    fi
    path_help='Choose fresh roots with no control characters.'
    bin=$(release_path "${REX_OX_BIN:-${physical_home:-$HOME}/.local/bin}") || die "Invalid bin path. $path_help"
    data=$(release_path "${XDG_DATA_HOME:-${physical_home:-$HOME}/.local/share}") || die "Invalid data path. $path_help"
    store=$data/.rex-ox-installer-v1
    legacy=$bin/$legacy_name
    # A receipt in the data root alone can belong to a source install.
    if [ -z "$kind" ] && { legacy_records || exists "$store/current"; }; then
        kind=tar
    fi
    if [ -z "$kind" ]; then
        os=$(awk -F= '$1 == "ID" { gsub(/[\047\042]/, "", $2); print $2; exit }' /etc/os-release 2>/dev/null || :)
        kind=tar
        if [ "$os" = fedora ] && [ -e "$ostree_marker" ]; then
            say 'Fedora Atomic detected. Using a per-user tarball.'
        else
            case $os in ubuntu|debian) kind=deb ;; fedora) kind=rpm ;; esac
        fi
    fi
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    if [ "$mode" = uninstall ]; then
        prepare_tarball_roots
        uninstall_tarball
        return
    fi
    if [ "$mode" = rollback ]; then
        prepare_tarball_roots
        rollback_tarball
        warn_tarball_path
        return
    fi

    for tool in getconf curl jq; do need "$tool"; done
    if command -v cosign >/dev/null; then need cat; fi
    libc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || die 'Rex Ox needs glibc. Musl is not supported.'
    case $libc in 'glibc '*) glibc=${libc#* } ;; *) die 'Rex Ox needs glibc. Musl is not supported.' ;; esac
    installed_version=''
    if [ "$kind" = tar ]; then
        prepare_tarball_roots
        if [ -n "$legacy_version" ]; then
            for tool in find sort cmp chmod rmdir; do need "$tool"; done
            installed_version=$legacy_version
            if [ -n "$old" ]; then
                output=$(versions "$store/$old/bin") || legacy_refuse
                version=$(reported_version "$output")
                if [ "$version" != "$legacy_version" ]; then require_newer "$legacy_version"; fi
                finish_adoption "$output"
                warn_tarball_path
                return
            fi
        elif installed_tarball_ok "$old" 2>/dev/null && installed=$(versions "$store/$old/bin" 2>/dev/null); then
            installed_version=$(reported_version "$installed")
            # People rerun the one-line install command over existing installs. Keep the
            # selected release for rollback and refuse an older one, as --update does.
            mode=update
        elif [ "$mode" = update ]; then
            die 'No intact one-line tarball install at these roots. Use the same roots or run without --update.'
        fi
    else
        read_native_version
        if [ "$arch" != aarch64 ] || [ "$mode" = update ]; then need_native_tools; fi
    fi

    [ -n "$tag" ] || tag=$(latest_tag) || die 'Could not find the latest published release on GitHub.'
    case $tag in v1.0.0) die 'v1.0.0 is source only and has no Linux packages.' ;; esac
    version=${tag#v}
    [ -z "$rc" ] || version=${version%-rc."$rc"}
    if [ "$tag" != "v$version${rc:+-rc.$rc}" ] || ! valid_version "$version"; then die 'Choose an exact tag (vX.Y.Z).'; fi
    if [ -n "$rc" ]; then
        [ -z "${legacy_version:-}" ] || die 'Update this exact-tag install to a stable release before trying a release candidate.'
        [ "$installed_version" != "$version" ] ||
            die "Rex Ox $version is already installed at these roots. Roll back or remove it before installing $tag."
    fi
    legacy_arm_tar=false
    if [ "$arch" = aarch64 ]; then
        case $version in 0.*|1.0.*|1.1.0) legacy_arm_tar=true ;; esac
    fi
    if [ "$kind" = tar ] && [ -z "$legacy_version" ] && [ "$installed_version" = "$version" ]; then
        links make_link
        prune_releases "$old" "$(previous_release || :)"
        say "Rex Ox $version is already up to date."
        printf '%s\n' "$installed"
        warn_tarball_path
        return
    elif [ "$kind" != tar ] && [ "$installed_version" = "$version" ] &&
            installed=$(versions "$native_bin" "$version" 2>/dev/null); then
        say "Rex Ox $version is already up to date."
        printf '%s\n' "$installed"
        warn_native_shadowing
        return
    fi
    if [ -n "${legacy_version:-}" ]; then
        if [ "$installed_version" != "$version" ]; then require_newer "$installed_version"; fi
    elif [ "$mode" = update ]; then
        require_newer "$installed_version"
    fi

    start_downloads
    select_package
    if [ "$arch" = aarch64 ] && [ "$kind" != tar ]; then
        # Older ARM releases need neither a native package manager nor sudo.
        select_arm_package
        if [ "$kind" = tar ]; then prepare_tarball_roots; else need_native_tools; fi
    fi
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

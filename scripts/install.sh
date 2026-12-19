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
        if [ -n "$background" ]; then
            # A Settings process can revoke permission between assets or redirects.
            printf 'request-v1\n' >&4 && [ "$(head -c 1 <&4)" = y ] || die 'Background download cancelled.'
        fi
        reply=$(request "$2" "$scratch/$1" "$asset_url") || {
            # curl exits 23 when it cannot write the file, usually because the disk is full.
            [ "$?" != 23 ] || die "Could not save $1 in $temp_base. Check that it has free space."
            break
        }
        case $reply in
            '200 ')
                [ -s "$scratch/$1" ] || break
                [ "$(stat -c %s -- "$scratch/$1")" -le "$2" ] || die "$1 exceeds its size limit."
                return 0 ;;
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

verify_public_manifest() {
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
    verify_manifest
}

verify_manifest() {
    record=$(jq -ers --arg version "$version" --arg arch "$manifest_arch" \
        --arg kind "$kind" --arg name "$package" --arg tarball "$stem.tar.gz" \
        --argjson legacy_arm_tar "$legacy_arm_tar" '
        def glibc: test("\\A(0|[1-9][0-9]{0,8})(\\.(0|[1-9][0-9]{0,8})){1,2}\\z");
        select(length == 1) | .[0]
        | select(.schema == 1 and .product == "rex-ox" and .version == $version and .arch == $arch)
        | (if $kind == "deb" then [.asset] else .assets end)
        | select(type == "array")
        | if $arch == "aarch64" then
            if map(.kind) == ["tar", "rpm"] then .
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
}

verify_download() {
    checksum=$(awk -v name="$package" 'NF == 2 && ($2 == name || $2 == "*" name) { print $1 }' "$scratch/$sums")
    [ "$checksum" = "$expected" ] || die "The release checksum does not match the manifest for $package."
}

verify_package() {
    actual=$(sha256sum < "$scratch/$package")
    [ "${actual%% *}" = "$expected" ] || die "SHA-256 check failed for $package. Nothing was installed."
}

download_package() {
    download "$sums" 65536
    verify_download
    say "Downloading $package from $tag."
    download "$package" 269484032
    verify_package
}

valid_version() {
    case $1 in *[!0-9.]*) return 1 ;; esac
    printf '%s\n' "$1" | grep -Exq '(0|[1-9][0-9]{0,9})(\.(0|[1-9][0-9]{0,9})){2}'
}

versions() (
    expected=${2:-}
    for client in $clients; do
        # --version needs no Rex server. Check the selected file, not a copy on PATH.
        # Version probes must never inherit the supervisor's commit channel.
        if ! output=$("$1/$client" --version </dev/null 3<&- 4>&-); then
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
    first_line=${first_line#rex-tui }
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

# A terminal-only release records rex-tui and no rex-gui.
terminal_release() {
    [ -f "$store/$1/.payload.sha256" ] && [ ! -L "$store/$1/.payload.sha256" ] &&
        awk '$2 == "bin/rex-gui" { gui = 1 } $2 == "bin/rex-tui" { tui = 1 } END { exit !(tui && !gui) }' \
            "$store/$1/.payload.sha256"
}

desktop_path() {
    case $1 in bin/rex-gui|share/applications/*|share/icons/*) return 0 ;; esac
    return 1
}

desktop_links() {
    "$1" "$data/applications/$app.desktop" "share/applications/$app.desktop"
    for size in 16 24 32 48 64 128 256 512; do
        icon=icons/hicolor/${size}x$size/apps/$app.png
        "$1" "$data/$icon" "share/$icon"
    done
}

links() {
    if [ "$profile" = full ]; then "$1" "$bin/rex-gui" bin/rex-gui; fi
    "$1" "$bin/rex-tui" bin/rex-tui
    if [ "$profile" = full ]; then desktop_links "$1"; fi
    for legal in doc/rex-ox/THIRD-PARTY-NOTICES.txt licenses/rex-ox/LICENSE; do
        "$1" "$data/$legal" "share/$legal"
    done
}

# Uninstall also clears desktop links into this store left by a full install.
public_links() {
    if [ "$profile" = terminal ]; then
        "$1" "$bin/rex-gui" bin/rex-gui
        desktop_links "$1"
    fi
    links "$1"
}

refuse_desktop_link() {
    if literal_link "$1" "$store/current/$2"; then die "$both_clients"; fi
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
    case $1 in
        /) return 0 ;;
        /*) ;;
        *) die "Expected an absolute directory path: $1" ;;
    esac
    # Build the path list before checking it from the root down. Recursing
    # into a subshell for every component is expensive for deep icon paths.
    while [ -n "${1%/*}" ]; do
        set -- "${1%/*}" "$@"
    done
    for dir do
        exists "$dir" || continue
        [ -d "$dir" ] && [ ! -L "$dir" ] || die "Expected a directory without symlinks at $dir."
        if [ "$mode" = uninstall ] && ! [ -x "$dir" ]; then die "Cannot search the directory at $dir."; fi
        access=$(stat -c '%u %a' -- "$dir") || die "Could not check directory permissions at $dir."
        owner=${access% *} permissions=0${access#* }
        [ "$owner" = "$uid" ] || [ "$owner" = 0 ] || die "Directory belongs to another user: $dir"
        if [ "$((permissions & 022))" -ne 0 ] && [ "$((permissions & 01000))" -eq 0 ]; then
            die "Directory is writable by other users: $dir"
        fi
    done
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
    # user_dir already checks the full path. Intermediate directories
    # may be root-owned, so only apply the stricter rule to the destination.
    if [ "${2:-}" = user ]; then user_dir "$1"; else safe_dir "$1"; fi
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
    create_dir "$dest_dir" user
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
        if [ "${1:-}" = create ]; then
            create_dir "$root" user
        elif exists "$root"; then
            user_dir "$root"
        fi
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
        else
            # The home or bin lock already covers this data directory.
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
    profile=full
    if [ -n "$old" ] && terminal_release "$old"; then
        profile=terminal
    elif [ -n "$terminal_only" ]; then
        if [ -n "$old" ] || legacy_records || exists "$data/$marker_name"; then die "$both_clients"; fi
        profile=terminal
    fi
    clients='rex-gui rex-tui'
    [ "$profile" = full ] || clients=rex-tui
    if [ "$profile" = terminal ] && [ -n "$base" ]; then
        die 'Supervised operations require a one-line install with both clients.'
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
            public_links check_uninstall_link
        fi
        return
    fi
    if legacy_records || exists "$data/$marker_name"; then
        [ -z "$base" ] || die 'Supervised operations require a completed one-line install.'
        [ "$mode" != rollback ] || die 'Finish adopting this exact-tag install with --update. Adoption does not save a previous version.'
        check_legacy
    fi
    if [ "$profile" = terminal ] && [ -n "$owned" ]; then
        refuse_desktop_link "$bin/rex-gui" bin/rex-gui
        desktop_links refuse_desktop_link
    fi
    links check_link
    if [ -n "$base" ]; then
        [ "$old" = "$base" ] || die 'The selected tarball changed. Nothing was switched.'
        printf '%s\n' "$bin" | cmp -s -- "$store/bin-root" - || die 'The bin root record changed.'
        links check_selected_link
        if [ "$mode" = rollback ]; then
            literal_link "$store/$old/.previous" "$saved" || die 'The saved tarball changed. Nothing was switched.'
            if [ -n "$expected_id" ]; then
                [ "$(base_identity)" = "$expected_id" ] && [ "$(base=$saved base_identity)" = "$saved_id" ] ||
                    die 'The rollback pair changed. Nothing was switched.'
            fi
        fi
    fi
}

legacy_records() {
    exists "$legacy" || exists "$data/$legacy_name" || exists "$bin/$marker_name"
}

inspect_tarball() {
    # GNU tar lists escaped names. Only regular files and directories below the
    # versioned root may be unpacked. Reject links, special files and dot paths.
    (
        # The expanded byte limit alone does not bound a listing of empty files.
        if [ -n "$base" ]; then ulimit -f 2048 || exit 1; fi
        tar -tzvf "$scratch/$package" --quoting-style=escape
    ) > "$scratch/members" || die 'Could not read the tarball.'
    awk -v root="$stem" '
        ($1 != "drwxr-xr-x" && $1 != "-rwxr-xr-x" && $1 != "-rw-r--r--") ||
        index($6, root "/") != 1 || index($6, "//") || NF != 6 || seen[$6]++ ||
        $6 ~ /^[^/]+\/((\.payload\.sha256|\.previous|\.rollback-unconfirmed)(\/|$)|\.adopted-from-)/ ||
        $6 !~ /^[A-Za-z0-9._\/-]+$/ || $6 ~ /(^|\/)\.\.?($|\/)/ ||
        (total += $3) > 268435456 { exit 1 }
        END { if (NR == 0) exit 1 }
        ' "$scratch/members" || die 'The tarball has unexpected archive entries.'
}

stage_tarball() {
    tar -xzf "$scratch/$package" --strip-components=1 --no-same-owner --no-same-permissions \
        -C "$prepared" || die "Could not unpack the tarball into $data. Check that it has free space."
    if [ "$profile" = terminal ]; then
        rm -rf -- "$prepared/bin/rex-gui" "$prepared/share/applications" "$prepared/share/icons"
        for file in "$prepared/bin/rex-tui" "$prepared/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt" \
            "$prepared/share/licenses/rex-ox/LICENSE"; do
            [ -s "$file" ] && [ -f "$file" ] || die 'The tarball is missing a required file.'
        done
        return
    fi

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
        if [ "$profile" = terminal ] && desktop_path "$name"; then continue; fi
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
    if [ "$#" -eq 2 ]; then
        inventory=$(sha256sum < .payload.sha256) || return 1
        [ "$inventory" = "$2" ] || return 1
    fi
    links require_payload_record
    # Do not follow replaced files before checking the recorded hashes or running clients.
    while IFS=' ' read -r _ name; do
        [ -f "$name" ] && [ "$(realpath -e -- "$name")" = "$PWD/$name" ] || return 1
    done < .payload.sha256
    sha256sum --check --strict --status .payload.sha256
)

switch_tarball() {
    # The selector and the release's rollback record become active together.
    if [ -z "$base" ]; then links make_link; fi
    switch_dir=$(mktemp -d "$store/.switch.XXXXXXXX")
    ln -sT -- "$1" "$switch_dir/next"
    if [ -n "$base" ]; then
        literal_link "$store/current" "$base" || die 'The selected tarball changed. Nothing was switched.'
    fi
    if ! mv -Tf -- "$switch_dir/next" "$store/current"; then
        # A failed command alone doesn't tell us whether the rename happened.
        if [ "$mode" = rollback ] && literal_link "$store/current" "$old" && literal_link "$switch_dir/next" "$previous"; then
            restore_rollback_inputs
        fi
        exit 1
    fi
    if [ "$mode" = apply ]; then sync -- "$store"; fi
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

fresh_identity() (
    ids=$(stat -c '%d:%i' -- "$bin" "$data" "$1" "$1/bin-root") || exit 1
    digest=$(printf '%s\n' "$bin" "$data" "$ids" | sha256sum) || exit 1
    printf '%s\n' "${digest%% *}"
)

# A missing marker means checks only. Never let a preference write turn a
# successful installation into a failure or replace an unrelated file.
mark_fresh_install() (
    dir=$data/.rex-ox-update-v1
    if exists "$dir"; then
        # Desktop restart locks outlive uninstall. Keep their inodes and
        # treat any other record, including a prior default, as existing state.
        [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] || exit 0
        exec 6< "$dir"
        flock -n 6 || exit 0
        extra=$(find -P "$dir" -mindepth 1 -maxdepth 1 ! -name entry.lock ! -name presence.lock -printf x -quit) || exit 1
        [ -z "$extra" ] || exit 0
        has_lock=''
        for lock in "$dir/entry.lock" "$dir/presence.lock"; do
            exists "$lock" || continue
            private_record "$lock" 600 && [ ! -s "$lock" ] || exit 0
            has_lock=yes
        done
        [ -n "$has_lock" ] || exit 0
    else
        mkdir -m700 -- "$dir" || exit 1
    fi
    identity=$(fresh_identity "$store") || exit 1
    umask 077
    set -C
    printf '{"schema":1,"identity":"%s"}\n' "$identity" > "$dir/fresh.json"
)

# Unlike a live switch, offline rollback can span boots and device renumbering.
# Bind the reported version to the release name and its payload inventory.
verified_release() (
    inventory=$store/$1/.payload.sha256
    [ -f "$inventory" ] && [ ! -L "$inventory" ] || exit 1
    payload=$(sha256sum < "$inventory") || exit 1
    printf '{"name":"%s","version":"%s","identity":"%s"}' "$1" "$2" "${payload%% *}"
)

remember_rollback_source() (
    dir=$data/.rex-ox-update-v1
    if ! exists "$dir"; then mkdir -m700 -- "$dir" || exit 1; fi
    [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] || exit 1
    umask 077
    set -C
    if exists "$dir/source-$selected.json"; then exit 1; fi
    # Retrying a failed selector rename restores only the movable source.
    # Never recreate the independent receipt from the version being checked.
    verified=$dir/verified-$selected.json
    if [ "$mode" != rollback ]; then
        if exists "$verified"; then exit 1; fi
        verified_release "$selected" "$(reported_version "$output")" > "$verified" || exit 1
    fi
    printf '"%s"' "$version" > "$dir/source-$selected.json" || exit 1
    if [ "$mode" = apply ]; then sync -- "$verified" "$dir/source-$selected.json" "$dir"; fi
)

rollback_source() (
    private_record "$1" 600 || exit 1
    value=$(head -n 1 -- "$1") || exit 1
    number=${value#\"}
    number=${number%\"}
    valid_version "$number" && [ "$value" = "\"$number\"" ] || exit 1
    [ "$(stat -c %s -- "$1")" = "${#value}" ] || exit 1
    printf '%s\n' "$number"
)

verify_receipt() (
    verified=$dir/verified-$1.json
    private_record "$verified" 600 || exit 1
    expected=$(verified_release "$1" "$2") || exit 1
    [ "$(stat -c %s -- "$verified")" = "${#expected}" ] && [ "$(head -n 1 -- "$verified")" = "$expected" ] || exit 1
)

suppress_outgoing() (
    dir=$data/.rex-ox-update-v1
    [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] || exit 1
    source=$dir/source-$old.json
    number=$(rollback_source "$source") || exit 1
    verify_receipt "$old" "$number" || exit 1
    # Publish before consuming the selector. While it is still selected the
    # same version cannot be a newer update, even if the switch is interrupted.
    marker=$dir/rolled-back-$number.json
    # A retry can find the first attempt's marker. Different versions of mv
    # disagree on the status of a skipped -n move, so verify the result instead.
    mv -Tn -- "$source" "$marker" 2>/dev/null || :
    [ "$(rollback_source "$marker")" = "$number" ] || exit 1
    printf '%s\n' "$number"
)

# A retry needs both inputs. Keep the version veto: it may predate this
# attempt, and the still-selected version cannot be a newer update.
restore_rollback_inputs() {
    if [ -n "$hold" ]; then rm -f -- "$hold" || say 'Could not lift the desktop update hold.'; fi
    if [ -n "$consumed" ]; then
        ln -sT -- "$consumed" "$store/$previous/.previous" || say 'Could not restore the previous release link.'
    fi
    if [ -n "$outgoing" ] && ! exists "$data/.rex-ox-update-v1/source-$old.json"; then
        selected=$old version=$outgoing remember_rollback_source || say 'Could not restore the rollback version record.'
    fi
}

# A version can be rolled back more than once. Only this exact return to
# the saved release explains why its own previous link disappeared.
confirm_rollback() (
    dir=$data/.rex-ox-update-v1
    [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] || exit 1
    literal_link "$store/current" "$previous" || exit 1
    restored_id=$(base=$previous base_identity) || exit 1
    file=$dir/rollback-$old.json
    if exists "$file"; then exit 1; fi
    umask 077
    set -C
    printf '{"base":"%s","identity":"%s","previous":"%s","version":"%s"}\n' \
        "$previous" "$restored_id" "$consumed" "$outgoing" > "$file"
)

kept_terminal() {
    if [ "$profile" = terminal ] && [ -z "$terminal_only" ]; then
        say 'Kept the terminal-only install. To add the desktop app, run --uninstall, then install again.'
    fi
}

install_tarball() {
    expected_selection=$owned/$old/$legacy_version/$legacy_view/$legacy_object
    if [ "$mode" != apply ]; then lock_tarball_roots create; fi
    # Stage on the data filesystem so publication is a rename and TMPDIR may be noexec.
    inspect_tarball
    if [ "$mode" = apply ]; then check_space extract; fi
    prepare_stage=$(mktemp -d "$data/.rex-ox-stage.XXXXXXXX")
    prepared=$prepare_stage/payload
    mkdir -m700 -- "$prepared"
    write_stage_record "$prepare_stage" "$prepared" archive_inventory ''
    stage_tarball
    record_payload
    if [ "$mode" = apply ]; then
        # A restored payload could bring its own matching inventory with it.
        staged_inventory=$(sha256sum < "$prepared/.payload.sha256")
    fi
    say "Checking Rex Ox $version before switching the tarball install."
    output=$(versions "$prepared/bin" "$version")
    check_roots
    [ "$expected_selection" = "$owned/$old/$legacy_version/$legacy_view/$legacy_object" ] ||
        die 'The install changed during download. Nothing was switched.'
    destination=$store previous=''
    if [ -n "$legacy_version" ]; then
        adoption_stage=$(mktemp -d "$data/.rex-ox-stage.XXXXXXXX")
        destination=$adoption_stage/store
        mkdir -m700 -- "$destination"
        selected=release.${adoption_stage##*.}
        write_stage_record "$adoption_stage" "$destination" adoption_inventory "$selected"
        # Bind an interrupted handoff to this old view without a separate journal.
        install -m600 -- /dev/null "$prepared/.adopted-from-$legacy_view"
    elif [ "$mode" = update ] || [ "$mode" = apply ]; then
        previous=$old
        ln -sT -- "$previous" "$prepared/.previous"
    fi
    if [ -z "$owned" ]; then
        if [ -z "$adoption_stage" ]; then mkdir -m700 -- "$destination"; fi
        (umask 077; printf '%s\n' "$bin" > "$destination/bin-root")
    fi
    if [ -n "$adoption_stage" ]; then
        staged=$destination/$selected
    else
        staged=$(mktemp -d "$destination/release.XXXXXXXX")
    fi
    mv -Tf -- "$prepared" "$staged"
    discard_stage "$prepare_stage"
    prepared='' prepare_stage=''
    selected=${staged##*/}
    if [ -n "$adoption_stage" ]; then
        old=$selected
        ln -sT -- "$old" "$destination/current"
        mv -Tn -- "$destination" "$store" || die "Could not publish the store at $store. Nothing was switched."
        if exists "$destination"; then die "A store appeared at $store. Nothing was switched."; fi
        discard_stage "$adoption_stage"
        adoption_stage='' staged=''
        finish_adoption "$output"
        return
    fi
    if [ "$mode" = apply ]; then
        authorize_switch
        check_roots
        check_base
        user_dir "$staged"
        if ! literal_link "$staged/.previous" "$base" || ! installed_tarball_ok "$selected" "$staged_inventory"; then
            die 'The staged tarball changed. Nothing was switched.'
        fi
        # Content hashes cover neither launch permission nor rollback permission.
        for client in rex-gui rex-tui; do
            if [ ! -x "$staged/bin/$client" ] || [ ! -x "$store/$base/bin/$client" ]; then
                die "$client is no longer executable. Nothing was switched."
            fi
        done
    fi
    if [ -n "$previous" ]; then
        if ! remember_rollback_source; then
            [ "$mode" != apply ] || die 'Could not record the version for offline rollback. Nothing was switched.'
            say 'Could not record the version for offline rollback.'
        fi
    fi
    switch_tarball "$selected"
    staged=''
    prune_releases "$selected" "$previous"
    if [ -z "$owned$legacy_version$rc" ] && [ "$profile" = full ]; then
        mark_fresh_install || say 'Could not save the background download default.'
    fi
    if [ "$profile" = terminal ]; then
        say "Installed the Rex Ox terminal client $version in $bin."
    else
        say "Installed Rex Ox $version in $bin."
    fi
    kept_terminal
    printf '%s\n' "$output"
}

rollback_tarball() {
    [ -n "$old" ] || die 'No one-line tarball install at these roots. Use your package manager to roll back a system package.'
    previous=$(previous_release) && [ -d "$store/$previous" ] && [ ! -L "$store/$previous" ] ||
        die 'No previous tarball is available. Only an update saves the previous release.'
    user_dir "$store/$previous"
    previous_profile=full
    if terminal_release "$previous"; then previous_profile=terminal; fi
    [ "$previous_profile" = "$profile" ] || die 'The previous tarball has different clients. Nothing was switched.'
    installed_tarball_ok "$previous" || die 'The previous tarball has missing or changed files. Nothing was switched.'
    output=$(versions "$store/$previous/bin") || die 'Could not run the previous tarball. Nothing was switched.'
    if [ -n "$base" ]; then check_roots; fi
    # The older release may already be pruned. Read the link itself, not its destination.
    consumed=$(old=$previous previous_release) || consumed=''
    if ! literal_link "$store/$previous/.previous" "$consumed" || [ "$consumed" = "$old" ]; then consumed=''; fi
    rm -f -- "$store/$previous/.previous" || die 'Could not clear the saved rollback record. Nothing was switched.'
    hold=''
    outgoing=$(suppress_outgoing) || {
        outgoing=''
        # The desktop knows the verified pair for its own rollback. A terminal
        # rollback can have no journal at all, or a read-only one. Keep the
        # hold with the release it protects, even if the rename result is lost.
        if [ -z "$expected_id" ] && ! exists "$store/$previous/.rollback-unconfirmed"; then
            hold=$store/$previous/.rollback-unconfirmed
            if ! (umask 077; set -C; : > "$hold"); then
                hold=''
                restore_rollback_inputs
                die 'Could not pause desktop updates for the previous release. Nothing was switched.'
            fi
        fi
        say 'Could not save the version you are leaving. Older versions of Rex Ox may install it automatically again.'
    }
    switch_tarball "$previous"
    if [ -n "$consumed" ] && [ -n "$outgoing" ]; then
        confirm_rollback || say 'Could not record the rollback for desktop update recovery.'
    fi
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
    public_links match_public_profile_link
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

absolute_state_path() {
    case ${XDG_STATE_HOME:-} in ''|/*) return 0 ;; *) return 1 ;; esac
}

check_state_path() {
    absolute_state_path || die 'XDG_STATE_HOME must be an absolute path. Set it to the state directory the clients used.'
}

check_uninstall_tree() (
    removal_root=$1
    check_state_path
    for tool in find findmnt jq; do need "$tool"; done
    # Match Rust's str::trim (Unicode White_Space), even in the installer's C locale.
    state_root=$(jq -jnr --arg state "${XDG_STATE_HOME:-}" --arg home "$HOME" '
        def trim: "[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]" as $ws
            | gsub("\\A" + $ws + "+|" + $ws + "+\\z"; "");
        ($state | trim) as $s | if $s != "" then $s else ($home | trim) + "/.local/state" end
    ' && printf .) || die 'Could not resolve the client state root.'
    for profile_root in "${XDG_CONFIG_HOME:-$HOME/.config}" "${XDG_STATE_HOME:-$HOME/.local/state}" \
        "${state_root%.}" "$HOME/.config" "$HOME/.local/state"; do
        check_profile_path "$profile_root"
        check_profile_search "$resolved"
        for profile_dir in "$profile_root/rex-gui" "$profile_root/rex-tui" "$profile_root/rex"; do
            # Check the original path too: realpath can collapse an inaccessible component before '..'.
            check_profile_search "$profile_dir"
            check_profile_path "$profile_dir"
            check_profile_search "$resolved"
            if [ -d "$profile_dir" ]; then check_profile_links "$profile_dir"; fi
        done
    done
    no_store_mounts "$removal_root" || die "Could not rule out mounts in $removal_root."
    # Refuse permissions that would leave an incomplete tree after recursive deletion.
    [ -w "$data" ] && [ -x "$data" ] || die "Cannot remove the store from $data."
    blocked=$(find -P "$removal_root" -xdev -type d \( ! -readable -o ! -writable -o ! -executable \) -print -quit) ||
        die "Could not check permissions in $removal_root."
    [ -z "$blocked" ] || die "Cannot remove the directory at $blocked."
)

package_removal_advice() {
    kind=deb query_status=0
    native_release >/dev/null 2>&1 || query_status=$?
    case $query_status in
        # An unpacked package is present even if dpkg does not report it as installed.
        0|2) printf '%s\n' 'Rex Ox is present as a system package. Run sudo apt remove rex-ox.'; return 0 ;;
    esac
    kind=rpm
    native_release >/dev/null 2>&1 || return 1
    printf '%s\n' 'Rex Ox is installed as a system package. Run sudo dnf remove rex-ox.'
}

# The GUI keeps its journal outside the store. Never remove a replacement
# directory or unrelated files, even when the store itself is ours.
retire_update_record() (
    dir=$data/.rex-ox-update-v1
    [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] || exit 0
    exec 6< "$dir"
    flock -n 6 || exit 0
    file=$dir/fresh.json
    if hex_id "$1" 64 && private_record "$file" 600 && jq -es --arg identity "$1" '
        . == [{schema:1, identity:$identity}]' "$file" >/dev/null 2>&1; then
        rm -- "$file"
    fi
    for file in "$dir"/rolled-back-*.json "$dir"/skipped-*.json; do
        case ${file##*/} in
            rolled-back-*) number=${file##*/rolled-back-} ;;
            skipped-*) number=${file##*/skipped-} ;;
        esac
        number=${number%.json}
        valid_version "$number" && private_record "$file" 600 &&
            printf '"%s"' "$number" | cmp -s -- - "$file" || continue
        rm -- "$file"
    done
    for file in "$dir"/source-release.*.json; do
        name=${file##*/source-}
        release_name "${name%.json}" && number=$(rollback_source "$file") &&
            printf '"%s"' "$number" | cmp -s -- - "$file" || continue
        rm -- "$file"
    done
    for file in "$dir"/verified-release.*.json; do
        name=${file##*/verified-}
        name=${name%.json}
        release_name "$name" && private_record "$file" 600 || continue
        number=$(jq -ers --arg name "$name" '
            select(length == 1) | .[0] | select(keys == ["identity", "name", "version"] and .name == $name and
                (.identity | test("\\A[a-f0-9]{64}\\z"))) |
            .version | select(test("\\A[0-9.]+\\z"))' "$file" 2>/dev/null) && valid_version "$number" || continue
        rm -- "$file"
    done
    for file in "$dir"/rollback-release.*.json; do
        name=${file##*/rollback-}
        release_name "${name%.json}" && private_record "$file" 600 || continue
        number=$(jq -ers --arg target "${name%.json}" '
            def release: test("\\Arelease[.][a-zA-Z0-9]{8}\\z");
            select(length == 1) | .[0] | select(keys == ["base", "identity", "previous", "version"] and
                (.base | release) and (.previous | release) and ([$target, .base, .previous] | unique | length == 3) and
                (.identity | test("\\A[a-f0-9]{64}\\z"))) |
            .version | select(test("\\A[0-9.]+\\z"))' "$file" 2>/dev/null) && valid_version "$number" || continue
        rm -- "$file"
    done
    file=$dir/failed-launch.json
    if private_record "$file" 600 && jq -es '
        def release: keys == ["identity", "name", "version"] and
            (.name | test("\\Arelease[.][a-zA-Z0-9]{8}\\z")) and
            (.identity | test("\\A[a-f0-9]{64}\\z")) and
            (.version | test("\\A[0-9]+[.][0-9]+[.][0-9]+\\z"));
        length == 1 and (.[0] | keys == ["current", "previous"] and
            (.current | release) and (.previous | release) and .current.name != .previous.name)' "$file" >/dev/null 2>&1; then
        rm -- "$file"
    fi
    file=$dir/transaction.json
    if private_record "$file" 600 && jq -es '
        def release: test("\\Arelease[.][a-zA-Z0-9]{8}\\z");
        def digest: test("\\A[a-f0-9]{64}\\z");
        length == 1 and (.[0] | .schema == 1 and
            keys == ["base", "identity", "phase", "previous", "receipt", "schema", "target", "version"] and
            (.base | release) and (.target | release) and .target != .base and
            (.previous == null or (.previous | release)) and (.identity | digest) and (.receipt | digest) and
            (.version | test("\\A[0-9]+[.][0-9]+[.][0-9]+\\z")) and
            (.phase | IN("Proposed", "Unchanged", "Installed", "RolledBack")))' "$file" >/dev/null 2>&1; then
        rm -- "$file"
    fi
    rmdir -- "$dir" 2>/dev/null || :
)

uninstall_tarball() {
    # Package advice is read-only, even when empty wrappers could otherwise be removed.
    if [ -z "$owned" ] && ! pending_uninstall && advice=$(package_removal_advice); then
        report_unrecognized_stages
        die "$advice"
    fi
    report_unrecognized_stages prune-empty
    if [ -n "$owned" ]; then
        check_uninstall_tree "$store"
        for tool in cmp rmdir; do need "$tool"; done
        check_inventory "$store" paths store_inventory || die 'The store has unrecognized entries. Nothing was removed.'
        check_store_hashes
        # Some filesystems reject a rename even within one mount. Never copy and delete instead.
        if mv --no-copy --version >/dev/null 2>&1; then
            rename_with_mv=yes
        else
            need python3
            rename_with_mv=no
        fi
    fi
    prune_stages
    if [ -z "$owned" ]; then
        say 'Nothing to remove at these roots.'
        return
    fi
    unrecorded_trash=$(mktemp -d "$data/.rex-ox-stage.uninstall.XXXXXXXX") || die "Could not stage the store for removal in $data."
    trash=$unrecorded_trash
    # Record the store before renaming it. Recheck ownership before acting on the snapshot.
    write_stage_record "$trash" "$store" check_inventory "$store" record store_inventory
    check_inventory "$store" paths store_inventory || die 'The store has unrecognized entries. Nothing was removed.'
    check_store_hashes
    unrecorded_trash=''
    removed_identity=$(fresh_identity "$store" 2>/dev/null) || removed_identity=''
    # Keep the store until every public link has been checked and removed or left in place.
    public_links remove_link
    user_dir "$store"
    # Move the entire store aside before deleting records so a rerun can prune it.
    if [ "$rename_with_mv" = yes ]; then
        mv --no-copy -T -- "$store" "$trash/store"
    else
        python3 -I -B -c 'import os, sys; os.rename(sys.argv[1], sys.argv[2])' "$store" "$trash/store"
    fi || die "Could not move the tarball store at $store for removal."
    tree=$(recorded_stage_tree "$trash") || die "The staging directory changed at $trash."
    check_stage "$trash" "$tree" moved
    rm -rf --one-file-system -- "$trash/store" || die "Could not remove the tarball store at $trash/store. Rerun --uninstall."
    retire_update_record "$removed_identity" || :
    discard_stage "$trash"
    say "Removed the one-line tarball install at $store and its remaining install links."
    say 'Rex Ox settings and state were kept in XDG_CONFIG_HOME and XDG_STATE_HOME (by default ~/.config and ~/.local/state).'
}

warn_tarball_path() {
    for client in $clients; do
        resolved=$(command -v "$client") || resolved=''
        if [ -z "$resolved" ] || ! [ "$resolved" -ef "$bin/$client" ]; then
            say "Put $bin first on PATH to run the installed clients by name."
            return
        fi
    done
}

cleanup() {
    if [ -n "$scratch" ]; then rm -rf -- "$scratch"; fi
    if [ -n "$prepare_stage" ]; then rm -rf -- "$prepare_stage"; fi
    if [ -n "$adoption_stage" ]; then rm -rf -- "$adoption_stage"; fi
    if [ -n "$unrecorded_trash" ]; then discard_stage "$unrecorded_trash"; fi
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
    for tool in flock head readlink tail; do need "$tool"; done
    if [ "$mode" != uninstall ] && [ "$mode" != inspect ]; then
        for tool in mkdir ln mv rmdir; do need "$tool"; done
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
    case $mode in uninstall|inspect) return 0 ;; esac
    if [ -n "$owned" ] && [ -z "$legacy_version" ]; then prune_switches; fi
    report_unrecognized_stages prune-empty
    prune_stages
}

# Inventories use NUL separators so an unexpected name cannot masquerade as two entries.
check_inventory() (
    root=$1 inventory_mode=$2
    shift 2
    case $inventory_mode in
        paths) format='%y %U %P' ;;
        inodes|record) format='%y %U %i %P' ;;
        *) return 1 ;;
    esac
    device=$(stat -c %d -- "$data") || return 1
    {
        "$@" || printf '\0!\0'
        printf '\0#\0'
        find -P "$root" -xdev -mindepth 1 -printf "%D $format\\0" || printf '!\0'
    } | REX_INVENTORY_ROOT=$root awk -v device="$device" -v mode="$inventory_mode" '
        BEGIN { RS = "\0"; root = ENVIRON["REX_INVENTORY_ROOT"] }
        $0 == "!" { failed = 1; next }
        !actual && ($0 == "." || $0 == "") { next }
        $0 == "#" { actual = 1; next }
        !actual { expected[$0] = 1; next }
        {
            same_device = index($0, device " ") == 1
            sub(/^[^ ]+ /, "")
            path = $0
            sub(/^[^ ]+ [^ ]+ /, "", path); if (mode != "paths") sub(/^[^ ]+ /, "", path)
            key = (mode == "record" ? $1 " " $2 " " path : $0)
            if (same_device && (key in expected)) {
                if (mode == "record") printf "%s%c", $0, 0
                next
            }
            print "Unrecognized entry: " root "/" path > "/dev/stderr"
            failed = 1
        }
        END { exit failed || !actual }
    '
)

owned_entry() { printf '%s %s %s\0' "$1" "$uid" "$2"; }

store_inventory() (
    printf '%s\n' "$bin" | cmp -s -- "$store/bin-root" - || { say "Invalid root record: $store/bin-root"; return 1; }
    owned_entry f bin-root
    if [ -n "$old" ]; then owned_entry l current; fi
    failed=''
    for entry in "$store"/* "$store"/.[!.]* "$store"/..?*; do
        name=${entry##*/}
        [ -d "$entry" ] && [ ! -L "$entry" ] || continue
        if release_name "$name"; then
            release_inventory "$entry" "$name" || failed=yes
        elif [ "${name#.switch.}" != "$name" ] && release_name "release.${name#.switch.}"; then
            owned_entry d "$name"
            if target=$(readlink -- "$entry/next") && release_name "$target" && literal_link "$entry/next" "$target"; then
                owned_entry l "$name/next"
            fi
        fi
    done
    [ -z "$failed" ]
)

release_inventory() (
    cd "$1" || return 1
    owned_entry d "$2"
    if exists .payload.sha256; then
        if ! [ -f .payload.sha256 ] || [ -L .payload.sha256 ]; then return 1; fi
        owned_entry f "$2/.payload.sha256"
        if ! (links require_payload_record) || ! awk -v uid="$uid" -v prefix="$2" '
            length($1) != 64 || $1 ~ /[^0-9a-f]/ || $0 != $1 "  " $2 ||
            $2 !~ /^[A-Za-z0-9._-]+(\/[A-Za-z0-9._-]+)*$/ || $2 ~ /(^|\/)\.\.?($|\/)/ ||
            $2 ~ /^(\.payload\.sha256|\.previous|\.rollback-unconfirmed)(\/|$)|^\.adopted-from-/ || seen[$2]++ { exit 1 }
            {
                path = prefix "/" $2
                printf "f %s %s%c", uid, path, 0
                while (sub(/\/[^/]+$/, "", path) && path != prefix)
                    printf "d %s %s%c", uid, path, 0
            }
        ' .payload.sha256; then
            say "Invalid payload record: $1/.payload.sha256"
            return 1
        fi
        if target=$(readlink -- .previous) && release_name "$target" && [ "$target" != "$2" ] && literal_link .previous "$target"; then
            owned_entry l "$2/.previous"
        fi
        if private_record .rollback-unconfirmed 600 && ! [ -s .rollback-unconfirmed ]; then
            owned_entry f "$2/.rollback-unconfirmed"
        fi
        for marker in .adopted-from-view-*; do
            if hex_id "${marker#.adopted-from-view-}" 32 && private_record "$marker" 600 && ! [ -s "$marker" ]; then
                owned_entry f "$2/$marker"
            fi
        done
    fi
)

check_release_hashes() (
    cd "$1" || return 1
    # sha256sum --ignore-missing fails if it has no remaining file to verify.
    remaining=''
    while IFS=' ' read -r _ name || [ -n "$name" ]; do
        if [ -f "$name" ]; then remaining=yes; break; fi
    done < .payload.sha256 || return 1
    if [ -n "$remaining" ]; then sha256sum --check --strict --ignore-missing .payload.sha256; fi
)

check_store_hashes() (
    # The inventory check has already ruled out symlinks among payload files and their parents.
    for release in "$store"/release.*; do
        [ -f "$release/.payload.sha256" ] || continue
        if ! hashes=$(check_release_hashes "$release"); then
            printf '%s\n' "$hashes" | REX_RELEASE=$release awk '/: FAILED$/ {
                sub(/: FAILED$/, ""); print "Changed payload: " ENVIRON["REX_RELEASE"] "/" $0
            }' >&2
            die "Payload in $release does not match its record. Nothing was removed."
        fi
    done
)

archive_inventory() {
    awk -v uid="$uid" -v prefix="$1" '
        {
            path = $6; sub(/^[^/]+\//, "", path); sub(/\/$/, "", path)
            if (path == "") next
            path = prefix path
            printf "%s %s %s%c", ($1 ~ /^d/ ? "d" : "f"), uid, path, 0
            while (sub(/\/[^/]+$/, "", path) && path "/" != prefix)
                printf "d %s %s%c", uid, path, 0
        }
    ' "$scratch/members" || return 1
    owned_entry f "$1.payload.sha256"
    owned_entry l "$1.previous"
    if [ -n "$legacy_view" ]; then owned_entry f "$1.adopted-from-$legacy_view"; fi
}

adoption_inventory() {
    owned_entry f bin-root
    owned_entry l current
    owned_entry d "$1"
    archive_inventory "$1/"
}

write_stage_record() (
    stage=$1 source_tree=$2
    shift 2
    wrapper_id=$(stat -c %i -- "$stage") || return 1
    tree_id=$(stat -c %i -- "$source_tree") || return 1
    tree=${source_tree##*/}
    if [ "$source_tree" = "$store" ]; then tree=store; fi
    # Device numbers can change across boots. Persist only inodes, and check devices live.
    # A final dot distinguishes a complete record from an interrupted write.
    if ! (umask 077; set -C
        { printf '%s\n' rex-ox-stage-v2 "$bin" "$data" "$stage" "$wrapper_id" "$tree" "$tree_id" &&
            "$@" && printf .; } > "$stage/.transaction"
    ) || ! private_record "$stage/.transaction" 600; then
        die "Could not record staging directory $stage."
    fi
)

recorded_stage_tree() (
    case ${1##*/} in .rex-ox-stage.????????|.rex-ox-stage.uninstall.????????) ;; *) return 1 ;; esac
    release_name "release.${1##*.}" && [ -d "$1" ] && [ ! -L "$1" ] &&
        [ "$(stat -c '%u %a' -- "$1")" = "$uid 700" ] && private_record "$1/.transaction" 600 &&
        [ "$(tail -c 1 -- "$1/.transaction")" = . ] || return 1
    {
        IFS= read -r schema && IFS= read -r recorded_bin && IFS= read -r recorded_data &&
            IFS= read -r wrapper && IFS= read -r wrapper_id && IFS= read -r tree && IFS= read -r tree_id
    } < "$1/.transaction" || return 1
    device=$(stat -c %d -- "$data") || return 1
    [ "$schema" = rex-ox-stage-v2 ] && [ "$recorded_bin" = "$bin" ] && [ "$recorded_data" = "$data" ] &&
        [ "$wrapper" = "$1" ] && [ "$(stat -c '%d %i' -- "$1")" = "$device $wrapper_id" ] &&
        [ "$(stat -c %d -- "$1/.transaction")" = "$device" ] || return 1
    case ${1##*/}:$tree in .rex-ox-stage.uninstall.*:store|.rex-ox-stage.????????:store|.rex-ox-stage.????????:payload) ;; *) return 1 ;; esac
    case $tree_id in *[!0-9]*|'') return 1 ;; esac
    if exists "$1/$tree"; then
        [ -d "$1/$tree" ] && [ ! -L "$1/$tree" ] && [ "$(stat -c '%d %i' -- "$1/$tree")" = "$device $tree_id" ] || return 1
    fi
    printf '%s\n' "$tree"
)

report_unrecognized_stages() (
    [ -n "$data_locked" ] || return 0
    for stage in "$data"/.rex-ox-stage.*; do
        exists "$stage" || continue
        if ! recorded_stage_tree "$stage" >/dev/null; then
            if [ "${1:-}" = prune-empty ] && command -v rmdir >/dev/null && rmdir -- "$stage" 2>/dev/null; then continue; fi
            say "Left $stage in place: it is not a recorded installer stage for these roots. Review its contents before removing it."
        fi
    done
)

pending_uninstall() (
    [ -n "$data_locked" ] || return 1
    for stage in "$data"/.rex-ox-stage.uninstall.????????; do
        if recorded_stage_tree "$stage" >/dev/null; then return 0; fi
    done
    return 1
)

check_stage() (
    stage=$1 tree=$2
    if [ "${3:-}" = moved ]; then
        # Preserve errexit in nested checks by reporting partial progress on exit.
        trap 'if [ "$?" -ne 0 ]; then
            say "Removed the install links and moved the store to $stage. Move the named entries out, then rerun --uninstall."
        fi' EXIT
    fi
    need rmdir
    user_dir "$stage"
    resolved_home=$(realpath -e -- "$HOME") || die 'Could not resolve HOME.'
    case "$bin/" in "$stage/"*) die "The bin root overlaps staging directory $stage." ;; esac
    case "$resolved_home/" in "$stage/"*) die "HOME overlaps staging directory $stage." ;; esac
    check_uninstall_tree "$stage"
    for entry in "$stage"/* "$stage"/.[!.]* "$stage"/..?*; do
        exists "$entry" || continue
        case $entry in "$stage/.transaction"|"$stage/$tree") ;; *) die "Unrecognized entry: $entry" ;; esac
    done
    if [ -d "$stage/$tree" ]; then
        inventory_mode=paths
        case ${stage##*/} in .rex-ox-stage.uninstall.*) inventory_mode=inodes ;; esac
        check_inventory "$stage/$tree" "$inventory_mode" tail -n +8 -- "$stage/.transaction" ||
            die "The stage at $stage has unrecognized entries."
    fi
)

discard_stage() {
    if ! rm -f -- "$1/.transaction" || ! rmdir -- "$1"; then
        die "Could not clear the staging directory at $1."
    fi
}

prune_stages() (
    # Check all candidates under the data-root lock before deleting any of them.
    [ -n "$data_locked" ] || return 0
    for stage in "$data"/.rex-ox-stage.*; do
        tree=$(recorded_stage_tree "$stage") || continue
        if [ "$mode" != uninstall ] && ! absolute_state_path; then
            say "Left $stage in place: XDG_STATE_HOME is relative."
            continue
        fi
        check_stage "$stage" "$tree"
        set -- "$@" "$stage"
    done
    for stage do
        tree=$(recorded_stage_tree "$stage") || die "The staging directory changed at $stage."
        # A partial removal can already have lost bin-root. Without its inode
        # we can't prove that the marker belongs to this staged store.
        removed_identity=''
        case ${stage##*/} in
            .rex-ox-stage.uninstall.*) removed_identity=$(fresh_identity "$stage/$tree" 2>/dev/null) || removed_identity='' ;;
        esac
        if [ -d "$stage/$tree" ]; then
            rm -rf --one-file-system -- "${stage:?}/${tree:?}" || die "Could not remove the unused staging directory at $stage."
        fi
        # Only a recorded removal with no live store can retire the GUI's proposal.
        case ${stage##*/} in
            .rex-ox-stage.uninstall.*) if [ -z "$owned" ]; then retire_update_record "$removed_identity" || :; fi ;;
        esac
        discard_stage "$stage"
    done
)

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
            if [ -n "$package_only" ]; then die "No installed Rex Ox package found for $manager."; fi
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
    verify_public_manifest
}

# Reserve a full package plus metadata and inventory space. The cache and
# staging area can share a filesystem with TMPDIR, even with different paths.
check_space() (
    overhead=2097152
    scratch_bytes=$((269484032 + overhead))
    case $1 in
        prepare) other=/proc/self/fd/3 other_bytes=$scratch_bytes ;;
        apply) other=$data other_bytes=$((268435456 + overhead)) ;;
        extract) other=$data other_bytes=$((268435456 + overhead)) scratch_bytes=$overhead ;;
    esac
    scratch_device=$(stat -c %d -- "$scratch")
    other_device=$(stat -Lc %d -- "$other")
    if [ "$scratch_device" = "$other_device" ]; then
        scratch_bytes=$((scratch_bytes + other_bytes))
        other_bytes=0
    fi
    for path in "$scratch" "$other"; do
        free=$(stat -f -c '%a %S' -- "$path") || exit 1
        [ "$((${free% *} * ${free#* }))" -ge "$scratch_bytes" ] || die 'Not enough free space for the tarball update.'
        [ "$other_bytes" != 0 ] || break
        scratch_bytes=$other_bytes
    done
)

# FD 3 is a private incoming directory during prepare and a complete entry
# during apply. The caller owns cache publication and keeps the receipt apart
# from the files. Never read the cache again after making the private copy.
candidate_io() {
    python3 -I -B - "$1" "$scratch" "$identity" "$tag" "$arch" "$base" "$manifest" "$sums" "$package" <<'PY'
import hashlib
from itertools import islice
import os
import stat
import sys

operation, scratch, identity, tag, arch, base, manifest, sums, package = sys.argv[1:]
limits = {manifest: 16384, sums: 65536, package: 269484032}
entry = os.fstat(3)
if entry.st_uid != os.getuid() or entry.st_mode != (stat.S_IFDIR | 0o700):
    sys.exit('install: Expected a private candidate directory.')
with os.scandir(3) as entries:
    names = {item.name for item in islice(entries, len(limits) + 1)}
if operation == 'apply':
    if names != set(limits):
        sys.exit('install: Missing or extra candidate files.')
elif names:
    sys.exit('install: Expected an empty candidate directory.')
if operation == 'prepare':
    sys.exit(0)

local = os.open(scratch, os.O_DIRECTORY | os.O_RDONLY | os.O_NOFOLLOW)
source, dest = (local, 3) if operation == 'publish' else (3, local)
receipt = hashlib.sha256(f'rex-ox-v1 {identity} {tag} {arch} {base}'.encode())
for name, limit in limits.items():
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=source)
    info = os.fstat(fd)
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1
            or stat.S_IMODE(info.st_mode) != 0o600 or not 0 < info.st_size <= limit):
        sys.exit(f'install: Invalid candidate file: {name}.')
    out = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=dest)
    digest = hashlib.sha256()
    with os.fdopen(fd, 'rb') as src, os.fdopen(out, 'wb') as dst:
        remaining = info.st_size
        while remaining:
            chunk = src.read(min(remaining, 1 << 20))
            if not chunk:
                sys.exit('install: Truncated candidate file.')
            dst.write(chunk)
            digest.update(chunk)
            remaining -= len(chunk)
        if src.read(1):
            sys.exit('install: Candidate file grew during copy.')
        dst.flush()
        os.fsync(out)
    receipt.update(digest.digest())
os.fsync(dest)
print(receipt.hexdigest())
PY
}

base_identity() (
    [ -f "$store/$base/.payload.sha256" ] && [ ! -L "$store/$base/.payload.sha256" ] || exit 1
    ids=$(stat -c '%d:%i' -- "$bin" "$data" "$store" "$store/bin-root" "$store/$base") || exit 1
    payload=$(sha256sum < "$store/$base/.payload.sha256") || exit 1
    key=$(printf '%s\n' "$bin" "$data" "$ids" "$payload" | sha256sum) || exit 1
    printf '%s\n' "${key%% *}"
)

check_base() {
    if [ "$(base_identity)" != "$identity" ] || ! installed_tarball_ok "$base"; then
        die 'The selected tarball is missing or changed. Nothing was switched.'
    fi
}

# A packet must name this particular stage. An early, stale or partial vote
# cannot authorize a subsequent attempt, and a lost parent cannot hold locks.
authorize_switch() {
    python3 -I -B - "$store" "$base" "$selected" <<'PY'
import os
import socket
import sys

store, base, selected = sys.argv[1:]
for _, _, files, directory in os.fwalk(os.path.join(store, selected), topdown=False):
    for name in files:
        if name == '.previous':
            continue
        fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=directory)
        os.fsync(fd)
        os.close(fd)
    os.fsync(directory)
os.fsync(os.open(store, os.O_RDONLY | os.O_DIRECTORY))
channel = socket.socket(fileno=4)
if channel.type != socket.SOCK_SEQPACKET:
    sys.exit('install: Expected a packet socket.')
channel.settimeout(10)
pair = f'{base} {selected}\n'.encode()
try:
    channel.sendall(b'ready-v1 ' + pair)
    if channel.recv(128) == b'commit-v1 ' + pair:
        sys.exit(0)
except OSError:
    pass
sys.exit('install: No commit permission. Nothing was switched.')
PY
}

# An exit status cannot tell the supervisor which side of the rename won.
# Read the pair and both payloads in one lock interval, without pruning.
inspect_selection() {
    need cmp
    prepare_tarball_roots
    installed_tarball_ok "$old" || die 'The selected release changed.'
    current_id=$(base_identity)
    previous=- previous_version=- previous_id=-
    if exists "$store/$old/.previous"; then
        previous=$(previous_release) || die 'Invalid previous release.'
        literal_link "$store/$old/.previous" "$previous" || die 'Invalid previous release.'
        user_dir "$store/$previous"
        installed_tarball_ok "$previous" || die 'The saved release changed.'
        previous_id=$(base=$previous base_identity)
    fi
    # A supervised switch starts with a strict identity. It can establish a
    # missing receipt for a fresh predecessor only while that identity matches.
    remember='' saved_version=''
    if [ -n "$saved" ]; then
        [ "$previous" = - ] || [ "$previous" = "$saved" ] || die 'The saved release changed.'
        dir=$data/.rex-ox-update-v1
        [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c '%u %a' -- "$dir")" = "$uid 700" ] ||
            die 'Invalid update directory.'
        verify_receipt "$old" "$expected_version" || die 'The installed receipt changed.'
    fi
    if [ -n "$saved" ] && [ "$previous" = "$saved" ]; then
        verified=$dir/verified-$previous.json
        if exists "$verified" || exists "$dir/source-$previous.json"; then
            private_record "$verified" 600 || die 'Missing saved receipt.'
            saved_version=$(head -n 1 -- "$verified")
            saved_version=${saved_version#*\"version\":\"}
            saved_version=${saved_version%%\"*}
            valid_version "$saved_version" && verify_receipt "$previous" "$saved_version" ||
                die 'The saved receipt changed.'
        elif [ "$previous_id" = "$saved_id" ]; then
            remember=yes
        else
            die 'Cannot verify the saved release.'
        fi
    fi
    current_output=$(versions "$store/$old/bin")
    if [ "$previous" != - ]; then
        previous_output=$(versions "$store/$previous/bin" "$saved_version")
        previous_version=$(reported_version "$previous_output")
        if [ -n "$remember" ]; then
            (umask 077; set -C; verified_release "$previous" "$previous_version" > "$verified") ||
                die 'Could not save the predecessor receipt.'
        fi
    fi
    printf 'selected-v1 %s %s %s %s %s %s\n' "$old" "$(reported_version "$current_output")" "$current_id" \
        "$previous" "$previous_version" "$previous_id" >&4
}

supervised_update() {
    umask 077
    start_downloads
    select_package
    identity=$(base_identity) || die 'Missing base identity.'
    check_space "$mode"
    if [ "$mode" = prepare ]; then
        candidate_io prepare
        download "$manifest" 16384
        verify_manifest
        download_package
        inspect_tarball
        receipt=$(candidate_io publish)
        printf 'prepared-v1 %s %s %s %s\n' "$tag" "$arch" "$base" "$receipt" >&4
        return
    fi
    copied=$(candidate_io apply)
    [ "$copied" = "$receipt" ] || die 'The prepared tarball or install changed. Nothing was switched.'
    verify_manifest
    verify_download
    verify_package
    check_base
    installed=$(versions "$store/$base/bin")
    require_newer "$(reported_version "$installed")"
    install_tarball
}

main() {
    tag='' kind='' mode=install package_only='' prepared='' staged='' scratch='' switch_dir='' record=''
    bin_locked='' data_locked='' prepare_stage='' adoption_stage='' link_tmp='' unrecorded_trash=''
    terminal_only='' profile=full clients='rex-gui rex-tui'
    legacy_name=.rex-ox-releases-v1 marker_name=.rex-ox-install-v1.json
    both_clients='These roots have both Rex Ox clients. Run --uninstall, then install again with --terminal-only.'
    base='' saved='' receipt='' background='' expected_id='' saved_id=''
    case ${1:-} in
        --prepare-tarball|--apply-tarball)
            if [ "${2:-}" != --version ] || [ "${4:-}" != --base ] || ! release_name "${5:-}"; then
                die 'Expected --version vX.Y.Z --base release.XXXXXXXX.'
            fi
            tag=$3 base=$5 kind=tar mode=${1#--}
            mode=${mode%-tarball}
            valid_version "${tag#v}" && [ "$tag" != "${tag#v}" ] || die 'Choose an exact stable tag (vX.Y.Z).'
            shift 5
            if [ "$mode" = prepare ] && [ "${1:-}" = --background ]; then
                background=yes
                shift
            fi
            if [ "$mode" = apply ]; then
                if [ "${1:-}" != --receipt ] || ! hex_id "${2:-}" 64; then die 'Expected --receipt SHA256.'; fi
                receipt=$2
                shift 2
            fi
            [ "$#" = 0 ] || die 'Unexpected supervised update arguments.' ;;
        --inspect-tarball)
            if [ "$#" = 5 ]; then
                release_name "$3" && hex_id "$4" 64 && valid_version "$5" || die 'Invalid proposal.'
                saved=$3 saved_id=$4 expected_version=$5
                set -- "$1" "$2"
            fi
            [ "$#" = 2 ] && release_name "$2" || die 'Expected the selected release name.'
            mode=inspect kind=tar base=$2
            shift 2 ;;
        --rollback-pair)
            if [ "$#" = 5 ]; then
                hex_id "$4" 64 && hex_id "$5" 64 || die 'Expected both release identities.'
                expected_id=$4 saved_id=$5
                set -- "$1" "$2" "$3"
            fi
            [ "$#" = 3 ] && release_name "$2" && release_name "$3" && [ "$2" != "$3" ] ||
                die 'Expected the selected and saved release names.'
            mode=rollback kind=tar base=$2 saved=$3
            shift 3 ;;
    esac
    while [ "$#" -gt 0 ]; do
        case $1 in
            --help)
                printf '%s\n' 'Usage: sh install.sh [--update] [--version vX.Y.Z] [--tarball] [--terminal-only]' \
                    '       sh install.sh --update --package [--version vX.Y.Z]' \
                    '       sh install.sh --rollback' \
                    '       sh install.sh --uninstall' \
                    'Install Rex Ox from the latest GitHub release, or choose an exact tag.' \
                    'Use --tarball to install per user even on a system with a native package.' \
                    'Use --terminal-only to install only rex-tui per user, with no desktop app, launcher or icons.' \
                    'Updates keep a terminal-only install terminal-only. To add the desktop app, run --uninstall, then install again.' \
                    'Testers can pass --tarball --version vX.Y.Z-rc.N to try a release candidate in test roots.' \
                    'Use --update to upgrade an existing install. A tarball at the selected roots takes priority.' \
                    'Use --update --package to upgrade only the installed system package with apt or dnf.' \
                    'Tarball updates keep the previous release. Use --rollback offline with the same install roots.' \
                    'Roll back system packages with apt or dnf.' \
                    'Use --uninstall offline with the same install roots. It removes a one-line tarball install and keeps settings.' \
                    'Uninstall uses findmnt and jq. Moving the store requires mv with --no-copy or Python 3.' \
                    'REX_OX_BIN defaults to ~/.local/bin. XDG_DATA_HOME defaults to ~/.local/share.' \
                    'Relative install paths are resolved from the working directory.'
                return ;;
            --update|--rollback|--uninstall)
                [ "$mode" = install ] || die 'Choose only one of --update, --rollback or --uninstall.'
                mode=${1#--} ;;
            --version)
                case ${2:-} in ''|--*) die 'Pass an exact tag after --version.' ;; esac
                tag=$2
                shift ;;
            --tarball) kind=tar ;;
            --terminal-only) terminal_only=yes ;;
            --package) package_only=yes ;;
            *) die "Unknown option: $1. Run with --help." ;;
        esac
        shift
    done
    if [ -n "$terminal_only" ]; then
        [ -z "$package_only" ] || die 'Choose either --package or --terminal-only.'
        case $mode in
            rollback) die '--rollback restores the saved release with its clients. Run it without --terminal-only.' ;;
            uninstall) die '--uninstall cannot be combined with --terminal-only.' ;;
        esac
        kind=tar
    fi
    if [ -n "$package_only" ]; then
        [ "$mode" = update ] || die 'Use --package only with --update.'
        [ "$kind" != tar ] || die 'Choose either --package or --tarball.'
    fi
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
        [ -z "$package_only" ] || die 'Use --package with a stable release.'
        [ "$kind" = tar ] || die "Pass --tarball to try a release candidate. In empty test roots: REX_OX_BIN=DIR/bin XDG_DATA_HOME=DIR/share sh install.sh --tarball --version $tag"
    fi
    for tool in uname awk grep id sha256sum realpath stat mktemp rm; do need "$tool"; done
    [ "$(uname -s)" = Linux ] || die 'This installer supports Linux only.'
    arch=$(uname -m)
    case $arch in x86_64|aarch64) ;; *) die 'This installer supports x86-64 and AArch64 only.' ;; esac
    uid=$(id -u)
    if [ -z "$package_only" ]; then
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
    fi
    if [ -z "$kind" ]; then
        os=$(awk -F= '$1 == "ID" { gsub(/[\047\042]/, "", $2); print $2; exit }' /etc/os-release 2>/dev/null || :)
        case $os in
            ubuntu|debian) kind=deb ;;
            fedora) if [ ! -e "$ostree_marker" ]; then kind=rpm; fi ;;
        esac
        if [ -z "$kind" ]; then
            [ -z "$package_only" ] || die '--package requires Ubuntu, Debian or non-Atomic Fedora.'
            if [ "$os" = fedora ]; then say 'Fedora Atomic detected. Using a per-user tarball.'; fi
            kind=tar
        fi
    fi
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    if [ "$mode" = uninstall ]; then
        check_state_path
        prepare_tarball_roots
        uninstall_tarball
        return
    fi
    if [ "$mode" = inspect ]; then
        inspect_selection
        return
    fi
    if [ "$mode" = rollback ]; then
        prepare_tarball_roots
        rollback_tarball
        warn_tarball_path
        return
    fi
    for tool in getconf jq; do need "$tool"; done
    if [ "$mode" != apply ]; then need curl; fi
    if [ -z "$base" ] && command -v cosign >/dev/null; then need cat; fi
    libc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || die 'Rex Ox needs glibc. Musl is not supported.'
    case $libc in 'glibc '*) glibc=${libc#* } ;; *) die 'Rex Ox needs glibc. Musl is not supported.' ;; esac
    installed_version='' legacy_version=''
    if [ -n "$base" ]; then
        for tool in python3 tar gzip cmp head readlink; do need "$tool"; done
        if [ "$mode" = prepare ]; then
            # This is a read-only snapshot. Only apply holds the install locks.
            check_roots
        else
            need sync
            prepare_tarball_roots
        fi
    elif [ "$kind" = tar ]; then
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
    case $tag in v1.0.0|v1.0.0-rc.*) die 'v1.0.0 is source only and has no Linux packages.' ;; esac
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
    if [ -n "$base" ]; then
        supervised_update
        return
    fi
    if [ "$kind" = tar ] && [ -z "$legacy_version" ] && [ "$installed_version" = "$version" ]; then
        links make_link
        prune_releases "$old" "$(previous_release || :)"
        say "Rex Ox $version is already up to date."
        kept_terminal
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
        verify_public_manifest
    fi
    download_package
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

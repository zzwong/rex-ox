# shellcheck shell=bash
# Sourced by smoke-linux-deb.sh inside the guest.

verify_dpkg_policy() {
    local suite=$1 evidence=$2 cfg snapshot
    local -a configs=(/etc/dpkg/dpkg.cfg)
    for cfg in /etc/dpkg/dpkg.cfg.d/{*,.[!.]*,..?*}; do
        [[ -e $cfg || -L $cfg ]] || continue
        [[ -f $cfg && ! -L $cfg ]] || fail 'Unexpected dpkg configuration entry.'
        configs+=("$cfg")
    done
    [[ ! -e $HOME/.dpkg.cfg && ! -L $HOME/.dpkg.cfg ]] || fail 'Unexpected per-user dpkg configuration.'
    snapshot=$(sha256sum -- "${configs[@]}")
    # From the pinned base images in packaging/debian/README.md, before any apt transaction.
    local expected='fead43b89af3ea5691c48f32d7fe1ba0f7ab229fb5d230f612d76fe8e6f5a015  /etc/dpkg/dpkg.cfg'
    case $suite in
        ubuntu) expected+=$'\n94372f4a7672c283c0fe956b0638ec8731e21584d880ba782a1a338b906caeb1  /etc/dpkg/dpkg.cfg.d/docker-apt-speedup\n61159013263411a7c7a4157a6ddcd4eca3329ee698e508850070af11338098db  /etc/dpkg/dpkg.cfg.d/excludes' ;;
        debian) expected+=$'\nab3af717d57cbbea36555833dc1ae031fa46750b879199ec579ee00be9aa0124  /etc/dpkg/dpkg.cfg.d/docker-apt-speedup' ;;
        *) fail 'Unknown dpkg base image policy.' ;;
    esac
    printf '%s\n' "$snapshot" > "$evidence/dpkg-config.txt"
    [[ $snapshot == "$expected" ]] || fail 'dpkg configuration differs from the pinned image.'
    filters=$(awk '/^path-(include|exclude)=/ {print}' "${configs[@]}")
}

excluded_doc() {
    local path=$1 filter pattern exclude=false
    # dpkg applies the last matching filter, including matches across slashes.
    while IFS= read -r filter; do
        pattern=${filter#*=}
        # shellcheck disable=SC2053
        if [[ -n $pattern && $path == $pattern ]]; then
            if [[ $filter == path-exclude=* ]]; then exclude=true; else exclude=false; fi
        fi
    done <<< "$filters"
    if $exclude; then
        case $path in
            /usr/share/doc/rex-ox/CHANGELOG.md|/usr/share/doc/rex-ox/README.md|/usr/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt)
                return 0 ;;
            *) fail "The image excludes an unexpected package path: $path." ;;
        esac
    fi
    return 1
}

# Record paths from the payload, not from whichever files survived installation.
package_paths() {
    local deb=$1 stage=$2 entry path
    dpkg-deb --fsys-tarfile "$deb" | tar -tf - > "$stage/payload"
    : > "$stage/files"
    : > "$stage/dirs"
    : > "$stage/excluded"
    while IFS= read -r entry; do
        [[ $entry == ./* ]] || fail "Unexpected archive path: $entry."
        [[ $entry != ./ ]] || continue
        path=/${entry#./}
        case $path in
            */../*|*/./*|*//*|*/..|*/.) fail "Unexpected archive path: $entry." ;;
        esac
        if [[ $path == */ ]]; then
            case ${path%/} in
                /usr/share/doc/rex-ox|/usr/share/doc/rex-ox/*|/usr/share/licenses/rex-ox|/usr/share/licenses/rex-ox/*)
                    printf '%s\n' "${path%/}" >> "$stage/dirs" ;;
                /usr|/usr/bin|/usr/share|/usr/share/applications|/usr/share/doc|/usr/share/licenses|\
                /usr/share/metainfo|/usr/share/icons|/usr/share/icons/hicolor) ;;
                *) [[ $path =~ ^/usr/share/icons/hicolor/[0-9]+x[0-9]+/(apps/)?$ ]] ||
                    fail "Unexpected package directory: $path." ;;
            esac
        else
            printf '%s\n' "$path" >> "$stage/files"
            if excluded_doc "$path"; then printf '%s\n' "$path" >> "$stage/excluded"; fi
        fi
    done < "$stage/payload"
    sort -u -o "$stage/files" "$stage/files"
    sort -u -o "$stage/dirs" "$stage/dirs"
    sort -u -o "$stage/excluded" "$stage/excluded"
}

stage_payload() {
    local stage=$1 deb=$2 archive=$3 prefix=$4 size path
    local app=io.github.zzwong.RexOx
    local metainfo="share/metainfo/$app.metainfo.xml"
    local -a members=(bin/rex-gui bin/rex-tui "share/applications/$app.desktop"
        share/licenses/rex-ox/LICENSE share/doc/rex-ox/{README.md,CHANGELOG.md,THIRD-PARTY-NOTICES.txt})
    for size in 16 24 32 48 64 128 256 512; do
        members+=("share/icons/hicolor/${size}x${size}/apps/$app.png")
    done
    printf '/usr/%s\n' "${members[@]}" share/doc/rex-ox/copyright "$metainfo" | sort > "$stage/expected-files"
    diff -u "$stage/expected-files" "$stage/files" || fail 'The package file list differs from the expected payload.'
    [[ $(grep -Fxc -- "./usr/$metainfo" "$stage/payload") == 1 ]] ||
        fail 'Expected one AppStream XML member in the Debian package.'

    mkdir "$stage/expected"
    tar -xzf "$archive" -C "$stage/expected" --strip-components=1 --no-same-owner --no-same-permissions \
        -- "${members[@]/#/$prefix/}" || fail 'Could not extract the expected files from the tarball.'
    for path in "${members[@]}"; do
        [[ -f $stage/expected/$path && ! -L $stage/expected/$path && -s $stage/expected/$path ]] ||
            fail "Expected a nonempty regular file in the tarball: $path."
    done
    # Ubuntu excludes standalone docs; the complete legal text must survive in copyright.
    {
        cat -- "$stage/expected/share/licenses/rex-ox/LICENSE"
        printf '\n\n'
        cat -- "$stage/expected/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt"
    } > "$stage/expected/share/doc/rex-ox/copyright"

    # AppStream metadata is in the Debian package, not the release tarball.
    mkdir -p -- "$stage/expected/share/metainfo"
    if ! dpkg-deb --fsys-tarfile "$deb" | tar -xOf - -- "./usr/$metainfo" > "$stage/expected/$metainfo" ||
        [[ ! -s $stage/expected/$metainfo ]]; then
        fail 'Could not extract the AppStream XML from the Debian package.'
    fi
}

verify_payload() {
    local stage=$1 log=$2 path expected
    : > "$log"
    while IFS= read -r path; do
        if grep -Fxq -- "$path" "$stage/excluded"; then continue; fi
        expected="$stage/expected${path#/usr}"
        if [[ ! -f $path || -L $path ]] || ! cmp -s -- "$expected" "$path"; then
            fail "The installed $path differs from the expected payload."
        fi
        sha256sum -- "$path" >> "$log"
    done < "$stage/expected-files"
}

removal_paths() {
    local path
    sort -u "${@/%//files}"
    sort -u "${@/%//dirs}" | while IFS= read -r path; do
        if [[ ! -e $path && ! -L $path ]]; then printf '%s\n' "$path"; fi
    done
}

verify_integrity() {
    local stage=$1 log=$2 suite=$3 evidence=$4
    verify_dpkg_policy "$suite" "$evidence"
    dpkg -V rex-ox > "$log"
    diff -u <(awk '{print "missing     " $0}' "$stage/excluded") <(sort "$log") ||
        fail 'Package verification found unexpected changes.'
}

snapshot_app_libraries() {
    local inventory=$1 package path digest paths arch
    arch=$(dpkg --print-architecture)
    while IFS= read -r package; do
        paths=$(dpkg-query -L -- "$package")
        while IFS= read -r path; do
            case $path in
                /usr/bin/rex-gui|*.so|*.so.*) ;;
                *) continue ;;
            esac
            [[ -f $path && ! -L $path ]] || continue
            path=$(realpath -e -- "$path")
            digest=$(sha256sum -- "$path")
            printf '%s\t%s\t%s\n' "${package%:"$arch"}" "${digest%% *}" "$path"
        done <<< "$paths"
    done < <(awk -F '\t' '$3 == "install ok installed" {print $1}' "$inventory")
}

require_absent() {
    local path
    while IFS= read -r path; do
        [[ ! -e $path && ! -L $path ]] || fail "The package left $path behind."
    done
}

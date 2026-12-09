#!/bin/sh
# Exercise the native cache using real Cargo artifacts and two local preview refs.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
# The Actions setup can install only a directory override, with no default.
RUSTUP_TOOLCHAIN=$(cd "$here" && rustup show active-toolchain | awk 'NR == 1 { print $1 }')
export RUSTUP_TOOLCHAIN
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export CARGO_HOME="$scratch/cargo" CARGO_NET_OFFLINE=true
# CI requests color even in redirected output; keep the freshness check plain.
export CARGO_TERM_COLOR=never
export GITHUB_OUTPUT="$scratch/output" GITHUB_ENV="$scratch/env"
unset RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
mkdir -p "$scratch/repo" "$scratch/bin"
cat > "$scratch/bin/dpkg-query" <<'EOF'
#!/bin/sh
case ${TEST_SDK:-1} in
    fail) echo 'could not read package database' >&2; exit 2 ;;
    empty) exit 0 ;;
    *) printf 'ii  libexample-dev:amd64=%s\n' "${TEST_SDK:-1}" ;;
esac
EOF
chmod +x "$scratch/bin/dpkg-query"
export PATH="$scratch/bin:$PATH"
cd "$scratch/repo"
mkdir -p scripts app/src vendor/tiny-lib/src packaging/linux
cp "$here/scripts/native-release-cache.sh" scripts/
cp "$here/packaging/linux/cargo-release.toml" packaging/linux/
cat > Cargo.toml <<'EOF'
[workspace]
members = ["app"]
exclude = ["vendor/tiny-lib"]
resolver = "3"
EOF
cat > app/Cargo.toml <<'EOF'
[package]
name = "tiny-app"
version = "0.1.0"
edition = "2024"
[dependencies]
tiny-lib = { path = "../vendor/tiny-lib" }
EOF
cat > app/build.rs <<'EOF'
fn main() {
    // The real clients' build scripts also embed the checkout identity.
    let git = std::process::Command::new("git").args(["rev-parse", "HEAD"]).output().unwrap();
    let sha = std::str::from_utf8(&git.stdout).unwrap().trim();
    println!("cargo:rustc-env=CHECKOUT={sha}");
    println!("cargo:rerun-if-changed=build.rs");
}
EOF
cat > app/src/main.rs <<'EOF'
fn main() { println!("{} {}", env!("CHECKOUT"), tiny_lib::value()); }
EOF
cat > vendor/tiny-lib/Cargo.toml <<'EOF'
[package]
name = "tiny-lib"
version = "0.1.0"
edition = "2024"
EOF
printf '%s\n' 'pub fn value() -> u8 { 7 }' > vendor/tiny-lib/src/lib.rs
cargo generate-lockfile --offline

mkdir .cargo
for setting in AWS_LC_SYS_USE_SYSTEM AWS_LC_SYS_STATIC_x86_64_unknown_linux_gnu; do
    printf '[env]\n%s = "1"\n' "$setting" > .cargo/config.toml
    if cargo check --locked --config packaging/linux/cargo-release.toml > "$scratch/config.log" 2>&1; then
        echo "FAIL release config accepted shorthand for $setting" >&2
        exit 1
    fi
    grep -Fq 'expected string, but found table' "$scratch/config.log"
done
rm .cargo/config.toml
printf '%s\n' 'ok   release config rejects shorthand AWS-LC environment entries'

git init -q -b main
git config user.name fixture
git config user.email fixture@example.invalid
printf '/target/\n' > .gitignore
commit() { git add -A && git commit -qm "$1"; }
commit seed
seed_sha=$(git rev-parse HEAD)
key() {
    : > "$GITHUB_OUTPUT" || return
    env -u CARGO_TARGET_DIR -u CARGO_BUILD_BUILD_DIR scripts/native-release-cache.sh configure "${1:-vt}" || return
    grep -Ex 'key=rex-ox-native-release-v[0-9]+-[0-9a-f]{64}' "$GITHUB_OUTPUT"
}
seed_key=$(key)

expect_new_key() {
    input=$1
    shift
    if ! changed_key=$(key "$@"); then
        printf 'FAIL %s did not produce a cache key\n' "$input" >&2
        exit 1
    fi
    if [ "$changed_key" = "$seed_key" ]; then
        printf 'FAIL %s did not change the cache key\n' "$input" >&2
        exit 1
    fi
    printf 'ok   %s changes the cache key\n' "$input"
}

at_seed() {
    git checkout -q --detach "$seed_sha"
    test "$(key)" = "$seed_key"
}
for sdk in fail empty; do
    : > "$GITHUB_OUTPUT"
    : > "$GITHUB_ENV"
    if TEST_SDK=$sdk scripts/native-release-cache.sh configure vt > "$scratch/query.log" 2>&1; then
        echo "FAIL published a cache key with SDK probe result: $sdk" >&2
        exit 1
    fi
    test ! -s "$GITHUB_OUTPUT" && test ! -s "$GITHUB_ENV" || exit 1
done
printf '%s\n' 'ok   a failed or empty SDK inventory produces no key or cache paths'
test "$(AWS_LC_SYS_USE_SYSTEM=1 AWS_LC_SYS_USE_SYSTEM_x86_64_unknown_linux_gnu=1 key)" = "$seed_key"
grep -Fxq 'AWS_LC_SYS_USE_SYSTEM=0' "$GITHUB_ENV"
grep -Fxq 'AWS_LC_SYS_USE_SYSTEM_x86_64_unknown_linux_gnu=0' "$GITHUB_ENV"
grep -Fxq 'AWS_LC_SYS_STATIC=1' "$GITHUB_ENV"
grep -Fxq 'AWS_LC_SYS_STATIC_x86_64_unknown_linux_gnu=1' "$GITHUB_ENV"
CARGO_HOME=$(grep '^CARGO_HOME=' "$GITHUB_ENV" | cut -d= -f2-)
CARGO_TARGET_DIR=$(grep '^CARGO_TARGET_DIR=' "$GITHUB_ENV" | cut -d= -f2-)
CARGO_BUILD_BUILD_DIR=$(grep '^CARGO_BUILD_BUILD_DIR=' "$GITHUB_ENV" | cut -d= -f2-)
export CARGO_HOME CARGO_TARGET_DIR CARGO_BUILD_BUILD_DIR
release=$CARGO_TARGET_DIR/release
build() { cargo build --locked --release -vv > "$scratch/build.log" 2>&1 || { tail -40 "$scratch/build.log" >&2; return 1; }; }
check_version() { test "$("$release/tiny-app")" = "$(git rev-parse HEAD) $1"; }

# Cargo can trust an unpack marker even if extraction stopped before the source.
partial="$CARGO_HOME/registry/src/fixture/incomplete-0.1.0"
mkdir -p "$release" "$partial" "$CARGO_HOME/git/checkouts" "$scratch/cargo"
printf stale > "$release/tiny-app"
printf '{"v":1}\n' > "$partial/.cargo-ok"
printf stale > "$CARGO_HOME/git/checkouts/partial"
printf keep > "$scratch/cargo/sentinel"
scripts/native-release-cache.sh restored ''
test ! -e "$release/tiny-app"
test ! -e "$CARGO_HOME"
test -f "$scratch/cargo/sentinel"
printf '%s\n' 'ok   a miss removes a partial target and Cargo home, not the original Cargo home'
build
check_version 7
scripts/native-release-cache.sh prune
test -z "$(find "$release" -name '*tiny-app*' -o -name '*tiny_app*')"
find "$release/build" -name 'libtiny_lib-*.rlib' | grep -q .
tar -C "$CARGO_TARGET_DIR" -cf "$scratch/dependencies.tar" release
printf '%s\n' 'ok   cold build and prune keep the dependency, not the app or build script'

for preview in one two; do
    git checkout -q -b "preview-$preview" main
    printf '// %s\n' "$preview" >> app/src/main.rs
    commit "$preview"
    test "$(key)" = "$seed_key"
    # Model the fresh vendor mtimes from actions/checkout and the restored tar.
    touch -d '1 hour' vendor/tiny-lib/Cargo.toml vendor/tiny-lib/src/lib.rs
    rm -rf "$CARGO_TARGET_DIR"
    mkdir -p "$CARGO_TARGET_DIR"
    tar -C "$CARGO_TARGET_DIR" -xf "$scratch/dependencies.tar"
    scripts/native-release-cache.sh restored true
    build
    grep -q 'Fresh tiny-lib' "$scratch/build.log"
    check_version 7
    printf 'ok   %s reuses the vendored object and builds %s\n' "$preview" "$(git rev-parse --short HEAD)"
done

# Isolate each input so changes from an earlier case cannot mask a missing one.
at_seed
printf '%s\n' 'pub fn value() -> u8 { 8 }' > vendor/tiny-lib/src/lib.rs
commit vendor
expect_new_key 'vendor content'
scripts/native-release-cache.sh restored false
build
check_version 8

at_seed
printf '\n# different lock input\n' >> Cargo.lock
commit lock
expect_new_key 'lock file'

at_seed
mkdir -p .cargo
printf '[build]\nrustflags = []\n' > .cargo/config.toml
commit config
expect_new_key 'Cargo config'

at_seed
printf '\n# different release config input\n' >> packaging/linux/cargo-release.toml
commit release-config
expect_new_key 'release Cargo config'

at_seed
git mv vendor/tiny-lib/src/lib.rs vendor/tiny-lib/src/renamed.rs
commit rename
expect_new_key 'vendor path'

at_seed
printf '# profile input\n' >> Cargo.toml
commit manifest
expect_new_key 'Cargo manifest'

at_seed
# The explicit toolchain above keeps this fictional pin from being installed.
printf '[toolchain]\nchannel = "1.0.0"\n' > rust-toolchain.toml
commit toolchain
expect_new_key 'Rust toolchain pin'

at_seed
expect_new_key 'libghostty-vt input' another-vt
TEST_SDK=2 expect_new_key 'SDK inventory'
RUSTFLAGS='-C target-cpu=x86-64' expect_new_key 'Rust flags'

printf '// unstaged vendor change\n' >> vendor/tiny-lib/src/lib.rs
if scripts/native-release-cache.sh prune > "$scratch/prune.log" 2>&1; then
    echo 'FAIL the modified checkout would have saved dependencies' >&2
    exit 1
fi
scripts/native-release-cache.sh restored true
test ! -e "$release/tiny-app"
printf '%s\n' 'ok   an unstaged vendor change accepts neither the old artifacts nor a save'

use std::path::PathBuf;

use super::*;

fn tarball() -> Tarball {
    Tarball {
        bin: PathBuf::from("/var/tmp/Lab Alpha 100% bin"),
        data: PathBuf::from("/var/tmp/Lab Alpha data"),
        release: "release.a1B2c3D4".into(),
        selected: "release.a1B2c3D4".into(),
        previous: false,
    }
}

fn script(body: &str) -> Vec<u8> {
    format!("#!/bin/sh\nset -eu\n{body}\n").into_bytes()
}

#[test]
fn the_script_gets_the_roots_and_flags_and_its_lines_become_progress() {
    let body = r#"
[ "$REX_OX_BIN" = '/var/tmp/Lab Alpha 100% bin' ] && [ "$XDG_DATA_HOME" = '/var/tmp/Lab Alpha data' ] || exit 3
[ "$*" = '--tarball --update' ] || exit 4
say() { printf '%s\n' "$*" >&2; }
say 'Signature not checked: cosign is not on PATH. See https://example.invalid/guide.'
say 'Downloading rex-ox-1.3.0-linux-x86_64.tar.gz from v1.3.0.'
sleep 0.3
say 'Checking Rex Ox 1.3.0 before switching the tarball install.'
sleep 0.3
say 'Installed Rex Ox 1.3.0 in /var/tmp/Lab Alpha 100% bin.'
printf '%s\n' 'rex-gui 1.3.0 (0123abc)' 'rex-tui 1.3.0 (0123abc)'
"#;
    let mut phases = Vec::new();
    let ended = run_script(&script(body), &["--tarball", "--update"], &tarball(), |phase| phases.push(phase));
    assert_eq!(ended, Ended::Done { version: Some("1.3.0".into()), unchanged: false, unsigned: true });
    assert_eq!(
        phases,
        [Phase::Downloading(Some("1.3.0".into())), Phase::Installing(Some("1.3.0".into()))],
        "each step once, in order"
    );
}

#[test]
fn a_refusal_carries_the_installer_reason_as_plain_text() {
    let body =
        "printf 'install: SHA-256 check failed for rex-ox.tar.gz.\\033[31m Nothing was installed.\\n' >&2\nexit 1";
    let ended = run_script(&script(body), &["--tarball", "--update"], &tarball(), |_| ());
    assert_eq!(
        ended,
        Ended::Refused(Some("SHA-256 check failed for rex-ox.tar.gz.[31m Nothing was installed.".into()))
    );
    let ended = run_script(&script("exit 1"), &["--rollback"], &tarball(), |_| ());
    assert_eq!(ended, Ended::Refused(None));
    let ended = run_script(
        &script("printf '%s\\n' 'Rex Ox 1.2.0 is already up to date.' >&2\nprintf '%s\\n' 'rex-gui 1.2.0'"),
        &[],
        &tarball(),
        |_| (),
    );
    assert_eq!(ended, Ended::Done { version: Some("1.2.0".into()), unchanged: true, unsigned: false });
}

#[test]
fn a_killed_script_is_an_unknown_result() {
    let ended = run_script(&script("kill -KILL $$"), &["--rollback"], &tarball(), |_| ());
    assert_eq!(ended, Ended::Unknown);
}

#[test]
fn the_built_in_installer_prints_the_lines_rex_ox_reads() {
    let script = std::str::from_utf8(BUNDLED).unwrap();
    for phrase in [
        "say \"Downloading $package from $tag.\"",
        "say \"Checking Rex Ox $version before switching the tarball install.\"",
        "say \"Rex Ox $version is already up to date.\"",
        "say \"Signature not checked: cosign is not on PATH.",
        "die() { say \"install: $*\"; exit 1; }",
    ] {
        assert!(script.contains(phrase), "{phrase}");
    }
}

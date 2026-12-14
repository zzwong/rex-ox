use super::*;

#[test]
fn only_a_packet_can_name_the_stage() {
    let copy = crate::updates::fixture_tarball(true, false);
    let tarball = copy.tarball().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let entry = File::open(dir.path()).unwrap();
    let run =
        Invocation { tarball, flags: &["--apply-tarball", "--version", "v1.3.1"], directory: Some(&entry), locks: &[] };
    let script = br#"set -eu
[ "$REX_OX_BIN" = '/var/tmp/Lab Alpha bin' ]
[ "$XDG_DATA_HOME" = '/var/tmp/Lab Alpha data' ]
[ "$*" = '--apply-tarball --version v1.3.1' ]
[ -d /proc/self/fd/3 ]
echo 'ready-v1 wrong stage'
echo 'ready-v1 base target' >&4
vote=$(head -c 7 <&4)
[ "$vote" = commit ]
"#;
    let answer = run.execute(
        script,
        LIMIT,
        |line, channel| {
            assert_eq!(line, "ready-v1 base target");
            channel.send(b"commit\n").map(drop)
        },
        None,
        None,
    );
    assert_eq!(answer.unwrap(), "ready-v1 base target");
}

#[test]
fn a_refusal_carries_the_installer_reason_as_plain_text() {
    let copy = crate::updates::fixture_tarball(true, false);
    let run = Invocation { tarball: copy.tarball().unwrap(), flags: &[], directory: None, locks: &[] };
    let body = b"printf 'install: SHA-256 check failed.\\033[31m Nothing was installed.\\n' >&2\nexit 1";
    assert_eq!(
        run.execute(body, LIMIT, no_vote, None, None),
        Err(Ended::Refused(Some("SHA-256 check failed.[31m Nothing was installed.".into())))
    );
    assert_eq!(run.execute(b"kill -KILL $$", LIMIT, no_vote, None, None), Err(Ended::Unknown));
}

#[test]
fn transfer_progress_counts_only_the_archive() {
    let copy = crate::updates::fixture_tarball(true, false);
    let run = Invocation { tarball: copy.tarball().unwrap(), flags: &[], directory: None, locks: &[] };
    let script = br#"set -eu
mkdir "$TMPDIR/incoming"
echo metadata > "$TMPDIR/incoming/SHA256SUMS"
printf archive > "$TMPDIR/incoming/lab.tar.gz"
sleep 0.6
"#;
    let mut progress = Vec::new();
    run.execute(script, LIMIT, no_vote, Some(&mut |p| progress.push(p)), None).unwrap();
    assert_eq!(progress, [Phase::Received(7)]);
}

#[test]
fn late_success_keeps_the_lock_until_the_child_exits() {
    let copy = crate::updates::fixture_tarball(true, false);
    let temp = tempfile::tempdir().unwrap();
    let lock = || crate::updates::transaction::Journal::open(temp.path());
    let marker = temp.path().join("selected");
    let journal = lock().unwrap();
    let run = Invocation {
        tarball: copy.tarball().unwrap(),
        flags: &[marker.to_str().unwrap()],
        directory: None,
        locks: &[&journal.0],
    };
    assert_eq!(
        run.execute(b"sleep 0.4; echo changed >\"$1\"", Duration::from_millis(50), no_vote, None, None),
        Err(Ended::Unknown)
    );
    drop(journal);
    assert!(lock().is_err());
    for _ in 0..100 {
        if lock().is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(lock().is_ok() && marker.exists());
}

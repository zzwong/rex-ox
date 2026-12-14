use super::*;
use crate::updates::cache::tests::candidate;

fn selection() -> Selection {
    Selection::parse(&format!("selected-v1 release.11111111 1.3.0 {} - - -", "a".repeat(64)), "release.11111111")
        .unwrap()
}

#[test]
fn proposed_installed_rolled_back_and_conflicting_selectors() {
    let temp = tempfile::tempdir().unwrap();
    let journal = Journal::open(temp.path()).unwrap();
    let before = selection();
    let packet = "ready-v1 release.11111111 release.22222222";
    assert_eq!(journal.vote(packet, &before, &candidate()).unwrap(), "commit-v1 release.11111111 release.22222222\n");
    let mut record = journal.0.read::<Record>(FILE).unwrap().unwrap();
    assert_eq!(record.reconcile(&before, false), Some(Phase::Unchanged));
    let mut after = Selection::parse(
        &format!("selected-v1 release.22222222 1.3.1 {} release.11111111 1.3.0 {}", "c".repeat(64), "a".repeat(64)),
        "release.22222222",
    )
    .unwrap();
    assert_eq!(record.reconcile(&after, false), Some(Phase::Installed));
    record.phase = Phase::Installed;
    assert_eq!(record.reconcile(&before, true), Some(Phase::RolledBack));
    assert_eq!(record.reconcile(&before, false), None);
    after.previous.as_mut().unwrap().identity = "b".repeat(64);
    assert_eq!(record.reconcile(&after, false), None);
    assert!(Selection::parse("selected-v1 release.11111111 1.3.0 - - - -", "release.22222222").is_none());
}

#[test]
fn a_wrong_pair_or_failed_journal_write_vetoes_the_vote() {
    let temp = tempfile::tempdir().unwrap();
    let journal = Journal::open(temp.path()).unwrap();
    let before = selection();
    for packet in [
        "ready-v1 release.33333333 release.22222222",
        "ready-v1 release.11111111 release.11111111",
        "ready-v1 release.11111111 ../escape",
    ] {
        assert!(journal.vote(packet, &before, &candidate()).is_err());
    }
    let path = journal.0.path().join(FILE);
    std::fs::create_dir(&path).unwrap();
    assert!(journal.vote("ready-v1 release.11111111 release.22222222", &before, &candidate()).is_err());
    assert!(path.is_dir());
}

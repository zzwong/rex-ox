use super::*;
use crate::updates::transaction::Release;
use std::os::unix::fs::symlink;

fn base() -> Selection {
    Selection {
        current: Release { name: "release.11111111".into(), version: "1.3.0".into(), identity: "a".repeat(64) },
        previous: None,
    }
}

pub(in crate::updates) fn candidate() -> Candidate {
    let line = format!("prepared-v1 v1.3.1 {} release.11111111 {}", std::env::consts::ARCH, "b".repeat(64));
    Candidate::from_packet(&line, "1.3.1", &base()).unwrap()
}

#[test]
fn a_receipt_cannot_outlive_eviction_expiry_or_a_replaced_base() {
    let temp = tempfile::tempdir().unwrap();
    let copy = crate::updates::fixture_tarball(true, false);
    let cache = Cache::at(temp.path(), copy.tarball().unwrap()).unwrap();
    let mut candidate = candidate();
    let mut selected = base();
    for change in ["evict", "expire", "replace"] {
        let incoming = cache.incoming().unwrap();
        for name in ["SHA256SUMS", "rex-ox-1.3.1-linux-x86_64.tar.gz", "rex-ox-1.3.1-linux-x86_64.manifest-v1.json"] {
            incoming.save(name, &"Lab Alpha").unwrap();
        }
        assert!(cache.assets().is_err());
        cache.publish(&candidate).unwrap();
        assert_eq!(cache.lookup(&selected).unwrap().as_ref(), Some(&candidate));
        match change {
            "evict" => fs::remove_file(cache.0.path().join("ready/SHA256SUMS")).unwrap(),
            "expire" => {
                candidate.prepared -= WEEK;
                cache.0.save(RECORD, &candidate).unwrap();
                candidate.prepared = now();
            }
            _ => selected.current.identity = "c".repeat(64),
        }
        assert!(cache.lookup(&selected).unwrap().is_none(), "{change}");
        assert!(!cache.0.path().join(RECORD).exists());
    }
}

#[test]
fn a_peer_or_link_cannot_replace_an_incoming_set() {
    let temp = tempfile::tempdir().unwrap();
    let copy = crate::updates::fixture_tarball(true, false);
    let open = || Cache::at(temp.path(), copy.tarball().unwrap());
    let cache = open().unwrap();
    assert!(matches!(open(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    let other = temp.path().join("other");
    fs::write(&other, b"Lab Alpha").unwrap();
    let incoming = cache.incoming().unwrap();
    symlink(&other, incoming.path().join("SHA256SUMS")).unwrap();
    assert!(cache.lookup(&base()).is_err());
    assert!(incoming.path().join("SHA256SUMS").is_symlink());
    assert_eq!(fs::read(&other).unwrap(), b"Lab Alpha");
    symlink(&other, cache.0.path().join(RECORD)).unwrap();
    assert!(cache.0.read::<Candidate>(RECORD).is_err());
}

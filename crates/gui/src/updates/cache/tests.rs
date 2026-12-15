use super::*;
use crate::updates::transaction::Release;
use std::os::unix::fs::{PermissionsExt, symlink};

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
fn only_the_default_home_may_be_a_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let alias = root.join("alias");
    fs::create_dir(&home).unwrap();
    symlink(&home, &alias).unwrap();
    let copy = crate::updates::fixture_tarball(true, false);
    let open = |explicit: Option<&Path>| {
        let root = guard::cache(|key| match key {
            "HOME" => Some(alias.as_os_str().to_owned()),
            "XDG_CACHE_HOME" => explicit.map(|path| path.as_os_str().to_owned()),
            _ => None,
        })
        .unwrap();
        Cache::at(&root, copy.tarball().unwrap())
    };
    let custom = home.join("custom");
    let default = home.join(".cache");
    open(Some(&custom)).unwrap();
    assert!(custom.join("rex-gui/updates-v1").is_dir());
    assert!(!default.exists());
    assert!(open(Some(&alias.join("custom"))).is_err());

    symlink(&custom, &default).unwrap();
    assert!(open(None).is_err());
    fs::remove_file(&default).unwrap();
    fs::create_dir(&default).unwrap();
    fs::set_permissions(&default, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(open(None), Err(e) if e.kind() == io::ErrorKind::PermissionDenied));
    fs::set_permissions(&default, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(custom.join("rex-gui"), default.join("rex-gui")).unwrap();
    assert!(open(None).is_err());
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
fn clearing_a_bad_receipt_preserves_unrelated_files_and_refuses_links() {
    let temp = tempfile::tempdir().unwrap();
    let copy = crate::updates::fixture_tarball(true, false);
    let cache = Cache::at(temp.path(), copy.tarball().unwrap()).unwrap();
    let path = cache.0.path().join(RECORD);
    let other = cache.0.path().join("other");
    cache.0.save("other", &"Lab Alpha").unwrap();
    cache.0.save(RECORD, &"invalid").unwrap();
    cache.clear().unwrap();
    assert!(!path.exists());
    fs::hard_link(&other, &path).unwrap();
    assert!(cache.lookup(&base()).is_err());
    assert!(cache.clear().is_err());
    fs::remove_file(&path).unwrap();
    symlink(&other, &path).unwrap();
    assert!(cache.lookup(&base()).is_err());
    assert!(cache.clear().is_err());
    assert!(path.is_symlink());
    assert_eq!(fs::read(&other).unwrap(), br#""Lab Alpha""#);
}

#[test]
fn background_cleanup_discards_incomplete_downloads_despite_a_bad_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let copy = crate::updates::fixture_tarball(true, false);
    let cache = Cache::at(temp.path(), copy.tarball().unwrap()).unwrap();
    let root = cache.0.path();
    cache.incoming().unwrap().save("SHA256SUMS", &"Lab Alpha").unwrap();
    cache.publish(&candidate()).unwrap();
    cache.incoming().unwrap().save("SHA256SUMS", &"Lab Alpha").unwrap();
    fs::write(root.join(RECORD), b"{").unwrap();
    cache.discard_background().unwrap();
    for entry in [RECORD, "ready", "incoming"] {
        assert!(!root.join(entry).exists());
    }
    cache.0.save("other", &"Lab Alpha").unwrap();
    symlink("other", root.join(RECORD)).unwrap();
    assert!(cache.discard_background().is_err());
    assert!(root.join(RECORD).is_symlink());
    assert_eq!(fs::read(root.join("other")).unwrap(), br#""Lab Alpha""#);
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

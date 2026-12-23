use super::*;

#[test]
fn settings_writers_share_a_nonblocking_lock() {
    let dir = std::env::temp_dir().join(format!("rex-settings-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let lock_path = dir.join("settings.lock");
    let original = r#"{"activity_rules":{"error":{"enabled":false}},"future":7}"#;
    fs::write(&path, original).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edit = base.clone();
    edit.error_rule.enabled = true;
    let save = || edit.save_changes_to_path(&base, &path);

    let lock = File::create_new(&lock_path).unwrap();
    lock.try_lock().unwrap();
    let start = Instant::now();
    let err = save().unwrap_err();
    let elapsed = start.elapsed();
    assert!(elapsed < Duration::from_secs(1), "lock contention took {elapsed:?}");
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(err.to_string(), "settings are being saved; try again");
    let err = Settings::update_committed_at_path(&path, |_| panic!("contending transaction ran")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    let err = Settings::update_remote_hosts(&path, |_| panic!("contending host writer ran")).unwrap_err();
    assert!(err.contains("try again"), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    drop(lock);
    save_past_inherited_lock(|| {
        Settings::update_committed_at_path(&path, |_| {
            assert_eq!(save().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        })
        .map_err(|err| err.to_string())
    });

    let host = RemoteHost {
        id: "studio".to_owned(),
        name: "Studio".to_owned(),
        address: "/lab/studio.sock".to_owned(),
        icon: HostIcon::Cloud,
        paused: false,
        home_key: None,
        allow_script_questions: false,
        script_questions_identity: None,
    };
    let saved = save_past_inherited_lock(|| {
        Settings::update_remote_hosts(&path, |hosts| {
            assert_eq!(save().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            hosts.push(host.clone());
            Ok(())
        })
    });
    assert!(!saved.error_rule.enabled, "a host-only write must not touch activity policy");
    let merged = save_past_inherited_lock(|| save().map_err(|err| err.to_string()));
    assert!(merged.error_rule.enabled);
    assert_eq!(merged.remote_hosts, saved.remote_hosts, "the stale delta must keep the host added to disk");
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["future"], 7);
    assert!(raw.get("activity_rules").is_none(), "all default rules are omitted");
    assert!(lock_path.is_file(), "never unlink the inode shared by writers");
    fs::remove_dir_all(dir).unwrap();
}

/// A child process can hold the writer's lock for longer than the product waits,
/// so a save that must succeed waits for it instead of reporting contention.
/// Handing the descriptor to a child that outlives the writer holds the lock the
/// same way a fork does until the child execs, and for as long as the child runs.
#[test]
fn a_save_waits_out_a_lock_held_by_a_child_process() {
    use std::{
        os::fd::OwnedFd,
        process::{Command, Stdio},
    };

    let dir = std::env::temp_dir().join(format!("rex-settings-inherited-lock-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    fs::write(&path, r#"{"activity_rules":{"error":{"enabled":false}}}"#).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edit = base.clone();
    edit.error_rule.enabled = true;
    let save = || edit.save_changes_to_path(&base, &path);

    let lock = lock_settings(&path).unwrap();
    // The child keeps its copy of the descriptor, and the lock with it, until it exits.
    let mut child = Command::new("sleep").arg("1").stdin(Stdio::from(OwnedFd::from(lock))).spawn().unwrap();
    let err = save().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock, "the writer's lock died with its descriptor");
    let merged = save_past_inherited_lock(|| save().map_err(|err| err.to_string()));
    assert!(merged.error_rule.enabled);
    child.wait().unwrap();
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn settings_load_and_merge_through_a_symlink_to_a_regular_file() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let target = dir.path().join("target.json");
    let original = br#"{"font_size":17,"future":42}"#;
    fs::write(&target, original).unwrap();
    symlink("target.json", &path).unwrap();

    let base = Settings::load_from_path(&path);
    assert_eq!(base.font_size, Some(17.0));
    assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap(), edit);
    assert_eq!(raw_settings(&path), with_default_opacities(json!({"font_size":24.0,"future":42})));
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn settings_accept_the_size_limit_but_leave_a_larger_file_untouched() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut original = br#"{"font_size":17}"#.to_vec();
    original.resize(MAX_SETTINGS_BYTES as usize, b' ');
    fs::write(&path, &original).unwrap();
    let loaded = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(loaded.font_size, Some(17.0));
    assert_eq!(Settings::load_from_path(&path), loaded);

    original.push(b' ');
    fs::write(&path, &original).unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let after = fs::metadata(&path).unwrap();
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn migration_does_not_replace_readable_settings_with_an_oversize_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let compact_overhead = json!({"font_size": 17, "future": ""}).to_string().len();
    let future = "x".repeat(MAX_SETTINGS_BYTES as usize - compact_overhead);
    let original = json!({"font_size": 17, "future": future}).to_string();
    fs::write(&path, &original).unwrap();

    let err = Settings::migrate_script_questions(&path).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("exceeds the 1 MiB limit"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(Settings::load_from_path_checked(&path).unwrap().font_size, Some(17.0));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "only the profile and lock remain");
}

#[test]
fn save_checks_the_size_of_the_pretty_json_including_the_final_newline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let saved_overhead = pretty_settings(&with_default_opacities(json!({"font_size": 24.0, "future": ""}))).len();
    let base = Settings { font_size: Some(17.0), ..Settings::default() };
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    for extra_byte in 0..=1 {
        let future = "x".repeat(MAX_SETTINGS_BYTES as usize - saved_overhead + extra_byte);
        let original = json!({"font_size": 17, "future": future}).to_string();
        fs::write(&path, &original).unwrap();
        assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
        let result = edit.save_changes_to_path(&base, &path);
        if extra_byte == 0 {
            assert_eq!(result.unwrap(), edit);
            assert_eq!(fs::metadata(&path).unwrap().len(), MAX_SETTINGS_BYTES);
            assert_eq!(Settings::load_from_path_checked(&path).unwrap(), edit);
            assert_eq!(raw_settings(&path)["future"], future);
        } else {
            let err = result.expect_err("refuse a save one byte over the limit");
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(err.to_string().contains("exceeds the 1 MiB limit"));
            assert_eq!(fs::read_to_string(&path).unwrap(), original);
            assert_eq!(Settings::load_from_path_checked(&path).unwrap(), base);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "only the profile and lock remain");
    }
}

#[test]
fn a_dangling_settings_symlink_is_not_a_new_profile() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let target = Path::new("missing.json");
    symlink(target, &path).unwrap();

    assert!(!settings_missing(&path));
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert!(edit.save_changes_to_path(&base, &path).is_err());
    assert_eq!(fs::read_link(&path).unwrap(), target);
    assert!(!dir.path().join(target).exists());
}

#[test]
fn checked_settings_distinguish_missing_malformed_and_unreadable_roots() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    assert!(read_existing_root_checked(&path).unwrap().is_none());
    let base = Settings::load_from_path_checked(&path).unwrap();
    assert_eq!(base, Settings::default());
    assert_eq!(Settings::load_from_path(&path), base);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap(), edit);
    assert_eq!(Settings::load_from_path_checked(&path).unwrap(), edit);

    use io::ErrorKind::{InvalidData, Other};
    for (original, kind) in [(&b"{"[..], Other), (&b"[]"[..], Other), (&b"\xff"[..], InvalidData)] {
        fs::write(&path, original).unwrap();
        assert_eq!(Settings::load_from_path(&path), base);
        assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), kind);
        assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), kind);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn a_directory_in_place_of_settings_is_left_untouched() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::create_dir(&path).unwrap();
    let sentinel = path.join("sentinel");
    fs::write(&sentinel, b"keep").unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData);
    let after = fs::metadata(&path).unwrap();
    assert!(after.is_dir());
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    assert_eq!(fs::read(sentinel).unwrap(), b"keep");
}

#[test]
fn unreadable_settings_are_left_untouched() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let original = br#"{"font_size":17}"#;
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    let meta = fs::metadata(&path).unwrap();
    let base = Settings::load_from_path(&path);
    assert_eq!(base, Settings::default());
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    let after = fs::metadata(&path).unwrap();
    assert_eq!((after.ino(), after.mode()), (meta.ino(), meta.mode()));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn denied_lock_creation_and_denied_staging_keep_settings_bytes() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        eprintln!("skipping settings permission test: root bypasses directory mode bits");
        return;
    }

    struct RestoreMode<'a>(&'a File, fs::Permissions);
    impl Drop for RestoreMode<'_> {
        fn drop(&mut self) {
            let _ = self.0.set_permissions(self.1.clone());
        }
    }

    for has_lock in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = br#"{ "font_size": 13, "future": 7 }"#;
        fs::write(&path, original).unwrap();
        let lock = path.with_extension("lock");
        if has_lock {
            drop(File::create_new(&lock).unwrap());
        }
        let directory = File::open(dir.path()).unwrap();
        let _restore = RestoreMode(&directory, directory.metadata().unwrap().permissions());
        directory.set_permissions(fs::Permissions::from_mode(0o500)).unwrap();

        let mut edited = false;
        let err = Settings::update_committed_at_path(&path, |settings| {
            edited = true;
            settings.font_size = Some(24.0);
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(edited, has_lock, "only an existing lock allows the edit to reach staging");
        assert_eq!(lock.exists(), has_lock);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1 + usize::from(has_lock));
    }
}

#[test]
fn unrelated_settings_edits_preserve_malformed_host_rows_but_host_edits_fail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut expected = json!({"remote_hosts": [
        {"id": "studio", "name": "Studio", "address": "studio.example.test", "future": true},
        {"id": "broken", "future": [7]}
    ]});
    fs::write(&path, pretty_settings(&expected)).unwrap();
    assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);

    let base = Settings::load_from_path(&path);
    let edit = Settings { font_size: Some(24.0), ..base.clone() };
    let saved = edit.save_changes_to_path(&base, &path).unwrap();
    expected["font_size"] = json!(24.0);
    let expected = pretty_settings(&with_default_opacities(expected));
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);

    let mut edit = saved.clone();
    edit.remote_hosts[0].paused = true;
    let err = edit.save_changes_to_path(&saved, &path).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert_eq!(err.to_string(), "remote_hosts row 2 is not a host");
    let err = Settings::update_remote_hosts(&path, |_| panic!("malformed host list accepted")).unwrap_err();
    assert_eq!(err, "Could not read settings: remote_hosts row 2 is not a host");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
}

#[test]
fn failed_atomic_settings_replacement_keeps_destination_and_removes_staged_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::create_dir(&path).unwrap();
    let sentinel = path.join("sentinel");
    fs::write(&sentinel, b"keep these bytes").unwrap();
    let mut root = Map::from_iter([("font_size".into(), json!(24.0))]);

    // A writable parent allows staging; a regular file cannot replace a directory.
    let err = write_root(&path, &mut root).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::IsADirectory);
    assert!(path.is_dir());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep these bytes");
    assert_eq!(fs::read_dir(path).unwrap().count(), 1);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no staged file remains");
}

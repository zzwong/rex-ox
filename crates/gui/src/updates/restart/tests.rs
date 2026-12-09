use super::*;

#[::core::prelude::v1::test]
fn rollback_after_the_quit_check_opens_the_selected_entry_as_a_normal_launch() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let data = dir.path().join("data");
    let store = bin.join(".rex-ox-releases-v1");
    fs::create_dir(&data).unwrap();
    for view in ["view-before", "view-update"] {
        fs::create_dir_all(store.join(view)).unwrap();
    }
    let current = store.join("current");
    symlink("view-update", &current).unwrap();
    let entry = bin.join("rex-gui");
    symlink(".rex-ox-releases-v1/current/rex-gui", &entry).unwrap();
    fs::write(store.join("view-update/rex-gui"), "unused update image").unwrap();
    let previous = store.join("view-before/rex-gui");
    fs::write(&previous, "#!/bin/sh\n[ \"$#\" -eq 0 ] || exit 1\n: > \"${0%/*}/opened\"\n").unwrap();
    fs::set_permissions(previous, fs::Permissions::from_mode(0o700)).unwrap();
    let id = |path: &Path| FileId::of(&fs::metadata(path).unwrap());
    let selector = FileId::of(&fs::symlink_metadata(&current).unwrap());
    let image = id(&entry);
    let expected: Identity = serde_json::from_value(serde_json::json!({
        "bin": bin, "data": data, "roots": {"bin": id(&bin), "data": id(&data)},
        "running": id(Path::new("/proc/self/exe")),
        "selector": {"device": selector.device, "inode": selector.inode, "view": "update"},
    }))
    .unwrap();
    assert!(verified_entry(&expected, image).is_ok());
    // A failed verification alone must not enable the normal-launch path.
    assert!(launch(&expected, image, None).is_err());
    let writer = File::open(&bin).unwrap();
    flock(&writer, FlockOperation::LockExclusive).unwrap();
    symlink("view-before", store.join("rollback")).unwrap();
    fs::rename(store.join("rollback"), &current).unwrap();

    assert!(
        matches!(launch(&expected, image, None), Ok(Restarted::OpenedSelection)),
        "a rollback must reopen Rex without claiming that the update opened"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !bin.join("opened").is_file() {
        assert!(Instant::now() < deadline, "the currently selected GUI must launch without restart arguments");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[::core::prelude::v1::test]
fn a_child_must_send_readiness_from_the_expected_image() {
    let python = "/usr/bin/python3";
    let image = FileId::of(&fs::metadata(python).unwrap());
    let response = "import os,time; os.write(1,b'rex-update-ui-ready-v1\\n'); time.sleep(1)";
    for (script, id, expected) in [
        (response, image, "ready"),
        (response, FileId { inode: 0, ..image }, "failed"),
        ("raise SystemExit(19)", image, "failed"),
        ("import time; time.sleep(1)", image, "unconfirmed"),
    ] {
        let mut child = Command::new(python).args(["-I", "-B", "-c", script]).stdout(Stdio::piped()).spawn().unwrap();
        let limit = if expected == "unconfirmed" { Duration::from_millis(80) } else { Duration::from_secs(2) };
        let actual = match await_ready(&mut child, id, limit) {
            Ok(Restarted::Ready) => "ready",
            Ok(Restarted::OpenedSelection) => unreachable!("readiness only checks the expected image"),
            Ok(Restarted::Unconfirmed) => "unconfirmed",
            Err(_) => "failed",
        };
        if expected == "unconfirmed" {
            assert!(child.try_wait().unwrap().is_none());
        }
        child.wait().unwrap();
        assert_eq!(actual, expected);
    }
}

#[::core::prelude::v1::test]
fn a_legacy_production_rollback_says_where_to_run_the_installer() {
    let mut value = install::tests::report();
    value["identity"]["enrollment"]["discovery"]["profile"] = serde_json::json!("production");
    value["reason"] = serde_json::json!("stale_running_generation");
    value["pending"] = serde_json::json!("unconfirmed");
    value["capabilities"]["update"] = serde_json::json!(false);
    value["actions"] = serde_json::json!(["--confirm", "--rollback"]);
    value["identity"]["selected_object"] = serde_json::json!("b".repeat(32));
    value["identity"]["selected_admission_sha256"] = serde_json::json!("b".repeat(64));
    value["selected_version"] = serde_json::json!("1.2.4");
    let decode = |value: &serde_json::Value| install::tests::decode(value.to_string().as_bytes()).unwrap();

    let (command, installer) = rollback_command(&decode(&value)).unwrap();
    assert_eq!(
        shlex::split(&command).unwrap(),
        ["/var/tmp/Lab Alpha's bin/.rex-ox-releases-v1/recovery-v1.sh", "--rollback"]
    );
    assert!(!installer);

    // Installs from the v1.2.0 installer keep its recovery script, which refuses updated stores.
    value["identity"]["enrollment"]["recovery"]["sha256"] =
        serde_json::json!("035193dda059b6c16328a215bda5b0c3a6147c4597577ffdf825a57da91f2183");
    let (command, installer) = rollback_command(&decode(&value)).unwrap();
    assert_eq!(shlex::split(&command).unwrap()[2..], ["sh", "install-release.sh", "--rollback"]);
    assert!(installer);
}

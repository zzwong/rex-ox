use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

/// A one-line tarball install at `bin` and `data`, as `install.sh` lays it out.
fn install(bin: &Path, data: &Path, release: &str) -> PathBuf {
    let store = data.join(STORE);
    let gui = store.join(release).join("bin/rex-gui");
    fs::create_dir_all(gui.parent().unwrap()).unwrap();
    fs::write(&gui, b"Lab Alpha client").unwrap();
    fs::create_dir_all(bin).unwrap();
    fs::write(store.join("bin-root"), [bin.as_os_str().as_bytes(), b"\n"].concat()).unwrap();
    symlink(release, store.join("current")).unwrap();
    symlink(store.join("current/bin/rex-gui"), bin.join("rex-gui")).unwrap();
    gui
}

fn system(defaults: Option<(PathBuf, PathBuf)>, os_release: &str) -> System {
    System { defaults, os_release: os_release.into(), atomic: false }
}

#[test]
fn fresh_download_default_rejects_replaced_records_and_unsafe_markers() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    install(&temp.path().join("bin"), &data, "release.11111111");
    let copy = Tarball::at(&data).unwrap();
    assert!(!copy.fresh());
    let dir = crate::updates::guard::Directory::open(&data, false).unwrap().child(".rex-ox-update-v1", true).unwrap();
    let save =
        || dir.save("fresh.json", &serde_json::json!({"schema":1,"identity":copy.store_identity().unwrap()})).unwrap();
    save();
    assert!(copy.fresh());
    let marker = dir.path().join("fresh.json");
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!copy.fresh());
    save();
    let record = data.join(STORE).join("bin-root");
    let old = data.join("old");
    fs::rename(&record, &old).unwrap();
    fs::copy(&old, &record).unwrap();
    assert!(!copy.fresh());
    save();
    fs::rename(data.join(STORE), data.join("previous")).unwrap();
    fs::create_dir(data.join(STORE)).unwrap();
    fs::rename(data.join("previous/bin-root"), &record).unwrap();
    assert!(!copy.fresh());
}

#[test]
fn a_tarball_is_identified_by_its_own_records_and_the_running_file() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    // Custom roots need not come from this process's environment.
    let bin = home.join("Lab Alpha 100% bin");
    let data = home.join("Lab Alpha data");
    let gui = install(&bin, &data, "release.a1B2c3D4");
    let system = system(None, "ID=ubuntu\n");
    let mut tarball = Tarball {
        bin: bin.clone(),
        data: data.clone(),
        release: "release.a1B2c3D4".into(),
        selected: "release.a1B2c3D4".into(),
        previous: false,
    };
    let copy = classify(&gui, &gui, &system);
    assert_eq!(copy, RunningCopy::SelectedTarball(tarball.clone()));
    assert_eq!(copy.unsandboxed_notice_method(), Some(NoticeMethod::InApp), "About passes the install's own roots");
    assert_eq!(Tarball::at(&data).unwrap().reread(), Some(tarball.clone()));

    // install.sh --update records the release it replaced inside the new one.
    let store = data.join(STORE);
    fs::create_dir(store.join("release.01234567")).unwrap();
    symlink("release.01234567", store.join("release.a1B2c3D4/.previous")).unwrap();
    tarball.previous = true;
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::SelectedTarball(tarball.clone()));

    // Another file at the same path is not the running client.
    let lookalike = home.join("lookalike");
    fs::write(&lookalike, b"Lab Alpha other client").unwrap();
    assert_eq!(classify(&gui, &lookalike, &system), RunningCopy::EarlierTarball(tarball.clone()));
    let removed = PathBuf::from(format!("{} (deleted)", gui.display()));
    assert_eq!(classify(&removed, &gui, &system), RunningCopy::EarlierTarball(tarball.clone()));
    fs::remove_file(store.join("current")).unwrap();
    symlink("release.01234567", store.join("current")).unwrap();
    let earlier = classify(&gui, &gui, &system);
    let switched = Tarball { selected: "release.01234567".into(), previous: false, ..tarball };
    assert_eq!(earlier, RunningCopy::EarlierTarball(switched));
    assert_eq!(earlier.unsandboxed_notice_method(), None);

    let refused = |change: &dyn Fn(), undo: &dyn Fn(), why: &str| {
        change();
        assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other, "{why}");
        undo();
        assert!(matches!(classify(&gui, &gui, &system), RunningCopy::EarlierTarball(_)), "{why}");
    };
    let bin_root = store.join("bin-root");
    refused(
        &|| fs::write(&bin_root, b"/var/tmp/lab-alpha-bin\n").unwrap(),
        &|| fs::write(&bin_root, [bin.as_os_str().as_bytes(), b"\n"].concat()).unwrap(),
        "bin-root names other roots",
    );
    refused(
        &|| fs::write(bin.join(RECEIPT), b"{}").unwrap(),
        &|| fs::remove_file(bin.join(RECEIPT)).unwrap(),
        "exact-tag records at a root",
    );
    let set_mode = |mode| fs::set_permissions(&store, fs::Permissions::from_mode(mode)).unwrap();
    refused(&|| set_mode(0o777), &|| set_mode(0o755), "a store other users can write");
    let public = bin.join("rex-gui");
    refused(
        &|| {
            fs::remove_file(&public).unwrap();
            fs::write(&public, b"Lab Alpha other client").unwrap();
        },
        &|| {
            fs::remove_file(&public).unwrap();
            symlink(store.join("current/bin/rex-gui"), &public).unwrap();
        },
        "the public launcher is another file",
    );
    let current = store.join("current");
    refused(
        &|| {
            fs::remove_file(&current).unwrap();
            symlink(store.join("release.01234567"), &current).unwrap();
        },
        &|| {
            fs::remove_file(&current).unwrap();
            symlink("release.01234567", &current).unwrap();
        },
        "the installer writes a relative selector",
    );
    fs::remove_file(&bin_root).unwrap();
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other, "a store path without the installer's records");
}

#[test]
fn a_system_copy_follows_the_distribution() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    let defaults = (home.join(".local/bin"), home.join(".local/share"));
    let exe = Path::new(NATIVE_GUI);
    let package = |os_release: &str, atomic: bool| {
        let system = System { defaults: Some(defaults.clone()), os_release: os_release.into(), atomic };
        classify(exe, exe, &system)
    };
    let copy = package("ID=ubuntu\n", false);
    assert_eq!(copy, RunningCopy::SystemPackage { manager: Some(Manager::Apt), installer: true });
    assert_eq!(copy.unsandboxed_notice_method(), Some(NoticeMethod::InstallerCommand));
    assert_eq!(
        package("ID=fedora\n", false),
        RunningCopy::SystemPackage { manager: Some(Manager::Dnf), installer: true }
    );
    let copy = package("ID=fedora\n", true);
    assert_eq!(copy, RunningCopy::SystemPackage { manager: None, installer: false });
    assert_eq!(copy.unsandboxed_notice_method(), Some(NoticeMethod::OriginalMethod));
    fs::create_dir_all(defaults.1.join(STORE)).unwrap();
    symlink("possibly-missing", defaults.1.join(STORE).join("current")).unwrap();
    let copy = package("ID=ubuntu\n", false);
    let selector = RunningCopy::SystemPackage { manager: Some(Manager::Apt), installer: false };
    assert_eq!(copy, selector, "a tarball selector wins");
    assert_eq!(copy.unsandboxed_notice_method(), Some(NoticeMethod::OriginalMethod));
}

#[test]
fn nix_and_source_copies_are_told_apart_by_path() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    let system = system(None, "ID=ubuntu\n");
    let nix = Path::new("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-rex-ox/bin/rex-gui");
    assert_eq!(classify(nix, nix, &system), RunningCopy::Nix);
    let build = home.join("rex-ox/target/release/rex-gui");
    assert_eq!(classify(&build, &build, &system), RunningCopy::Source);
    let local = home.join("opt/bin");
    fs::create_dir_all(&local).unwrap();
    let gui = local.join("rex-gui");
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other);
    fs::write(local.join(RECEIPT), r#"{"schema": 1, "kind": "tarball"}"#).unwrap();
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other, "the old tarball receipt is not a source build");
    fs::write(local.join(RECEIPT), r#"{"schema": 1, "kind": "source"}"#).unwrap();
    let copy = classify(&gui, &gui, &system);
    assert_eq!(copy, RunningCopy::Source);
    assert_eq!(copy.unsandboxed_notice_method(), None);
}

#[test]
fn the_package_manager_follows_the_installer_distro_rule() {
    for (text, atomic, manager) in [
        ("NAME=Lab Alpha\nID=ubuntu\nID_LIKE=debian\n", false, Some(Manager::Apt)),
        ("ID='debian'\n", false, Some(Manager::Apt)),
        ("ID=\"fedora\"\n", false, Some(Manager::Dnf)),
        ("ID=fedora\n", true, None),
        ("ID=arch\n", false, None),
        ("ID=example\nID_LIKE=ubuntu debian\n", false, None),
        ("ID=fedora-test\nID_LIKE=fedora\n", false, None),
        ("ID=example\nID=debian\n", false, None),
        ("ID=Debian\n", false, None),
        ("ID=ubuntu \n", false, None),
        ("ID_LIKE=fedora\n", false, None),
    ] {
        assert_eq!(installer_manager(text.as_bytes(), atomic), manager, "{text}");
    }
}

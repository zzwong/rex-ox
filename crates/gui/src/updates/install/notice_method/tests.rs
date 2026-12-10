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

fn system<'a>(defaults: Option<(PathBuf, PathBuf)>, os_release: &str, sources: Sources<'a>) -> System<'a> {
    System { defaults, os_release: os_release.into(), atomic: false, sources }
}

fn no_sources(dir: &Path) -> Sources<'_> {
    Sources { apt: dir, dnf: dir, dnf_overrides: &[] }
}

#[test]
fn a_tarball_is_identified_by_its_own_records_and_the_running_file() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    // Custom roots need not come from this process's environment.
    let bin = home.join("Lab Alpha 100% bin");
    let data = home.join("Lab Alpha data");
    let gui = install(&bin, &data, "release.a1B2c3D4");
    let system = system(None, "ID=ubuntu\n", no_sources(&home));
    let mut tarball = Tarball {
        bin: bin.clone(),
        data: data.clone(),
        release: "release.a1B2c3D4".into(),
        selected: "release.a1B2c3D4".into(),
        previous: false,
    };
    let copy = classify(&gui, &gui, &system);
    assert_eq!(copy, RunningCopy::SelectedTarball(tarball.clone()));
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::InApp), "About passes the install's own roots");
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
    assert_eq!(earlier.notice_method_at(Some(&(bin.clone(), data.clone()))), None);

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
fn a_system_copy_follows_the_distribution_and_its_sources() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    let defaults = (home.join(".local/bin"), home.join(".local/share"));
    let apt = home.join("rex-ox.sources");
    fs::write(&apt, APT_DEFAULT).unwrap();
    let exe = Path::new(NATIVE_GUI);
    let package = |os_release: &str, atomic: bool, sources: Sources| {
        let system = System { defaults: Some(defaults.clone()), os_release: os_release.into(), atomic, sources };
        classify(exe, exe, &system)
    };
    let enrolled = || Sources { apt: &apt, dnf: &apt, dnf_overrides: &[] };
    let missing = home.join("missing");
    let standalone = || no_sources(&missing);
    let copy = package("ID=ubuntu\n", false, enrolled());
    assert_eq!(copy, RunningCopy::SystemPackage { manager: Some(Manager::Apt), repository: true, installer: true });
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::SystemUpdater { command: true }));
    let copy = package("ID=ubuntu\n", false, standalone());
    assert_eq!(copy, RunningCopy::SystemPackage { manager: Some(Manager::Apt), repository: false, installer: true });
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::InstallerCommand));
    // The APT source does not enroll a DNF install.
    let dnf = RunningCopy::SystemPackage { manager: Some(Manager::Dnf), repository: false, installer: true };
    assert_eq!(package("ID=fedora\n", false, enrolled()), dnf);
    let copy = package("ID=fedora\n", true, enrolled());
    assert_eq!(copy, RunningCopy::SystemPackage { manager: None, repository: false, installer: false });
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::OriginalMethod));
    fs::create_dir_all(defaults.1.join(STORE)).unwrap();
    symlink("possibly-missing", defaults.1.join(STORE).join("current")).unwrap();
    let copy = package("ID=ubuntu\n", false, enrolled());
    let selector = RunningCopy::SystemPackage { manager: Some(Manager::Apt), repository: true, installer: false };
    assert_eq!(copy, selector, "a tarball selector wins");
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::SystemUpdater { command: false }));
}

#[test]
fn nix_source_and_exact_tag_copies_are_told_apart_by_path() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    let system = system(None, "ID=ubuntu\n", no_sources(&home));
    let nix = Path::new("/nix/store/0123456789abcdfghijklmnpqrsvwxyz-rex-ox/bin/rex-gui");
    assert_eq!(classify(nix, nix, &system), RunningCopy::Nix);
    let build = home.join("rex-ox/target/release/rex-gui");
    assert_eq!(classify(&build, &build, &system), RunningCopy::Source);
    let legacy = home.join(".local/bin/.rex-ox-releases-v1/object-0123/bin/rex-gui");
    let copy = classify(&legacy, &legacy, &system);
    assert_eq!(copy, RunningCopy::LegacyTarball { bin: home.join(".local/bin") });
    assert_eq!(copy.notice_method_at(None), Some(NoticeMethod::OriginalMethod));
    let defaults = (home.join(".local/bin"), home.join(".local/share"));
    assert_eq!(copy.notice_method_at(Some(&defaults)), Some(NoticeMethod::OriginalMethod), "no marker, no adoption");
    let marker = |data: &Path| {
        serde_json::json!({ "schema": 2, "kind": "tarball", "bin": defaults.0, "data": data }).to_string()
    };
    fs::create_dir_all(&defaults.0).unwrap();
    fs::write(defaults.0.join(RECEIPT), marker(&home.join("Lab Alpha data"))).unwrap();
    assert_eq!(copy.notice_method_at(Some(&defaults)), Some(NoticeMethod::OriginalMethod), "other data root");
    fs::write(defaults.0.join(RECEIPT), marker(&defaults.1)).unwrap();
    assert_eq!(copy.notice_method_at(Some(&defaults)), Some(NoticeMethod::InstallerCommand), "the command adopts it");
    let local = home.join("opt/bin");
    fs::create_dir_all(&local).unwrap();
    let gui = local.join("rex-gui");
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other);
    fs::write(local.join(RECEIPT), r#"{"schema": 1, "kind": "tarball"}"#).unwrap();
    assert_eq!(classify(&gui, &gui, &system), RunningCopy::Other, "the old tarball receipt is not a source build");
    fs::write(local.join(RECEIPT), r#"{"schema": 1, "kind": "source"}"#).unwrap();
    let copy = classify(&gui, &gui, &system);
    assert_eq!(copy, RunningCopy::Source);
    assert_eq!(copy.notice_method_at(None), None);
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

const APT_DEFAULT: &str = include_str!("../../../../../../packaging/repo/rex-ox.sources");
const DNF_DEFAULT: &str = include_str!("../../../../../../packaging/repo/rex-ox.repo");

#[test]
fn apt_source_must_be_an_enabled_rex_ox_stanza() {
    assert!(apt_source_enabled(APT_DEFAULT.as_bytes()));
    for accepted in [
        "# Lab Alpha mirror note\ntypes: deb deb-src\nuris: https://zzwong.github.io/rex-ox/apt/\nsuites: stable\nenabled: yes\n",
        "Types: deb\nURIs: https://example.invalid/apt\nSuites: stable\n\nTypes: deb\nURIs:\n https://example.invalid/apt\n https://zzwong.github.io/rex-ox/apt\nSuites: stable\n",
    ] {
        assert!(apt_source_enabled(accepted.as_bytes()), "{accepted}");
    }
    for rejected in [
        "",
        "Types: deb-src\nURIs: https://zzwong.github.io/rex-ox/apt\nSuites: stable\n",
        "Types: deb\nURIs: https://example.invalid/rex-ox/apt\nSuites: stable\n",
        "Types: deb\nURIs: http://zzwong.github.io/rex-ox/apt\nSuites: stable\n",
        "Types: deb\nURIs: https://zzwong.github.io/rex-ox/apt\nSuites: testing\n",
        "Types: deb\nURIs: https://zzwong.github.io/rex-ox/apt\nSuites: stable\nEnabled: no\n",
        "Types: deb\nURIs: https://zzwong.github.io/rex-ox/apt\n\nSuites: stable\n",
        "# Types: deb\n# URIs: https://zzwong.github.io/rex-ox/apt\n# Suites: stable\n",
    ] {
        assert!(!apt_source_enabled(rejected.as_bytes()), "{rejected}");
    }
    assert!(!apt_source_enabled(b"Types: deb\nURIs: https://zzwong.github.io/rex-ox/apt\nSuites: stable\n\xff\n"));
}

#[test]
fn dnf_repo_must_be_an_enabled_rex_ox_section() {
    assert!(dnf_repo_enabled(DNF_DEFAULT.as_bytes(), &[]));
    for accepted in [
        "[rex-ox]\nbaseurl = https://zzwong.github.io/rex-ox/rpm/$basearch/\n",
        "; Lab Alpha\n[lab-alpha]\nbaseurl=https://example.invalid/rpm\nenabled=1\n[rex-ox]\nbaseurl=https://example.invalid/rpm,https://zzwong.github.io/rex-ox/rpm/$basearch\nenabled=True\n",
        "[rex-ox]\nbaseurl=https://example.invalid/rpm\n  https://zzwong.github.io/rex-ox/rpm/$basearch\n",
    ] {
        assert!(dnf_repo_enabled(accepted.as_bytes(), &[]), "{accepted}");
    }
    for rejected in [
        "",
        "baseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\n",
        "[rex-ox]\nbaseurl=https://zzwong.github.io/rex-ox/rpm/x86_64\n",
        "[rex-ox]\nbaseurl=https://example.invalid/rex-ox/rpm/$basearch\n",
        "[rex-ox]\nbaseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\nenabled=0\n",
        "[rex-ox]\nbaseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\nenabled=1\nenabled=false\n",
        "[rex-ox]\n#baseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\n",
        "[rex-ox]\nbaseurl=https://example.invalid/rpm\n[lab-alpha]\nenabled=1\n#baseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\n",
    ] {
        assert!(!dnf_repo_enabled(rejected.as_bytes(), &[]), "{rejected}");
    }
}

#[test]
fn dnf_overrides_apply_to_the_rex_ox_section_in_order() {
    let off = b"[rex-ox]\nenabled=0\n".to_vec();
    let on = b"[rex-ox]\nenabled=1\n".to_vec();
    let elsewhere = b"[lab-alpha]\nenabled=0\n".to_vec();
    let repo = DNF_DEFAULT.as_bytes();
    assert!(!dnf_repo_enabled(repo, std::slice::from_ref(&off)), "config-manager setopt rex-ox.enabled=0");
    assert!(dnf_repo_enabled(repo, &[off.clone(), on.clone()]), "a later override re-enables it");
    assert!(!dnf_repo_enabled(repo, &[on.clone(), off.clone()]));
    assert!(dnf_repo_enabled(repo, &[elsewhere, b"\xff".to_vec()]), "other sections and unreadable files");
    let renamed = DNF_DEFAULT.replace("[rex-ox]", "[lab-alpha]");
    assert!(!dnf_repo_enabled(renamed.as_bytes(), &[b"[lab-alpha]\nenabled=0\n".to_vec()]), "tracks the section id");
    assert!(dnf_repo_enabled(renamed.as_bytes(), std::slice::from_ref(&off)));
    let moved = b"[rex-ox]\nbaseurl=https://example.invalid/rpm/$basearch\n".to_vec();
    assert!(!dnf_repo_enabled(repo, &[moved]), "an override can point the section elsewhere");
}

#[test]
fn dnf_override_files_are_sorted_by_name_and_etc_masks_usr() {
    let fixture = tempfile::tempdir().unwrap();
    let usr = fixture.path().join("usr");
    let etc = fixture.path().join("etc");
    fs::create_dir_all(&usr).unwrap();
    fs::create_dir_all(&etc).unwrap();
    for (dir, name) in [
        (&usr, "50-vendor.repo"),
        (&usr, "99-config_manager.repo"),
        (&etc, "99-config_manager.repo"),
        (&etc, "10-lab.repo"),
        (&etc, "notes.txt"),
    ] {
        fs::write(dir.join(name), b"").unwrap();
    }
    let missing = fixture.path().join("missing");
    assert_eq!(
        dnf_override_files(&[&usr, &etc, &missing]),
        [etc.join("10-lab.repo"), usr.join("50-vendor.repo"), etc.join("99-config_manager.repo")]
    );
}

#[test]
fn enrollment_reads_the_source_for_the_package_manager() {
    let fixture = tempfile::tempdir().unwrap();
    let apt = fixture.path().join("rex-ox.sources");
    let dnf = fixture.path().join("rex-ox.repo");
    let usr = fixture.path().join("usr-overrides");
    let etc = fixture.path().join("etc-overrides");
    let overrides = [usr.as_path(), etc.as_path()];
    let sources = Sources { apt: &apt, dnf: &dnf, dnf_overrides: &overrides };
    assert!(!enrolled(Manager::Apt, &sources), "no source file");
    fs::write(&apt, APT_DEFAULT).unwrap();
    fs::write(&dnf, DNF_DEFAULT).unwrap();
    assert!(enrolled(Manager::Apt, &sources));
    assert!(enrolled(Manager::Dnf, &sources));
    fs::create_dir_all(&etc).unwrap();
    fs::write(etc.join("99-config_manager.repo"), "[rex-ox]\nenabled=0\n").unwrap();
    assert!(!enrolled(Manager::Dnf, &sources), "dnf5 config-manager disabled it");
    fs::create_dir_all(&usr).unwrap();
    fs::write(usr.join("99-config_manager.repo"), "[rex-ox]\nenabled=1\n").unwrap();
    assert!(!enrolled(Manager::Dnf, &sources), "the /etc file masks the vendor file of the same name");
    fs::write(etc.join("99-zz-lab.repo"), "[rex-ox]\nenabled=1\n").unwrap();
    assert!(enrolled(Manager::Dnf, &sources), "a later override re-enables it");
    fs::remove_file(etc.join("99-config_manager.repo")).unwrap();
    fs::remove_file(etc.join("99-zz-lab.repo")).unwrap();
    fs::remove_file(&dnf).unwrap();
    assert!(!enrolled(Manager::Dnf, &sources), "an APT source does not enrol an RPM install");
    fs::create_dir(&dnf).unwrap();
    assert!(!enrolled(Manager::Dnf, &sources), "a directory is not a repository file");
    fs::remove_dir(&dnf).unwrap();
    let managed = fixture.path().join("managed.repo");
    fs::write(&managed, DNF_DEFAULT).unwrap();
    symlink(&managed, &dnf).unwrap();
    assert!(enrolled(Manager::Dnf, &sources), "DNF follows a linked repository file");
    fs::write(&apt, APT_DEFAULT.replace("stable", "stable\nEnabled: no")).unwrap();
    assert!(!enrolled(Manager::Apt, &sources), "a disabled source is not enrolment");
}

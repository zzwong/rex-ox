use std::os::unix::fs::symlink;

use sha2::{Digest, Sha256};

use super::*;

#[test]
fn current_one_line_tarball_matches_the_marker_and_command_roots() {
    let fixture = tempfile::tempdir().unwrap();
    let home = fixture.path().canonicalize().unwrap();
    let alias = home.join("home-alias");
    symlink(&home, &alias).unwrap();
    let roots = Roots::new(&alias, None, None).unwrap();
    assert_eq!(roots.bin, home.join(".local/bin"));
    assert_eq!(roots.store, home.join(".local/share").join(STORE));
    let release = roots.store.join("release.a1B2c3D4");
    let gui = release.join("bin/rex-gui");
    let payload = release.join(".payload.sha256");
    let mut record = String::new();
    for item in PAYLOAD {
        use std::fmt::Write;
        let contents = format!("Lab Alpha: {item}\n");
        let file = release.join(item);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, &contents).unwrap();
        for byte in Sha256::digest(contents.as_bytes()) {
            write!(&mut record, "{byte:02x}").unwrap();
        }
        writeln!(&mut record, "  {item}").unwrap();
    }
    fs::write(&payload, &record).unwrap();
    fs::create_dir_all(&roots.bin).unwrap();
    fs::write(roots.store.join("bin-root"), format!("{}\n", roots.bin.display())).unwrap();
    symlink("release.a1B2c3D4", roots.store.join("current")).unwrap();
    symlink(roots.store.join("current/bin/rex-gui"), roots.bin.join("rex-gui")).unwrap();
    let running = roots.bin.join("rex-gui").canonicalize().unwrap();
    assert_eq!(running, gui);
    assert!(roots.is_one_line_tarball(&running));
    assert!(!roots.is_one_line_tarball(&home.join(".rex-ox-releases-v1/object-123/bin/rex-gui")));
    let other_installer = roots.bin.join(".rex-ox-install-v1.json");
    fs::write(&other_installer, b"{}\n").unwrap();
    assert!(!roots.is_one_line_tarball(&running), "the one-line installer refuses conflicting records");
    fs::remove_file(other_installer).unwrap();
    fs::remove_file(&payload).unwrap();
    assert!(!roots.is_one_line_tarball(&running));
    fs::write(&payload, &record).unwrap();
    let conflict = roots.bin.join("rex-tui");
    fs::write(&conflict, b"another copy").unwrap();
    assert!(!roots.is_one_line_tarball(&running), "the command would refuse a conflicting destination");
    fs::remove_file(conflict).unwrap();
    let applications = roots.store.parent().unwrap().join("applications");
    let moved = home.join("other-applications");
    fs::create_dir(&moved).unwrap();
    symlink(roots.store.join("current").join(PAYLOAD[2]), moved.join("io.github.zzwong.RexOx.desktop")).unwrap();
    symlink(&moved, &applications).unwrap();
    assert!(!roots.is_one_line_tarball(&running), "a destination behind a symlink is not safe");
    fs::remove_file(applications).unwrap();
    fs::remove_file(release.join("bin/rex-tui")).unwrap();
    assert!(!roots.is_one_line_tarball(&running), "both clients must be present");
    fs::write(release.join("bin/rex-tui"), b"Lab Alpha: bin/rex-tui\n").unwrap();

    let different_bin = home.join("alternate-bin");
    let different_roots = Roots::new(&home, Some(different_bin.as_os_str()), None).unwrap();
    assert!(!different_roots.is_one_line_tarball(&running));
    let different_data = home.join("alternate-data");
    let different_roots = Roots::new(&home, None, Some(different_data.as_os_str())).unwrap();
    assert!(!different_roots.is_one_line_tarball(&running));
    let different_current = roots.store.join("release.01234567/bin/rex-gui");
    fs::create_dir_all(different_current.parent().unwrap()).unwrap();
    fs::write(&different_current, b"Lab Alpha previous client").unwrap();
    assert!(!roots.is_one_line_tarball(&different_current));

    fs::remove_file(roots.store.join("current")).unwrap();
    symlink(roots.store.join("release.a1B2c3D4"), roots.store.join("current")).unwrap();
    assert!(!roots.is_one_line_tarball(&running), "the installer expects a relative selector");
    fs::remove_file(roots.store.join("current")).unwrap();
    symlink("release.a1B2c3D4", roots.store.join("current")).unwrap();
    fs::write(roots.store.join("bin-root"), b"/wrong/roots\n").unwrap();
    assert!(!roots.is_one_line_tarball(&running));
}

#[test]
fn native_command_matches_the_installer_distro_and_manager() {
    let fixture = tempfile::tempdir().unwrap();
    let os_release = fixture.path().join("os-release");
    let roots = Roots::new(fixture.path(), None, None).unwrap();
    let exe = Path::new(NATIVE_GUI);
    for (text, atomic, deb, rpm) in [
        ("NAME=Lab Alpha\nID=ubuntu\nID_LIKE=debian\n", false, true, false),
        ("ID='debian'\n", false, true, false),
        ("ID=\"fedora\"\n", false, false, true),
        ("ID=fedora\n", true, false, false),
        ("ID=arch\n", false, false, false),
        ("ID=example\nID_LIKE=ubuntu debian\n", false, false, false),
        ("ID=fedora-test\nID_LIKE=fedora\n", false, false, false),
        ("ID=example\nID=debian\n", false, false, false),
        ("ID=Debian\n", false, false, false),
        ("ID=ubuntu \n", false, false, false),
        ("ID_LIKE=fedora\n", false, false, false),
    ] {
        fs::write(&os_release, text).unwrap();
        let bytes = read_regular(&os_release, true).unwrap();
        assert_eq!(roots.native_target(&Kind::Dpkg, exe, &bytes, atomic), deb, "{text}");
        assert_eq!(roots.native_target(&Kind::Rpm, exe, &bytes, atomic), rpm, "{text}");
    }
    assert!(!roots.native_target(&Kind::Dpkg, Path::new("/opt/rex-gui"), b"ID=ubuntu\n", false));
    fs::create_dir_all(&roots.store).unwrap();
    symlink("possibly-missing", roots.store.join("current")).unwrap();
    assert!(!roots.native_target(&Kind::Dpkg, exe, b"ID=ubuntu\n", false), "a tarball selector takes precedence");
    assert!(!roots.native_target(&Kind::Rpm, exe, b"ID=fedora\n", false));
}

#[test]
fn native_versions_must_be_accepted_by_the_installer() {
    for (prefix, release) in [("installed\n", "1.2.3-1"), ("", "1.2.3")] {
        assert!(native_version(format!("{prefix}{release}\n").as_bytes(), prefix.as_bytes()));
        for unsupported in ["1:1.2.3-1", "1.02.3", "1.2.12345678901", "1.2.3~rc1", "junk", "1.2.3\n2.3.4"] {
            assert!(!native_version(format!("{prefix}{unsupported}\n").as_bytes(), prefix.as_bytes()));
        }
    }
    assert!(!native_version(b"half-configured\n1.2.3\n", b"installed\n"));
    assert!(!native_version(b"some-other-package\n1.2.3\n", b"rex-ox\n"));
}

#[test]
fn debian_owner_must_be_the_rex_ox_package() {
    assert!(dpkg_owner(b"rex-ox: /usr/bin/rex-gui\n"));
    assert!(dpkg_owner(b"rex-ox:amd64: /usr/bin/rex-gui\n"));
    assert!(!dpkg_owner(b"lab-other: /usr/bin/rex-gui\n"));
    assert!(!dpkg_owner(b"rex-ox-extra: /usr/bin/rex-gui\n"));
    assert!(!dpkg_owner(b"rex-ox: /opt/rex-gui\n"));
    assert!(!dpkg_owner(b"diversion by lab-other: /usr/bin/rex-gui\nrex-ox: /usr/bin/rex-gui\n"));
}

const APT_DEFAULT: &str = "Types: deb\nURIs: https://zzwong.github.io/rex-ox/apt\nSuites: stable\nComponents: main\nSigned-By: /etc/apt/keyrings/rex-ox.asc\n";
const DNF_DEFAULT: &str = "[rex-ox]\nname=Rex Ox\nbaseurl=https://zzwong.github.io/rex-ox/rpm/$basearch\nenabled=1\nrepo_gpgcheck=1\ngpgcheck=0\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-rex-ox\nauto_import_local_keys=1\n";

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
    assert!(dnf_repo_enabled(DNF_DEFAULT.as_bytes()));
    for accepted in [
        "[rex-ox]\nbaseurl = https://zzwong.github.io/rex-ox/rpm/$basearch/\n",
        "; Lab Alpha\n[lab-alpha]\nbaseurl=https://example.invalid/rpm\nenabled=1\n[rex-ox]\nbaseurl=https://example.invalid/rpm,https://zzwong.github.io/rex-ox/rpm/$basearch\nenabled=True\n",
        "[rex-ox]\nbaseurl=https://example.invalid/rpm\n  https://zzwong.github.io/rex-ox/rpm/$basearch\n",
    ] {
        assert!(dnf_repo_enabled(accepted.as_bytes()), "{accepted}");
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
        assert!(!dnf_repo_enabled(rejected.as_bytes()), "{rejected}");
    }
}

#[test]
fn enrollment_reads_the_source_for_the_package_manager() {
    let fixture = tempfile::tempdir().unwrap();
    let apt = fixture.path().join("rex-ox.sources");
    let dnf = fixture.path().join("rex-ox.repo");
    assert!(!enrolled(&Kind::Dpkg, &apt, &dnf), "no source file");
    fs::write(&apt, APT_DEFAULT).unwrap();
    fs::write(&dnf, DNF_DEFAULT).unwrap();
    assert!(enrolled(&Kind::Dpkg, &apt, &dnf));
    assert!(enrolled(&Kind::Rpm, &apt, &dnf));
    for kind in [Kind::Pacman, Kind::Unknown, Kind::Unmanaged, Kind::Generation, Kind::Flatpak] {
        assert!(!enrolled(&kind, &apt, &dnf), "{kind:?}");
    }
    fs::remove_file(&dnf).unwrap();
    assert!(!enrolled(&Kind::Rpm, &apt, &dnf), "an APT source does not enrol an RPM install");
    fs::create_dir(&dnf).unwrap();
    assert!(!enrolled(&Kind::Rpm, &apt, &dnf), "a directory is not a repository file");
    fs::remove_dir(&dnf).unwrap();
    let managed = fixture.path().join("managed.repo");
    fs::write(&managed, DNF_DEFAULT).unwrap();
    symlink(&managed, &dnf).unwrap();
    assert!(enrolled(&Kind::Rpm, &apt, &dnf), "DNF follows a linked repository file");
    fs::write(&apt, APT_DEFAULT.replace("stable", "stable\nEnabled: no")).unwrap();
    assert!(!enrolled(&Kind::Dpkg, &apt, &dnf), "a disabled source is not enrolment");
}

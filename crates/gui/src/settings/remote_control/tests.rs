use super::*;

const THIS: &str = "/lab/local.sock";
const BUILD: &str = "ssh://build/lab/local.sock";

fn profile(path: &Path, global: Option<bool>) {
    let mut root = json!({"remote_hosts": [{"id": "build", "name": "Build", "address": BUILD}]});
    if let Some(global) = global {
        root["remote_control"] = json!(global);
    }
    std::fs::write(path, root.to_string()).unwrap();
    Settings::migrate_script_questions(path).unwrap();
}

fn granted(settings: &Settings, server: &str) -> bool {
    settings.remote_control_source(THIS, server).is_some_and(|h| settings.remote_control_granted(&h))
}

#[test]
fn only_old_explicit_true_grandfathers_this_computer_and_claims_the_notice() {
    let dir = tempfile::tempdir().unwrap();
    for global in [Some(true), Some(false), None] {
        let path = dir.path().join("settings.json");
        profile(&path, global);
        let expected = global == Some(true);
        assert!(!granted(&Settings::load_from_path(&path), THIS));
        assert_eq!(migrate(&path, THIS).unwrap(), expected);
        let settings = Settings::load_from_path(&path);
        assert_eq!(settings.remote_control, expected);
        assert_eq!(granted(&settings, THIS), expected);
        for remote in [BUILD, "ssh://build", "/lab/other.sock", "https://unsaved.test"] {
            assert!(!granted(&settings, remote), "{remote}");
        }
        let before = std::fs::read(&path).unwrap();
        assert!(!migrate(&path, THIS).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[test]
fn a_new_profile_switch_and_host_grant_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    assert!(!migrate(&path, THIS).unwrap());
    assert!(!path.exists());
    let base = Settings::default();
    let mut edit = base.clone();
    edit.remote_control = true;
    let global = edit.save_changes_to_path(&base, &path).unwrap();
    assert!(!migrate(&path, THIS).unwrap());
    assert!(!granted(&global, THIS));
    let local = global.remote_control_host(THIS, None).unwrap();
    let allowed = Settings::set_remote_control_grant(&path, &local, true).unwrap();
    assert!(granted(&allowed, THIS));
    let mut off = allowed.clone();
    off.remote_control = false;
    assert!(granted(&off.save_changes_to_path(&allowed, &path).unwrap(), THIS));
    assert!(!Settings::load_from_path(&path).remote_control);
    assert!(!granted(&Settings::set_remote_control_grant(&path, &local, false).unwrap(), THIS));
}

#[test]
fn migration_skips_a_missing_profile_but_rejects_a_dangling_symlink() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    assert!(!migrate(&path, THIS).unwrap());
    assert!(!path.with_extension("lock").exists());

    let target = Path::new("missing.json");
    std::os::unix::fs::symlink(target, &path).unwrap();
    assert_eq!(migrate(&path, THIS).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert_eq!(std::fs::read_link(&path).unwrap(), target);
    assert!(!dir.path().join(target).exists());
}

#[test]
fn a_rename_preserves_the_grant_but_replacing_an_address_never_does() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    profile(&path, Some(true));
    migrate(&path, THIS).unwrap();
    let host = Settings::load_from_path(&path).remote_control_source(THIS, BUILD).unwrap();
    Settings::set_remote_control_grant(&path, &host, true).unwrap();
    let rename = Settings::update_remote_hosts(&path, |rows| {
        rows[0].name = "Build machine".into();
        Ok(())
    })
    .unwrap();
    assert_eq!(rename.remote_control_source(THIS, BUILD).as_ref(), Some(&host));
    assert!(granted(&rename, BUILD));
    for address in ["ssh://other/lab/local.sock", BUILD] {
        let replaced = Settings::update_remote_hosts(&path, |rows| {
            rows[0].address = address.into();
            Ok(())
        })
        .unwrap();
        assert!(!granted(&replaced, address));
        assert!(Settings::set_remote_control_grant(&path, &host, true).is_err());
    }
}

#[test]
fn removing_and_readding_the_same_row_invalidates_a_stale_toggle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    profile(&path, Some(true));
    migrate(&path, THIS).unwrap();
    let before = Settings::load_from_path(&path);
    let old = before.remote_control_source(THIS, BUILD).unwrap();
    Settings::set_remote_control_grant(&path, &old, true).unwrap();
    Settings::update_remote_hosts(&path, |hosts| {
        hosts.clear();
        Ok(())
    })
    .unwrap();
    let new = Settings::update_remote_hosts(&path, |hosts| {
        hosts.push(before.remote_hosts[0].clone());
        Ok(())
    })
    .unwrap();
    assert_ne!(new.remote_control_source(THIS, BUILD).as_ref(), Some(&old));
    assert!(!granted(&new, BUILD));
    assert!(Settings::set_remote_control_grant(&path, &old, true).is_err());
}

#[test]
fn duplicate_endpoints_or_ids_clear_the_grant_even_after_disambiguation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for (id, address) in [("duplicate", BUILD), ("build", "ssh://other/lab/local.sock")] {
        profile(&path, Some(true));
        migrate(&path, THIS).unwrap();
        let host = Settings::load_from_path(&path).remote_control_source(THIS, BUILD).unwrap();
        Settings::set_remote_control_grant(&path, &host, true).unwrap();
        let duplicate = RemoteHost::from_json(&json!({"id": id, "name": "Duplicate", "address": address})).unwrap();
        let ambiguous = Settings::update_remote_hosts(&path, |rows| {
            rows.push(duplicate);
            Ok(())
        })
        .unwrap();
        assert!(ambiguous.remote_control_source(THIS, BUILD).is_none());
        assert!(Settings::set_remote_control_grant(&path, &host, true).is_err());
        let separate = Settings::update_remote_hosts(&path, |rows| {
            rows.pop();
            Ok(())
        })
        .unwrap();
        assert!(!granted(&separate, BUILD));
    }
}

#[test]
fn a_stale_settings_edit_does_not_undo_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    profile(&path, Some(true));
    migrate(&path, THIS).unwrap();
    let host = Settings::load_from_path(&path).remote_control_source(THIS, BUILD).unwrap();
    let allowed = Settings::set_remote_control_grant(&path, &host, true).unwrap();
    Settings::set_remote_control_grant(&path, &host, false).unwrap();
    let mut stale = allowed.clone();
    stale.remote_hosts[0].name = "Renamed in another window".into();
    stale.font_size = Some(24.0);
    let merged = stale.save_changes_to_path(&allowed, &path).unwrap();
    assert!(!granted(&merged, BUILD));
    assert_eq!(merged.remote_hosts[0].name, "Renamed in another window");
    assert_eq!(merged.font_size, Some(24.0));
}

#[test]
fn an_ssh_control_connection_uses_the_saved_destination_not_its_forwarded_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    profile(&path, Some(false));
    migrate(&path, THIS).unwrap();
    let settings = Settings::load_from_path(&path);
    let host = settings.remote_control_source(THIS, BUILD).unwrap();
    assert_ne!(settings.remote_control_source(THIS, THIS).as_ref(), Some(&host));
    let updated = Settings::set_remote_control_grant(&path, &host, true).unwrap();
    assert!(granted(&updated, BUILD));
    assert!(!granted(&updated, THIS));
    for alias in ["ssh://BUILD/lab/local.sock", "ssh://build:22/lab/local.sock", "http://127.0.0.1:54321"] {
        assert!(!granted(&updated, alias), "{alias}");
    }
}

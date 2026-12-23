use super::*;

#[test]
fn refused_saved_hosts_load_without_rewriting_the_profile() {
    use rex_core::server::{AddressRefusal, address_refusal};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let contents = br#"{"remote_hosts":[
        {"id":"credentials","name":"Build","address":"https://SYNTHETIC_USER:SYNTHETIC_PASS@fixture.invalid:8443"},
        {"id":"query","name":"Lab","address":"https://fixture.invalid?token=SYNTHETIC_QUERY"}
    ], "remote_control": true, "script_questions_version": 1, "remote_control_grants_version": 1}"#;
    fs::write(&path, contents).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!remote_control::migrate(&path, "/var/tmp/fixture.sock").unwrap());
    let loaded = Settings::load_from_path(&path);
    let refusals: Vec<_> = loaded.remote_hosts.iter().map(|row| address_refusal(&row.address)).collect();
    assert_eq!(refusals, [Some(AddressRefusal::Credentials), Some(AddressRefusal::Query)]);
    assert_eq!(fs::read(&path).unwrap(), contents);
}

#[test]
fn refused_saved_hosts_do_not_block_legacy_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let local = "/var/tmp/fixture.sock";
    let addresses = ["https://fixture.invalid:8443", "https://SYNTHETIC_USER@fixture.invalid"];
    let contents = json!({"remote_control": true, "remote_hosts": [
        {"id":"valid", "name":"Lab", "address": addresses[0]},
        {"id":"refused", "name":"Build", "address": addresses[1], "allow_script_questions": true, "extra": 42}
    ]});
    fs::write(&path, contents.to_string()).unwrap();

    Settings::migrate_script_questions(&path).unwrap();
    let script_migrated = Settings::load_from_path(&path);
    assert!(script_migrated.remote_hosts[0].allow_script_questions);
    assert!(!script_migrated.remote_hosts[1].allow_script_questions);
    assert!(remote_control::migrate(&path, local).unwrap());
    let loaded = Settings::load_from_path(&path);
    let local_grant = loaded.remote_control_host(local, None).unwrap();
    assert!(loaded.remote_control_granted(&local_grant));
    assert!(loaded.remote_control_host(local, Some(&loaded.remote_hosts[1])).is_none());
    let raw = raw_settings(&path);
    for (index, address) in addresses.into_iter().enumerate() {
        assert_eq!(raw["remote_hosts"][index]["address"], address);
        assert_eq!(loaded.remote_hosts[index].address, address);
    }
    assert_eq!(raw["remote_hosts"][1]["extra"], 42);

    let migrated = fs::read(&path).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!remote_control::migrate(&path, local).unwrap());
    assert_eq!(fs::read(&path).unwrap(), migrated);

    let valid = &loaded.remote_hosts[0];
    let edited = Settings::set_script_questions(&path, Some(valid), false).unwrap();
    assert!(!edited.remote_hosts[0].allow_script_questions);
    let remote_grant = edited.remote_control_host(local, Some(&edited.remote_hosts[0])).unwrap();
    assert!(
        Settings::set_remote_control_grant(&path, &remote_grant, true).unwrap().remote_control_granted(&remote_grant)
    );
}

#[test]
fn script_questions_migrate_old_rows_once_and_preserve_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut raw = json!({"opaque": [1, 2], "remote_hosts": [
        {"id":"local", "name":"Local", "address":"/lab/studio.sock", "future":42},
        {"id":"home", "name":"Shared", "address":"studio.example.test", "home_key":"/lab/home.sock", "paused":true},
        {"id":"denied", "name":"Denied", "address":"denied.example.test", "allow_script_questions":false},
        {"id":"invalid", "name":"Invalid flag", "address":"invalid.example.test", "allow_script_questions":"true"}
    ]});
    fs::write(&path, raw.to_string()).unwrap();
    assert!(Settings::load_from_path(&path).remote_hosts.iter().all(|h| !h.allow_script_questions));
    Settings::migrate_script_questions(&path).unwrap();
    let migrated = Value::Object(read_root_checked(&path).unwrap());
    raw[SCRIPT_QUESTIONS_VERSION] = json!(1);
    raw["remote_hosts"][0][SCRIPT_QUESTIONS_ENDPOINT] = json!("unix:///lab/studio.sock");
    raw["remote_hosts"][1][SCRIPT_QUESTIONS_ENDPOINT] = json!("https://studio.example.test");
    for (i, row) in raw["remote_hosts"].as_array_mut().unwrap().iter_mut().enumerate() {
        let identity = migrated["remote_hosts"][i][SCRIPT_QUESTIONS_IDENTITY].as_str().unwrap();
        assert!(!identity.is_empty());
        let row = row.as_object_mut().unwrap();
        row.remove(LEGACY_ALLOW_SCRIPT_QUESTIONS);
        row.insert(SCRIPT_QUESTIONS_IDENTITY.into(), json!(identity));
    }
    let mut raw = with_default_opacities(raw);
    assert_eq!(migrated, raw);

    raw["remote_hosts"].as_array_mut().unwrap().push(json!({
        "id":"later", "name":"Later", "address":"later.example.test"
    }));
    fs::write(&path, raw.to_string()).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
    let restarted = Settings::load_from_path(&path);
    assert!(restarted.local_allow_script_questions);
    assert_eq!(
        restarted.remote_hosts.iter().map(|h| h.allow_script_questions).collect::<Vec<_>>(),
        [true, true, false, false, false]
    );
}

#[test]
fn script_questions_fresh_profile_stamps_first_write_and_new_hosts_start_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!path.exists());
    assert!(Settings::load_from_path(&path).local_allow_script_questions);

    let host = RemoteHost::from_json(&json!({
        "id":"new", "name":"New", "address":"new.example.test", "allow_script_questions":true
    }))
    .unwrap();
    let saved = Settings::update_remote_hosts(&path, |rows| {
        rows.push(host);
        Ok(())
    })
    .unwrap();
    assert!(!saved.remote_hosts[0].allow_script_questions);
    assert_eq!(read_root_checked(&path).unwrap()[SCRIPT_QUESTIONS_VERSION], 1);
    Settings::migrate_script_questions(&path).unwrap();
    assert_eq!(saved, Settings::load_from_path(&path));
}

#[test]
fn script_questions_toggle_changes_only_the_selected_permission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
            &path,
            json!({"script_questions_version":1, "future":7, "remote_hosts": [
                {"id":"studio", "name":"Studio", "address":"studio.example.test", "future":2},
                {"id":"build", "name":"Build", "address":"build.example.test", "script_questions_endpoint":"https://build.example.test"}
            ]})
            .to_string(),
        )
        .unwrap();
    let mut expected = with_default_opacities(raw_settings(&path));
    let before = Settings::load_from_path(&path);
    let saved = Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).unwrap();
    expected["remote_hosts"][0][SCRIPT_QUESTIONS_ENDPOINT] = json!("https://studio.example.test");
    assert_eq!(Value::Object(read_root_checked(&path).unwrap()), expected);
    assert!(saved.remote_hosts[0].allow_script_questions);
    assert_eq!(saved.remote_hosts[1], before.remote_hosts[1]);

    assert!(!Settings::set_script_questions(&path, None, false).unwrap().local_allow_script_questions);
    expected[LOCAL_ALLOW_SCRIPT_QUESTIONS] = json!(false);
    assert_eq!(Value::Object(read_root_checked(&path).unwrap()), expected);
    assert!(!Settings::load_from_path(&path).local_allow_script_questions);
}

#[test]
fn script_questions_edits_preserve_consent_only_for_the_same_row_and_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test", "future":7},
            {"id":"build", "name":"Build", "address":"build.example.test"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let original = Settings::load_from_path(&path);
    let mut renamed = original.clone();
    assert!(renamed.edit_remote_host_locally(
        "studio",
        "Renamed".into(),
        "wss://STUDIO.example.test:443/".into(),
        HostIcon::Cloud
    ));
    assert_eq!(renamed.move_remote_host(0, 1), Some(1));
    let renamed = renamed.save_changes_to_path(&original, &path).unwrap();
    assert!(renamed.remote_hosts[1].allow_script_questions);
    assert_eq!(renamed.remote_hosts[1].name, "Renamed");
    assert_eq!(Value::Object(read_root_checked(&path).unwrap())["remote_hosts"][1]["future"], 7);

    let mut changed = renamed.clone();
    assert!(changed.edit_remote_host_locally(
        "studio",
        "Replacement".into(),
        "other.example.test".into(),
        HostIcon::Cloud
    ));
    let replaced = changed.save_changes_to_path(&renamed, &path).unwrap();
    assert!(!replaced.remote_hosts[1].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&renamed.remote_hosts[1]), true).is_err());
    let mut changed_back = replaced.clone();
    changed_back.remote_hosts[1].address.clone_from(&renamed.remote_hosts[1].address);
    let changed_back = changed_back.save_changes_to_path(&replaced, &path).unwrap();
    assert!(Settings::set_script_questions(&path, Some(&renamed.remote_hosts[1]), true).is_err());

    let mut removed = changed_back.clone();
    let host = removed.remote_hosts.remove(1);
    assert!(removed.save_changes_to_path(&changed_back, &path).unwrap().script_question_host(&host.address).is_none());
    assert!(Settings::set_script_questions(&path, Some(&host), true).is_err());
    let readded = Settings::update_remote_hosts(&path, |hosts| {
        hosts.push(host.clone());
        Ok(())
    })
    .unwrap();
    assert!(!readded.remote_hosts[1].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&host), true).is_err());
    assert!(Settings::set_script_questions(&path, Some(&readded.remote_hosts[1]), true).is_ok());
}

#[test]
fn script_questions_stale_settings_delta_does_not_restore_a_revoked_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let before = Settings::load_from_path(&path);
    Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), false).unwrap();
    let mut edit = before.clone();
    edit.remote_hosts[0].name = "New label".into();
    let merged = edit.save_changes_to_path(&before, &path).unwrap();
    assert_eq!(merged.remote_hosts[0].name, "New label");
    assert!(!merged.remote_hosts[0].allow_script_questions);
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
}

#[test]
fn script_questions_ambiguous_addresses_or_ids_do_not_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for (id, address) in [("studio", "other.example.test"), ("other", "wss://STUDIO.example.test:443/")] {
        let raw = json!({"script_questions_version":1, "remote_hosts":[
            {"id":"studio", "name":"Studio", "address":"studio.example.test", "script_questions_endpoint":"https://studio.example.test"},
            {"id":id, "name":"Other", "address":address, "home_key":"/lab/home.sock"}
        ]});
        fs::write(&path, raw.to_string()).unwrap();
        let before = Settings::load_from_path(&path);
        assert!(before.script_question_host("studio.example.test").is_none());
        assert!(before.remote_hosts.iter().all(|h| !h.allow_script_questions));
        assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
        let saved = Settings::update_remote_hosts(&path, |hosts| {
            hosts.pop();
            Ok(())
        })
        .unwrap();
        assert!(!saved.remote_hosts[0].allow_script_questions);
    }
}

#[test]
fn script_questions_lookup_keeps_unix_and_network_addresses_separate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[
            {"id":"net", "name":"Build", "address":"https://build"},
            {"id":"bare-unix", "name":"Relative", "address":"unix://build"},
            {"id":"dot-unix", "name":"Relative", "address":"./rex.sock"},
            {"id":"absolute", "name":"Absolute", "address":"/lab/rex.sock"}
        ]})
        .to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let settings = Settings::load_from_path(&path);
    assert!(settings.script_question_host("wss://BUILD:443/").unwrap().allow_script_questions);
    assert!(settings.script_question_host("unix:///lab/rex.sock").unwrap().allow_script_questions);
    for (index, address) in [(1, "unix://build"), (2, "./rex.sock")] {
        let host = &settings.remote_hosts[index];
        assert_eq!(host.address, address, "migration must not rewrite relative sockets");
        assert!(settings.script_question_host(address).is_none());
        assert!(!host.allow_script_questions);
        assert!(Settings::set_script_questions(&path, Some(host), true).is_err());
    }
}

#[test]
fn script_questions_grant_stays_with_the_endpoint_when_an_older_writer_moves_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(
        &path,
        json!({"remote_hosts":[{"id":"studio", "name":"Studio", "address":"first.example.test"}]}).to_string(),
    )
    .unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    let before = Settings::load_from_path(&path);
    assert!(before.remote_hosts[0].allow_script_questions);
    let mut raw = Value::Object(read_root_checked(&path).unwrap());

    // The older host editor updates the address but preserves unknown row fields.
    raw["remote_hosts"][0]["address"] = json!("wss://FIRST.example.test:443/");
    fs::write(&path, raw.to_string()).unwrap();
    assert!(Settings::load_from_path(&path).remote_hosts[0].allow_script_questions);
    raw["remote_hosts"][0]["address"] = json!("second.example.test");
    fs::write(&path, raw.to_string()).unwrap();
    let replaced = Settings::load_from_path(&path);
    assert!(!replaced.script_question_host("second.example.test").unwrap().allow_script_questions);
    assert_eq!(replaced.remote_hosts[0].script_questions_identity, before.remote_hosts[0].script_questions_identity);
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());

    // A boolean alone gives no proof of which address was approved.
    raw["remote_hosts"][0].as_object_mut().unwrap().remove(SCRIPT_QUESTIONS_ENDPOINT);
    raw["remote_hosts"][0][LEGACY_ALLOW_SCRIPT_QUESTIONS] = json!(true);
    fs::write(&path, raw.to_string()).unwrap();
    Settings::migrate_script_questions(&path).unwrap();
    assert!(!Settings::load_from_path(&path).remote_hosts[0].allow_script_questions);
}

#[test]
fn script_questions_failed_migration_or_save_does_not_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for invalid in ["[]", "{", r#"{"remote_hosts":[{"name":"Broken"}]}"#] {
        fs::write(&path, invalid).unwrap();
        assert!(Settings::migrate_script_questions(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    let raw = json!({"remote_hosts":[
        {"id":"studio", "name":"Studio", "address":"studio.example.test"},
        {"id":"build", "name":"Build", "address":"build.example.test", "allow_script_questions":true}
    ]});
    fs::write(&path, raw.to_string()).unwrap();
    let lock = lock_settings(&path).unwrap();
    assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let before = Settings::load_from_path(&path);
    assert!(before.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(Settings::set_script_questions(&path, Some(&before.remote_hosts[0]), true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw.to_string());
    drop(lock);

    let mut unrelated = before.clone();
    unrelated.font_family = Some("Fixture".into());
    let saved = unrelated.save_changes_to_path(&before, &path).unwrap();
    assert!(saved.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(!read_root_checked(&path).unwrap().contains_key(SCRIPT_QUESTIONS_VERSION));
}

#[test]
fn script_questions_migration_retry_does_not_grant_to_a_new_host() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, json!({"remote_hosts":[{"id":"old", "name":"Old", "address":"old.example.test"}]}).to_string())
        .unwrap();
    let lock = lock_settings(&path).unwrap();
    assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    drop(lock);

    let new = RemoteHost::from_json(&json!({"id":"new", "name":"New", "address":"new.example.test"})).unwrap();
    let added = Settings::update_remote_hosts(&path, |rows| {
        rows.push(new);
        Ok(())
    })
    .unwrap();
    assert!(added.remote_hosts[1].script_questions_identity.is_some());
    assert!(added.remote_hosts.iter().all(|h| !h.allow_script_questions));
    assert!(!read_root_checked(&path).unwrap().contains_key(SCRIPT_QUESTIONS_VERSION));

    Settings::migrate_script_questions(&path).unwrap();
    let restarted = Settings::load_from_path(&path);
    assert!(restarted.script_question_host("old.example.test").unwrap().allow_script_questions);
    assert!(!restarted.script_question_host("new.example.test").unwrap().allow_script_questions);
}

#[test]
fn a_host_another_writer_removed_stays_removed_even_if_this_one_edited_it() {
    let dir = std::env::temp_dir().join(format!("rex-settings-host-removed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let stored = json!({"remote_hosts": [
        {"id": "studio", "name": "Studio", "address": "https://studio.example.test", "icon": "cloud"}
    ]});
    fs::write(&path, stored.to_string()).unwrap();
    let base = Settings::load_from_path(&path);
    let mut edited = base.clone();
    edited.remote_hosts[0].paused = true;

    // Another window removed the host while this one had the list open.
    fs::write(&path, "{}").unwrap();
    let saved = edited.save_changes_to_path(&base, &path).unwrap();
    let raw: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert!(raw.get("remote_hosts").is_none(), "the edit must not put the host back: {raw}");
    assert!(saved.remote_hosts.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

//! The host and session last on screen, so a launch that names neither can
//! open them again.
//!
//! The record is kept apart from settings.json, which is written by hand,
//! reloaded live while the app runs, and partly shared between hosts.

use std::path::{Path, PathBuf};

use rex_core::{server, session::SessionEntry};
use serde_json::{Value, json};

use crate::{
    settings::{RemoteHost, Settings},
    workspace::Opening,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastSession {
    pub server: String,
    pub session_id: String,
}

/// The server a launch's window connects to, and the session it opens.
pub struct Launch {
    pub server: String,
    pub opening: Opening,
}

pub fn path() -> Option<PathBuf> {
    Some(state_dir()?.join("last-session.json"))
}

/// `$XDG_STATE_HOME/rex-gui`, where this client keeps what it remembers
/// between launches.
pub fn state_dir() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(state.join("rex-gui"))
}

pub fn load() -> Option<LastSession> {
    load_from(&path()?)
}

/// The record in `path`, or none when the file is missing, unreadable or
/// not a record.
pub fn load_from(path: &Path) -> Option<LastSession> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let field = |k: &str| v.get(k)?.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Some(LastSession { server: field("server")?, session_id: field("session_id")? })
}

/// Writes `last` to `path` unless the file holds it already. The write goes
/// through a temporary file, so a crash leaves the old record or the new
/// one; the name carries the process ID because every rex-gui on the
/// account writes here.
pub fn store_at(path: &Path, last: &LastSession) -> std::io::Result<()> {
    if load_from(path).as_ref() == Some(last) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = json!({"server": last.server, "session_id": last.session_id}).to_string() + "\n";
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Whether a window on `server` is one to remember: This Computer or a
/// configured host, never a one-off address given with `-S`.
pub fn recordable(server: &str, local: &str, hosts: &[RemoteHost]) -> bool {
    server::same_server(server, local) || hosts.iter().any(|h| server::same_server(&h.address, server))
}

/// Records that a window shows `session_id` on `server`, if it is a server
/// worth reopening.
pub fn remember(server: &str, session_id: &str, hosts: &[RemoteHost]) {
    if session_id.is_empty() || !recordable(server, &server::local_socket(), hosts) {
        return;
    }
    let Some(path) = path() else { return };
    let last = LastSession { server: server.to_owned(), session_id: session_id.to_owned() };
    if let Err(e) = store_at(&path, &last) {
        eprintln!("rex-gui: could not record the last session in {}: {e}", path.display());
    }
}

/// Where a launch opens. `explicit_server` is the one `-S`, `REX_SERVER`
/// or `REX_SOCKET` named, `target` the session argument, and `local` This
/// Computer's socket.
///
/// An unnamed launch without a settings file opens Welcome. Otherwise, the
/// last session opens if Settings allow it and its server is still configured.
pub fn launch(
    explicit_server: Option<&str>,
    target: Option<String>,
    last: Option<&LastSession>,
    local: &str,
    settings: &Settings,
    has_settings: bool,
) -> Launch {
    let server = explicit_server.unwrap_or(local).to_owned();
    if target.is_none() && !has_settings {
        return Launch { server, opening: Opening::Welcome };
    }
    let reopen = settings.reopen_last_session && target.is_none();
    let last = last.filter(|l| reopen && recordable(&l.server, local, &settings.remote_hosts));
    match (last, explicit_server) {
        (Some(last), None) => {
            Launch { server: last.server.clone(), opening: Opening::Restore(last.session_id.clone()) }
        }
        (Some(last), Some(named)) if server::same_server(named, &last.server) => {
            Launch { server, opening: Opening::Restore(last.session_id.clone()) }
        }
        _ => Launch { server, opening: Opening::Pick(target) },
    }
}

/// The session a restored window shows: the remembered one, else the first.
/// `None` means there are none, and the window makes one named main.
pub fn pick<'s>(sessions: &'s [SessionEntry], session_id: &str) -> Option<&'s SessionEntry> {
    sessions.iter().find(|s| s.id == session_id).or_else(|| sessions.first())
}

/// Whether a window that fails to connect should open This Computer
/// instead: only one reopening a remote host that wasn't named. A server
/// named with `-S` or the environment shows its failure, and This Computer
/// has nowhere to fall back to.
pub fn falls_back(opening: &Opening, server: &str, local_server: &str, named: bool) -> bool {
    !named && matches!(opening, Opening::Restore(_)) && !server::same_server(server, local_server)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::settings::HostIcon;

    const LOCAL: &str = "/run/user/1000/rex/server.sock";
    const FAR: &str = "https://far.example.ts.net";

    fn host(address: &str, paused: bool) -> RemoteHost {
        RemoteHost {
            id: "far".into(),
            name: "Far".into(),
            address: address.into(),
            icon: HostIcon::Server,
            paused,
            home_key: None,
            allow_script_questions: false,
            script_questions_identity: None,
        }
    }

    fn cfg(hosts: &[RemoteHost], reopen: bool) -> Settings {
        Settings { remote_hosts: hosts.to_vec(), reopen_last_session: reopen, ..Settings::default() }
    }

    fn last(server: &str, session_id: &str) -> LastSession {
        LastSession { server: server.into(), session_id: session_id.into() }
    }

    fn entry(id: &str, label: &str) -> SessionEntry {
        SessionEntry { id: id.into(), label: label.into() }
    }

    fn launch(
        server: Option<&str>,
        target: Option<String>,
        last: Option<&LastSession>,
        local: &str,
        settings: &Settings,
    ) -> Launch {
        super::launch(server, target, last, local, settings, true)
    }

    #[test]
    fn only_a_missing_settings_file_opens_welcome() {
        if !crate::workspace::tests::test_workspace_child(
            module_path!(),
            "only_a_missing_settings_file_opens_welcome",
            |_, _| {},
        ) {
            return;
        }
        let path = Settings::settings_path().unwrap();
        let open = || {
            let has_settings = Settings::file_exists();
            let last = has_settings.then(load).flatten();
            super::launch(None, None, last.as_ref(), LOCAL, &Settings::load(), has_settings).opening
        };
        assert_eq!(open(), Opening::Welcome);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{}").unwrap();
        assert_eq!(open(), Opening::Pick(None), "legacy profile");
        store_at(&super::path().unwrap(), &last(LOCAL, "stored")).unwrap();
        Settings { onboarded: false, ..Settings::default() }.save_to_path(&path).unwrap();
        assert_eq!(open(), restore("stored"), "unfinished profile");
        Settings { onboarded: true, ..Settings::default() }.save_to_path(&path).unwrap();
        assert_eq!(open(), restore("stored"), "finished profile");
    }

    fn opens(l: Launch) -> (String, Opening) {
        (l.server, l.opening)
    }

    fn restore(id: &str) -> Opening {
        Opening::Restore(id.into())
    }

    #[test]
    fn a_bare_launch_reopens_the_last_session_on_this_computer() {
        let rec = last(LOCAL, "ab12cd");
        assert_eq!(opens(launch(None, None, Some(&rec), LOCAL, &cfg(&[], true))), (LOCAL.into(), restore("ab12cd")));
    }

    #[test]
    fn a_bare_launch_reopens_a_configured_host() {
        let rec = last(FAR, "ab12cd");
        let hosts = [host("far.example.ts.net", false)];
        assert_eq!(opens(launch(None, None, Some(&rec), LOCAL, &cfg(&hosts, true))), (FAR.into(), restore("ab12cd")));
    }

    #[test]
    fn a_paused_host_is_still_where_the_launch_goes() {
        // The window then shows the host paused, with the session to resume.
        let rec = last(FAR, "ab12cd");
        let hosts = [host(FAR, true)];
        assert_eq!(opens(launch(None, None, Some(&rec), LOCAL, &cfg(&hosts, true))), (FAR.into(), restore("ab12cd")));
    }

    #[test]
    fn a_host_no_longer_configured_is_ignored() {
        let rec = last(FAR, "ab12cd");
        assert_eq!(opens(launch(None, None, Some(&rec), LOCAL, &cfg(&[], true))), (LOCAL.into(), Opening::Pick(None)));
        let hosts = [host("https://elsewhere.example.ts.net", false)];
        assert_eq!(
            opens(launch(None, None, Some(&rec), LOCAL, &cfg(&hosts, true))),
            (LOCAL.into(), Opening::Pick(None))
        );
    }

    #[test]
    fn nothing_remembered_or_the_setting_off_opens_as_before() {
        assert_eq!(opens(launch(None, None, None, LOCAL, &cfg(&[], true))), (LOCAL.into(), Opening::Pick(None)));
        let rec = last(LOCAL, "ab12cd");
        assert_eq!(opens(launch(None, None, Some(&rec), LOCAL, &cfg(&[], false))), (LOCAL.into(), Opening::Pick(None)));
    }

    #[test]
    fn a_named_session_wins() {
        let rec = last(LOCAL, "ab12cd");
        let named = Some("work".to_owned());
        assert_eq!(
            opens(launch(None, named.clone(), Some(&rec), LOCAL, &cfg(&[], true))),
            (LOCAL.into(), Opening::Pick(named.clone()))
        );
        assert_eq!(
            opens(launch(Some(LOCAL), named.clone(), Some(&rec), LOCAL, &cfg(&[], true))),
            (LOCAL.into(), Opening::Pick(named))
        );
    }

    #[test]
    fn a_named_session_wins_over_unfinished_welcome() {
        let settings = cfg(&[], true);
        let wanted = Some("work".into());
        assert_eq!(
            opens(super::launch(None, wanted.clone(), None, LOCAL, &settings, false)),
            (LOCAL.into(), Opening::Pick(wanted))
        );
    }

    #[test]
    fn a_named_server_wins_and_keeps_its_session_only_if_it_is_the_remembered_one() {
        let hosts = [host(FAR, false)];
        let rec = last(FAR, "ab12cd");
        assert_eq!(
            opens(launch(Some(LOCAL), None, Some(&rec), LOCAL, &cfg(&hosts, true))),
            (LOCAL.into(), Opening::Pick(None))
        );
        assert_eq!(
            opens(launch(Some("/var/tmp/one-off.sock"), None, Some(&rec), LOCAL, &cfg(&hosts, true))),
            ("/var/tmp/one-off.sock".into(), Opening::Pick(None))
        );
        // The named spelling is kept, so the window says what was asked for.
        assert_eq!(
            opens(launch(Some("far.example.ts.net/"), None, Some(&rec), LOCAL, &cfg(&hosts, true))),
            ("far.example.ts.net/".into(), restore("ab12cd"))
        );
        assert_eq!(
            opens(launch(Some(FAR), None, Some(&rec), LOCAL, &cfg(&hosts, false))),
            (FAR.into(), Opening::Pick(None))
        );
    }

    #[test]
    fn a_gone_session_falls_back_to_the_first_then_to_a_new_one() {
        let sessions = [entry("aa1111", "one"), entry("bb2222", "two")];
        assert_eq!(pick(&sessions, "bb2222").map(|s| s.id.as_str()), Some("bb2222"));
        assert_eq!(pick(&sessions, "cc3333").map(|s| s.id.as_str()), Some("aa1111"));
        // A label or ID suffix isn't the record; only the exact ID is.
        assert_eq!(pick(&sessions, "two").map(|s| s.id.as_str()), Some("aa1111"));
        assert_eq!(pick(&sessions, "2222").map(|s| s.id.as_str()), Some("aa1111"));
        assert!(pick(&[], "bb2222").is_none());
    }

    #[test]
    fn an_unreachable_remote_host_falls_back_to_this_computer_only_when_reopened() {
        assert!(falls_back(&restore("ab12cd"), FAR, LOCAL, false));
        assert!(!falls_back(&restore("ab12cd"), FAR, LOCAL, true), "a named host shows its failure");
        assert!(!falls_back(&restore("ab12cd"), LOCAL, LOCAL, false));
        assert!(!falls_back(&Opening::Pick(None), FAR, LOCAL, false));
        assert!(!falls_back(&Opening::Pick(Some("work".into())), FAR, LOCAL, false));
        assert!(!falls_back(&Opening::NewSession(Box::default()), FAR, LOCAL, false));
    }

    #[test]
    fn only_this_computer_and_configured_hosts_are_recorded() {
        let hosts = [host(FAR, false)];
        assert!(recordable(&format!("unix://{LOCAL}"), LOCAL, &hosts));
        assert!(recordable("FAR.example.ts.net:443", LOCAL, &hosts));
        assert!(!recordable("/var/tmp/one-off.sock", LOCAL, &hosts));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rex-last-session-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_record_survives_a_round_trip_and_is_rewritten_only_on_change() {
        let dir = scratch("round-trip");
        let path = dir.join("rex-gui/last-session.json");
        assert_eq!(load_from(&path), None);

        let rec = last(FAR, "ab12cd");
        store_at(&path, &rec).unwrap();
        assert_eq!(load_from(&path), Some(rec.clone()));

        let before = fs::metadata(&path).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        store_at(&path, &rec).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);

        let next = last(LOCAL, "ef34gh");
        store_at(&path, &next).unwrap();
        assert_eq!(load_from(&path), Some(next));
        let left: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, ["last-session.json"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaded_state_projects_only_the_server_and_session_id() {
        let dir = scratch("resume-allowlist");
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.json");
        let destination = dir.join("last-session.json");
        let fixture = rex_core::program_resume::stable_r31_fixture();
        fs::write(
            &source,
            json!({"server": LOCAL, "session_id": "session:lab-alpha", "program_resume": fixture}).to_string(),
        )
        .unwrap();
        let loaded = load_from(&source).unwrap();
        assert_eq!(loaded, last(LOCAL, "session:lab-alpha"));
        store_at(&destination, &loaded).unwrap();
        let stored = fs::read_to_string(&destination).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            json!({"server": LOCAL, "session_id": "session:lab-alpha"}),
        );
        for text in [stored, format!("{loaded:?}")] {
            for private in [
                "LAB_FAKE_TOKEN",
                "sk-test-SYNTHETIC-0000",
                "LAB_ALPHA",
                "lab=only",
                "resume-demo",
                "fixture.py",
                "--restored",
                "program_resume",
            ] {
                assert!(!text.contains(private), "{text}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn garbage_reads_as_nothing_remembered_and_is_replaced() {
        let dir = scratch("garbage");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("last-session.json");
        for text in [
            "",
            "not json",
            "[1, 2]",
            "{}",
            r#"{"server": "/s.sock"}"#,
            r#"{"server": 7, "session_id": "ab12cd"}"#,
            r#"{"server": "  ", "session_id": "ab12cd"}"#,
            "\u{0}\u{1}{\"server\"",
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(load_from(&path), None, "{text:?}");
        }
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(load_from(&path), None);

        let rec = last(LOCAL, "ab12cd");
        store_at(&path, &rec).unwrap();
        assert_eq!(load_from(&path), Some(rec));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_in_the_way_reads_as_nothing() {
        let dir = scratch("dir");
        let path = dir.join("last-session.json");
        fs::create_dir_all(&path).unwrap();
        assert_eq!(load_from(&path), None);
        assert!(store_at(&path, &last(LOCAL, "ab12cd")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

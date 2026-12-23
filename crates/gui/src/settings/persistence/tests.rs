//! Regression tests for the settings file transactions and deltas that rex-gui uses to save edits.

use std::fs;

use super::*;
use crate::settings::tests::{OUT_OF_RANGE_CONTROLS, integer_controls};

mod file_safety;
mod script_permissions;
mod settings_merges;
mod settings_values;
mod shortcuts_and_opacity;

fn set_shortcut(settings: &mut Settings, id: &str, keys: Option<&[&str]>) {
    let entry = settings.shortcuts.iter_mut().find(|entry| entry.id == id).unwrap();
    entry.custom_keys = keys.map(|keys| keys.iter().map(|key| (*key).to_owned()).collect());
}

fn shortcut_keys<'a>(settings: &'a Settings, id: &str) -> Vec<&'a str> {
    settings.shortcuts.iter().find(|entry| entry.id == id).unwrap().effective_keys()
}

fn raw_settings(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn with_default_opacities(mut settings: Value) -> Value {
    settings["inactive_content_opacity"] = json!(70);
    settings["inactive_surface_opacity"] = json!(70);
    settings
}

/// Runs a settings transaction that must succeed, waiting while a child forked
/// by another test in this process still holds the writer's lock.
///
/// A fork copies this process's descriptors, and the child keeps its copy of
/// `settings.lock` until it execs. If another thread forked while a save here
/// held the lock, that copy holds it after this test closed every descriptor it
/// took, so the transaction is refused with "try again" while there is no other
/// writer. A refused lock wrote nothing, so the attempt is safe to repeat.
fn save_past_inherited_lock<T>(mut save: impl FnMut() -> Result<T, String>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match save() {
            Ok(value) => return value,
            Err(err) if err.contains("try again") => {
                assert!(Instant::now() < deadline, "a forked child never released the settings lock: {err}");
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => panic!("{err}"),
        }
    }
}

mod writer_fixture {
    use std::{
        io::{Read, Write},
        os::{
            fd::{AsFd, OwnedFd},
            unix::net::UnixStream,
        },
        path::Path,
        process::{Child, Command, Stdio},
        time::Duration,
    };

    const ROLE: &str = "REX_GUI_PERSISTENCE_TEST_WRITER";

    fn with_deadline(socket: UnixStream) -> UnixStream {
        let timeout = Some(Duration::from_secs(10));
        socket.set_read_timeout(timeout).unwrap();
        socket.set_write_timeout(timeout).unwrap();
        socket
    }

    pub(super) fn send(socket: &mut UnixStream, message: u8) {
        socket.write_all(&[message]).unwrap_or_else(|err| panic!("sending {}: {err}", char::from(message)));
    }

    pub(super) fn receive(socket: &mut UnixStream, expected: u8) {
        let mut message = [0];
        socket.read_exact(&mut message).unwrap_or_else(|err| panic!("waiting for {}: {err}", char::from(expected)));
        assert_eq!(char::from(message[0]), char::from(expected));
    }

    pub(super) fn worker() -> Option<(String, UnixStream)> {
        let role = std::env::var(ROLE).ok()?;
        // Stdin holds a bidirectional socket; libtest can still report through stdout/stderr.
        let fd = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
        Some((role, with_deadline(UnixStream::from(fd))))
    }

    pub(super) struct Writer {
        child: Child,
        pub(super) socket: UnixStream,
    }

    impl Writer {
        pub(super) fn spawn(profile: &Path, test: &str, role: &str) -> Self {
            let (parent, worker) = UnixStream::pair().unwrap();
            let socket = with_deadline(parent);
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--test-threads=1", "--nocapture"])
                .env(ROLE, role)
                .env("XDG_CONFIG_HOME", profile)
                .stdin(Stdio::from(OwnedFd::from(worker)))
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self { child, socket }
        }

        pub(super) fn finish(mut self) {
            // The child keeps the original stdin FD open through exit. Bound the
            // wait for EOF before reaping, including if it stalls after its reply.
            assert_eq!(self.socket.read(&mut [0]).expect("waiting for writer to exit"), 0);
            assert!(self.child.wait().unwrap().success());
        }
    }

    impl Drop for Writer {
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
}

fn pretty_settings(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap() + "\n"
}

#[test]
fn stale_settings_edits_merge_across_processes() {
    use writer_fixture::{Writer, receive, send};

    if let Some((role, mut socket)) = writer_fixture::worker() {
        let profile = PathBuf::from(std::env::var_os("XDG_CONFIG_HOME").unwrap());
        let path = profile.join("rex-gui/settings.json");
        let base = Settings::load_from_path_checked(&path).unwrap();
        let mut edited = base.clone();
        match role.as_str() {
            "A" => {
                edited.font_size = Some(24.0);
                set_shortcut(&mut edited, "pane.float", Some(&["Alt+A"]));
                set_shortcut(&mut edited, "tab.next", Some(&["Alt+N"]));
                edited.remote_hosts[0].name = "Studio renamed".into();
                edited.remote_hosts.remove(2);
            }
            "B" => {
                edited.opacity = 0.85;
                set_shortcut(&mut edited, "pane.float", Some(&["Alt+B"]));
                set_shortcut(&mut edited, "pane.close", Some(&["Alt+C"]));
                edited.remote_hosts[1].paused = true;
                edited.remote_hosts[2].name = "Stale rename".into();
            }
            _ => panic!("unknown writer role {role}"),
        }
        send(&mut socket, b'R');
        receive(&mut socket, b'W');
        let saved = edited.save_changes_to_path(&base, &path).unwrap();
        assert_eq!(Settings::load_from_path_checked(&path).unwrap(), saved);
        send(&mut socket, b'S');
        return;
    }

    let profile = tempfile::tempdir().unwrap();
    let path = profile.path().join("rex-gui/settings.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    // Seed shortcut order and host identities so exact bytes do not depend on the registry or row tokens.
    let original = json!({
        "future": {"v": 7},
        "shortcuts": {"future.action": {"keys": []}, "pane.float": "Alt+1", "tab.next": "Alt+2", "pane.close": "Alt+3"},
        "remote_hosts": [
            {"id": "studio", "name": "Studio", "address": "studio.example.test", "script_questions_identity": "studio-row", "future": 2},
            {"id": "build", "name": "Build", "address": "build.example.test", "script_questions_identity": "build-row"},
            {"id": "spare", "name": "Spare", "address": "spare.example.test", "script_questions_identity": "spare-row"}
        ]
    });
    fs::write(&path, pretty_settings(&original)).unwrap();

    let test = "settings::persistence::tests::stale_settings_edits_merge_across_processes";
    let mut a = Writer::spawn(profile.path(), test, "A");
    let mut b = Writer::spawn(profile.path(), test, "B");
    receive(&mut a.socket, b'R');
    receive(&mut b.socket, b'R');
    send(&mut a.socket, b'W');
    receive(&mut a.socket, b'S');
    a.finish();

    let mut expected = original;
    expected["font_size"] = json!(24.0);
    expected["shortcuts"]["pane.float"] = json!("Alt+A");
    expected["shortcuts"]["tab.next"] = json!("Alt+N");
    expected["remote_hosts"][0]["name"] = json!("Studio renamed");
    expected["remote_hosts"].as_array_mut().unwrap().pop();
    let mut expected = with_default_opacities(expected);
    assert_eq!(fs::read_to_string(&path).unwrap(), pretty_settings(&expected), "after A committed");

    send(&mut b.socket, b'W');
    receive(&mut b.socket, b'S');
    b.finish();
    expected["opacity"] = json!(0.85);
    expected["shortcuts"]["pane.float"] = json!("Alt+B");
    expected["shortcuts"]["pane.close"] = json!("Alt+C");
    expected["remote_hosts"][1]["paused"] = json!(true);
    assert_eq!(fs::read_to_string(&path).unwrap(), pretty_settings(&expected), "after stale B committed");
}

#[test]
fn fifo_settings_do_not_block_load_or_merge() {
    use std::{
        io::Read as _,
        os::unix::fs::{FileTypeExt, MetadataExt, symlink},
    };

    use rustix::fs::{CWD, Mode, mkfifoat};
    use writer_fixture::{Writer, send};

    if let Some((role, mut socket)) = writer_fixture::worker() {
        let path = Settings::settings_path().unwrap();
        let base = Settings::default();
        let edit = Settings { font_size: Some(24.0), ..base.clone() };
        match role.as_str() {
            "load" => assert_eq!(Settings::load(), base),
            "checked load" => {
                assert_eq!(Settings::load_from_path_checked(&path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "merge" => {
                assert_eq!(edit.save_changes_to_path(&base, &path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "script questions migration" => {
                assert_eq!(Settings::migrate_script_questions(&path).unwrap_err().kind(), io::ErrorKind::InvalidData)
            }
            "remote control migration" => assert_eq!(
                remote_control::migrate(&path, "/lab/server.sock").unwrap_err().kind(),
                io::ErrorKind::InvalidData
            ),
            _ => panic!("unknown settings operation {role}"),
        }
        send(&mut socket, b'S');
        return;
    }

    let test = "settings::persistence::tests::fifo_settings_do_not_block_load_or_merge";
    // A blocking open in any path must time out even when there's no writer to release it.
    for linked in [false, true] {
        let profile = tempfile::tempdir().unwrap();
        let path = profile.path().join("rex-gui/settings.json");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let fifo = if linked { path.with_extension("fifo") } else { path.clone() };
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        if linked {
            symlink(fifo.file_name().unwrap(), &path).unwrap();
        }
        let entry = fs::symlink_metadata(&path).unwrap();
        let original = fs::metadata(&fifo).unwrap();
        for role in ["load", "checked load", "merge", "script questions migration", "remote control migration"] {
            let mut child = Writer::spawn(profile.path(), test, role);
            child.socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut message = [0];
            child
                .socket
                .read_exact(&mut message)
                .unwrap_or_else(|err| panic!("FIFO (symlink: {linked}), {role}: {err}"));
            assert_eq!(message, [b'S']);
            child.finish();
            assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), entry.ino());
            let target = fs::metadata(&path).unwrap();
            assert!(target.file_type().is_fifo());
            assert_eq!((target.ino(), target.mode()), (original.ino(), original.mode()));
        }
    }
}

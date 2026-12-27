#[path = "../src/startup.rs"]
mod startup;
#[path = "../src/test_socket.rs"]
mod test_socket;

use std::{
    ffi::OsString,
    fs::{self, File},
    io,
    os::unix::{ffi::OsStringExt, net::UnixListener},
    process::Command,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

fn main() {
    const TOKEN: &str = "XDG_ACTIVATION_TOKEN";
    const FIXTURE: &str = "startup-test-token";

    if let Some(expected) = std::env::args().nth(1).and_then(|arg| match arg.as_str() {
        "--fixture-valid" => Some(Some(FIXTURE)),
        "--fixture-invalid" => Some(None),
        _ => None,
    }) {
        // SAFETY: This executable has no test harness and has not started any threads.
        let token = unsafe { startup::take_activation_token() };
        assert_eq!(token.as_deref(), expected);
        assert!(std::env::var_os(TOKEN).is_none());

        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).build().unwrap();
        runtime.block_on(async {
            tokio::spawn(async { assert!(std::env::var_os(TOKEN).is_none()) }).await.unwrap();
        });
        return;
    }

    let exe = std::env::current_exe().unwrap();
    let mut absent = Command::new(&exe);
    assert!(absent.arg("--fixture-invalid").env_remove(TOKEN).status().unwrap().success());
    for (value, scenario) in [
        (OsString::from(FIXTURE), "--fixture-valid"),
        (OsString::new(), "--fixture-invalid"),
        (OsString::from_vec(vec![0xff]), "--fixture-invalid"),
    ] {
        assert!(Command::new(&exe).arg(scenario).env(TOKEN, value).status().unwrap().success());
    }
    println!("startup token: 4 cases passed");
    bare_sender_predicate();
    background_needs_a_relaunch_route();
    version_names_the_linked_libghostty_vt();
    migrates_script_question_permissions_before_connecting();
    restart_child_uses_launcher_gate_without_handoff();
}

fn restart_child_uses_launcher_gate_without_handoff() {
    use rustix::fs::{FlockOperation, flock};
    use std::os::unix::fs::PermissionsExt;

    let profile = test_socket::socket_dir(&["rex-act1-00000000000000000000000000000000/w-000000000000000000000000"]);
    let dir = profile.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let launch = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rex-gui"));
        command
            .env_clear()
            .env("HOME", dir)
            .env("XDG_RUNTIME_DIR", dir)
            .env("REX_RUNTIME_DIR", dir)
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("DISPLAY", "not-a-display")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command
    };
    let mut probe = launch().spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let scope = loop {
        if let Some(scope) = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with("rex-act1-"))
        {
            break Some(scope.path());
        }
        if Instant::now() >= deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = probe.kill();
    probe.wait().unwrap();
    let scope = scope.expect("launcher creates the scope before trying the display");
    let gate = File::open(&scope).unwrap();
    flock(&gate, FlockOperation::LockExclusive).unwrap();
    let listener = UnixListener::bind(scope.join("w-000000000000000000000000")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut launcher = launch().spawn().unwrap();
    let mut restarted = launch().arg("--internal-update-child").spawn().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let launcher_waited = launcher.try_wait().unwrap().is_none();
    let restart_waited = restarted.try_wait().unwrap().is_none();
    let _ = launcher.kill();
    launcher.wait().unwrap();
    drop(gate);
    // Allow time for platform and runtime setup. The queued connection still exposes a timed-out handoff.
    let deadline = Instant::now() + Duration::from_secs(10);
    let exited = loop {
        if restarted.try_wait().unwrap().is_some() {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let _ = restarted.kill();
    restarted.wait().unwrap();
    assert!(launcher_waited && restart_waited, "both launches must wait for the same startup lock");
    assert!(exited, "the restart child must run rather than wait for an old listener");
    assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    println!("restart startup: launcher lock shared, no handoff to an old listener");
}

fn version_names_the_linked_libghostty_vt() {
    let output = Command::new(env!("CARGO_BIN_EXE_rex-gui")).arg("--version").env_clear().output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    let library = format!(
        ") libghostty-vt {} workspace-restore-v1 quiet-restore-v1\n",
        ghostty_vt::build_info::version_string().unwrap()
    );
    assert!(text.starts_with(concat!("rex-gui ", env!("CARGO_PKG_VERSION"), " (")), "{text:?}");
    assert!(text.ends_with(&library) && text.lines().count() == 1, "{text:?}");
    println!("version: {}", text.trim_end());
}

fn bare_sender_predicate() {
    for (args, vars, bare) in [
        (&[][..], &[][..], true),
        (&[], &[("REX_RUNTIME_DIR", "/lab/run")], true),
        (&[], &[("REX_SERVER", ""), ("REX_SOCKET", "/lab/run/server.sock")], false),
        (&[], &[("REX_SERVER", "remote.example.test")], false),
        (&[], &[("REX_SOCKET", "")], false),
        (&[], &[(rex_core::ssh::ASKPASS_SOCKET_ENV, "/lab/ask.sock")], false),
        (&[""], &[], false),
        (&["one"], &[], false),
        (&["-S", ""], &[], false),
        (&["--server", "unix:///lab/server.sock"], &[], false),
        (&["--socket", "/lab/server.sock"], &[], false),
        (&["--settings"], &[], false),
        (&["--settings", "themes"], &[], false),
        (&["--settings=themes"], &[], false),
        (&["--new-process"], &[], false),
        (&["-e", "demo"], &[], false),
        (&["--dir=/lab"], &[], false),
        (&["--title=Lab"], &[], false),
        (&["--app-id=lab.Alpha"], &[], false),
        (&["--help"], &[], false),
        (&["--version"], &[], false),
    ] {
        let args = args.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let env = |k: &str| vars.iter().find(|(key, _)| *key == k).map(|(_, v)| (*v).into());
        let eligible = startup::bare(&args, env);
        assert_eq!(eligible, bare, "{args:?} {vars:?}");
        assert_eq!(startup::background(eligible, true, false, false), bare, "{args:?} {vars:?}");
        assert_eq!(startup::repeatable(&args, env), bare, "{args:?} {vars:?}");
    }
}

fn background_needs_a_relaunch_route() {
    assert!(startup::background(true, true, false, false));
    assert!(!startup::background(true, false, false, false), "no private activation scope");
    assert!(!startup::background(false, true, false, false), "a restart can also hold the gate");
    assert!(!startup::background(true, true, true, false), "visible by default");
    assert!(!startup::background(true, true, false, true), "show the Remote Control notice");
}

fn migrates_script_question_permissions_before_connecting() {
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path();
    let settings_dir = dir.join("config/rex-gui");
    fs::create_dir_all(&settings_dir).unwrap();
    let path = settings_dir.join("settings.json");
    let sockets = test_socket::socket_dir(&["attachment.sock"]);
    let socket = sockets.path().join("attachment.sock");
    let address = format!("unix://{}", dir.join("saved.sock").display());
    fs::write(
        &path,
        json!({"onboarded":true, "show_window_on_launch":false, "remote_hosts":[
            {"id":"saved", "name":"Saved", "address":address},
            {"id":"relative", "name":"Relative", "address":"./rex.sock"}
        ]})
        .to_string(),
    )
    .unwrap();

    // Accept only the connection attempt, not the protocol. This proves the
    // binary got past startup without talking to any Rex server.
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let log = dir.join("stderr");
    let mut child = Command::new(env!("CARGO_BIN_EXE_rex-gui"))
        .arg("-S")
        .arg(&socket)
        .env_clear()
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_RUNTIME_DIR", dir)
        .env("REX_RUNTIME_DIR", dir)
        .env("TMPDIR", dir)
        .env("GPUI_HEADLESS", "1")
        .current_dir(dir)
        .stderr(File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let stop = Instant::now() + Duration::from_secs(10);
    let connected = loop {
        match listener.accept() {
            Ok(peer) => break Ok(peer),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < stop => match child.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Ok(Some(status)) => break Err(format!("rex-gui exited: {status}")),
                Err(err) => break Err(err.to_string()),
            },
            Err(err) => break Err(format!("no startup connection: {err}")),
        }
    };
    // Wait before inspecting the result so a failing assertion never leaves a child running.
    let _ = child.kill();
    child.wait().unwrap();
    let _peer = connected.unwrap_or_else(|err| panic!("{err}\n{}", fs::read_to_string(&log).unwrap()));

    let raw: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(raw["script_questions_version"], 1, "startup must migrate before connecting");
    assert_eq!(raw["remote_hosts"][0]["script_questions_endpoint"], address);
    assert!(raw["remote_hosts"][1].get("script_questions_endpoint").is_none());
    assert_eq!(raw["remote_hosts"][1]["address"], "./rex.sock");
    println!("startup permissions: saved endpoint granted, relative socket unchanged and denied");
}

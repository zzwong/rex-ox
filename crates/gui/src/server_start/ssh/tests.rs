use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::server_start::Untrusted;

const VERSION: &str = r#"{"rex_version": "1.0.1", "platform": "linux_amd64", "api_revision": 31}"#;

/// A check answer from a Linux host where Start Server is available, with
/// `(key, value)` pairs replaced and the version output given.
fn answer(changes: &[(&str, &str)], version: &str) -> Vec<u8> {
    let mut fields = vec![
        ("os", "Linux"),
        ("uid", "1001"),
        ("now", "1796900000"),
        ("runtime", "/run/user/1001"),
        ("runtime_dir", "directory/1001/700/42/99/1796899000"),
        ("folder", "directory/1001/700/42/100/1796899000"),
        ("socket", "absent"),
        ("listener", "no"),
        ("launcher", "/home/lab-alpha/.local/bin/rex"),
        ("launcher_file", "regular file/1001/755/42/200/1796899000"),
        ("kill_user_processes", "no"),
        ("version_exit", "0"),
    ];
    for (key, value) in changes {
        fields.iter_mut().find(|(k, _)| k == key).expect("known key").1 = value;
    }
    let mut out = String::from("rex-start-check\n");
    out.extend(fields.iter().map(|(k, v)| format!("{k}={v}\n")));
    out.push_str("version\n");
    out.push_str(version);
    out.into_bytes()
}

fn lab() -> SshTarget {
    target("ssh://lab-alpha@build-01.example.invalid").unwrap()
}

fn decide_with(changes: &[(&str, &str)]) -> Result<Checked, Unavailable> {
    decide(&lab(), &answer(changes, VERSION))
}

#[test]
fn a_qualified_linux_host_is_ready_with_its_paths_and_build() {
    let checked = decide_with(&[]).unwrap();
    assert_eq!(checked.host, "build-01.example.invalid");
    assert_eq!(checked.socket, "/run/user/1001/rex/server.sock");
    assert_eq!(checked.launcher, "/home/lab-alpha/.local/bin/rex");
    assert_eq!(checked.build, "1.0.1");
    assert!(checked.is_for("ssh://lab-alpha@build-01.example.invalid"));
    assert!(!checked.is_for("ssh://lab-alpha@build-02.example.invalid"));
    // A launcher owned by root is trusted, as locally.
    assert!(decide_with(&[("launcher_file", "regular file/0/755/42/200/1")]).is_ok());
    // Without logind the answer is unknown, which doesn't refuse.
    assert!(decide_with(&[("kill_user_processes", "unknown")]).is_ok());
    // Text a login shell prints before the marker is skipped.
    let mut greeted = b"Welcome to build-01\n".to_vec();
    greeted.extend(answer(&[], VERSION));
    assert!(decide(&lab(), &greeted).is_ok());
}

#[test]
fn a_host_that_ends_a_logins_processes_is_refused() {
    assert_eq!(decide_with(&[("kill_user_processes", "yes")]), Err(Unavailable::KillsLoginProcesses));
}

#[test]
fn only_an_ssh_address_without_a_socket_is_a_target() {
    assert!(target("ssh://build-01.example.invalid").is_some());
    assert!(target(" ssh://lab-alpha@build-01.example.invalid:2222 ").is_some());
    assert!(target("ssh://build-01.example.invalid/").is_some());
    for endpoint in [
        "ssh://build-01.example.invalid/run/user/1001/rex/server.sock",
        "ssh://build-01.example.invalid/var/tmp/lab.sock",
        "unix:///run/user/1001/rex/server.sock",
        "/run/user/1001/rex/server.sock",
        "https://build-01.example.invalid",
        "ssh://-oProxyCommand=x",
    ] {
        assert!(target(endpoint).is_none(), "{endpoint}");
    }
}

#[test]
fn anything_at_the_socket_path_or_listening_without_it_refuses() {
    for socket in
        ["socket/1001/755/42/300/1", "regular file/1001/644/42/300/1", "symbolic link/1001/777/42/300/1", "unreadable"]
    {
        assert_eq!(decide_with(&[("socket", socket)]), Err(Unavailable::Occupied), "{socket}");
    }
    assert_eq!(decide_with(&[("listener", "yes")]), Err(Unavailable::UnlinkedListener));
    assert_eq!(decide_with(&[("listener", "")]), Err(Unavailable::ListenerUnknown));
}

#[test]
fn the_socket_folder_may_be_missing_but_never_shared() {
    // After a reboot only the runtime folder exists; the start makes the rest.
    assert!(decide_with(&[("folder", "absent")]).is_ok());
    for folder in [
        "directory/1002/700/42/100/1",
        "directory/0/755/42/100/1",
        "directory/1001/770/42/100/1",
        "directory/1001/702/42/100/1",
        "symbolic link/1001/777/42/100/1",
    ] {
        assert_eq!(decide_with(&[("folder", folder)]), Err(Unavailable::Directory), "{folder}");
    }
    assert_eq!(decide_with(&[("folder", "unreadable")]), Err(Unavailable::HostAnswer));
    for runtime_dir in ["absent", "directory/1002/700/42/99/1", "directory/1001/777/42/99/1"] {
        assert_eq!(
            decide_with(&[("runtime_dir", runtime_dir), ("folder", "absent")]),
            Err(Unavailable::RuntimeDirectory),
            "{runtime_dir}"
        );
    }
    assert_eq!(decide_with(&[("runtime", "")]), Err(Unavailable::RuntimeDirectory));
}

#[test]
fn the_launcher_must_be_a_trusted_regular_file() {
    assert_eq!(decide_with(&[("launcher_file", "absent")]), Err(Unavailable::NoLauncher));
    assert_eq!(decide_with(&[("launcher", "rex")]), Err(Unavailable::NoLauncher));
    for (file, why) in [
        ("directory/1001/755/42/200/1", Untrusted::NotAFile),
        ("symbolic link/1001/777/42/200/1", Untrusted::NotAFile),
        ("regular file/1001/644/42/200/1", Untrusted::NotExecutable),
        ("regular file/1001/4755/42/200/1", Untrusted::SetId),
        ("regular file/1001/2755/42/200/1", Untrusted::SetId),
        ("regular file/1002/755/42/200/1", Untrusted::ForeignOwner),
        ("regular file/1001/757/42/200/1", Untrusted::Writable),
        ("regular file/1001/775/42/200/1", Untrusted::Writable),
    ] {
        assert_eq!(decide_with(&[("launcher_file", file)]), Err(Unavailable::UntrustedLauncher(why)), "{file}");
    }
}

#[test]
fn only_a_linux_host_with_a_qualified_linux_build_is_ready() {
    assert_eq!(decide_with(&[("os", "Darwin")]), Err(Unavailable::NotLinux));
    let mac = r#"{"rex_version": "1.0.1", "platform": "darwin_arm64", "api_revision": 31}"#;
    assert_eq!(decide(&lab(), &answer(&[], mac)), Err(Unavailable::NotLinux));
    let newer = r#"{"rex_version": "1.0.2-snapshot.3133", "platform": "linux_amd64", "api_revision": 41}"#;
    assert_eq!(decide(&lab(), &answer(&[], newer)), Err(Unavailable::Unqualified("1.0.2-snapshot.3133".into())));
    let wrong_revision = r#"{"rex_version": "1.0.1", "platform": "linux_amd64", "api_revision": 30}"#;
    assert_eq!(decide(&lab(), &answer(&[], wrong_revision)), Err(Unavailable::Unqualified("1.0.1".into())));
}

#[test]
fn oversized_malformed_or_failed_version_output_is_an_unknown_build() {
    let padded = format!("{VERSION}{}", " ".repeat(4097 - VERSION.len()));
    assert_eq!(padded.len(), 4097);
    assert_eq!(decide(&lab(), &answer(&[], &padded)), Err(Unavailable::UnknownBuild));
    assert!(decide(&lab(), &answer(&[], &padded[..4096])).is_ok(), "4096 bytes is within the limit");
    for version in ["", "not json", r#"{"rex_version": "1.0.1", "api_revision": 31}"#, r#"["1.0.1"]"#] {
        assert_eq!(decide(&lab(), &answer(&[], version)), Err(Unavailable::UnknownBuild), "{version}");
    }
    // 124 is timeout's status for a launcher stopped after 2 seconds.
    for exit in ["1", "124", "skipped", ""] {
        assert_eq!(decide_with(&[("version_exit", exit)]), Err(Unavailable::UnknownBuild), "{exit}");
    }
}

#[test]
fn a_malformed_answer_is_refused() {
    let good = answer(&[], VERSION);
    assert!(parse(&good).is_some());
    // Missing, reordered, extra or control-character lines, as a path with a
    // newline would produce.
    let text = String::from_utf8(good.clone()).unwrap();
    for bad in [
        String::new(),
        text.replacen("rex-start-check\n", "", 1),
        text.replacen("uid=1001\n", "", 1),
        text.replacen("os=Linux\nuid=1001\n", "uid=1001\nos=Linux\n", 1),
        text.replacen("runtime=/run/user/1001\n", "runtime=/run/user\n/1001\n", 1),
        text.replacen("runtime=/run/user/1001\n", "runtime=/run/user/1001\r\n", 1),
        text.replacen("version\n", "", 1),
        text.replacen("folder=directory/1001/700/42/100/1796899000", "folder=directory/1001/700", 1),
    ] {
        assert_eq!(decide(&lab(), bad.as_bytes()).map(|_| ()), Err(Unavailable::HostAnswer), "{bad:?}");
    }
    let mut huge = good;
    huge.extend(std::iter::repeat_n(b' ', OUTPUT_LIMIT));
    assert_eq!(decide(&lab(), &huge).map(|_| ()), Err(Unavailable::HostAnswer));
    assert_eq!(entry("regular file/1001/9/1/2/3"), Err(()));
    assert_eq!(entry("regular file/x/755/1/2/3"), Err(()));
}

/// The commands pass through any login shell untouched: one line, single
/// quotes only around the `sh -c` text, and no double quote, backslash,
/// backtick or `!`. Every command substitution is one of the fixed ones;
/// host values reach the start only on standard input.
#[test]
fn the_remote_commands_are_fixed_single_quote_safe_text() {
    let allowed = [
        "$(uname -s)",
        "$(id -u)",
        "$(date +%s)",
        "$(command -v rex)",
        "$(readlink -f -- $l 2>/dev/null)",
        "$(loginctl show-session -p KillUserProcesses --value 2>/dev/null)",
        "$(LC_ALL=C stat -c %u -- $r)",
        "$(LC_ALL=C stat -c %a -- $r)",
        "$(( 0$a & 3090 ))",
        "$(timeout 2 $r --autostart=false version --json </dev/null 2>/dev/null)",
        "$($r --autostart=false version --json </dev/null 2>/dev/null)",
        "$(LC_ALL=C stat -c %F/%u -- $d 2>/dev/null)",
        "$(LC_ALL=C stat -c %a -- $d 2>/dev/null)",
        "$(( 0$a & 18 ))",
        "$(LC_ALL=C stat -c %F/%u/%a/%d/%i/%Y -- $l 2>/dev/null)",
    ];
    for command in [CHECK, START] {
        let body = command.strip_prefix("sh -c '").and_then(|c| c.strip_suffix('\'')).expect("sh -c '...'");
        for c in ['\'', '"', '\\', '`', '!', '\n', '\r'] {
            assert!(!body.contains(c), "{c:?} in {command}");
        }
        for (at, _) in body.match_indices("$(") {
            assert!(allowed.iter().any(|fixed| body[at..].starts_with(fixed)), "{}", &body[at..]);
        }
        assert!(!command.contains("example.invalid") && !command.contains("ssh://"));
        assert!(body.starts_with("set -f; IFS=;"), "no word splitting or globbing of values");
        // The C locale applies to stat alone, never to the launcher.
        assert_eq!(body.matches("LC_ALL").count(), body.matches("LC_ALL=C stat").count());
    }
    assert!(START.contains("$l -S unix://$s --autostart=false server start </dev/null >/dev/null 2>&1 9<&-;"));
    assert!(START.contains("unset LISTEN_FDS LISTEN_PID LISTEN_FDNAMES NOTIFY_SOCKET"));
    assert!(CHECK.contains("${XDG_RUNTIME_DIR:-/run/user/$u}"), "the forward's runtime-directory rule");
}

#[test]
fn the_start_reports_what_the_host_did() {
    let ok = |text: &str| outcome(text.as_bytes(), false, None);
    assert_eq!(ok("launched=1796900000\nexit=0\n"), Ok(Launched { at: 1796900000 }));
    assert_eq!(ok("Welcome\nlaunched=1796900000\nexit=0\n"), Ok(Launched { at: 1796900000 }));
    assert_eq!(ok("launched=1796900000\nexit=255\n"), Err(Failure::Exit(Some(255))));
    assert_eq!(ok("launched=1796900000\n"), Err(Failure::Exit(None)));
    // The connection dropped after the launch: ssh's failure, not a signal.
    let dropped = "ssh: Connection to build-01.example.invalid closed by remote host.";
    assert_eq!(outcome(b"launched=1796900000\n", false, Some(dropped.into())), Err(Failure::Ssh(dropped.into())));
    assert_eq!(outcome(b"launched=1796900000\n", true, None), Err(Failure::StillRunning));
    assert_eq!(outcome(b"", true, None), Err(Failure::TimedOut));
    for (line, failure) in [
        ("occupied", Failure::Occupied),
        ("unlinked", Failure::UnlinkedListener),
        ("changed", Failure::Changed),
        ("busy", Failure::Busy),
        ("folder", Failure::Folder),
    ] {
        assert_eq!(ok(&format!("Welcome\n{line}\n")), Err(failure), "{line}");
    }
    assert_eq!(ok(""), Err(Failure::NoAnswer));
    assert_eq!(ok("launched=soon\nexit=0\n"), Err(Failure::NoAnswer));
    assert_eq!(outcome(b"", false, Some("ssh to x failed".into())), Err(Failure::Ssh("ssh to x failed".into())));
    let launched = Launched { at: 1796900000 };
    assert!(launched.started(UNIX_EPOCH + Duration::from_secs(1796900000)));
    assert!(launched.started(UNIX_EPOCH + Duration::new(1_796_900_000, 250_000_000)));
    assert!(!launched.started(UNIX_EPOCH + Duration::new(1_796_899_999, 900_000_000)));
}

/// A scratch host for running both commands with `sh` the way the login
/// shell hands them over. `PATH` holds only links to the tools they use, so
/// a `rex` installed on the test machine can never be found; the fake one
/// is at `~/.local/bin/rex`.
struct Host {
    dir: tempfile::TempDir,
}

impl Host {
    fn new() -> Self {
        let dir = crate::test_socket::socket_dir(&["run/rex/server.sock"]);
        let path = dir.path();
        let bin = path.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for tool in ["uname", "id", "date", "stat", "readlink", "grep", "head", "mkdir", "flock", "timeout"] {
            if let Some(found) =
                ["/usr/bin", "/bin"].iter().map(|dir| std::path::Path::new(dir).join(tool)).find(|p| p.exists())
            {
                std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
            }
        }
        let local = path.join("home/.local/bin");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(path.join("run/rex")).unwrap();
        for dir in ["run", "run/rex"] {
            std::fs::set_permissions(path.join(dir), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let rex = local.join("rex");
        std::fs::write(
            &rex,
            format!(
                "#!/bin/sh\ncase \"$*\" in *\"version --json\"*) echo '{VERSION}';; *\"server start\"*) \
                 echo \"$* LC_ALL=$LC_ALL\" >> {log}; [ -e /proc/self/fd/9 ] && echo lock-inherited >> {log};; esac\nexit 0\n",
                log = path.join("launches").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&rex, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn path(&self, rest: &str) -> std::path::PathBuf {
        self.dir.path().join(rest)
    }

    fn run(&self, command: &str, input: &str) -> Vec<u8> {
        use std::io::Write;
        let body = command.strip_prefix("sh -c '").unwrap().strip_suffix('\'').unwrap();
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", body])
            .env_clear()
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("LC_ALL", "C.UTF-8")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap().stdout
    }

    fn launches(&self) -> String {
        std::fs::read_to_string(self.path("launches")).unwrap_or_default()
    }
}

#[test]
fn the_commands_run_under_sh() {
    let host = Host::new();
    let rex = host.path("home/.local/bin/rex");
    let out = host.run(CHECK, "");
    let answer = parse(&out).unwrap();
    assert_eq!(answer.fields[3], host.path("run").to_str().unwrap());
    assert_eq!(answer.fields[8], std::fs::canonicalize(&rex).unwrap().to_str().unwrap());
    assert_eq!(answer.fields[11], "0");
    let checked = decide(&lab(), &out).unwrap();
    assert_eq!(checked.socket, host.path("run/rex/server.sock").to_str().unwrap());

    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let launched = outcome(&host.run(START, &input), false, None).unwrap();
    assert!(launched.at > 0);
    // The launcher keeps the caller's locale and doesn't hold the lock.
    assert_eq!(
        host.launches().trim(),
        format!("-S unix://{} --autostart=false server start LC_ALL=C.UTF-8", checked.socket)
    );

    // After a reboot the socket folder is gone: the check allows it and the
    // start makes it private.
    std::fs::remove_file(host.path("launches")).unwrap();
    std::fs::remove_dir(host.path("run/rex")).unwrap();
    assert!(decide(&lab(), &host.run(CHECK, "")).is_ok());
    assert!(outcome(&host.run(START, &input), false, None).is_ok());
    let made = std::fs::symlink_metadata(host.path("run/rex")).unwrap();
    assert!(made.is_dir());
    assert_eq!(made.permissions().mode() & 0o777, 0o700);
    assert_eq!(host.launches().lines().count(), 1);
}

#[test]
fn both_listener_checks_handle_all_three_results_under_errexit() {
    let host = Host::new();
    let table = host.path("run/unix");
    let under_errexit = |command: &str| {
        command.replacen("sh -c '", "sh -c 'set -e; ", 1).replace("/proc/net/unix", "$XDG_RUNTIME_DIR/unix")
    };
    let check = under_errexit(CHECK);
    let start = under_errexit(START);
    let offer = || decide(&lab(), &host.run(&check, ""));

    std::fs::write(&table, "").unwrap();
    let checked = offer().unwrap();
    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let launch = || outcome(&host.run(&start, &input), false, None);
    assert!(launch().is_ok());
    assert_eq!(host.launches().lines().count(), 1);

    std::fs::write(&table, &checked.socket).unwrap();
    assert_eq!(offer(), Err(Unavailable::UnlinkedListener));
    assert_eq!(launch(), Err(Failure::UnlinkedListener));

    std::fs::remove_file(&table).unwrap();
    assert_eq!(offer(), Err(Unavailable::ListenerUnknown));
    assert_eq!(launch(), Err(Failure::ListenerUnknown));
    assert_eq!(host.launches().lines().count(), 1);
}

#[test]
fn an_unreadable_socket_table_blocks_the_offer() {
    let host = Host::new();
    let check = CHECK.replace("/proc/net/unix", "$XDG_RUNTIME_DIR/missing");
    let refusal = decide(&lab(), &host.run(&check, "")).unwrap_err();
    assert_eq!(refusal.message(), "Could not confirm whether a server is listening at the socket.");
}

#[test]
fn an_unreadable_socket_table_after_the_offer_blocks_the_launch() {
    let host = Host::new();
    let checked = decide(&lab(), &host.run(CHECK, "")).unwrap();
    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let start = START.replace("/proc/net/unix", "$XDG_RUNTIME_DIR/missing");
    let result = outcome(&host.run(&start, &input), false, None);
    assert_eq!(host.launches(), "");
    assert_eq!(
        result.unwrap_err().message(),
        "Could not confirm whether a server is listening at the socket. Nothing was started."
    );
}

#[test]
fn the_start_runs_nothing_when_a_check_fails_at_the_host() {
    use std::os::fd::AsFd;
    let host = Host::new();
    let checked = decide(&lab(), &host.run(CHECK, "")).unwrap();
    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let start = |host: &Host| outcome(&host.run(START, &input), false, None);

    // A file at the path.
    std::fs::write(&checked.socket, "").unwrap();
    assert_eq!(start(&host), Err(Failure::Occupied));
    std::fs::remove_file(&checked.socket).unwrap();

    // Another Start Server holds the folder.
    if host.path("bin/flock").exists() {
        let folder = std::fs::File::open(host.path("run/rex")).unwrap();
        rustix::fs::flock(folder.as_fd(), rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
        assert_eq!(start(&host), Err(Failure::Busy));
        drop(folder);
    }

    // A server still listening after its socket file was deleted.
    let listener = std::os::unix::net::UnixListener::bind(&checked.socket).unwrap();
    std::fs::remove_file(&checked.socket).unwrap();
    assert_eq!(decide(&lab(), &host.run(CHECK, "")).map(|_| ()), Err(Unavailable::UnlinkedListener));
    assert_eq!(start(&host), Err(Failure::UnlinkedListener));
    drop(listener);

    // A changed launcher, or a folder others can write to.
    let rex = host.path("home/.local/bin/rex");
    std::fs::set_permissions(&rex, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(start(&host), Err(Failure::Changed));
    std::fs::set_permissions(&rex, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(host.path("run/rex"), std::fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(start(&host), Err(Failure::Folder));
    assert_eq!(host.launches(), "");
}

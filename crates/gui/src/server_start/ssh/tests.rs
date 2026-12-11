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
        ("folder", "directory/1001/700/42/100/1796899000"),
        ("socket", "absent"),
        ("launcher", "/home/lab-alpha/.local/bin/rex"),
        ("launcher_file", "regular file/1001/755/42/200/1796899000"),
        ("linger", "yes"),
        ("version_exit", "0"),
    ];
    for (key, value) in changes {
        fields.iter_mut().find(|(k, _)| k == key).expect("known key").1 = value;
    }
    let mut out: String = fields.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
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
    assert!(!checked.linger_off);
    assert!(checked.is_for("ssh://lab-alpha@build-01.example.invalid"));
    assert!(!checked.is_for("ssh://lab-alpha@build-02.example.invalid"));
    assert!(decide_with(&[("linger", "no")]).unwrap().linger_off);
    assert!(!decide_with(&[("linger", "unknown")]).unwrap().linger_off);
    // A launcher owned by root is trusted, as locally.
    assert!(decide_with(&[("launcher_file", "regular file/0/755/42/200/1")]).is_ok());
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
fn anything_at_the_socket_path_refuses() {
    for socket in
        ["socket/1001/755/42/300/1", "regular file/1001/644/42/300/1", "symbolic link/1001/777/42/300/1", "unreadable"]
    {
        assert_eq!(decide_with(&[("socket", socket)]), Err(Unavailable::Occupied), "{socket}");
    }
}

#[test]
fn the_socket_folder_must_be_a_private_real_folder_of_the_login_user() {
    for folder in [
        "absent",
        "directory/1002/700/42/100/1",
        "directory/0/755/42/100/1",
        "directory/1001/770/42/100/1",
        "directory/1001/702/42/100/1",
        "symbolic link/1001/777/42/100/1",
    ] {
        assert_eq!(decide_with(&[("folder", folder)]), Err(Unavailable::Directory), "{folder}");
    }
    assert_eq!(decide_with(&[("runtime", "")]), Err(Unavailable::Directory));
    assert_eq!(decide_with(&[("folder", "unreadable")]), Err(Unavailable::HostAnswer));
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
    for exit in ["1", "skipped", ""] {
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
    huge.extend(std::iter::repeat_n(b' ', ANSWER_LIMIT));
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
        "$(loginctl show-user $u -p Linger --value 2>/dev/null)",
        "$(stat -c %u -- $r)",
        "$(stat -c %a -- $r)",
        "$(( 0$a & 3090 ))",
        "$($r --autostart=false version --json </dev/null 2>/dev/null)",
        "$(stat -c %F/%u/%a/%d/%i/%Y -- $l 2>/dev/null)",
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
    }
    assert!(START.contains("exec $l -S unix://$s --autostart=false server start </dev/null"));
    assert!(START.contains("unset LISTEN_FDS LISTEN_PID LISTEN_FDNAMES NOTIFY_SOCKET"));
    assert!(CHECK.contains("${XDG_RUNTIME_DIR:-/run/user/$u}"), "the forward's runtime-directory rule");
}

#[test]
fn the_start_reports_what_the_host_did() {
    assert_eq!(outcome(b"launched=1796900000\n", Some(0)), Ok(Launched { at: 1796900000 }));
    assert_eq!(outcome(b"launched=1796900000\n", Some(1)), Err(Failure::Exit(Some(1))));
    assert_eq!(outcome(b"launched=1796900000\n", None), Err(Failure::Exit(None)));
    assert_eq!(outcome(b"occupied\n", Some(0)), Err(Failure::Occupied));
    assert_eq!(outcome(b"changed\n", Some(0)), Err(Failure::Changed));
    for bad in [&b""[..], b"launched=soon\n", b"something else\n"] {
        assert_eq!(outcome(bad, Some(0)), Err(Failure::Spawn), "{bad:?}");
    }
    let launched = Launched { at: 1796900000 };
    assert!(launched.started(UNIX_EPOCH + Duration::from_secs(1796900000)));
    assert!(launched.started(UNIX_EPOCH + Duration::new(1_796_900_000, 250_000_000)));
    assert!(!launched.started(UNIX_EPOCH + Duration::new(1_796_899_999, 900_000_000)));
}

/// Runs both commands with `sh` against a scratch runtime folder and a fake
/// `rex`, the way the login shell hands them over.
#[test]
fn the_commands_run_under_sh() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::test_socket::socket_dir(&[]);
    let home = dir.path().join("home");
    let runtime = dir.path().join("run");
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(runtime.join("rex")).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(runtime.join("rex"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let rex = bin.join("rex");
    std::fs::write(
        &rex,
        format!(
            "#!/bin/sh\ncase \"$*\" in *\"version --json\"*) echo '{VERSION}';; *\"server start\"*) echo \"$*\" > {}/launched;; esac\n",
            dir.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&rex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |command: &str, input: &str| {
        use std::io::Write;
        let body = command.strip_prefix("sh -c '").unwrap().strip_suffix('\'').unwrap();
        let mut child = std::process::Command::new("sh")
            .args(["-c", body])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &runtime)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        child.wait_with_output().unwrap()
    };
    let out = run(CHECK, "");
    let answer = parse(&out.stdout).unwrap();
    assert_eq!(answer.fields[3], runtime.to_str().unwrap());
    assert_eq!(answer.fields[6], std::fs::canonicalize(&rex).unwrap().to_str().unwrap());
    assert_eq!(answer.fields[9], "0");
    let checked = decide(&lab(), &out.stdout).unwrap();
    assert_eq!(checked.socket, format!("{}/rex/server.sock", runtime.display()));

    let input = format!("{}\n{}\n{}\n", checked.launcher, checked.socket, checked.file);
    let out = run(START, &input);
    let launched = outcome(&out.stdout, out.status.code()).unwrap();
    assert!(launched.at > 0);
    let args = std::fs::read_to_string(dir.path().join("launched")).unwrap();
    assert_eq!(args.trim(), format!("-S unix://{} --autostart=false server start", checked.socket));

    // A file at the path, or a changed launcher, runs nothing.
    std::fs::remove_file(dir.path().join("launched")).unwrap();
    std::fs::write(&checked.socket, "").unwrap();
    assert_eq!(outcome(&run(START, &input).stdout, Some(0)), Err(Failure::Occupied));
    std::fs::remove_file(&checked.socket).unwrap();
    std::fs::set_permissions(&rex, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(outcome(&run(START, &input).stdout, Some(0)), Err(Failure::Changed));
    assert!(!dir.path().join("launched").exists());
}

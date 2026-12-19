use super::*;

#[test]
fn lookup_does_not_create_a_slot_or_wait_for_a_forward_in_setup() {
    let address = "ssh://observer-lookup.example";
    assert_eq!(existing_local_socket(address), None);
    assert!(!tunnels().lock().unwrap().contains_key(address));

    let pending = slot(address);
    let _setup = pending.try_lock().unwrap();
    assert_eq!(existing_local_socket(address), None);
    tunnels().lock().unwrap().remove(address);
}

#[test]
fn failure_messages_hide_hosts_a_lookup_could_not_match() {
    let t = SshTarget::parse("SYNTHETIC_USER@fixture.invalid,SYNTHETIC_HOST").unwrap();
    assert_eq!(t.name(), "the server");
    for problem in [SshProblem::Unresolved, SshProblem::Other("fixture.invalid,SYNTHETIC_HOST: no".into())] {
        assert!(!t.error(problem).to_string().contains("SYNTHETIC"));
    }
    assert_eq!(SshTarget::parse("studio.lan").unwrap().name(), "studio.lan");
}

#[test]
fn reads_ssh_addresses() {
    let t = SshTarget::parse("studio").unwrap();
    assert_eq!((t.dest.as_str(), t.port, t.socket.as_deref()), ("studio", None, None));
    let t = SshTarget::parse("me@studio.lan:2222/run/user/501/rex/server.sock").unwrap();
    assert_eq!(t.dest, "me@studio.lan");
    assert_eq!(t.port, Some(2222));
    assert_eq!(t.socket.as_deref(), Some("/run/user/501/rex/server.sock"));
    assert_eq!(t.host(), "studio.lan");
    assert_eq!(SshTarget::parse("studio/").unwrap().socket, None);
    for bad in ["", "-oProxyCommand=x", "a b", "me@", "h;rm", "h:notaport", "h/with'quote"] {
        assert!(SshTarget::parse(bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn reads_bracketed_and_bare_ipv6_ssh_addresses() {
    for (address, dest, port, socket) in [
        ("[::1]", "::1", None, None),
        ("[::1]:36441", "::1", Some(36441), None),
        ("fixture@[::1]/lab.sock", "fixture@::1", None, Some("/lab.sock")),
        ("fixture@[::1]:36441/lab.sock", "fixture@::1", Some(36441), Some("/lab.sock")),
        ("fixture@::1/lab.sock", "fixture@::1", None, Some("/lab.sock")),
    ] {
        let t = SshTarget::parse(address).unwrap();
        assert_eq!((t.dest.as_str(), t.port, t.socket.as_deref()), (dest, port, socket), "{address}");
        assert_eq!(t.host(), "::1", "{address}");
    }
    for bad in ["[::1", "[not-ipv6]", "[::1]extra", "[::1]:", "[::1]:nope", "[::1]:65536"] {
        assert!(SshTarget::parse(bad).is_err(), "{bad} should be refused");
    }
}

#[test]
fn ipv6_forward_and_key_review_pass_the_port_separately() {
    let t = SshTarget::parse("fixture@[::1]:36441/lab.sock").unwrap();
    let forward = t.forward_args("/local.sock", t.socket.as_deref().unwrap());
    assert!(forward.windows(2).any(|args| args == ["-L", "/local.sock:/lab.sock"]));
    for args in [forward, review_args(&t), strict_probe_args(&t)] {
        assert!(args.windows(2).any(|args| args == ["-p", "36441"]));
        assert!(args.ends_with(&["--".into(), "fixture@::1".into()]));
    }
    let t = SshTarget::parse("fixture@[::1]").unwrap();
    for args in [t.forward_args("/local.sock", "/lab.sock"), review_args(&t), runtime_lookup_args(&t)] {
        assert!(!args.iter().any(|arg| arg == "-p"));
        assert!(args.windows(2).any(|args| args == ["--", "fixture@::1"]));
    }
}

#[test]
fn the_forward_never_prompts_and_ends_options_before_the_host() {
    let t = SshTarget::parse("me@studio:2222").unwrap();
    let args = t.forward_args("/l.sock", "/r.sock");
    assert!(args.windows(2).any(|w| w == ["-o", "BatchMode=yes"]));
    assert!(args.windows(2).any(|w| w == ["-o", "StrictHostKeyChecking=yes"]));
    assert!(args.windows(2).any(|w| w == ["-o", "UpdateHostKeys=no"]));
    assert!(args.windows(2).any(|w| w == ["-o", "ControlPath=none"]));
    assert!(args.windows(2).any(|w| w == ["-o", "ExitOnForwardFailure=yes"]));
    assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
    assert!(args.windows(2).any(|w| w == ["-L", "/l.sock:/r.sock"]));
    assert_eq!(&args[args.len() - 2..], ["--", "me@studio"]);
}

#[test]
fn reads_what_ssh_resolves_and_keygen_prints() {
    let g = "user me\nhostname 127.0.0.1\nport 2222\nhashknownhosts yes\nuserknownhostsfile /h/.ssh/known_hosts\n";
    let reference = g.replace("/h/.ssh/known_hosts", "none");
    let r = checked_review_config(g, &reference).unwrap();
    assert_eq!((r.hostname.as_str(), r.port, r.hash), ("127.0.0.1", 2222, true));
    assert_eq!(r.known_hosts, PathBuf::from("/h/.ssh/known_hosts"));
    for unsupported in [
        "hostkeyalias studio",
        "proxyjump jump",
        "proxycommand ssh -W %h:%p jump",
        "knownhostscommand print-keys",
        "checkhostip yes",
    ] {
        assert!(
            checked_review_config(&format!("{g}{unsupported}\n"), &format!("{reference}{unsupported}\n")).is_none(),
            "{unsupported}"
        );
    }
    assert!(review_known_hosts("none").is_none());
    assert_eq!(
        parse_fingerprint("256 SHA256:Zb6u2Yy0rx [127.0.0.1]:2222 (ED25519)\n"),
        Some(("SHA256:Zb6u2Yy0rx".to_owned(), "ED25519".to_owned()))
    );
    assert_eq!(parse_fingerprint(""), None);
}

#[test]
fn review_does_not_use_a_prefix_of_a_quoted_known_hosts_file_name() {
    for value in [
        "/h/.ssh/config backup",
        "/h/.ssh/config ",
        "/h/.ssh/config\tbackup",
        "/h/.ssh/config\r",
        "/h/.ssh/%h.keys",
        "/h/.ssh/${KEYS}",
    ] {
        assert!(review_known_hosts(value).is_none(), "{value:?}");
    }
    assert_eq!(review_known_hosts("/h/.ssh/custom_hosts"), Some((PathBuf::from("/h/.ssh/custom_hosts"), None)));
    assert!(review_known_hosts("/h/.ssh/custom_hosts /h/.ssh/custom_hosts2").is_none());
    let output = |value: &str| format!("hostname localhost\nport 22\nuserknownhostsfile {value}\nhashknownhosts no\n");
    let reference = output("none");
    assert!(checked_review_config(&output("/h/.ssh/custom_hosts"), &reference).is_some());
    assert!(checked_review_config(&output("/h/.ssh/config\nother suffix"), &reference).is_none());
    for injected in ["userknownhostsfile /unexpected", "hostname unexpected", "port 443"] {
        let dump = format!("revokedhostkeys /h/.ssh/revoked\n{injected}\n{}", output("/h/.ssh/custom_hosts"));
        let reference = format!("revokedhostkeys /h/.ssh/revoked\n{injected}\n{reference}");
        assert!(checked_review_config(&dump, &reference).is_none(), "{injected}");
    }
}

#[tokio::test]
async fn match_command_can_make_the_socket_lookup_unsafe_to_review() {
    let config = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/match-command.conf");
    let lookup = SshTarget::parse("review.invalid").unwrap();
    let forward_only = SshTarget::parse("review.invalid/socket").unwrap();
    let check = review_ssh(&lookup, &["-G".into(), "-F".into(), config.into(), lookup.dest.clone()]).await.unwrap();
    let stderr = String::from_utf8_lossy(&check.stderr);
    // Older OpenSSH clients cannot express this configuration.
    if !check.status.success() && stderr.contains("Unsupported Match attribute command") {
        return;
    }
    assert!(check.status.success(), "{stderr}");

    let resolve = async |target: &SshTarget, args: &[String]| {
        let args = ["-F".to_owned(), config.to_owned()].into_iter().chain(args.iter().cloned()).collect::<Vec<_>>();
        resolve_config(target, &args).await
    };
    let explicit = resolve_review_with(&forward_only, resolve).await.unwrap();
    assert_eq!(explicit.known_hosts, PathBuf::from("/fixture/forward"));
    let error = resolve_review_with(&lookup, resolve).await.unwrap_err();
    assert!(error.to_string().contains("different configurations"), "{error}");
}

#[test]
fn stock_known_hosts_pair_requires_two_paths_in_the_strict_probe() {
    let dump = "hostname localhost\nport 22\nuserknownhostsfile /h/.ssh/known_hosts /h/.ssh/known_hosts2\n";
    let reference = "hostname localhost\nport 22\nuserknownhostsfile none\n";
    let resolved = checked_review_config(dump, reference).expect("stock OpenSSH setup is reviewable");
    assert_eq!(resolved.known_hosts, PathBuf::from("/h/.ssh/known_hosts"));
    assert!(confirms_known_hosts_pair(
        concat!(
            "debug3: expanded UserKnownHostsFile '~/.ssh/known_hosts' -> '/h/.ssh/known_hosts'\r\n",
            "debug3: expanded UserKnownHostsFile '~/.ssh/known_hosts2' -> '/h/.ssh/known_hosts2'\r\n",
        ),
        &resolved
    ));
    assert!(!confirms_known_hosts_pair(
        "debug3: expanded UserKnownHostsFile '/h/.ssh/known_hosts /h/.ssh/known_hosts2' -> '/h/.ssh/known_hosts /h/.ssh/known_hosts2'\n",
        &resolved,
    ));
}

#[test]
fn strict_key_probe_disables_sessions_authentication_mux_and_writes() {
    let t = SshTarget::parse("me@studio:2222").unwrap();
    let args = strict_probe_args(&t);
    assert!(args.contains(&"-N".to_owned()));
    assert!(args.contains(&"-T".to_owned()));
    assert!(args.windows(2).any(|w| w == ["-S", "none"]));
    assert!(args.ends_with(&["-p".to_owned(), "2222".to_owned(), "--".to_owned(), t.dest]));
    for opt in [
        "StrictHostKeyChecking=yes",
        "BatchMode=yes",
        "PreferredAuthentications=none",
        "PubkeyAuthentication=no",
        "PasswordAuthentication=no",
        "KbdInteractiveAuthentication=no",
        "HostbasedAuthentication=no",
        "GSSAPIAuthentication=no",
        "ControlMaster=no",
        "ControlPersist=no",
        "UpdateHostKeys=no",
        "CheckHostIP=no",
        "ClearAllForwardings=yes",
    ] {
        assert!(args.windows(2).any(|w| w == ["-o", opt]), "{opt}");
    }
}

#[test]
fn only_an_explicit_unknown_key_with_a_negotiated_fingerprint_is_reviewable() {
    let offered = "debug1: Server host key: ssh-ed25519 SHA256:abc\r\n";
    let unknown = "No ED25519 host key is known for x and you have requested strict checking.\r\nHost key verification failed.\r\n";
    let log = |prefix: &str| format!("{offered}{prefix}{unknown}");
    assert_eq!(unknown_host_key(Some(255), &log("")), Some(("ssh-ed25519", "SHA256:abc")));
    assert_eq!(unknown_host_key(Some(0), &log("")), None);
    assert_eq!(unknown_host_key(Some(255), unknown), None);
    assert_eq!(unknown_host_key(Some(255), &format!("{offered}Host key verification failed.\n")), None);
    for prefix in [
        "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n",
        "WARNING: REVOKED HOST KEY DETECTED!\n",
        "Error checking host key ED25519 SHA256:abc in revoked keys file /fixture: Permission denied\n",
        "debug1: load_hostkeys: fopen /fixture: Permission denied\n",
        offered,
    ] {
        assert_eq!(unknown_host_key(Some(255), &log(prefix)), None, "{prefix}");
    }
    assert!(matches!(classify("Host key verification failed."), SshProblem::Other(_)));
}

#[test]
fn the_runtime_dir_lookup_runs_under_sh() {
    // A non-POSIX login shell, such as fish, passes single-quoted text
    // through untouched and never sees the ${...} expansion.
    assert!(REMOTE_RUNTIME_DIR.starts_with("sh -c '"));
    assert!(REMOTE_RUNTIME_DIR.ends_with('\''));
    assert_eq!(REMOTE_RUNTIME_DIR.matches('\'').count(), 2);
    assert!(!REMOTE_RUNTIME_DIR.contains('\\'));
}

#[test]
fn no_server_is_typed_and_keeps_its_terminal_hint_without_a_client_hint() {
    // The hint is process-wide and no core test sets it, as rex-tui never does.
    let default = SshTarget::parse("fixture@build-01.example.invalid").unwrap();
    let named = SshTarget::parse("build-01.example.invalid/var/tmp/lab.sock").unwrap();
    let err = no_server(&default, anyhow!("handshake failed")).context("connect");
    let found = err.downcast_ref::<NoServer>().expect("typed through outer context");
    assert!(found.at_default_socket());
    assert_eq!(
        found.to_string(),
        "No Rex server answered at its default socket on build-01.example.invalid. Start one there with rex server start."
    );
    let err = no_server(&named, anyhow!("handshake failed"));
    assert!(!err.downcast_ref::<NoServer>().unwrap().at_default_socket());
    assert!(err.to_string().starts_with("No Rex server answered at /var/tmp/lab.sock on build-01.example.invalid."));
}

fn socket_test_root() -> crate::test_socket::SocketDir {
    // Reserve space for the deepest fixture and the longest name the forwarder could use.
    crate::test_socket::SocketDir::new(&format!("state/rex-ox/ssh/{LONGEST_SOCKET_NAME}"))
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn uid() -> u32 {
    // SAFETY: geteuid has no preconditions and can't fail.
    unsafe { libc::geteuid() }
}

#[test]
fn the_socket_directory_never_falls_back_to_a_shared_one() {
    let home = Some(PathBuf::from("/home/lab-alpha"));
    let run_user = (PathBuf::from("/run/user/1000/rex-gui-ssh"), false);
    let state = (PathBuf::from("/home/lab-alpha/.local/state/rex-ox/ssh"), true);
    assert_eq!(socket_dirs(None, 1000, None, home.clone()), [run_user.clone(), state.clone()]);
    assert_eq!(socket_dirs(Some("/run/user/1000".into()), 1000, None, home.clone()), [run_user.clone(), state]);
    assert_eq!(
        socket_dirs(Some("/var/lab/run".into()), 1000, Some("/var/lab/state".into()), home),
        [
            (PathBuf::from("/var/lab/run/rex-gui-ssh"), false),
            run_user.clone(),
            (PathBuf::from("/var/lab/state/rex-ox/ssh"), true)
        ]
    );
    assert_eq!(socket_dirs(None, 1000, None, None), [run_user]);
}

#[test]
fn a_link_in_place_of_the_socket_directory_is_refused_and_its_target_left_alone() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = socket_test_root();
    let root = scratch.path();
    let target = root.join("documents");
    std::fs::create_dir(&target).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(target.join("2024-taxes.pdf"), b"synthetic").unwrap();
    let dir = root.join("rex-gui-ssh");
    std::os::unix::fs::symlink(&target, &dir).unwrap();

    assert!(prepare_socket_dir(&dir, false, uid()).is_err());
    assert_eq!(mode(&target), 0o755);
    assert!(target.join("2024-taxes.pdf").exists());

    // A link in place of the parent is refused the same way.
    let linked_parent = root.join("state-link");
    std::os::unix::fs::symlink(&target, &linked_parent).unwrap();
    assert!(prepare_socket_dir(&linked_parent.join("ssh"), false, uid()).is_err());
    assert!(!target.join("ssh").exists());
}

#[test]
fn a_socket_directory_others_could_change_is_refused_and_left_as_it_was() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let scratch = socket_test_root();
    let root = scratch.path();
    let open = root.join("open");
    std::fs::DirBuilder::new().mode(0o755).create(&open).unwrap();
    std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(prepare_socket_dir(&open, false, uid()).is_err());
    assert_eq!(mode(&open), 0o755, "the directory was changed before it was checked");

    let mine = root.join("mine");
    assert!(prepare_socket_dir(&mine, false, uid()).is_ok());
    assert!(prepare_socket_dir(&mine, false, uid() ^ 1).is_err(), "owned by someone else");

    let shared = root.join("tmp");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
    assert!(prepare_socket_dir(&shared.join("rex-gui-ssh"), false, uid()).is_err());
    assert!(!shared.join("rex-gui-ssh").exists());
}

#[test]
fn the_socket_directory_is_made_private_and_swept() {
    let scratch = socket_test_root();
    let root = scratch.path();
    let dir = root.join("state/rex-ox/ssh");
    prepare_socket_dir(&dir, true, uid()).unwrap();
    assert_eq!((mode(&root.join("state/rex-ox")), mode(&dir)), (0o700, 0o700));

    let stale = dir.join("4294967294-0000000000000001.sock");
    let ours = dir.join(format!("{}-0000000000000001.sock", std::process::id()));
    std::fs::write(&stale, b"").unwrap();
    std::fs::write(&ours, b"").unwrap();
    prepare_socket_dir(&dir, true, uid()).unwrap();
    assert!(!stale.exists());
    assert!(ours.exists());

    let long = root.join("x".repeat(SOCKET_PATH_MAX - LONGEST_SOCKET_NAME.len() - root.as_os_str().len()));
    assert!(prepare_socket_dir(&long, false, uid()).is_err(), "a socket name would not fit");
    assert!(!long.exists());
}

#[test]
fn socket_directory_checks_work_with_a_long_tmpdir() {
    // Isolate TMPDIR from other tests in the same process.
    let scratch = crate::test_socket::SocketDir::new("s");
    let tmp = scratch.path().join("x".repeat(SOCKET_PATH_MAX));
    std::fs::create_dir(&tmp).unwrap();
    let module = module_path!().split_once("::").unwrap().1;
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::the_socket_directory_is_made_private_and_swept")])
        .env("TMPDIR", tmp)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
}

#[tokio::test]
async fn a_fixed_command_reads_its_input_and_reports_ssh_failures_apart() {
    let dir = std::env::temp_dir().join(format!("rex-core-run-fixed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("ssh");
    // Stands in for ssh: records its options, runs the last argument with
    // sh, or fails as ssh does.
    std::fs::write(
        &fake,
        "#!/bin/sh\necho \"$*\" > \"$(dirname \"$0\")/args\"\nfor last; do :; done\ncase \"$last\" in fail) echo 'ssh: connect to host x port 22: Connection refused' >&2; exit 255;; esac\nexec sh -c \"$last\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let t = SshTarget::parse("build-01.example.invalid").unwrap();
    let program = fake.to_str().unwrap();
    let input = b"alpha\n";
    let second = Duration::from_secs(5);
    let out = run_fixed_with(program, &t, "read -r line; echo got=$line; exit 3", input, second, 64).await.unwrap();
    assert_eq!(out.stdout, b"got=alpha\n");
    assert_eq!(out.status.unwrap().code(), Some(3));
    assert!(out.ssh_error(&t).is_none());
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    for option in [
        "ClearAllForwardings=yes",
        "RequestTTY=no",
        "ForwardAgent=no",
        "ForwardX11=no",
        "RemoteCommand=none",
        "ControlMaster=no",
    ] {
        assert!(args.contains(&format!("-o {option}")), "{args}");
    }
    let out = run_fixed_with(program, &t, "fail", input, second, 64).await.unwrap();
    assert_eq!(out.ssh_error(&t).unwrap().problem, SshProblem::Refused);
    // Output is capped, and what came before the time limit is kept.
    let out =
        run_fixed_with(program, &t, "head -c 100000 /dev/zero; echo; sleep 5", input, second / 10, 64).await.unwrap();
    assert_eq!(out.stdout.len(), 64);
    assert_eq!(out.status, None);
    assert_eq!(out.ssh_error(&t).unwrap().problem, SshProblem::TimedOut);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ssh_failures_say_what_to_do() {
    assert_eq!(
        classify(
            "No ED25519 host key is known for [x]:22 and you have requested strict checking.\nHost key verification failed.\n"
        ),
        SshProblem::UnknownHostKey
    );
    assert_eq!(
        classify("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed."),
        SshProblem::ChangedHostKey
    );
    assert_eq!(
        classify("WARNING: REVOKED HOST KEY DETECTED!\nHost key verification failed."),
        SshProblem::RevokedHostKey
    );
    assert_eq!(classify("me@x: Permission denied (publickey)."), SshProblem::AuthFailed);
    assert_eq!(classify("ssh: Could not resolve hostname nope: Name or service not known"), SshProblem::Unresolved);
    assert_eq!(classify("ssh: connect to host x port 22: Connection refused"), SshProblem::Refused);
    assert_eq!(classify("ssh: connect to host x port 22: Connection timed out"), SshProblem::TimedOut);
    assert_eq!(
        classify("Warning: something\nkex_exchange_identification: read: reset\n"),
        SshProblem::Other("kex_exchange_identification: read: reset".into())
    );
    let e = SshError { host: "studio".into(), problem: SshProblem::AuthFailed };
    assert!(e.to_string().contains("SSH agent"));
}

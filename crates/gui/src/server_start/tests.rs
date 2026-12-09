use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};

use super::*;

/// A stand-in for the Rex CLI. `version --json` prints `version.json` from the
/// script's folder; `server start` appends its arguments to `launches.log`,
/// then hangs if `hang` exists or exits with the code in `exit`. With `fork`,
/// it first starts a child that outlives it and writes the child's PID to
/// `child.pid`.
const FAKE_REX: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$*" in
  *"version --json"*) exec cat "$dir/version.json" ;;
  *"server start"*)
    echo "$*" >> "$dir/launches.log"
    if [ -f "$dir/fork" ]; then sleep 30 & echo $! > "$dir/child.pid"; fi
    [ -f "$dir/hang" ] && exec sleep 30
    exit "$(cat "$dir/exit" 2>/dev/null || echo 0)" ;;
esac
exit 64
"#;

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    fn new(version: &str) -> Self {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        fs::write(dir.path().join("rex"), FAKE_REX).unwrap();
        fs::set_permissions(dir.path().join("rex"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.path().join("version.json"), version).unwrap();
        Self { dir }
    }

    fn qualified() -> Self {
        Self::new(r#"{"rex_version": "1.0.1", "api_revision": 31}"#)
    }

    fn rex(&self) -> PathBuf {
        self.dir.path().join("rex")
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("server.sock")
    }

    fn launches(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("launches.log"))
            .map(|log| log.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    async fn launcher(&self) -> Launcher {
        identify_from(None, Some(self.dir.path().as_os_str().to_owned())).await.unwrap()
    }
}

#[test]
fn only_this_computers_default_socket_qualifies() {
    let default = server::local_socket();
    assert_eq!(default_endpoint(&default, &default), Some(PathBuf::from(&default)));
    assert_eq!(default_endpoint(&format!("unix://{default}"), &default), Some(PathBuf::from(&default)));
    let custom = "/run/user/4242/lab-alpha/custom.sock";
    for endpoint in [custom, "unix:///run/user/4242/other.sock", "https://build-01.example.invalid", "ssh://lab-alpha"]
    {
        assert_eq!(default_endpoint(endpoint, &default), None, "{endpoint}");
    }
    // A REX_SOCKET launch makes another socket This Computer.
    assert_eq!(default_endpoint(&default, custom), None);
    assert_eq!(default_endpoint(&default, "https://build-01.example.invalid"), None);
}

#[test]
fn socket_folder_must_be_a_private_real_directory() {
    let dir = tempfile::tempdir().unwrap();
    let euid = euid();
    let own = dir.path().join("rex");
    fs::create_dir(&own).unwrap();
    fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(private_directory(&own, euid));
    assert!(!private_directory(&own, euid + 1), "owned by someone else");
    fs::set_permissions(&own, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(!private_directory(&own, euid), "group-writable");
    fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).unwrap();
    let link = dir.path().join("link");
    symlink(&own, &link).unwrap();
    assert!(!private_directory(&link, euid), "symlink");
    assert!(!private_directory(&dir.path().join("missing"), euid));
}

#[test]
fn launcher_files_must_be_unwritable_by_others() {
    let dir = tempfile::tempdir().unwrap();
    let euid = euid();
    let rex = dir.path().join("rex");
    fs::write(&rex, FAKE_REX).unwrap();
    let untrusted = |why| Err(Unavailable::UntrustedLauncher(why));
    for (mode, expected) in [
        (0o755, Ok(())),
        (0o775, untrusted(Untrusted::Writable)),
        (0o757, untrusted(Untrusted::Writable)),
        (0o4755, untrusted(Untrusted::SetId)),
        (0o2755, untrusted(Untrusted::SetId)),
        (0o644, untrusted(Untrusted::NotExecutable)),
    ] {
        fs::set_permissions(&rex, fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(trusted_file(&rex, euid).map(drop), expected, "{mode:o}");
    }
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(trusted_file(&rex, euid + 1).map(drop), untrusted(Untrusted::ForeignOwner));
    assert_eq!(trusted_file(dir.path(), euid).map(drop), untrusted(Untrusted::NotAFile));
}

#[test]
fn path_lookup_checks_the_file_a_symlink_leads_to() {
    let dir = tempfile::tempdir().unwrap();
    let euid = euid();
    let bin = dir.path().join("bin");
    let real = dir.path().join("real");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&real).unwrap();
    let target = real.join("rex");
    fs::write(&target, FAKE_REX).unwrap();
    symlink(&target, bin.join("rex")).unwrap();
    let search = std::env::join_paths([Path::new("relative"), &bin]).unwrap();

    fs::set_permissions(&target, fs::Permissions::from_mode(0o777)).unwrap();
    assert_eq!(locate(None, Some(&search), euid), Err(Unavailable::UntrustedLauncher(Untrusted::Writable)));
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    let (path, _) = locate(None, Some(&search), euid).unwrap();
    assert_eq!(path, fs::canonicalize(&target).unwrap());
    assert_eq!(locate(None, Some(OsStr::new("relative")), euid), Err(Unavailable::NoLauncher));
    assert_eq!(locate(None, None, euid), Err(Unavailable::NoLauncher));
}

#[test]
fn path_lookup_skips_a_rex_this_user_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let euid = euid();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    for (bin, mode) in [(&first, 0o644), (&second, 0o755)] {
        fs::create_dir_all(bin).unwrap();
        fs::write(bin.join("rex"), FAKE_REX).unwrap();
        fs::set_permissions(bin.join("rex"), fs::Permissions::from_mode(mode)).unwrap();
    }
    let search = std::env::join_paths([&first, &second]).unwrap();
    assert_eq!(locate(None, Some(&search), euid).unwrap().0, fs::canonicalize(second.join("rex")).unwrap());
    assert_eq!(locate(None, Some(first.as_os_str()), euid), Err(Unavailable::NoLauncher));
}

#[test]
fn the_executable_seen_running_wins_until_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let euid = euid();
    let seen_path = dir.path().join("seen-rex");
    let on_path = dir.path().join("rex");
    for path in [&seen_path, &on_path] {
        fs::write(path, FAKE_REX).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let seen = Seen { path: seen_path.clone(), id: FileId::of(&fs::symlink_metadata(&seen_path).unwrap()) };
    let search = dir.path().as_os_str().to_owned();
    assert_eq!(locate(Some(&seen), Some(&search), euid).unwrap().0, seen_path);
    // A replaced file is not the executable that ran.
    fs::remove_file(&seen_path).unwrap();
    fs::write(&seen_path, FAKE_REX).unwrap();
    fs::set_permissions(&seen_path, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(locate(Some(&seen), Some(&search), euid).unwrap().0, fs::canonicalize(&on_path).unwrap());
}

#[tokio::test]
async fn only_a_listed_build_and_revision_qualify() {
    for (version, expected) in [
        (r#"{"rex_version": "1.0.1", "api_revision": 31}"#, Ok("1.0.1")),
        (r#"{"rex_version": "1.0.2-snapshot.3099", "api_revision": 39}"#, Ok("1.0.2-snapshot.3099")),
        (r#"{"rex_version": "1.0.1", "api_revision": 30}"#, Err(Unavailable::Unqualified("1.0.1".into()))),
        (
            r#"{"rex_version": "0.1.0-snapshot.2819", "api_revision": 30}"#,
            Err(Unavailable::Unqualified("0.1.0-snapshot.2819".into())),
        ),
        ("rex 1.0.1", Err(Unavailable::UnknownBuild)),
    ] {
        let fake = Fake::new(version);
        let result = identify_from(None, Some(fake.dir.path().as_os_str().to_owned())).await;
        assert_eq!(
            result.as_ref().map(|launcher| launcher.build.as_str()).map_err(Clone::clone),
            expected,
            "{version}"
        );
        assert!(fake.launches().is_empty(), "identification never starts a server");
    }
}

#[tokio::test]
async fn one_launch_runs_the_cli_once_at_the_claimed_socket() {
    let fake = Fake::qualified();
    let launcher = fake.launcher().await;
    let launched = launch(&launcher, &fake.socket(), LAUNCH_WITHIN).await.unwrap();
    assert_eq!(fake.launches(), [format!("-S unix://{} --autostart=false server start", fake.socket().display())]);
    // The fake left the placeholder in place, so cleanup removed it.
    assert!(fs::symlink_metadata(fake.socket()).is_err());
    // This test process existed before the launch, so it is not the started server.
    assert!(!launched.started(std::process::id(), &launcher));
}

#[tokio::test]
async fn an_occupied_socket_never_runs_the_launcher() {
    let fake = Fake::qualified();
    let launcher = fake.launcher().await;
    fs::write(fake.socket(), "sentinel").unwrap();
    let inode = fs::symlink_metadata(fake.socket()).unwrap().ino();
    assert_eq!(launch(&launcher, &fake.socket(), LAUNCH_WITHIN).await, Err(Failure::Occupied));
    assert!(fake.launches().is_empty());
    assert_eq!(fs::symlink_metadata(fake.socket()).unwrap().ino(), inode);
    assert_eq!(fs::read(fake.socket()).unwrap(), b"sentinel");
}

#[tokio::test]
async fn a_failed_or_hung_launcher_is_reported_once_and_releases_the_socket() {
    let fake = Fake::qualified();
    let launcher = fake.launcher().await;
    fs::write(fake.dir.path().join("exit"), "3").unwrap();
    assert_eq!(launch(&launcher, &fake.socket(), LAUNCH_WITHIN).await, Err(Failure::Exit(Some(3))));
    fs::remove_file(fake.dir.path().join("exit")).unwrap();
    fs::write(fake.dir.path().join("hang"), "").unwrap();
    assert_eq!(launch(&launcher, &fake.socket(), Duration::from_millis(300)).await, Err(Failure::TimedOut));
    assert_eq!(fake.launches().len(), 2, "a launcher past its deadline is not run again");
    assert!(fs::symlink_metadata(fake.socket()).is_err());
}

#[tokio::test]
async fn a_timed_out_launcher_leaves_a_socket_its_child_made_intact() {
    let fake = Fake::qualified();
    let launcher = fake.launcher().await;
    fs::write(fake.dir.path().join("hang"), "").unwrap();
    fs::write(fake.dir.path().join("fork"), "").unwrap();
    let socket = fake.socket();
    // Stands in for the launcher's child binding the server socket in place
    // of the placeholder while the launcher hangs.
    let replace = std::thread::spawn({
        let socket = socket.clone();
        let pid_file = fake.dir.path().join("child.pid");
        move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !(pid_file.exists() && fs::symlink_metadata(&socket).is_ok_and(|meta| meta.file_type().is_socket())) {
                assert!(std::time::Instant::now() < deadline, "the launcher never ran");
                std::thread::sleep(Duration::from_millis(10));
            }
            fs::remove_file(&socket).unwrap();
            std::os::unix::net::UnixListener::bind(&socket).unwrap()
        }
    });
    assert_eq!(launch(&launcher, &socket, Duration::from_millis(1500)).await, Err(Failure::TimedOut));
    let _server = replace.join().unwrap();
    let child = fs::read_to_string(fake.dir.path().join("child.pid")).unwrap();
    let child = child.trim();
    let survived = Path::new("/proc").join(child).exists();
    let _ = std::process::Command::new("kill").arg(child).status();
    assert!(survived, "the launcher's child outlives the timeout");
    assert!(std::os::unix::net::UnixStream::connect(&socket).is_ok(), "the child's socket is intact");
    assert_eq!(fake.launches().len(), 1);
}

#[tokio::test]
async fn a_launcher_changed_after_identification_does_not_run() {
    let fake = Fake::qualified();
    let launcher = fake.launcher().await;
    fs::set_permissions(fake.rex(), fs::Permissions::from_mode(0o775)).unwrap();
    assert_eq!(launch(&launcher, &fake.socket(), LAUNCH_WITHIN).await, Err(Failure::Changed));
    assert!(fake.launches().is_empty());
    assert!(fs::symlink_metadata(fake.socket()).is_err());
}

#[test]
fn a_started_server_is_newer_than_the_launcher_and_runs_its_executable() {
    let exe = fs::canonicalize("/proc/self/exe").unwrap();
    let launcher = Launcher { id: FileId::of(&fs::metadata(&exe).unwrap()), path: exe, build: "1.0.1".into() };
    let me = std::process::id();
    let started = process_started(me).unwrap();
    assert!(Launched { floor: started }.started(me, &launcher));
    assert!(!Launched { floor: started + 1 }.started(me, &launcher), "started before the click");
    let other = Launcher { id: FileId { ino: launcher.id.ino + 1, ..launcher.id }, ..launcher.clone() };
    assert!(!Launched { floor: started }.started(me, &other), "a different executable");
}

#[test]
fn running_image_matches_only_the_unchanged_file() {
    let exe = fs::canonicalize("/proc/self/exe").unwrap();
    assert!(running_image(std::process::id(), &exe).is_some());
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("rex");
    fs::copy(&exe, &copy).unwrap();
    assert_eq!(running_image(std::process::id(), &copy), None);
}

#[test]
fn one_flight_at_a_time_and_each_finished_flight_ends_earlier_offers() {
    let offered = Flight::finished();
    let other_window = Flight::finished();
    assert!(Flight::current(offered));
    let first = Flight::begin(offered).unwrap();
    assert!(Flight::active());
    assert!(!Flight::current(other_window));
    assert_eq!(Flight::begin(other_window).unwrap_err(), NotBegun::Busy);
    drop(first);
    assert!(!Flight::active());
    assert!(!Flight::current(other_window), "an offer made before the flight finished");
    assert_eq!(Flight::begin(other_window).unwrap_err(), NotBegun::Stale);
    assert!(!Flight::active(), "a stale offer doesn't hold the flight");
    assert_eq!(Flight::finished(), offered + 1, "a refused begin finishes nothing");
    assert!(Flight::begin(Flight::finished()).is_ok());
}

#[test]
fn an_unsettled_cleanup_is_the_failure_and_names_its_paths() {
    let socket = Path::new("/run/user/4242/rex/server.sock");
    let aside = PathBuf::from("/run/user/4242/rex/.server.sock.rex-gui-7-0");
    let displaced = Failure::unsettled(guard::Cleanup::Displaced(aside.clone()), socket).unwrap();
    let message = displaced.message();
    assert!(message.contains(aside.to_str().unwrap()) && message.contains(socket.to_str().unwrap()), "{message}");
    let left = Failure::unsettled(guard::Cleanup::Left, socket).unwrap();
    assert!(left.message().contains(socket.to_str().unwrap()));
    for settled in [guard::Cleanup::Unlinked, guard::Cleanup::Replaced, guard::Cleanup::Absent] {
        assert_eq!(Failure::unsettled(settled, socket), None);
    }
}

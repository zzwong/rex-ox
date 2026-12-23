use super::*;
use std::{
    io::{Read, Write},
    os::{
        fd::OwnedFd,
        unix::{fs::symlink, net::UnixStream},
    },
    process::{Child, Command, Stdio},
};

const ROOT: &str = "REX_TEST_PRESENCE_ROOT";

impl Presence {
    pub(crate) fn wait_for_peer_exit(&self) {
        // Another test's fork can keep the peer's shared lock until exec.
        // GPUI's simulated clock cannot advance that child.
        let lease = self.lease.as_ref().unwrap();
        wait(Duration::from_secs(2), || lease.convert(false)).unwrap();
    }
}

#[test]
fn a_forked_descriptor_cannot_extend_the_entry_lock() {
    use rustix::io::{FdFlags, fcntl_getfd};
    let dir = tempfile::tempdir().unwrap();
    let (entry, presence) = coordinate(dir.path()).unwrap();
    for file in [&entry.0, &presence] {
        assert!(fcntl_getfd(file).unwrap().contains(FdFlags::CLOEXEC));
    }
    let _inherited = entry.0.try_clone().unwrap();
    drop(entry);
    coordinate(dir.path()).unwrap();
}

fn spawn(test: &str, root: &Path) -> (Child, UnixStream) {
    let (socket, peer) = UnixStream::pair().unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{}::{test}", module_path!().split_once("::").unwrap().1)])
        .env(ROOT, root)
        .env("XDG_CONFIG_HOME", root.join("profile"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .stdin(Stdio::from(OwnedFd::from(peer)))
        .spawn()
        .unwrap();
    (child, socket)
}

fn channel() -> UnixStream {
    UnixStream::from(rustix::io::fcntl_dupfd_cloexec(rustix::stdio::stdin(), 3).unwrap())
}

fn receive(socket: &mut UnixStream) {
    let mut byte = [0];
    socket.read_exact(&mut byte).unwrap();
    assert_eq!(byte, [1]);
}

#[test]
fn competing_profiles_restore_both_claims_until_a_peer_crashes() {
    if let Some(root) = std::env::var_os(ROOT) {
        let mut socket = channel();
        let data = Path::new(&root);
        let lease = Presence::enter(data, None).unwrap();
        socket.write_all(&[1]).unwrap();
        for _ in 0..10 {
            receive(&mut socket);
            assert_eq!(lease.reserve(data).err(), Some(Blocked::Peer));
            socket.write_all(&[1]).unwrap();
        }
        receive(&mut socket);
        std::process::exit(17);
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir(&data).unwrap();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    let lease = Presence::enter(&data, None).unwrap();
    let (mut child, mut socket) =
        spawn("competing_profiles_restore_both_claims_until_a_peer_crashes", &alias.join("data"));
    receive(&mut socket);
    for _ in 0..10 {
        socket.write_all(&[1]).unwrap();
        assert_eq!(lease.reserve(&data).err(), Some(Blocked::Peer));
        receive(&mut socket);
    }
    socket.write_all(&[1]).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(17));
    assert!(lease.reserve(&data).is_ok());
}

#[test]
fn a_racing_launch_waits_for_the_successor_but_a_different_store_does_not() {
    if let Some(root) = std::env::var_os(ROOT) {
        let mut socket = channel();
        socket.write_all(&[1]).unwrap();
        let lease = Presence::enter(Path::new(&root), None).unwrap();
        assert_eq!(lease.blocker(), Some(Blocked::Peer));
        socket.write_all(&[1]).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let predecessor = Presence::enter(data, None).unwrap();
    let file = predecessor.reserve(data).unwrap().handoff().unwrap();
    drop(predecessor);
    let (mut child, mut socket) = spawn("a_racing_launch_waits_for_the_successor_but_a_different_store_does_not", data);
    receive(&mut socket);
    let other = tempfile::tempdir().unwrap();
    let independent = Presence::enter(other.path(), None).unwrap();
    assert!(independent.reserve(other.path()).is_ok());
    assert!(Presence::enter(other.path(), Some(&file)).is_err());
    let successor = Presence::enter(data, Some(&file)).unwrap();
    drop(file);
    socket.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
    assert_eq!(socket.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    drop(successor.startup_reservation().unwrap());
    assert!(child.wait().unwrap().success());
    receive(&mut socket);
}

#[test]
fn a_launch_rechecks_the_running_image_after_registration() {
    let dir = tempfile::tempdir().unwrap();
    let mut copy = crate::updates::fixture_tarball(true, false).tarball().unwrap().clone();
    copy.data = dir.path().to_owned();
    let mut initial = Some(RunningCopy::SelectedTarball(copy.clone()));
    let result = Presence::register_with(None, || {
        if let Some(first) = initial.take() {
            return first;
        }
        let (_mutex, lock) = coordinate(&copy.data).unwrap();
        assert!(flock(&lock, EXCLUSIVE).is_err());
        copy.selected = "release.01234567".into();
        RunningCopy::EarlierTarball(copy.clone())
    });
    assert!(result.is_err());
    let lease = Presence::enter(&copy.data, None).unwrap();
    lease.wait_for_peer_exit();
    assert!(lease.reserve(&copy.data).is_ok());
}

#[test]
fn abandoned_preflight_retries_downgrade_after_entry_contention() {
    let dir = tempfile::tempdir().unwrap();
    let presence = Presence::enter(dir.path(), None).unwrap();
    let reservation = presence.reserve(dir.path()).unwrap();
    let (mutex, probe) = coordinate(dir.path()).unwrap();
    drop(reservation);
    std::thread::sleep(Duration::from_millis(300));
    assert!(probe.try_lock_shared().is_err());
    drop(mutex);
    wait(Duration::from_secs(3), || Ok(flock(&probe, SHARED)?)).unwrap();
    assert_eq!(presence.blocker(), Some(Blocked::Peer));
    drop(probe);
    presence.wait_for_peer_exit();
    assert!(presence.reserve(dir.path()).is_ok());
}

#[test]
fn denied_entry_still_waits_for_an_active_reservation_and_keeps_a_passive_claim() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let mut copy = crate::updates::fixture_tarball(true, false).tarball().unwrap().clone();
    copy.data = data.to_owned();
    let owner = Presence::enter(data, None).unwrap();
    let file = owner.reserve(data).unwrap().handoff().unwrap();
    drop(owner);
    let entry = data.join(".rex-ox-update-v1/entry.lock");
    let presence = data.join(".rex-ox-update-v1/presence.lock");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o640)).unwrap();
    fs::set_permissions(&presence, fs::Permissions::from_mode(0o400)).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let launch = std::thread::spawn(move || {
        let result = Presence::register_with(None, || RunningCopy::SelectedTarball(copy.clone()));
        tx.send(result).unwrap();
    });
    assert!(matches!(rx.recv_timeout(Duration::from_millis(200)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)));
    drop(file);
    let passive = rx.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
    launch.join().unwrap();
    for lock in [entry, presence] {
        fs::set_permissions(lock, fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(passive.blocker(), Some(Blocked::Ownership));
    let other = Presence::enter(data, None).unwrap();
    assert_eq!(other.blocker(), Some(Blocked::Peer));
    drop(passive);
    other.wait_for_peer_exit();
    assert!(other.reserve(data).is_ok());
}

#[test]
fn unsafe_or_replaced_lock_files_cannot_authorize_restart() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let lease = Presence::enter(data, None).unwrap();
    let path = data.join(".rex-ox-update-v1/presence.lock");
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(lease.reserve(data).err(), Some(Blocked::Ownership));
    fs::remove_file(&path).unwrap();
    symlink("missing", &path).unwrap();
    assert!(Presence::enter(data, None).is_err());
    assert_eq!(lease.blocker(), Some(Blocked::Ownership));
    fs::remove_file(path).unwrap();
    assert_eq!(lease.blocker(), Some(Blocked::Ownership));
    assert_eq!(Presence::default().blocker(), Some(Blocked::Ownership));
}

#[test]
fn older_gui_images_block_even_after_pruning_but_a_tui_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let lease = Presence::enter(data, None).unwrap();
    let other = tempfile::tempdir().unwrap();
    fs::create_dir(other.path().join(".rex-ox-installer-v1")).unwrap();
    let independent = Presence::enter(other.path(), None).unwrap();
    let bin = data.join(".rex-ox-installer-v1/release.1234abcd/bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, blocker) in [("rex-gui", Some(Blocked::Peer)), ("rex-tui", None)] {
        let path = bin.join(name);
        // Keep the writable executable out of concurrent forks, which would make exec fail with ETXTBSY.
        assert!(Command::new("/bin/cp").arg("/bin/sleep").arg(&path).status().unwrap().success());
        let mut child = Command::new(&path).arg("5").spawn().unwrap();
        let pid = child.id().to_string();
        let image = path.canonicalize().unwrap();
        // Spawn can return while /proc still names this test's own executable.
        wait(Duration::from_secs(2), || match fs::read_link(format!("/proc/{pid}/exe")) {
            Ok(exe) if exe == image => Ok(()),
            _ => Err(io::ErrorKind::WouldBlock.into()),
        })
        .unwrap();
        for root in [data, other.path()] {
            symlink(format!("/proc/{pid}"), root.join(&pid)).unwrap();
        }
        let unrelated = independent.blocker();
        let before = lease.blocker();
        fs::remove_file(path).unwrap();
        let after = lease.blocker();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(unrelated, None);
        assert_eq!((before, after), (blocker, blocker));
        assert_eq!(lease.blocker(), None);
        for root in [data, other.path()] {
            fs::remove_file(root.join(&pid)).unwrap();
        }
    }
}

#[test]
fn an_unreadable_gui_store_cannot_authorize_restart() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let lease = Presence::enter(data, None).unwrap();
    fs::create_dir(data.join(".rex-ox-installer-v1")).unwrap();
    let process = data.join("0");
    fs::create_dir(&process).unwrap();
    // A link loop makes the store inaccessible even to a privileged test runner.
    let store = process.join(".rex-ox-installer-v1");
    symlink(&store, &store).unwrap();
    symlink(store.join("release.1234abcd/bin/rex-gui"), process.join("exe")).unwrap();
    assert_eq!(lease.blocker(), Some(Blocked::Ownership));
}

//! Claim the server socket path before the Rex CLI runs.
//!
//! Every tested `rex server start` replaces a socket that refuses connections,
//! including one another process has bound but not yet started listening on.
//! Binding a non-listening placeholder first turns "the path is unowned" into
//! a fact: `bind` without unlinking fails for any existing pathname, and once
//! it succeeds, a process that binds without unlinking can no longer take the
//! path. The launcher then replaces only the app's own placeholder.

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::Write,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use rustix::{
    fs::{CWD, RenameFlags, renameat_with},
    io::Errno,
    net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Something exists at the path: a socket, a stale socket file, a regular
    /// file or a symlink.
    Occupied,
    /// A server whose pathname was unlinked still listens under that name.
    /// The launcher would start a second server beside it. Carries how the
    /// placeholder was cleaned up.
    UnlinkedListener(Cleanup),
    /// The placeholder could not be created or bound for another reason.
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cleanup {
    /// The path still held the placeholder, so it was removed.
    Unlinked,
    /// The launcher replaced the placeholder; nothing at the path was touched.
    Replaced,
    Absent,
    /// The placeholder could not be moved aside, so it stays at the path.
    Left,
    /// Something replaced the placeholder while it was being moved aside, and
    /// it could not be put back. It is now at this sibling path.
    Displaced(PathBuf),
}

/// A bound, non-listening socket at the server path. It must not listen: a
/// listening placeholder would answer the launcher's liveness probe, and
/// Start would report a server that is not there.
///
/// Dropping it removes the placeholder like `release`, so a panic or an
/// abandoned launch doesn't leave the app's own socket file at the path. An
/// exiting process runs no destructors; its placeholder stays as a stale
/// socket file.
pub(crate) struct Placeholder {
    _socket: OwnedFd,
    path: PathBuf,
    dev: u64,
    ino: u64,
    released: bool,
}

pub(crate) fn claim(path: &Path) -> Result<Placeholder, Refusal> {
    let address = SocketAddrUnix::new(path).map_err(|_| Refusal::Failed)?;
    let socket = net::socket_with(AddressFamily::UNIX, SocketType::STREAM, SocketFlags::CLOEXEC, None)
        .map_err(|_| Refusal::Failed)?;
    match net::bind(&socket, &address) {
        Ok(()) => {}
        Err(Errno::ADDRINUSE) => return Err(Refusal::Occupied),
        Err(_) => return Err(Refusal::Failed),
    }
    let Ok(meta) = fs::symlink_metadata(path) else { return Err(Refusal::Failed) };
    let placeholder =
        Placeholder { _socket: socket, path: path.to_owned(), dev: meta.dev(), ino: meta.ino(), released: false };
    if listening_under(path) {
        let cleanup = placeholder.release();
        report(path, &cleanup);
        return Err(Refusal::UnlinkedListener(cleanup));
    }
    Ok(placeholder)
}

static ASIDE: AtomicU64 = AtomicU64::new(0);

impl Placeholder {
    pub(crate) fn release(mut self) -> Cleanup {
        self.released = true;
        self.cleanup(|| {})
    }

    fn is_mine(&self, meta: &fs::Metadata) -> bool {
        (meta.dev(), meta.ino()) == (self.dev, self.ino)
    }

    /// Removes the placeholder only if it is still at the path.
    ///
    /// A launcher that timed out or failed can leave a child running, and
    /// that child may replace the placeholder with a live server socket at
    /// any moment. Checking the inode and then unlinking the path could
    /// delete that server's socket in between. Instead, the placeholder is
    /// renamed to a sibling name only this app uses, and the inode is checked
    /// there, where nothing else can replace it. If the renamed file turns
    /// out to be someone else's, it is renamed back without replacing
    /// anything that appeared at the path meanwhile. `race` runs between the
    /// first check and the rename, so tests can replace the path there.
    fn cleanup(&self, race: impl FnOnce()) -> Cleanup {
        match fs::symlink_metadata(&self.path) {
            Err(_) => return Cleanup::Absent,
            Ok(meta) if !self.is_mine(&meta) => return Cleanup::Replaced,
            Ok(_) => {}
        }
        race();
        let aside = self.aside_path();
        match renameat_with(CWD, &self.path, CWD, &aside, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(Errno::NOENT) => return Cleanup::Absent,
            // Without an atomic rename there is no safe way to remove it.
            Err(_) => return Cleanup::Left,
        }
        if fs::symlink_metadata(&aside).is_ok_and(|meta| self.is_mine(&meta)) {
            let _ = fs::remove_file(&aside);
            return Cleanup::Unlinked;
        }
        match renameat_with(CWD, &aside, CWD, &self.path, RenameFlags::NOREPLACE) {
            Ok(()) => Cleanup::Replaced,
            Err(_) => Cleanup::Displaced(aside),
        }
    }

    fn aside_path(&self) -> PathBuf {
        let mut name = OsString::from(".");
        name.push(self.path.file_name().unwrap_or(OsStr::new("socket")));
        name.push(format!(".rex-gui-{}-{}", std::process::id(), ASIDE.fetch_add(1, Ordering::Relaxed)));
        self.path.with_file_name(name)
    }
}

impl Drop for Placeholder {
    fn drop(&mut self) {
        if !self.released {
            report(&self.path, &self.cleanup(|| {}));
        }
    }
}

/// Logs a cleanup that left something for the user to resolve. It can run
/// while unwinding, so a failed write to stderr is ignored, not a panic.
pub(crate) fn report(path: &Path, cleanup: &Cleanup) {
    let mut stderr = std::io::stderr();
    let _ = match cleanup {
        Cleanup::Left => {
            writeln!(stderr, "rex-gui: could not safely remove the Start Server placeholder at {}", path.display())
        }
        Cleanup::Displaced(aside) => writeln!(
            stderr,
            "rex-gui: a socket that replaced the Start Server placeholder at {} could not be put back from {}",
            path.display(),
            aside.display()
        ),
        Cleanup::Unlinked | Cleanup::Replaced | Cleanup::Absent => Ok(()),
    };
}

fn listening_under(path: &Path) -> bool {
    // An unreadable table can't prove the absence of a listener.
    fs::read("/proc/net/unix")
        .map_or(true, |table| listeners(&table).any(|name| same_entry(Path::new(OsStr::from_bytes(name)), path)))
}

/// The bound names of listening sockets in `/proc/net/unix`. The table keeps
/// a listener's name after its pathname is unlinked. Flag 0x10000 marks a
/// listening socket.
fn listeners(table: &[u8]) -> impl Iterator<Item = &[u8]> {
    table.split(|&b| b == b'\n').skip(1).filter_map(|line| {
        let mut rest = line;
        let mut fields = Vec::with_capacity(7);
        for _ in 0..7 {
            let start = rest.iter().position(|&b| b != b' ').unwrap_or(rest.len());
            rest = &rest[start..];
            let end = rest.iter().position(|&b| b == b' ').unwrap_or(rest.len());
            fields.push(&rest[..end]);
            rest = &rest[end..];
        }
        let name = rest.strip_prefix(b" ").unwrap_or(rest);
        (fields[3] == b"00010000" && !name.is_empty()).then_some(name)
    })
}

/// Whether a socket bound as `name` names the same directory entry as `path`.
/// The table keeps the spelling the server bound with, which differs when the
/// server reached the socket folder through a symlink or a bind mount, so the
/// folders are compared by inode.
fn same_entry(name: &Path, path: &Path) -> bool {
    if name == path {
        return true;
    }
    let same_dir = |a: &Path, b: &Path| match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    };
    name.is_absolute()
        && name.file_name() == path.file_name()
        && matches!((name.parent(), path.parent()), (Some(a), Some(b)) if same_dir(a, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{
        ffi::OsStringExt,
        fs::{FileTypeExt, symlink},
        net::{UnixListener, UnixStream},
    };

    fn identity(path: &Path) -> (u64, u32, Option<Vec<u8>>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let contents = if meta.file_type().is_symlink() {
            Some(fs::read_link(path).unwrap().into_os_string().into_vec())
        } else if meta.is_file() {
            Some(fs::read(path).unwrap())
        } else {
            None
        };
        (meta.ino(), meta.mode(), contents)
    }

    #[test]
    fn an_absent_path_binds_a_placeholder_that_refuses_connections() {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let path = dir.path().join("server.sock");
        let placeholder = claim(&path).unwrap();
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
        assert_eq!(UnixStream::connect(&path).unwrap_err().kind(), std::io::ErrorKind::ConnectionRefused);
        assert_eq!(placeholder.release(), Cleanup::Unlinked);
        assert!(fs::symlink_metadata(&path).is_err());
    }

    #[test]
    fn every_existing_pathname_refuses_and_stays_intact() {
        let dir = crate::test_socket::socket_dir(&["server.sock", "content"]);
        let path = dir.path().join("server.sock");
        let content = dir.path().join("content");
        fs::write(&content, "sentinel").unwrap();
        let check = |what: &str| {
            let before = identity(&path);
            assert_eq!(claim(&path).err(), Some(Refusal::Occupied), "{what}");
            assert_eq!(identity(&path), before, "{what}");
        };

        fs::write(&path, "sentinel").unwrap();
        check("regular file");
        fs::remove_file(&path).unwrap();
        symlink(&content, &path).unwrap();
        check("symlink");
        fs::remove_file(&path).unwrap();
        drop(UnixListener::bind(&path).unwrap());
        check("stale socket file");
        fs::remove_file(&path).unwrap();
        let bound = net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
        net::bind(&bound, &SocketAddrUnix::new(&path).unwrap()).unwrap();
        check("bound, not listening");
        net::listen(&bound, 1).unwrap();
        check("live listener");
        assert!(UnixStream::connect(&path).is_ok(), "the listener still accepts at its path");
        assert_eq!(fs::read(&content).unwrap(), b"sentinel");
    }

    #[test]
    fn an_unlinked_live_listener_refuses_and_leaves_the_path_absent() {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let path = dir.path().join("server.sock");
        let _server = UnixListener::bind(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(claim(&path).err(), Some(Refusal::UnlinkedListener(Cleanup::Unlinked)));
        assert!(fs::symlink_metadata(&path).is_err());
    }

    #[test]
    fn cleanup_unlinks_only_an_inode_that_is_still_the_placeholder() {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let path = dir.path().join("server.sock");
        let placeholder = claim(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::write(&path, "launcher").unwrap();
        let replaced = identity(&path);
        assert_eq!(placeholder.release(), Cleanup::Replaced);
        assert_eq!(identity(&path), replaced);

        fs::remove_file(&path).unwrap();
        let placeholder = claim(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(placeholder.release(), Cleanup::Absent);
    }

    #[test]
    fn a_placeholder_replaced_during_cleanup_is_put_back_intact() {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let path = dir.path().join("server.sock");
        let placeholder = claim(&path).unwrap();
        let mut server = None;
        let cleanup = placeholder.cleanup(|| {
            fs::remove_file(&path).unwrap();
            server = Some(UnixListener::bind(&path).unwrap());
        });
        assert_eq!(cleanup, Cleanup::Replaced);
        assert!(server.is_some());
        assert!(UnixStream::connect(&path).is_ok(), "the replacement still accepts at its path");
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["server.sock"]);
    }

    #[test]
    fn dropping_a_placeholder_removes_it() {
        let dir = crate::test_socket::socket_dir(&["server.sock"]);
        let path = dir.path().join("server.sock");
        drop(claim(&path).unwrap());
        assert!(fs::symlink_metadata(&path).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_listener_bound_through_a_symlinked_folder_refuses() {
        let dir = crate::test_socket::socket_dir(&["real/server.sock", "link/server.sock"]);
        fs::create_dir(dir.path().join("real")).unwrap();
        symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
        let _server = UnixListener::bind(dir.path().join("link/server.sock")).unwrap();
        let path = dir.path().join("real/server.sock");
        fs::remove_file(&path).unwrap();
        assert_eq!(claim(&path).err(), Some(Refusal::UnlinkedListener(Cleanup::Unlinked)));
        assert!(fs::symlink_metadata(&path).is_err());
    }

    #[test]
    fn table_lists_only_named_listening_sockets() {
        let table = b"Num       RefCount Protocol Flags    Type St Inode Path\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 41 /run/a b/server.sock\n\
            0000000000000000: 00000002 00000000 00000000 0001 01 42 /run/x/server.sock\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 43 /run/x/server.sock.old\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 44\n";
        let names: Vec<_> = listeners(table).collect();
        assert_eq!(names, [&b"/run/a b/server.sock"[..], b"/run/x/server.sock.old"]);
        assert!(same_entry(Path::new("/run/x/server.sock"), Path::new("/run/x/server.sock")));
        assert!(!same_entry(Path::new("/run/x/server.sock.old"), Path::new("/run/x/server.sock")));
        assert!(!same_entry(Path::new("server.sock"), Path::new("/run/x/server.sock")));
    }
}

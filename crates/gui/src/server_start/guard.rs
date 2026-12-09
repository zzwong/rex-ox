//! Claim the server socket path before the Rex CLI runs.
//!
//! Every tested `rex server start` replaces a socket that refuses connections,
//! including one another process has bound but not yet started listening on.
//! Binding a non-listening placeholder first turns "the path is unowned" into
//! a fact: `bind` without unlinking fails for any existing pathname, and once
//! it succeeds, a process that binds without unlinking can no longer take the
//! path. The launcher then replaces only the app's own placeholder.

use std::{
    fs,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Path, PathBuf},
};

use rustix::{
    io::Errno,
    net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType},
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Something exists at the path: a socket, a stale socket file, a regular
    /// file or a symlink.
    Occupied,
    /// A server whose pathname was unlinked still listens under that name.
    /// The launcher would start a second server beside it.
    UnlinkedListener,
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
}

/// A bound, non-listening socket at the server path. It must not listen: a
/// listening placeholder would answer the launcher's liveness probe, and
/// Start would report a server that is not there.
pub(crate) struct Placeholder {
    _socket: OwnedFd,
    path: PathBuf,
    dev: u64,
    ino: u64,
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
    let placeholder = Placeholder { _socket: socket, path: path.to_owned(), dev: meta.dev(), ino: meta.ino() };
    if listening_under(path) {
        placeholder.release();
        return Err(Refusal::UnlinkedListener);
    }
    Ok(placeholder)
}

impl Placeholder {
    pub(crate) fn release(self) -> Cleanup {
        let Ok(meta) = fs::symlink_metadata(&self.path) else { return Cleanup::Absent };
        // Remove only the placeholder's own inode. Anything else at the path
        // belongs to the launcher or another process.
        if (meta.dev(), meta.ino()) == (self.dev, self.ino) && fs::remove_file(&self.path).is_ok() {
            Cleanup::Unlinked
        } else {
            Cleanup::Replaced
        }
    }
}

fn listening_under(path: &Path) -> bool {
    // An unreadable table can't prove the absence of a listener.
    fs::read("/proc/net/unix").map_or(true, |table| listener_in_table(&table, path.as_os_str().as_bytes()))
}

/// `/proc/net/unix` keeps the bound name of a listening socket after its
/// pathname is unlinked. Flag 0x10000 marks a listening socket.
fn listener_in_table(table: &[u8], path: &[u8]) -> bool {
    table.split(|&b| b == b'\n').skip(1).any(|line| {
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
        fields[3] == b"00010000" && name == path
    })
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
        assert_eq!(claim(&path).err(), Some(Refusal::UnlinkedListener));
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
    fn table_matches_only_a_listening_socket_with_the_exact_name() {
        let table = b"Num       RefCount Protocol Flags    Type St Inode Path\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 41 /run/a b/server.sock\n\
            0000000000000000: 00000002 00000000 00000000 0001 01 42 /run/x/server.sock\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 43 /run/x/server.sock.old\n\
            0000000000000000: 00000002 00000000 00010000 0001 01 44\n";
        assert!(listener_in_table(table, b"/run/a b/server.sock"));
        assert!(!listener_in_table(table, b"/run/x/server.sock"));
        assert!(!listener_in_table(table, b"/run/a"));
    }
}

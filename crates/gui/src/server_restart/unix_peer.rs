//! Prove which process holds the other endpoint of an established Unix stream.

use std::{fs, os::unix::ffi::OsStrExt};

use rex_core::server::LocalSocket;
use rustix::net::{self, AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink};
use tokio::io::{Interest, unix::AsyncFd};

// Linux UAPI: sock_diag.h and unix_diag.h. An exact query uses the inode
// and cookie so reusing an inode cannot turn an old connection into proof.
const SOCK_DIAG_BY_FAMILY: u16 = 20;
const NLM_F_REQUEST: u16 = 1;
const UDIAG_SHOW_PEER: u32 = 4;
const UNIX_DIAG_PEER: u16 = 2;
const AF_UNIX: u8 = 1;
const SOCK_STREAM: u8 = 1;
const ESTABLISHED: u8 = 1;
const SEQ: u32 = 1;

fn request(socket: LocalSocket) -> [u8; 40] {
    let mut req = [0; 40];
    req[..4].copy_from_slice(&40u32.to_ne_bytes());
    req[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_ne_bytes());
    req[6..8].copy_from_slice(&NLM_F_REQUEST.to_ne_bytes());
    req[8..12].copy_from_slice(&SEQ.to_ne_bytes());
    req[16] = AF_UNIX;
    req[20..24].copy_from_slice(&(1u32 << ESTABLISHED).to_ne_bytes());
    req[24..28].copy_from_slice(&socket.inode.to_ne_bytes());
    req[28..32].copy_from_slice(&UDIAG_SHOW_PEER.to_ne_bytes());
    let [low, high] = cookie_words(socket.cookie);
    req[32..36].copy_from_slice(&low.to_ne_bytes());
    req[36..40].copy_from_slice(&high.to_ne_bytes());
    req
}

fn cookie_words(cookie: u64) -> [u32; 2] {
    [cookie as u32, (cookie >> 32) as u32]
}

fn u16_at(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_ne_bytes(data.get(offset..offset + 2)?.try_into().ok()?))
}

fn u32_at(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn response(data: &[u8], socket: LocalSocket) -> Option<u32> {
    let len = usize::try_from(u32_at(data, 0)?).ok()?;
    let data = data.get(..len)?;
    if u16_at(data, 4)? != SOCK_DIAG_BY_FAMILY
        || u32_at(data, 8)? != SEQ
        || data.get(16..19)? != [AF_UNIX, SOCK_STREAM, ESTABLISHED]
        || u32_at(data, 20)? != socket.inode
        || [u32_at(data, 24)?, u32_at(data, 28)?] != cookie_words(socket.cookie)
    {
        return None;
    }
    let mut attrs = data.get(32..)?;
    let mut peer = None;
    while !attrs.is_empty() {
        let len = usize::from(u16_at(attrs, 0)?);
        if !(4..=attrs.len()).contains(&len) {
            return None;
        }
        if u16_at(attrs, 2)? == UNIX_DIAG_PEER {
            if len != 8 || peer.is_some() {
                return None;
            }
            peer = Some(u32_at(attrs, 4)?);
        }
        attrs = attrs.get(len.next_multiple_of(4)..)?;
    }
    peer.filter(|&inode| inode != 0)
}

pub(crate) async fn peer_inode(socket: LocalSocket) -> Option<u32> {
    let fd = net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        Some(netlink::SOCK_DIAG),
    )
    .ok()?;
    let kernel = netlink::SocketAddrNetlink::new(0, 0);
    net::connect(&fd, &kernel).ok()?;
    // SAFETY: AsyncFd exclusively owns this OwnedFd; it stays open and
    // refers to the same netlink socket until the registration is dropped.
    let fd = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }.ok()?;
    let request = request(socket);
    if net::send(fd.get_ref(), &request, SendFlags::empty()).ok()? != request.len() {
        return None;
    }
    let mut buf = [0u8; 256];
    let (len, sender) = fd
        .async_io(Interest::READABLE, |fd| {
            net::recvfrom(fd, &mut buf[..], RecvFlags::TRUNC).map(|(_, len, sender)| (len, sender)).map_err(Into::into)
        })
        .await
        .ok()?;
    let sender = netlink::SocketAddrNetlink::try_from(sender?).ok()?;
    if sender != kernel {
        return None;
    }
    response(buf.get(..len)?, socket)
}

/// The connected peer and the process a status reply names. None for a remote connection or an impossible PID.
pub(crate) fn reported_pid(peer: Option<u32>, reported: u64) -> Option<(u32, u32)> {
    let peer = peer?;
    let pid = u32::try_from(reported).ok().filter(|&pid| pid != 0)?;
    Some((peer, pid))
}

pub(crate) fn process_owns_socket(pid: u32, inode: u32) -> bool {
    socket_descriptor(pid, inode).is_some()
}

pub(crate) fn socket_descriptor(pid: u32, inode: u32) -> Option<std::path::PathBuf> {
    let link = format!("socket:[{inode}]");
    fs::read_dir(format!("/proc/{pid}/fd"))
        .ok()?
        .filter_map(Result::ok)
        .map(|fd| fd.path())
        .find(|path| fs::read_link(path).is_ok_and(|target| target.as_os_str().as_bytes() == link.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::{UnixListener, UnixStream};

    fn inode(socket: &UnixStream) -> u32 {
        u32::try_from(rustix::fs::fstat(socket).unwrap().st_ino).unwrap()
    }

    async fn lookup(socket: LocalSocket) -> Option<u32> {
        tokio::time::timeout(super::super::CHECK_WITHIN, peer_inode(socket)).await.unwrap()
    }

    #[test]
    fn remote_and_missing_or_invalid_pids_name_no_process() {
        assert_eq!(reported_pid(Some(42), 42), Some((42, 42)));
        assert_eq!(reported_pid(None, 42), None);
        assert_eq!(reported_pid(Some(42), 0), None);
        assert_eq!(reported_pid(Some(42), u64::from(u32::MAX) + 1), None);
    }

    #[tokio::test]
    async fn rebinding_the_path_does_not_change_the_connected_peer() {
        let dir = crate::test_socket::socket_dir(&["socket"]);
        let path = dir.path().join("socket");
        let first = UnixListener::bind(&path).unwrap();
        let client = UnixStream::connect(&path).unwrap();
        let (accepted, _) = first.accept().unwrap();
        let socket = LocalSocket { inode: inode(&client), cookie: net::sockopt::socket_cookie(&client).unwrap() };
        assert_eq!(lookup(socket).await, Some(inode(&accepted)));
        assert!(process_owns_socket(std::process::id(), inode(&accepted)));
        fs::remove_file(&path).unwrap();
        let second = UnixListener::bind(&path).unwrap();
        let replacement = UnixStream::connect(&path).unwrap();
        let (new_peer, _) = second.accept().unwrap();
        assert_ne!(inode(&new_peer), inode(&accepted));
        assert_eq!(client.peer_addr().unwrap().as_pathname(), replacement.peer_addr().unwrap().as_pathname());
        assert_eq!(lookup(socket).await, Some(inode(&accepted)));
        assert_eq!(lookup(LocalSocket { cookie: socket.cookie.wrapping_add(1), ..socket }).await, None);
    }
}

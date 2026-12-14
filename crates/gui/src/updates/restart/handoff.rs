//! Carry the same open file description on both existing restart sockets. An
//! older workspace receiver reads the same bytes and the kernel drops its copy.

use super::*;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
    recvmsg, sendmsg,
};
use std::{
    io::{IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::fd::AsFd,
};

pub(super) fn send(socket: &mut UnixStream, bytes: &[u8], reservation: &File) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let files = [reservation.as_fd()];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(&files)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let sent = sendmsg(&*socket, &[IoSlice::new(bytes)], &mut control, SendFlags::NOSIGNAL)?;
    socket.write_all(&bytes[sent..])
}

pub(super) struct Handoff {
    pub request: Request,
    pub snapshot: Vec<u8>,
    pub reservation: Option<File>,
}

pub(super) fn receive(socket: UnixStream) -> anyhow::Result<Option<Handoff>> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut first = [0];
    let received = recvmsg(&socket, &mut [IoSliceMut::new(&mut first)], &mut control, RecvFlags::CMSG_CLOEXEC)?;
    if received.bytes == 0 {
        return Ok(None);
    }
    let mut reservation = None;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(files) = message {
            for file in files {
                anyhow::ensure!(reservation.is_none(), "duplicate restart reservation");
                reservation = Some(File::from(file));
            }
        }
    }
    Ok(Request::read(first.as_slice().chain(socket))?.map(|(request, snapshot)| Handoff {
        request,
        snapshot,
        reservation,
    }))
}

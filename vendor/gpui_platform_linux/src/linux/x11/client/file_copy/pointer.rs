use std::os::fd::AsRawFd;

use gpui::FileDropId;
use x11rb::{
    protocol::{
        xinput::{self, ConnectionExt as _},
        xproto::{ConnectionExt as _, Window},
    },
    xcb_ffi::XCBConnection,
};

use super::protocol::Position;

// Check the transport, not a display name that could resolve to TCP.
pub(super) fn local(connection: &XCBConnection) -> bool {
    let mut address = std::mem::MaybeUninit::<libc::sockaddr_storage>::uninit();
    let mut length = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    // The connection owns the fd and getpeername initializes the returned address on success.
    unsafe {
        libc::getpeername(connection.as_raw_fd(), address.as_mut_ptr().cast(), &mut length) == 0
            && length as usize >= std::mem::offset_of!(libc::sockaddr_un, sun_path)
            && (*address.as_ptr()).ss_family as i32 == libc::AF_UNIX
    }
}

#[derive(Clone, Copy)]
pub(super) struct Press {
    pub id: FileDropId,
    pub window: Window,
    pub root: Window,
    master: u16,
    device: u16,
    time: u32,
    pub motion: Option<Position>,
}

fn native(event: &xinput::ButtonPressEvent) -> bool {
    event.response_type & 0x80 == 0
        && event.time != 0
        && !event.flags.contains(xinput::PointerEventFlags::POINTER_EMULATED)
}

fn left_only(buttons: &[u32]) -> bool {
    matches!(buttons, [2, rest @ ..] if rest.iter().all(|&mask| mask == 0))
}

impl Press {
    pub fn new(event: &xinput::ButtonPressEvent) -> Option<Self> {
        (native(event)
            && event.detail == 1
            && event.deviceid > 1
            && event.sourceid > 1
            && event.deviceid != event.sourceid
            && event.button_mask.iter().all(|&mask| mask == 0))
        .then(|| Self {
            id: FileDropId::allocate(),
            window: event.event,
            root: event.root,
            master: event.deviceid,
            device: event.sourceid,
            time: event.time,
            motion: None,
        })
    }

    pub fn position(&mut self, event: &xinput::MotionEvent) -> Option<Position> {
        if !native(event)
            || event.event != self.window
            || event.root != self.root
            || event.deviceid != self.master
            || event.sourceid != self.device
            || !left_only(&event.button_mask)
            || (event.time.wrapping_sub(self.time) as i32) < 0
        {
            return None;
        }
        self.time = event.time;
        let position = Position { x: (event.root_x >> 16) as i16, y: (event.root_y >> 16) as i16, time: event.time };
        self.motion = Some(position);
        Some(position)
    }

    pub fn changed(&self, event: &xinput::DeviceChangedEvent) -> bool {
        event.deviceid == self.master || event.deviceid == self.device
    }

    // The exit event can already be stale by the time GPUI offers the file.
    pub fn held(&self, connection: &XCBConnection) -> anyhow::Result<()> {
        let devices = connection.xinput_xi_query_device(self.device)?.reply()?;
        anyhow::ensure!(devices.infos.iter().any(|d| d.enabled
            && d.deviceid == self.device
            && d.type_ == xinput::DeviceType::SLAVE_POINTER
            && d.attachment == self.master));
        let pointer = connection.xinput_xi_query_pointer(self.window, self.master)?.reply()?;
        anyhow::ensure!(pointer.same_screen && pointer.root == self.root && left_only(&pointer.buttons));
        let bounds = connection.get_geometry(self.window)?.reply()?;
        let (x, y) = (pointer.win_x >> 16, pointer.win_y >> 16);
        anyhow::ensure!(x < 0 || y < 0 || x >= i32::from(bounds.width) || y >= i32::from(bounds.height));
        Ok(())
    }
}

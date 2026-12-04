use gpui_kit::{Pixels, Size, Window, px, size};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::protocol::{
    randr::{ConnectionExt as _, MonitorInfo},
    xproto::{AtomEnum, ConnectionExt as _, MapState},
};

pub(super) fn window_id(window: &Window) -> Option<u32> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        _ => None,
    }
}

pub(super) fn focused(xid: u32) -> bool {
    let Ok((connection, _)) = x11rb::connect(None) else { return false };
    connection.get_input_focus().ok().and_then(|reply| reply.reply().ok()).is_some_and(|r| r.focus == xid)
}

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub device_size: [u16; 2],
    pub special: bool,
}

x11rb::atom_manager! {
    Atoms: AtomCookies {
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ,
    }
}

pub(super) fn frame(xid: u32) -> Option<Frame> {
    let (connection, _) = x11rb::connect(None).ok()?;
    let atoms = Atoms::new(&connection).ok()?.reply().ok()?;
    // The WM can have published its state even though GPUI has not processed
    // PropertyNotify. Read it alongside the native geometry, not the cache.
    let geometry = connection.get_geometry(xid).ok()?;
    let property = connection.get_property(false, xid, atoms._NET_WM_STATE, AtomEnum::ATOM, 0, 64).ok()?;
    let geometry = geometry.reply().ok()?;
    let property = property.reply().ok()?;
    let special = if property.type_ == u32::from(AtomEnum::NONE) {
        false
    } else {
        if property.bytes_after != 0 {
            return None;
        }
        // GPUI counts only both axes as maximized, but one axis is still
        // geometry the window manager chose, not a size the user picked.
        property.value32()?.any(|state| {
            state == atoms._NET_WM_STATE_FULLSCREEN
                || state == atoms._NET_WM_STATE_MAXIMIZED_VERT
                || state == atoms._NET_WM_STATE_MAXIMIZED_HORZ
        })
    };
    Some(Frame { device_size: [geometry.width, geometry.height], special })
}

pub(super) enum Placement {
    Mapping,
    Mapped(Size<Pixels>),
}

pub(super) fn mapped_monitor(xid: u32, scale: f32) -> Option<Placement> {
    let (connection, _) = x11rb::connect(None).ok()?;
    let geometry = connection.get_geometry(xid).ok()?;
    if connection.get_window_attributes(xid).ok()?.reply().ok()?.map_state != MapState::VIEWABLE {
        return Some(Placement::Mapping);
    }
    let geometry = geometry.reply().ok()?;
    let location = connection.translate_coordinates(xid, geometry.root, 0, 0).ok()?;
    let monitors = connection.randr_get_monitors(geometry.root, true).ok()?;
    let location = location.reply().ok()?;
    let [x, y, width, height] =
        [location.dst_x.into(), location.dst_y.into(), geometry.width.into(), geometry.height.into()];
    let monitors = monitors.reply().ok()?.monitors;
    let output = monitor_at(&monitors, [x, y, width, height])?;
    Some(Placement::Mapped(size(px(f32::from(output.width) / scale), px(f32::from(output.height) / scale))))
}

fn monitor_at(monitors: &[MonitorInfo], [x, y, width, height]: [i32; 4]) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .filter_map(|m| {
            let mx = i32::from(m.x);
            let my = i32::from(m.y);
            let w = (x + width).min(mx + i32::from(m.width)) - x.max(mx);
            let h = (y + height).min(my + i32::from(m.height)) - y.max(my);
            (w > 0 && h > 0).then(|| ((i64::from(w) * i64::from(h), m.primary), m))
        })
        .max_by_key(|(key, _)| *key)
        .map(|(_, m)| m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_monitor_with_the_most_window_overlap() {
        let monitors = [
            MonitorInfo { x: -850, width: 850, height: 620, primary: true, ..Default::default() },
            MonitorInfo { width: 1200, height: 1000, ..Default::default() },
        ];
        assert_eq!(monitor_at(&monitors, [-600, 0, 1000, 600]).map(|m| m.x), Some(-850));
        assert_eq!(monitor_at(&monitors, [-300, 0, 1000, 600]).map(|m| m.x), Some(0));
        assert!(monitor_at(&monitors, [0, 1000, 1000, 600]).is_none());
    }
}

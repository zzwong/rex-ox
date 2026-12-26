use gpui_kit::{Bounds, DisplayId, Pixels, Point, Size, Window, point, px, size};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection as _;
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

x11rb::atom_manager! {
    PlacementAtoms: PlacementCookies {
        _NET_CURRENT_DESKTOP,
        _NET_WORKAREA,
    }
}

#[derive(Clone, Copy)]
pub(in crate::workspace) enum DropSizing {
    Fit,
    Preserve,
}

pub(in crate::workspace) fn drop_bounds(
    window: &Window,
    position: Point<Pixels>,
    desired: Size<Pixels>,
    title_inset: Pixels,
    sizing: DropSizing,
) -> Option<Bounds<Pixels>> {
    let xid = window_id(window)?;
    let (connection, _) = x11rb::connect(None).ok()?;
    let geometry = connection.get_geometry(xid).ok()?.reply().ok()?;
    let root = geometry.root;
    let scale = window.scale_factor();
    let to_device = |n: Pixels| (n.as_f32() * scale).round() as i16;
    let pos =
        connection.translate_coordinates(xid, root, to_device(position.x), to_device(position.y)).ok()?.reply().ok()?;
    if !pos.same_screen {
        return None;
    }
    let [x, y] = [i32::from(pos.dst_x), i32::from(pos.dst_y)];
    let monitors = connection.randr_get_monitors(root, true).ok().and_then(|request| request.reply().ok());
    let screen = connection.setup().roots.iter().find(|screen| screen.root == root)?;
    let monitor = match monitors {
        Some(reply) if !reply.monitors.is_empty() => {
            let m = monitor_at(&reply.monitors, [x, y, 1, 1])?;
            [i32::from(m.x), i32::from(m.y), i32::from(m.width), i32::from(m.height)]
        }
        _ => [0, 0, i32::from(screen.width_in_pixels), i32::from(screen.height_in_pixels)],
    };
    let work_area = monitor_work_area(&connection, root, monitor);
    let logical = |n| px(n as f32 / scale);
    Some(place_drop(point(logical(x), logical(y)), desired, title_inset, work_area.map(logical), sizing))
}

pub(crate) fn quick_work_area(follow_mouse: bool) -> Option<(DisplayId, Bounds<i32>)> {
    let (connection, default_screen) = x11rb::connect(None).ok()?;
    let screens = &connection.setup().roots;
    // GPUI selects the X screen by display ID. RandR selects a monitor on that screen.
    let mut index = default_screen;
    let mut pointer = None;
    if follow_mouse {
        for (i, screen) in screens.iter().enumerate() {
            let reply = connection.query_pointer(screen.root).ok()?.reply().ok()?;
            if reply.same_screen {
                index = i;
                pointer = Some([i32::from(reply.root_x), i32::from(reply.root_y)]);
                break;
            }
        }
    }
    let root = screens.get(index)?.root;
    let monitors = connection.randr_get_monitors(root, true).ok().and_then(|request| request.reply().ok());
    let monitor = monitors.as_ref().and_then(|reply| quick_monitor(&reply.monitors, pointer));
    let rect = if let Some(m) = monitor {
        [i32::from(m.x), i32::from(m.y), i32::from(m.width), i32::from(m.height)]
    } else {
        let geometry = connection.get_geometry(root).ok()?.reply().ok()?;
        if geometry.width == 0 || geometry.height == 0 {
            return None;
        }
        [0, 0, i32::from(geometry.width), i32::from(geometry.height)]
    };
    Some((DisplayId::new(index as u64), monitor_work_area(&connection, root, rect)))
}

fn quick_monitor(monitors: &[MonitorInfo], pointer: Option<[i32; 2]>) -> Option<&MonitorInfo> {
    let valid = || monitors.iter().filter(|m| m.width > 0 && m.height > 0);
    pointer
        .and_then(|[x, y]| monitor_at(monitors, [x, y, 1, 1]))
        .or_else(|| valid().find(|m| m.primary))
        .or_else(|| valid().next())
}

fn monitor_work_area(
    connection: &impl x11rb::connection::Connection,
    root: u32,
    [x, y, w, h]: [i32; 4],
) -> Bounds<i32> {
    let monitor = Bounds::new(point(x, y), size(w, h));
    work_area(connection, root, monitor).unwrap_or(monitor)
}

fn work_area(connection: &impl x11rb::connection::Connection, root: u32, monitor: Bounds<i32>) -> Option<Bounds<i32>> {
    let atoms = PlacementAtoms::new(connection).ok()?.reply().ok()?;
    let desktop = connection
        .get_property(false, root, atoms._NET_CURRENT_DESKTOP, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?
        .value32()?
        .next()?;
    // Some WMs publish one work rectangle per output. EWMH only specifies
    // one rectangle for the whole desktop, which can miss output-local struts.
    if let Some(area) = (|| {
        let atom = connection.intern_atom(true, format!("_GTK_WORKAREAS_D{desktop}").as_bytes()).ok()?.reply().ok()?;
        if atom.atom == u32::from(AtomEnum::NONE) {
            return None;
        }
        let reply = connection.get_property(false, root, atom.atom, AtomEnum::CARDINAL, 0, 1024).ok()?.reply().ok()?;
        let values: Vec<_> = reply.value32()?.collect();
        (reply.bytes_after == 0 && values.len().is_multiple_of(4)).then_some(())?;
        best_work_area(&values, monitor)
    })() {
        return Some(area);
    }
    let reply = connection
        .get_property(false, root, atoms._NET_WORKAREA, AtomEnum::CARDINAL, desktop.checked_mul(4)?, 4)
        .ok()?
        .reply()
        .ok()?;
    best_work_area(&reply.value32()?.collect::<Vec<_>>(), monitor)
}

fn best_work_area(values: &[u32], monitor: Bounds<i32>) -> Option<Bounds<i32>> {
    values
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|rect| {
            let x = rect[0] as i32;
            let y = rect[1] as i32;
            let w = i32::try_from(rect[2]).ok()?;
            let h = i32::try_from(rect[3]).ok()?;
            x.checked_add(w)?;
            y.checked_add(h)?;
            let area = Bounds::new(point(x, y), size(w, h)).intersect(&monitor);
            // A neighbouring output's work rectangle must not win off-monitor.
            (area.size.width > 0 && area.size.height > 0).then_some(area)
        })
        .max_by_key(|area| i64::from(area.size.width) * i64::from(area.size.height))
}

fn place_drop(
    release: Point<Pixels>,
    desired: Size<Pixels>,
    title_inset: Pixels,
    work_area: Bounds<Pixels>,
    sizing: DropSizing,
) -> Bounds<Pixels> {
    let size = match sizing {
        DropSizing::Fit => desired.min(&work_area.size),
        DropSizing::Preserve => desired,
    };
    // If the pane can't fit, keep a title segment reachable without shrinking its grid.
    let (left, right) = if size.width <= work_area.size.width {
        (work_area.left(), work_area.left() + (work_area.size.width - size.width))
    } else {
        let reach = px(120.).min(work_area.size.width);
        (work_area.left() + reach - size.width, work_area.right() - reach)
    };
    let bottom = if size.height <= work_area.size.height {
        work_area.top() + (work_area.size.height - size.height)
    } else {
        (work_area.bottom() - title_inset * 2.).max(work_area.top())
    };
    let origin = point(
        (release.x - size.width / 2.).clamp(left, right.max(left)),
        (release.y - title_inset).clamp(work_area.top(), bottom),
    );
    Bounds::new(origin, size)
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

pub(super) fn mapped(xid: u32) -> bool {
    let Ok((connection, _)) = x11rb::connect(None) else { return false };
    // An unmapped ancestor can hide an already mapped client window.
    connection
        .get_window_attributes(xid)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .is_some_and(|attrs| attrs.map_state != MapState::UNMAPPED)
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
    fn puts_the_title_under_the_drop_unless_it_needs_to_fit_the_work_area() {
        let p = |x, y| point(px(x), px(y));
        let s = |w, h| size(px(w), px(h));
        let work = Bounds::new(p(-800., 30.), s(800., 580.));
        let requested = s(500., 400.);
        let place = |x, y| place_drop(p(x, y), requested, px(40.), work, DropSizing::Fit);
        assert_eq!(place(-420., 150.), Bounds::new(p(-670., 110.), requested));
        assert_eq!(place(-5., 608.), Bounds::new(p(-500., 210.), requested));
        assert_eq!(place(-790., 10.), Bounds::new(p(-800., 30.), requested));
        assert_eq!(place_drop(p(-420., 150.), s(1280., 800.), px(40.), work, DropSizing::Fit), work);
        let scaled = Bounds::new(p(0.2, 40.3), s(1429.6, 804.7));
        assert_eq!(place_drop(p(900., 450.), scaled.size, px(40.), scaled, DropSizing::Fit), scaled);
    }

    #[test]
    fn oversized_pane_keeps_its_size_and_the_title_above_the_panel() {
        let work = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(540.)));
        let desired = size(px(1100.), px(700.));
        let placed = place_drop(point(px(799.), px(590.)), desired, px(36.), work, DropSizing::Preserve);
        assert_eq!(placed, Bounds::new(point(px(249.), px(468.)), desired));
        assert!(placed.intersect(&work).size.width >= px(120.));
    }

    #[test]
    fn clips_each_output_to_its_own_panel_reservation() {
        let areas = [(-850_i32) as u32, 48, 850, 572, 0, 0, 1200, 970];
        let left = Bounds::new(point(-850, 0), size(850, 620));
        let right = Bounds::new(point(0, 0), size(1200, 1000));
        assert_eq!(best_work_area(&areas, left), Some(Bounds::new(point(-850, 48), size(850, 572))));
        assert_eq!(best_work_area(&areas, right), Some(Bounds::new(point(0, 0), size(1200, 970))));
        assert_eq!(best_work_area(&areas[..4], right), None);
    }

    #[test]
    fn pointer_selects_one_offset_monitor_before_applying_its_panels() {
        let monitors = [
            MonitorInfo { x: -1600, width: 1600, height: 1000, primary: true, ..Default::default() },
            MonitorInfo { y: -900, width: 1400, height: 948, ..Default::default() },
        ];
        let output = monitor_at(&monitors, [0, -100, 1, 1]).unwrap();
        assert_eq!((output.x, output.y), (0, -900));
        let monitor = Bounds::new(
            point(i32::from(output.x), i32::from(output.y)),
            size(i32::from(output.width), i32::from(output.height)),
        );
        let areas = [(-1600_i32) as u32, 48, 1600, 952, 0, (-852_i32) as u32, 1400, 900];
        assert_eq!(best_work_area(&areas, monitor), Some(Bounds::new(point(0, -852), size(1400, 900))));
        assert_eq!(monitor_at(&monitors, [-1, 100, 1, 1]).map(|m| m.x), Some(-1600));
        assert!(monitor_at(&monitors, [0, 100, 1, 1]).is_none());
    }

    #[test]
    fn quick_terminal_monitor_uses_the_mouse_or_primary_without_placing_in_a_gap() {
        let mut monitors = [
            MonitorInfo { x: -1600, width: 1600, height: 1000, ..Default::default() },
            MonitorInfo { y: -900, width: 1400, height: 948, primary: true, ..Default::default() },
        ];
        assert_eq!(quick_monitor(&monitors, Some([-1, 100])).map(|m| m.x), Some(-1600));
        assert_eq!(quick_monitor(&monitors, Some([0, 100])).map(|m| m.y), Some(-900));
        assert_eq!(quick_monitor(&monitors, None).map(|m| m.y), Some(-900));
        monitors[1].width = 0;
        assert_eq!(quick_monitor(&monitors, None).map(|m| m.x), Some(-1600));
        assert!(quick_monitor(&monitors[1..], None).is_none());
        assert!(quick_monitor(&[], Some([0, 0])).is_none());
    }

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

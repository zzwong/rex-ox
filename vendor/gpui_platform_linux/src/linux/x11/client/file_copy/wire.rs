use std::{rc::Rc, time::Instant};

use anyhow::{Result, ensure};
use x11rb::{
    NONE,
    connection::Connection as _,
    protocol::res::{Client, ConnectionExt as _},
    protocol::xproto::{
        self, Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
        EventMask, MapState, PropMode, SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
    },
    wrapper::ConnectionExt as _,
    xcb_ffi::XCBConnection,
};

use super::{X11ClientState, XcbAtoms, protocol::Position};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Target {
    pub window: Window,
    version: u32,
}

// Follow the actual stacking path through WM frames, never a focus hint or a root proxy.
pub(super) fn target_at(state: &X11ClientState, root: Window, point: Position) -> Result<Option<Target>> {
    let conn = &state.xcb_connection;
    let mut parent = root;
    let mut target = None;
    for _ in 0..16 {
        let hit = conn.translate_coordinates(root, parent, point.x, point.y)?.reply()?;
        ensure!(hit.same_screen);
        let window = hit.child;
        if window == NONE {
            return Ok(target);
        }
        // A reparenting WM can advertise XDND on the frame above a GPUI window.
        ensure!(!state.windows.contains_key(&window));
        parent = window;
        if target.is_some() {
            continue;
        }
        let aware = conn.get_property(false, window, state.atoms.XdndAware, AtomEnum::ANY, 0, 1)?.reply()?;
        if aware.type_ != NONE {
            ensure!(aware.type_ == u32::from(AtomEnum::ATOM) && aware.bytes_after == 0);
            let Some(version) = aware.value32().and_then(|mut words| words.next()) else { return Ok(None) };
            let proxy = conn.get_property(false, window, state.atoms.XdndProxy, AtomEnum::ANY, 0, 0)?.reply()?;
            if version < 3 || proxy.type_ != NONE {
                return Ok(None);
            }
            target = Some(Target { window, version: version.min(5) });
        }
    }
    Ok(None)
}

// GTK requests the selection on a helper window belonging to the accepting X connection.
pub(super) fn same_client(clients: &[Client], target: Window, requestor: Window) -> bool {
    clients.iter().any(|client| {
        let mask = !client.resource_mask;
        client.resource_base != NONE
            && target & mask == client.resource_base
            && requestor & mask == client.resource_base
    })
}

// A new, unmapped source for each visit isolates late replies even on A -> B -> A.
pub(super) struct Endpoint {
    conn: Rc<XCBConnection>,
    pub owner: Window,
    pub target: Target,
    watching: bool,
    leave: Option<Atom>,
    pub last_sent: u64,
}

impl Endpoint {
    pub fn open(state: &X11ClientState, parent: Window, target: Target, point: Position) -> Result<Self> {
        let conn = &state.xcb_connection;
        let atoms = &state.atoms;
        let owner = conn.generate_id()?;
        conn.create_window(
            0,
            owner,
            parent,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )?
        .check()?;
        let mut endpoint = Self { conn: conn.clone(), owner, target, watching: false, leave: None, last_sent: 0 };
        conn.change_property32(PropMode::REPLACE, owner, atoms.XdndAware, AtomEnum::ATOM, &[5])?.check()?;
        conn.change_property32(
            PropMode::REPLACE,
            owner,
            atoms.XdndActionList,
            AtomEnum::ATOM,
            &[atoms.XdndActionCopy],
        )?
        .check()?;
        {
            // Don't displace an existing drag or overwrite any event subscription of this connection.
            let _ungrab = server_guard(conn)?;
            let attributes = conn.get_window_attributes(target.window)?.reply()?;
            ensure!(attributes.class == WindowClass::INPUT_OUTPUT && attributes.map_state == MapState::VIEWABLE);
            ensure!(attributes.your_event_mask == EventMask::NO_EVENT);
            ensure!(conn.get_selection_owner(atoms.XdndSelection)?.reply()?.owner == NONE);
            conn.change_window_attributes(
                target.window,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
            )?
            .check()?;
            endpoint.watching = true;
            conn.set_selection_owner(owner, atoms.XdndSelection, point.time)?.check()?;
            endpoint.check_owner(atoms)?;
        }
        endpoint.send(atoms.XdndEnter, [owner, target.version << 24, atoms.TextUriList, NONE, NONE])?;
        endpoint.leave = Some(atoms.XdndLeave);
        endpoint.position(atoms, point)?;
        Ok(endpoint)
    }

    fn send(&mut self, kind: Atom, data: [u32; 5]) -> Result<()> {
        let event = ClientMessageEvent::new(32, self.target.window, kind, data);
        let sent = self.conn.send_event(false, self.target.window, EventMask::NO_EVENT, event)?;
        self.last_sent = sent.sequence_number();
        sent.check()?;
        Ok(())
    }

    fn check_owner(&self, atoms: &XcbAtoms) -> Result<()> {
        ensure!(self.conn.get_selection_owner(atoms.XdndSelection)?.reply()?.owner == self.owner);
        Ok(())
    }

    pub fn position(&mut self, atoms: &XcbAtoms, point: Position) -> Result<()> {
        self.send(atoms.XdndPosition, [self.owner, 0, point.packed(), point.time, atoms.XdndActionCopy])
    }

    pub fn drop_at(&mut self, atoms: &XcbAtoms, point: Position) -> Result<()> {
        self.check_owner(atoms)?;
        self.send(atoms.XdndDrop, [self.owner, 0, point.time, 0, 0])?;
        self.leave = None;
        Ok(())
    }

    pub fn deliver(
        &self,
        atoms: &XcbAtoms,
        request: &SelectionRequestEvent,
        bytes: &[u8],
        deadline: Instant,
    ) -> Result<()> {
        // Fence owner replacement and target XID reuse across the one property write.
        let _ungrab = server_guard(&self.conn)?;
        self.check_owner(atoms)?;
        let attributes = self.conn.get_window_attributes(self.target.window)?.reply()?;
        ensure!(
            attributes.map_state == MapState::VIEWABLE && attributes.your_event_mask == EventMask::STRUCTURE_NOTIFY
        );
        if request.requestor != self.target.window {
            let clients = self.conn.res_query_clients()?.reply()?.clients;
            ensure!(same_client(&clients, self.target.window, request.requestor));
        }
        let existing =
            self.conn.get_property(false, request.requestor, request.property, AtomEnum::ANY, 0, 0)?.reply()?;
        ensure!(existing.type_ == NONE && Instant::now() < deadline);
        self.conn
            .change_property8(PropMode::REPLACE, request.requestor, request.property, atoms.TextUriList, bytes)?
            .check()?;
        Ok(())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        if let Some(kind) = self.leave {
            let leave = ClientMessageEvent::new(32, self.target.window, kind, [self.owner, 0, 0, 0, 0]);
            let _ = self.conn.send_event(false, self.target.window, EventMask::NO_EVENT, leave);
        }
        if self.watching {
            let mask = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
            let _ = self.conn.change_window_attributes(self.target.window, &mask);
        }
        // Destruction releases only our selection, even when another owner has already taken over.
        let _ = self.conn.destroy_window(self.owner);
        let _ = self.conn.flush();
    }
}

fn server_guard(conn: &XCBConnection) -> Result<impl Drop + '_> {
    let grab = conn.grab_server()?;
    let guard = gpui_util::defer(move || {
        let _ = conn.ungrab_server();
        let _ = conn.flush();
    });
    grab.check()?;
    Ok(guard)
}

pub(super) fn notify(conn: &XCBConnection, request: &SelectionRequestEvent, accepted: bool) {
    let event = SelectionNotifyEvent {
        response_type: xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property: if accepted { request.property } else { NONE },
    };
    let _ = conn.send_event(false, request.requestor, EventMask::NO_EVENT, event);
    let _ = conn.flush();
}

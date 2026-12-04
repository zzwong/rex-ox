//! Read keyboard focus in display order, independently of when GPUI handles it.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use gpui_kit::{BackgroundExecutor, Platform, Task, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use tokio::sync::mpsc;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_keyboard, wl_registry, wl_seat},
};
use x11rb::{
    connection::Connection as _,
    protocol::{
        Event, xinput,
        xinput::ConnectionExt as _,
        xproto::{self, ConnectionExt as _},
    },
    rust_connection::RustConnection,
};

#[derive(PartialEq, Eq)]
pub(super) enum WindowKey {
    X11(u32),
    Wayland(wayland_client::backend::ObjectId),
}

pub(super) enum DisplayFocus {
    X11(Box<X11Focus>),
    Wayland(Box<WaylandFocus>),
}

impl DisplayFocus {
    pub(super) fn new(window: &Window, platform: Rc<dyn Platform>) -> Result<Option<Self>> {
        match window.display_handle()?.as_raw() {
            RawDisplayHandle::Xcb(_) => Ok(Some(Self::X11(Box::new(X11Focus::new()?)))),
            RawDisplayHandle::Wayland(handle) => {
                Ok(Some(Self::Wayland(Box::new(WaylandFocus::new(handle, platform)?))))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn watch(&self, window: &Window) -> Result<Option<WindowKey>> {
        match (self, HasWindowHandle::window_handle(window)?.as_raw()) {
            (Self::X11(reader), RawWindowHandle::Xcb(handle)) => {
                let xid = handle.window.get();
                reader
                    .conn
                    .xinput_xi_select_events(
                        xid,
                        &[xinput::EventMask {
                            deviceid: xinput::Device::ALL_MASTER.into(),
                            mask: vec![xinput::XIEventMask::FOCUS_IN],
                        }],
                    )?
                    .check()?;
                Ok(Some(WindowKey::X11(xid)))
            }
            (Self::Wayland(_), RawWindowHandle::Wayland(handle)) => {
                // SAFETY: the native window handle keeps the wl_surface live for this call.
                let id = unsafe {
                    wayland_client::backend::ObjectId::from_ptr(
                        wayland_client::protocol::wl_surface::WlSurface::interface(),
                        handle.surface.as_ptr().cast(),
                    )?
                };
                Ok(Some(WindowKey::Wayland(id)))
            }
            _ => Ok(None),
        }
    }

    pub(super) fn read(&self, active: &WindowKey) -> Result<Vec<(WindowKey, u32)>> {
        match (self, active) {
            (Self::X11(reader), WindowKey::X11(xid)) => reader.read(*xid),
            (Self::Wayland(reader), WindowKey::Wayland(_)) => reader.read(),
            _ => Ok(Vec::new()),
        }
    }
}

pub(super) struct X11Focus {
    conn: RustConnection,
    clock_window: xproto::Window,
}

impl X11Focus {
    fn new() -> Result<Self> {
        // XI2 event masks are per connection. Don't touch GPUI's masks.
        let (conn, screen) = x11rb::connect(None)?;
        let version = conn.xinput_xi_query_version(2, 0)?.reply()?;
        ensure!(version.major_version >= 2, "XInput2 unavailable");
        let clock_window = conn.generate_id()?;
        conn.create_window(
            0,
            clock_window,
            conn.setup().roots[screen].root,
            0,
            0,
            1,
            1,
            0,
            xproto::WindowClass::INPUT_ONLY,
            0,
            &xproto::CreateWindowAux::new().event_mask(xproto::EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        Ok(Self { conn, clock_window })
    }

    fn read(&self, active: xproto::Window) -> Result<Vec<(WindowKey, u32)>> {
        // Fence the XI2 events; the current focus could already be somewhere else.
        let current = self.conn.get_input_focus()?.reply()?.focus;
        let mut focused = Vec::new();
        self.collect(&mut focused)?;
        if current == active && !focused.iter().any(|(key, _)| *key == WindowKey::X11(active)) {
            // A window can be focused on map, before we select XI2 on it.
            // Order that observation in the same server clock as XI2 events.
            let request = self.conn.change_property(
                xproto::PropMode::REPLACE,
                self.clock_window,
                xproto::AtomEnum::WM_NAME,
                xproto::AtomEnum::STRING,
                8,
                0,
                &[],
            )?;
            let current = self.conn.get_input_focus()?.reply()?.focus;
            request.check()?;
            let time = self.collect(&mut focused)?.context("missing X11 clock event")?;
            if current == active && !focused.iter().any(|(key, _)| *key == WindowKey::X11(active)) {
                focused.push((WindowKey::X11(active), time));
            }
        }
        Ok(focused)
    }

    fn collect(&self, focused: &mut Vec<(WindowKey, u32)>) -> Result<Option<u32>> {
        use xinput::NotifyMode;

        let mut time = None;
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::XinputFocusIn(event)
                    if event.response_type & 0x80 == 0
                        && matches!(
                            event.mode,
                            NotifyMode::NORMAL
                                | NotifyMode::WHILE_GRABBED
                                | NotifyMode::UNGRAB
                                | NotifyMode::PASSIVE_UNGRAB
                        )
                        && event.detail != xinput::NotifyDetail::INFERIOR =>
                {
                    focused.push((WindowKey::X11(event.event), event.time));
                }
                Event::PropertyNotify(event)
                    if event.response_type & 0x80 == 0 && event.window == self.clock_window =>
                {
                    time = Some(event.time);
                }
                _ => {}
            }
        }
        Ok(time)
    }
}

pub(super) struct WaylandFocus {
    guest: Arc<Mutex<Option<WaylandQueue>>>,
    _platform: Rc<dyn Platform>,
}

struct WaylandQueue {
    state: WaylandState,
    queue: EventQueue<WaylandState>,
}

impl WaylandFocus {
    fn new(handle: raw_window_handle::WaylandDisplayHandle, platform: Rc<dyn Platform>) -> Result<Self> {
        // SAFETY: the supplied GPUI platform owns this display and outlives
        // every proxy and the guest queue. The guest does not close it.
        let backend = unsafe { wayland_client::backend::Backend::from_foreign_display(handle.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<WaylandState>(&conn)?;
        let seat = globals.bind(&queue.handle(), 5..=5, ())?;
        let mut state = WaylandState { seat, keyboard: None, focused: Vec::new() };
        queue.roundtrip(&mut state)?;
        // Capabilities arrive before the keyboard request they trigger.
        queue.roundtrip(&mut state)?;
        Ok(Self { guest: Arc::new(Mutex::new(Some(WaylandQueue { state, queue }))), _platform: platform })
    }

    fn read(&self) -> Result<Vec<(WindowKey, u32)>> {
        let mut guest = self.guest.lock().unwrap();
        let WaylandQueue { queue, state } = guest.as_mut().unwrap();
        // The compositor may have sent GPUI's enter before our copy.
        queue.roundtrip(state)?;
        Ok(std::mem::take(&mut state.focused))
    }

    pub(super) fn take_focus(&self) -> Vec<(WindowKey, u32)> {
        std::mem::take(&mut self.guest.lock().unwrap().as_mut().unwrap().state.focused)
    }

    pub(super) fn background_drain(&self, executor: BackgroundExecutor) -> (Task<()>, mpsc::Receiver<()>) {
        let guest = self.guest.clone();
        let (notify, ready) = mpsc::channel(1);
        let task = executor.clone().spawn(async move {
            loop {
                executor.timer(Duration::from_secs(1)).await;
                // The second keyboard also queues key events. Discard them
                // here and wake the UI only when there is a focus stamp to apply.
                let pending_focus = {
                    let mut guest = guest.lock().unwrap();
                    let Some(WaylandQueue { queue, state }) = guest.as_mut() else { break };
                    if queue.dispatch_pending(state).is_err() {
                        break;
                    }
                    !state.focused.is_empty()
                };
                if pending_focus {
                    let _ = notify.try_send(());
                }
            }
        });
        (task, ready)
    }
}

impl Drop for WaylandFocus {
    fn drop(&mut self) {
        // Retire the guest queue under the same lock as dispatch before
        // releasing the platform that owns the borrowed display.
        self.guest.lock().unwrap().take();
    }
}

struct WaylandState {
    seat: wl_seat::WlSeat,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    focused: Vec<(WindowKey, u32)>,
}

impl Drop for WaylandState {
    fn drop(&mut self) {
        if let Some(keyboard) = self.keyboard.take() {
            keyboard.release();
        }
        self.seat.release();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for WaylandState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            if caps.contains(wl_seat::Capability::Keyboard) {
                if state.keyboard.is_none() {
                    state.keyboard = Some(seat.get_keyboard(qh, ()));
                }
            } else if let Some(keyboard) = state.keyboard.take() {
                keyboard.release();
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Enter { serial, surface, .. } = event {
            state.focused.push((WindowKey::Wayland(surface.id()), serial));
        }
    }
}

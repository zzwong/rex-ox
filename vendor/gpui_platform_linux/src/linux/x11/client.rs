// Modified by the rex-ox project; see patches/README.md.

use anyhow::{Context as _, anyhow};
use ashpd::WindowIdentifier;
use calloop::{
    LoopHandle, RegistrationToken,
    generic::{FdWrapper, Generic},
    timer::{TimeoutAction, Timer},
};
use core::str;
use gpui::{Capslock, GraphicalEnvironment};
use gpui_util::{
    ResultExt as _,
    collections::{FxHashMap, FxHashSet},
};
use http_client::Url;
use log::Level;
use smallvec::SmallVec;
use std::{
    cell::{RefCell, RefMut},
    collections::BTreeMap,
    ops::Deref,
    path::PathBuf,
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

use x11rb::{
    connection::{Connection, RequestConnection},
    cursor,
    errors::ConnectionError,
    protocol::randr::ConnectionExt as _,
    protocol::xinput::ConnectionExt,
    protocol::xkb::ConnectionExt as _,
    protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ClientMessageData, ClientMessageEvent,
        ConnectionExt as _, EventMask, Visibility,
    },
    protocol::{Event, dri3, randr, render, xinput, xkb, xproto},
    resource_manager::Database,
    wrapper::ConnectionExt as _,
    xcb_ffi::XCBConnection,
};
use xim::{AttributeName, Client, InputStyle, x11rb::X11rbClient};
use xkbc::x11::ffi::{XKB_X11_MIN_MAJOR_XKB_VERSION, XKB_X11_MIN_MINOR_XKB_VERSION};
use xkbcommon::xkb::{self as xkbc, STATE_LAYOUT_EFFECTIVE};

use super::{
    ButtonOrScroll, ScrollDirection, X11Display, X11WindowStatePtr, XcbAtoms, XimCallbackEvent,
    XimHandler, activation::RequestSequence, button_or_scroll_from_event_detail, check_reply,
    clipboard::{self, Clipboard},
    get_reply, get_valuator_axis_index, handle_connection_error, modifiers_from_state, pressed_button_from_mask,
    scroll::{Burst, BurstId, FingerScroll, ScrollTarget},
    xcb_flush,
};

use crate::linux::{
    DEFAULT_CURSOR_ICON_NAME, altgr_from_xkb, capslock_from_xkb, cursor_style_to_icon_names,
    feed_xkb_compose, get_xkb_compose_state, is_within_click_distance,
    keyboard_preview::{clear_keyboard_preview, update_keyboard_preview},
    keystroke_from_xkb, keystroke_underlying_dead_key,
    log_cursor_icon_warning, modifiers_from_xkb, new_xkb_context, open_uri_internal,
    platform::{DOUBLE_CLICK_INTERVAL, LaunchResultSender, SCROLL_LINES},
    record_key_down, reveal_path_internal, unshifted_utf32_from_xkb,
    xdg_desktop_portal::{Event as XDPEvent, XDPEventSource},
};
use crate::linux::{LinuxCommon, LinuxKeyboardLayout, X11Window, modifiers_from_xinput_info};

use gpui::{
    AnyWindowHandle, Bounds, ClipboardItem, CursorStyle, FileDropEvent, FileDropId, FrameRequestSource,
    Keystroke, Modifiers, ModifiersChangedEvent, MouseButton, Pixels, PlatformDisplay,
    PlatformFrameSignal, PlatformInput, PlatformKeyboardLayout, PlatformWindow, Point,
    RequestFrameOptions, ScrollDelta, TouchPhase, WindowParams,
    WindowVisibility, point, px,
};
use gpui_renderer_wgpu::{CompositorGpuHint, GpuContext};

mod file_copy;

/// Value for DeviceId parameters which selects all devices.
pub(crate) const XINPUT_ALL_DEVICES: xinput::DeviceId = 0;

/// Value for DeviceId parameters which selects all device groups. Events that
/// occur within the group are emitted by the group itself.
///
/// In XInput 2's interface, these are referred to as "master devices", but that
/// terminology is both archaic and unclear.
pub(crate) const XINPUT_ALL_DEVICE_GROUPS: xinput::DeviceId = 1;

const GPUI_X11_SCALE_FACTOR_ENV: &str = "GPUI_X11_SCALE_FACTOR";
const XDND_DROP_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct WindowRef {
    window: X11WindowStatePtr,
    refresh_state: Option<RefreshState>,
    frame_requested: bool,
    last_visibility: Visibility,
    is_mapped: bool,
}

impl WindowRef {
    pub fn handle(&self) -> AnyWindowHandle {
        self.window.state.borrow().handle
    }

    /// Whether the X server is presenting this window. Compositing window
    /// managers rarely report `FULLY_OBSCURED`, so under them this is the
    /// mapped state alone.
    fn visibility(&self) -> WindowVisibility {
        if self.is_mapped && !matches!(self.last_visibility, Visibility::FULLY_OBSCURED) {
            WindowVisibility::Visible
        } else {
            WindowVisibility::Hidden
        }
    }
}

impl Deref for WindowRef {
    type Target = X11WindowStatePtr;

    fn deref(&self) -> &Self::Target {
        &self.window
    }
}

enum RefreshState {
    Hidden {
        refresh_rate: Duration,
    },
    Idle {
        refresh_rate: Duration,
    },
    PeriodicRefresh {
        refresh_rate: Duration,
        event_loop_token: RegistrationToken,
    },
}

#[derive(Debug)]
#[non_exhaustive]
pub enum EventHandlerError {
    XCBConnectionError(ConnectionError),
    XIMClientError(xim::ClientError),
}

impl std::error::Error for EventHandlerError {}

impl std::fmt::Display for EventHandlerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EventHandlerError::XCBConnectionError(err) => err.fmt(f),
            EventHandlerError::XIMClientError(err) => err.fmt(f),
        }
    }
}

impl From<ConnectionError> for EventHandlerError {
    fn from(err: ConnectionError) -> Self {
        EventHandlerError::XCBConnectionError(err)
    }
}

impl From<xim::ClientError> for EventHandlerError {
    fn from(err: xim::ClientError) -> Self {
        EventHandlerError::XIMClientError(err)
    }
}

#[derive(Debug, Default)]
pub struct Xdnd {
    other_window: xproto::Window,
    target_window: xproto::Window,
    offers_paths: bool,
    requested_at: Option<u32>,
    retrieved: bool,
    position: Option<Point<Pixels>>,
    drop_timeout: Option<RegistrationToken>,
    release: Option<FileDropId>,
}

impl Xdnd {
    fn finish_release(&self, window: &X11WindowStatePtr) {
        if let Some(id) = self.release {
            window.handle_input(PlatformInput::FileDrop(FileDropEvent::ReleaseFinished { id }));
        }
    }
}

#[derive(Debug)]
struct PointerDeviceState {
    master: xinput::DeviceId,
    horizontal: ScrollAxisState,
    vertical: ScrollAxisState,
    finger_scroll: bool,
}

#[derive(Debug, Default)]
struct ScrollAxisState {
    /// Valuator number for looking up this axis's scroll value.
    valuator_number: Option<u16>,
    /// Conversion factor from scroll units to lines.
    multiplier: f32,
    /// Last scroll value for calculating scroll delta.
    ///
    /// This gets set to `None` whenever it might be invalid - when devices change or when window focus changes.
    /// The logic errs on the side of invalidating this, since the consequence is just skipping the delta of one scroll event.
    /// The consequence of not invalidating it can be large invalid deltas, which are much more user visible.
    scroll_value: Option<f32>,
}

pub struct X11ClientState {
    /// A weak pointer to this state, for event-loop callbacks registered by its methods.
    this: X11ClientStatePtr,
    pub(crate) loop_handle: LoopHandle<'static, ()>,
    /// Long-lived sources this client registered on the loop, removed when its
    /// [`X11Connection`] drops.
    registrations: Vec<RegistrationToken>,
    /// The environment this connection was made in, without its activation token.
    graphical_environment: GraphicalEnvironment,

    pub(crate) last_click: Instant,
    pub(crate) last_mouse_button: Option<MouseButton>,
    pub(crate) last_location: Point<Pixels>,
    pub(crate) current_count: usize,
    pub(crate) pinch_scale: f32,

    pub(crate) gpu_context: GpuContext,

    pub(crate) scale_factor: f32,

    xkb_context: xkbc::Context,
    pub(crate) xcb_connection: Rc<XCBConnection>,
    xkb_device_id: i32,
    detectable_auto_repeat: bool,
    client_side_decorations_supported: bool,
    pub(crate) x_root_index: usize,
    pub(crate) resource_database: Database,
    pub(crate) atoms: XcbAtoms,
    pub(crate) windows: FxHashMap<xproto::Window, WindowRef>,
    pub(crate) mouse_focused_window: Option<xproto::Window>,
    pub(crate) keyboard_focused_window: Option<xproto::Window>,
    pub(crate) xkb: xkbc::State,
    keyboard_layout: LinuxKeyboardLayout,
    pub(crate) ximc: Option<X11rbClient<Rc<XCBConnection>>>,
    pub(crate) xim_handler: Option<XimHandler>,
    pub modifiers: Modifiers,
    pub capslock: Capslock,
    // TODO: Can the other updates to `modifiers` be removed so that this is unnecessary?
    // capslock logic was done analog to modifiers
    pub last_modifiers_changed_event: Modifiers,
    pub last_capslock_changed_event: Capslock,

    pub(crate) compose_state: Option<xkbc::compose::State>,
    pub(crate) pre_edit_text: Option<String>,
    pub(crate) composing: bool,
    pub(crate) pre_key_char_down: Option<Keystroke>,
    pub(crate) pressed_keys: FxHashSet<u8>,
    compose_rejected_keys: FxHashSet<u8>,
    pub(crate) cursor_handle: cursor::Handle,
    pub(crate) cursor_styles: FxHashMap<xproto::Window, CursorStyle>,
    pub(crate) cursor_cache: FxHashMap<CursorStyle, Option<xproto::Cursor>>,
    pub(crate) invisible_cursor_cache: Option<xproto::Cursor>,
    pub(crate) cursor_hidden_window: Option<xproto::Window>,

    pointer_device_states: BTreeMap<xinput::DeviceId, PointerDeviceState>,
    finger_scroll: FingerScroll,
    finger_scroll_timer: Option<RegistrationToken>,

    pub(crate) supports_xinput_gestures: bool,

    pub(crate) common: Rc<RefCell<LinuxCommon>>,
    pub(crate) clipboard: Clipboard,
    pub(crate) clipboard_item: Option<Rc<ClipboardItem>>,
    pub(crate) xdnd_state: Xdnd,
    file_copy: file_copy::FileCopy,
}

#[derive(Clone)]
pub struct X11ClientStatePtr(pub Weak<RefCell<X11ClientState>>);

impl X11ClientStatePtr {
    pub fn get_client(&self) -> Option<X11Client> {
        self.0.upgrade().map(X11Client)
    }

    pub fn request_frame(&self, x_window: u32) {
        let Some(client) = self.get_client() else {
            return;
        };
        let mut state = client.0.borrow_mut();
        if let Some(window) = state.windows.get_mut(&x_window) {
            window.frame_requested = true;
        }
        state.update_refresh_loop(x_window);
    }

    pub fn try_request_frame(&self, x_window: u32) -> bool {
        let Some(client) = self.get_client() else {
            return true;
        };
        let Ok(mut state) = client.0.try_borrow_mut() else {
            return false;
        };
        if let Some(window) = state.windows.get_mut(&x_window) {
            window.frame_requested = true;
        }
        state.update_refresh_loop(x_window);
        true
    }

    pub fn drop_window(&self, x_window: u32) {
        let Some(client) = self.get_client() else {
            return;
        };
        let mut state = client.0.borrow_mut();

        state.forget_file_copy(x_window);
        if state.xdnd_state.target_window == x_window {
            state.cancel_xdnd();
        }
        state.forget_finger_scroll_window(x_window);
        if let Some(window_ref) = state.windows.remove(&x_window)
            && let Some(RefreshState::PeriodicRefresh {
                event_loop_token, ..
            }) = window_ref.refresh_state
        {
            state.loop_handle.remove(event_loop_token);
        }
        if state.mouse_focused_window == Some(x_window) {
            state.mouse_focused_window = None;
        }
        if state.keyboard_focused_window == Some(x_window) {
            state.keyboard_focused_window = None;
        }
        if state.cursor_hidden_window == Some(x_window) {
            state.cursor_hidden_window = None;
        }
        state.cursor_styles.remove(&x_window);
    }

    pub fn update_ime_position(&self, bounds: Bounds<Pixels>) {
        let Some(client) = self.get_client() else {
            return;
        };
        let mut state = client.0.borrow_mut();
        if state.composing || state.ximc.is_none() {
            return;
        }

        let Some(mut ximc) = state.ximc.take() else {
            log::error!("bug: xim connection not set");
            return;
        };
        let Some(xim_handler) = state.xim_handler.take() else {
            log::error!("bug: xim handler not set");
            state.ximc = Some(ximc);
            return;
        };
        let scaled_bounds = bounds.scale(state.scale_factor);
        let ic_attributes = ximc
            .build_ic_attributes()
            .push(
                xim::AttributeName::InputStyle,
                xim::InputStyle::PREEDIT_CALLBACKS,
            )
            .push(xim::AttributeName::ClientWindow, xim_handler.window)
            .push(xim::AttributeName::FocusWindow, xim_handler.window)
            .nested_list(xim::AttributeName::PreeditAttributes, |b| {
                b.push(
                    xim::AttributeName::SpotLocation,
                    xim::Point {
                        x: u32::from(scaled_bounds.origin.x + scaled_bounds.size.width) as i16,
                        y: u32::from(scaled_bounds.origin.y + scaled_bounds.size.height) as i16,
                    },
                );
            })
            .build();
        let _ = ximc
            .set_ic_values(xim_handler.im_id, xim_handler.ic_id, ic_attributes)
            .log_err();
        state.ximc = Some(ximc);
        state.xim_handler = Some(xim_handler);
    }
}

/// A connection to an X server.
///
/// Not `Clone`: dropping it removes the connection's event-loop sources and forgets its windows.
/// The X connection itself closes once the last [`X11Client`] handle is gone.
pub(crate) struct X11Connection(X11Client);

impl std::ops::Deref for X11Connection {
    type Target = X11Client;

    fn deref(&self) -> &X11Client {
        &self.0
    }
}

impl Drop for X11Connection {
    fn drop(&mut self) {
        let mut state = self.0.0.borrow_mut();
        state.cancel_xdnd();
        state.end_file_copy();
        state.cancel_finger_scroll();
        state.common.borrow_mut().after_runnable = None;
        for token in std::mem::take(&mut state.registrations) {
            state.loop_handle.remove(token);
        }
        let refresh_tokens = state
            .windows
            .values_mut()
            .filter_map(|window| match window.refresh_state.take() {
                Some(RefreshState::PeriodicRefresh {
                    event_loop_token, ..
                }) => Some(event_loop_token),
                _ => None,
            })
            .collect::<Vec<_>>();
        for token in refresh_tokens {
            state.loop_handle.remove(token);
        }
        let windows = std::mem::take(&mut state.windows);
        drop(state);
        drop(windows);
    }
}

impl X11Connection {
    /// Connects to the X server `environment` names and registers its event sources on
    /// `handle`.
    ///
    /// Dropping the connection removes those sources, leaving the loop and `common` usable
    /// without X11.
    pub(crate) fn attach(
        handle: LoopHandle<'static, ()>,
        common: Rc<RefCell<LinuxCommon>>,
        environment: &GraphicalEnvironment,
        gpu_context: GpuContext,
    ) -> anyhow::Result<Self> {
        let display = environment
            .x11_display
            .as_ref()
            .filter(|display| !display.is_empty())
            .context("DISPLAY is not set")?
            .to_str()
            .context("DISPLAY is not valid UTF-8")?;
        let display_name =
            std::ffi::CString::new(display).context("X display name contains a NUL byte")?;
        let (xcb_connection, x_root_index) = XCBConnection::connect(Some(&display_name))
            .with_context(|| format!("failed to connect to X server {display:?}"))?;
        xcb_connection.prefetch_extension_information(xkb::X11_EXTENSION_NAME)?;
        xcb_connection.prefetch_extension_information(randr::X11_EXTENSION_NAME)?;
        xcb_connection.prefetch_extension_information(render::X11_EXTENSION_NAME)?;
        xcb_connection.prefetch_extension_information(xinput::X11_EXTENSION_NAME)?;

        // Announce to X server that XInput up to 2.4 is supported.
        // Version 2.4 is needed for gesture events (GesturePinchBegin/Update/End).
        // The server responds with the highest version it supports; if < 2.4,
        // we must not request gesture event masks in XISelectEvents.
        let xinput_version = get_reply(
            || "XInput XiQueryVersion failed",
            xcb_connection.xinput_xi_query_version(2, 4),
        )?;
        anyhow::ensure!(
            xinput_version.major_version >= 2,
            "XInput version >= 2 required."
        );
        let supports_xinput_gestures = xinput_version.major_version > 2
            || (xinput_version.major_version == 2 && xinput_version.minor_version >= 4);
        log::info!(
            "XInput version: {}.{}, gesture support: {}",
            xinput_version.major_version,
            xinput_version.minor_version,
            supports_xinput_gestures,
        );

        let pointer_device_states =
            current_pointer_device_states(&xcb_connection, &BTreeMap::new()).unwrap_or_default();

        let atoms = XcbAtoms::new(&xcb_connection)
            .context("Failed to get XCB atoms")?
            .reply()
            .context("Failed to get XCB atoms")?;

        let root = xcb_connection.setup().roots[0].root;
        let compositor_present = check_compositor_present(&xcb_connection, root);
        let gtk_frame_extents_supported =
            check_gtk_frame_extents_supported(&xcb_connection, &atoms, root);
        let client_side_decorations_supported = compositor_present && gtk_frame_extents_supported;
        log::info!(
            "x11: compositor present: {}, gtk_frame_extents_supported: {}",
            compositor_present,
            gtk_frame_extents_supported
        );

        let xkb = get_reply(
            || "Failed to initialize XKB extension",
            xcb_connection
                .xkb_use_extension(XKB_X11_MIN_MAJOR_XKB_VERSION, XKB_X11_MIN_MINOR_XKB_VERSION),
        )?;
        anyhow::ensure!(xkb.supported, "X server does not support XKB");

        // Synthetic releases can arrive in a different batch from their repeat presses.
        let repeat_flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let detectable_auto_repeat = get_reply(
            || "Failed to request detectable XKB auto-repeat",
            xcb_connection.xkb_per_client_flags(
                xkb::ID::USE_CORE_KBD.into(),
                repeat_flag,
                repeat_flag,
                0u8.into(),
                0u8.into(),
                0u8.into(),
            ),
        )
        .log_err()
        .is_some_and(|reply| (reply.value & repeat_flag) == repeat_flag);

        let events = xkb::EventType::STATE_NOTIFY
            | xkb::EventType::MAP_NOTIFY
            | xkb::EventType::NEW_KEYBOARD_NOTIFY;
        let map_notify_parts = xkb::MapPart::KEY_TYPES
            | xkb::MapPart::KEY_SYMS
            | xkb::MapPart::MODIFIER_MAP
            | xkb::MapPart::EXPLICIT_COMPONENTS
            | xkb::MapPart::KEY_ACTIONS
            | xkb::MapPart::KEY_BEHAVIORS
            | xkb::MapPart::VIRTUAL_MODS
            | xkb::MapPart::VIRTUAL_MOD_MAP;
        check_reply(
            || "Failed to select XKB events",
            xcb_connection.xkb_select_events(
                xkb::ID::USE_CORE_KBD.into(),
                0u8.into(),
                events,
                map_notify_parts,
                map_notify_parts,
                &xkb::SelectEventsAux::new(),
            ),
        )?;

        let xkb_context = new_xkb_context()?;
        let xkb_device_id = xkbc::x11::get_core_keyboard_device_id(&xcb_connection);
        let xkb_state = {
            let xkb_keymap = xkbc::x11::keymap_new_from_device(
                &xkb_context,
                &xcb_connection,
                xkb_device_id,
                xkbc::KEYMAP_COMPILE_NO_FLAGS,
            );
            xkbc::x11::state_new_from_device(&xkb_keymap, &xcb_connection, xkb_device_id)
        };
        let compose_state = get_xkb_compose_state(&xkb_context);
        let layout_idx = xkb_state.serialize_layout(STATE_LAYOUT_EFFECTIVE);
        let layout_name = xkb_state
            .get_keymap()
            .layout_get_name(layout_idx)
            .to_string();
        let keyboard_layout = LinuxKeyboardLayout::new(layout_name.into());

        let resource_database = x11rb::resource_manager::new_from_default(&xcb_connection)
            .context("Failed to create resource database")?;
        let scale_factor = get_scale_factor(&xcb_connection, &resource_database, x_root_index);
        let cursor_handle = cursor::Handle::new(&xcb_connection, x_root_index, &resource_database)
            .context("Failed to initialize cursor theme handler")?
            .reply()
            .context("Failed to initialize cursor theme handler")?;

        let clipboard = Clipboard::new(display).context("Failed to initialize clipboard")?;

        let screen = &xcb_connection.setup().roots[x_root_index];
        gpu_context.set_compositor_gpu(detect_compositor_gpu(&xcb_connection, screen));

        let xcb_connection = Rc::new(xcb_connection);

        let ximc = X11rbClient::init(Rc::clone(&xcb_connection), x_root_index, None).ok();
        let xim_handler = if ximc.is_some() {
            Some(XimHandler::new())
        } else {
            None
        };

        let background_executor = common.borrow().background_executor.clone();
        let connection = X11Connection(X11Client(Rc::new_cyclic(|this| {
            RefCell::new(X11ClientState {
                this: X11ClientStatePtr(this.clone()),
                registrations: Vec::new(),
                graphical_environment: GraphicalEnvironment {
                    activation_token: None,
                    ..environment.clone()
                },
                modifiers: Modifiers::default(),
                capslock: Capslock::default(),
                last_modifiers_changed_event: Modifiers::default(),
                last_capslock_changed_event: Capslock::default(),
                loop_handle: handle.clone(),
                common,
                last_click: Instant::now(),
                last_mouse_button: None,
                last_location: Point::new(px(0.0), px(0.0)),
                current_count: 0,
                pinch_scale: 1.0,
                gpu_context,
                scale_factor,

                xkb_context,
                xcb_connection,
                xkb_device_id,
                detectable_auto_repeat,
                client_side_decorations_supported,
                x_root_index,
                resource_database,
                atoms,
                windows: FxHashMap::default(),
                mouse_focused_window: None,
                keyboard_focused_window: None,
                xkb: xkb_state,
                keyboard_layout,
                ximc,
                xim_handler,

                compose_state,
                pre_edit_text: None,
                pre_key_char_down: None,
                composing: false,
                pressed_keys: FxHashSet::default(),
                compose_rejected_keys: FxHashSet::default(),

                cursor_handle,
                cursor_styles: FxHashMap::default(),
                cursor_cache: FxHashMap::default(),
                cursor_hidden_window: None,
                invisible_cursor_cache: None,

                pointer_device_states,
                finger_scroll: FingerScroll::default(),
                finger_scroll_timer: None,

                supports_xinput_gestures,

                clipboard,
                clipboard_item: None,
                xdnd_state: Xdnd::default(),
                file_copy: file_copy::FileCopy::default(),
            })
        })));
        // From here on, `Drop` removes whatever was registered if a later step fails.
        connection.register_sources(&handle, background_executor)?;
        let xcb_connection = connection.0.0.borrow().xcb_connection.clone();
        xcb_flush(&xcb_connection);
        Ok(connection)
    }
}

#[derive(Clone)]
pub(crate) struct X11Client(pub(crate) Rc<RefCell<X11ClientState>>);

impl X11Client {
    fn register_sources(
        &self,
        handle: &LoopHandle<'static, ()>,
        background_executor: gpui::BackgroundExecutor,
    ) -> anyhow::Result<()> {
        let this = self.0.borrow().this.clone();
        let xcb_connection = self.0.borrow().xcb_connection.clone();

        // Safety: Safe if xcb::Connection always returns a valid fd
        let fd = unsafe { FdWrapper::new(Rc::clone(&xcb_connection)) };
        let token = handle
            .insert_source(
                Generic::new_with_error::<EventHandlerError>(
                    fd,
                    calloop::Interest::READ,
                    calloop::Mode::Level,
                ),
                {
                    let this = this.clone();
                    let xcb_connection = xcb_connection.clone();
                    move |_readiness, _, _| {
                        if let Some(client) = this.get_client() {
                            client.process_x11_events(&xcb_connection)?;
                        }
                        Ok(calloop::PostAction::Continue)
                    }
                },
            )
            .map_err(|err| anyhow!("Failed to initialize X11 event source: {err:?}"))?;
        self.0.borrow_mut().registrations.push(token);

        let token = handle
            .insert_source(XDPEventSource::new(&background_executor), {
                let this = this.clone();
                move |event, _, _| {
                    let Some(client) = this.get_client() else {
                        return;
                    };
                    match event {
                        XDPEvent::WindowAppearance(appearance) => {
                            client.with_common(|common| common.appearance = appearance);
                            for window in client.0.borrow_mut().windows.values_mut() {
                                window.window.set_appearance(appearance);
                            }
                        }
                        XDPEvent::ButtonLayout(layout) => {
                            client.with_common(|common| common.button_layout = layout);
                            for window in client.0.borrow_mut().windows.values_mut() {
                                window.window.set_button_layout();
                            }
                        }
                        XDPEvent::CursorTheme(_) | XDPEvent::CursorSize(_) => {
                            // noop, X11 manages this for us.
                        }
                        XDPEvent::TextScaleFactor(_) => {
                            // noop, the desktop already folds this into `Xft.dpi`, which
                            // the scale factor comes from.
                        }
                    }
                }
            })
            .map_err(|err| anyhow!("Failed to initialize XDP event source: {err:?}"))?;
        self.0.borrow_mut().registrations.push(token);

        // Runnables' requests can read events into xcb's queue, where they don't wake the loop.
        let common = self.0.borrow().common.clone();
        common.borrow_mut().after_runnable = Some(Rc::new(move || {
            if let Some(client) = this.get_client() {
                client.process_x11_events(&xcb_connection).log_err();
            }
        }));
        Ok(())
    }

    pub(crate) fn has_windows(&self) -> bool {
        !self.0.borrow().windows.is_empty()
    }

    pub(crate) fn graphical_environment(&self) -> GraphicalEnvironment {
        self.0.borrow().graphical_environment.clone()
    }

    pub fn process_x11_events(
        &self,
        xcb_connection: &XCBConnection,
    ) -> Result<(), EventHandlerError> {
        let detectable_auto_repeat = self.0.borrow().detectable_auto_repeat;
        loop {
            let mut events = Vec::new();
            let mut windows_to_refresh = FxHashSet::default();

            let mut last_key_release = None;

            // event handlers for new keyboard / remapping refresh the state without using event
            // details, this deduplicates them.
            let mut last_keymap_change_event = None;

            loop {
                match xcb_connection.poll_for_event_with_sequence() {
                    Ok(Some((event, sequence))) => {
                        match event {
                            Event::Expose(expose_event) => {
                                windows_to_refresh.insert(expose_event.window);
                            }
                            Event::KeyRelease(_) if !detectable_auto_repeat => {
                                if let Some(last_keymap_change_event) =
                                    last_keymap_change_event.take()
                                {
                                    if let Some(last_key_release) = last_key_release.take() {
                                        events.push(last_key_release);
                                    }
                                    events.push(last_keymap_change_event);
                                }

                                // Only the release immediately before a press can be a repeat pair.
                                if let Some(previous) = last_key_release.replace((event, sequence)) {
                                    events.push(previous);
                                }
                            }
                            Event::KeyPress(key_press) => {
                                if let Some(last_keymap_change_event) =
                                    last_keymap_change_event.take()
                                {
                                    if let Some(last_key_release) = last_key_release.take() {
                                        events.push(last_key_release);
                                    }
                                    events.push(last_keymap_change_event);
                                }

                                if let Some((Event::KeyRelease(key_release), release_sequence)) =
                                    last_key_release.take()
                                {
                                    // We ignore that last KeyRelease if it's too close to this KeyPress,
                                    // suggesting that it's auto-generated by X11 as a key-repeat event.
                                    if key_release.detail != key_press.detail
                                        || key_press.time.saturating_sub(key_release.time) > 20
                                    {
                                        events.push((Event::KeyRelease(key_release), release_sequence));
                                    }
                                }
                                events.push((Event::KeyPress(key_press), sequence));
                            }
                            Event::XkbNewKeyboardNotify(_) | Event::XkbMapNotify(_) => {
                                if let Some(release_event) = last_key_release.take() {
                                    events.push(release_event);
                                }
                                last_keymap_change_event = Some((event, sequence));
                            }
                            _ => {
                                if let Some(release_event) = last_key_release.take() {
                                    events.push(release_event);
                                }
                                events.push((event, sequence));
                            }
                        }
                    }
                    Ok(None) => {
                        break;
                    }
                    Err(err @ ConnectionError::IoError(..)) => {
                        return Err(EventHandlerError::from(err));
                    }
                    Err(err) => {
                        let err = handle_connection_error(err);
                        log::warn!("error while polling for X11 events: {err:?}");
                        break;
                    }
                }
            }

            if let Some(release_event) = last_key_release.take() {
                events.push(release_event);
            }
            if let Some(keymap_change_event) = last_keymap_change_event.take() {
                events.push(keymap_change_event);
            }

            if events.is_empty() && windows_to_refresh.is_empty() {
                break;
            }

            for (event, sequence) in events {
                // Observe cancellation before XIM can consume a key or forward it later.
                if self.file_copy_event(&event, sequence) {
                    continue;
                }
                let mut state = self.0.borrow_mut();
                if !state.has_xim() {
                    drop(state);
                    self.handle_event(event, Some(sequence));
                    continue;
                }

                let Some((mut ximc, mut xim_handler)) = state.take_xim() else {
                    continue;
                };
                let xim_connected = xim_handler.connected;
                drop(state);

                let xim_filtered = ximc.filter_event(&event, &mut xim_handler);
                let xim_callback_event = xim_handler.last_callback_event.take();

                let mut state = self.0.borrow_mut();
                state.restore_xim(ximc, xim_handler);
                drop(state);

                if let Some(event) = xim_callback_event {
                    self.handle_xim_callback_event(event);
                }

                match xim_filtered {
                    Ok(handled) => {
                        if handled {
                            continue;
                        }
                        if xim_connected {
                            self.xim_handle_event(event, sequence);
                        } else {
                            self.handle_event(event, Some(sequence));
                        }
                    }
                    Err(err) => {
                        // this might happen when xim server crashes on one of the events
                        // we do lose 1-2 keys when crash happens since there is no reliable way to get that info
                        // luckily, x11 sends us window not found error when xim server crashes upon further key press
                        // hence we fall back to handle_event
                        log::error!("XIMClientError: {}", err);
                        let mut state = self.0.borrow_mut();
                        state.take_xim();
                        drop(state);
                        self.handle_event(event, Some(sequence));
                    }
                }
            }

            for x_window in windows_to_refresh {
                let window = self
                    .0
                    .borrow()
                    .windows
                    .get(&x_window)
                    .and_then(|window| window.is_mapped.then(|| window.window.clone()));
                if let Some(window) = window {
                    window.refresh(RequestFrameOptions {
                        require_presentation: true,
                        force_render: false,
                        signal_at: PlatformFrameSignal::capture(Instant::now),
                        signal_source: FrameRequestSource::NativeCallback,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn enable_ime(&self) {
        let mut state = self.0.borrow_mut();
        if !state.has_xim() {
            return;
        }

        let Some((mut ximc, xim_handler)) = state.take_xim() else {
            return;
        };
        let mut ic_attributes = ximc
            .build_ic_attributes()
            .push(AttributeName::InputStyle, InputStyle::PREEDIT_CALLBACKS)
            .push(AttributeName::ClientWindow, xim_handler.window)
            .push(AttributeName::FocusWindow, xim_handler.window);

        let window_id = state.keyboard_focused_window;
        drop(state);
        if let Some(window_id) = window_id {
            let Some(window) = self.get_window(window_id) else {
                log::error!("Failed to get window for IME positioning");
                let mut state = self.0.borrow_mut();
                state.ximc = Some(ximc);
                state.xim_handler = Some(xim_handler);
                return;
            };
            if let Some(scaled_area) = window.get_ime_area() {
                ic_attributes =
                    ic_attributes.nested_list(xim::AttributeName::PreeditAttributes, |b| {
                        b.push(
                            xim::AttributeName::SpotLocation,
                            xim::Point {
                                x: u32::from(scaled_area.origin.x + scaled_area.size.width) as i16,
                                y: u32::from(scaled_area.origin.y + scaled_area.size.height) as i16,
                            },
                        );
                    });
            }
        }
        ximc.create_ic(xim_handler.im_id, ic_attributes.build())
            .ok();
        let mut state = self.0.borrow_mut();
        state.restore_xim(ximc, xim_handler);
    }

    pub fn reset_ime(&self) {
        let mut state = self.0.borrow_mut();
        state.composing = false;
        if let Some(mut ximc) = state.ximc.take() {
            if let Some(xim_handler) = state.xim_handler.as_ref() {
                ximc.reset_ic(xim_handler.im_id, xim_handler.ic_id).ok();
            } else {
                log::error!("bug: xim handler not set in reset_ime");
            }
            state.ximc = Some(ximc);
        }
    }

    pub(crate) fn get_window(&self, win: xproto::Window) -> Option<X11WindowStatePtr> {
        let state = self.0.borrow();
        state
            .windows
            .get(&win)
            .map(|window_reference| window_reference.window.clone())
    }

    fn dispatch_smooth_scroll(
        &self,
        event: &xinput::MotionEvent,
        window: X11WindowStatePtr,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) {
        let target = ScrollTarget { device: event.sourceid, window: event.event };
        let mut state = self.0.borrow_mut();
        let X11ClientState { pointer_device_states, finger_scroll, .. } = &mut *state;
        let Some(pointer) = pointer_device_states.get_mut(&target.device) else {
            return;
        };
        let interrupted = cancel_on_emulated_scroll(finger_scroll, pointer, event);
        let scroll = smooth_scroll_event(pointer, event, position, modifiers);
        if interrupted {
            state.remove_finger_scroll_timer();
        }
        let Some((mut scroll, finger)) = scroll else {
            return;
        };
        if !finger || !state.scroll_target_is_live(target) {
            drop(state);
            window.handle_input(PlatformInput::Scroll(scroll));
            return;
        }

        let (ended, phase) = state.finger_scroll.sample(target, position, event.time, Instant::now());
        let burst = state.finger_scroll.active().unwrap();
        if phase == TouchPhase::Started {
            state.arm_finger_scroll_timer(burst);
        }
        let armed = state.finger_scroll.active().is_some();
        drop(state);

        if ended {
            window.handle_finger_scroll(finger_scroll_end(position, modifiers));
            // An end listener can close the window, open a modal or dispatch newer input.
            let state = self.0.borrow();
            if !state.scroll_target_is_live(target)
                || (armed && !state.finger_scroll.active().is_some_and(|active| active.id == burst.id))
            {
                return;
            }
        }
        if armed {
            scroll.touch_phase = phase;
            window.handle_finger_scroll(scroll);
        } else {
            window.handle_input(PlatformInput::Scroll(scroll));
        }
    }

    fn finish_idle_finger_scroll(&self, id: BurstId) -> TimeoutAction {
        let (connection, master) = {
            let mut state = self.0.borrow_mut();
            let Some(burst) = state.finger_scroll.active().filter(|burst| burst.id == id) else {
                return TimeoutAction::Drop;
            };
            if Instant::now() < burst.deadline {
                return TimeoutAction::ToInstant(burst.deadline);
            }
            let master = state.pointer_device_states[&id.target.device].master;
            state.finger_scroll_timer = None;
            (state.xcb_connection.clone(), master)
        };
        // Each master has its own paired keyboard. Read its modifiers at idle, then
        // drain any motion, leave or focus loss queued while waiting for the reply.
        let pointer = get_reply(
            || "Failed to query the X11 scroll pointer",
            connection.xinput_xi_query_pointer(id.target.window, master),
        )
        .log_err();
        let input_ok = self.process_x11_events(&connection).log_err().is_some();
        let mut state = self.0.borrow_mut();
        let Some(ended) = state.finger_scroll.expire(id, Instant::now()) else {
            return TimeoutAction::Drop;
        };
        let Some(pointer) = pointer.filter(|reply| reply.same_screen) else {
            return TimeoutAction::Drop;
        };
        if !input_ok || !state.scroll_target_is_live(id.target) {
            return TimeoutAction::Drop;
        }
        let window = state.windows[&id.target.window].window.clone();
        let end = finger_scroll_end(ended.position, modifiers_from_xinput_info(pointer.mods));
        drop(state);
        window.handle_finger_scroll(end);
        TimeoutAction::Drop
    }

    fn handle_event(&self, event: Event, sequence: Option<RequestSequence>) -> Option<()> {
        super::activation::with_input_time(event, |event| self.dispatch_event(event, sequence))
    }

    fn refresh_keyboard_modifiers(&self, keymap_only: bool) {
        let mut state = self.0.borrow_mut();
        let Some(window) = state.keyboard_focused_window.and_then(|id| state.windows.get(&id)) else {
            return;
        };
        let id = window.handle().window_id();
        let window = window.window.clone();
        let modifiers = modifiers_from_xkb(&state.xkb);
        let capslock = capslock_from_xkb(&state.xkb);
        // Use the core modifier mask, just like the X11 KeyPress event.
        let mask = (state.xkb.serialize_mods(xkbc::STATE_MODS_EFFECTIVE) & 0xff) as u16;
        let preview_changed = update_keyboard_preview(
            id,
            &state.xkb,
            modifiers_from_state(mask.into()),
            state.compose_state.as_ref(),
        );
        let modifiers_unchanged = state.last_modifiers_changed_event == modifiers && state.last_capslock_changed_event == capslock;
        if !preview_changed && (keymap_only || modifiers_unchanged) {
            return;
        }
        state.modifiers = modifiers;
        state.last_modifiers_changed_event = modifiers;
        state.capslock = capslock;
        state.last_capslock_changed_event = capslock;
        drop(state);

        // Layout or LevelThree can change the preview without changing GPUI's modifiers.
        window.handle_input(PlatformInput::ModifiersChanged(ModifiersChangedEvent { modifiers, capslock }));
    }

    fn dispatch_event(&self, event: Event, sequence: Option<RequestSequence>) -> Option<()> {
        match event {
            Event::UnmapNotify(event) => {
                let mut state = self.0.borrow_mut();
                state.forget_finger_scroll_window(event.window);
                if let Some(window_ref) = state.windows.get_mut(&event.window) {
                    window_ref.is_mapped = false;
                    window_ref.window.cancel_initial_activation();
                }
                handle_visibility_changed(state, event.window);
            }
            Event::MapNotify(event) => {
                let mut state = self.0.borrow_mut();
                if let Some(window_ref) = state.windows.get_mut(&event.window) {
                    window_ref.is_mapped = true;
                }
                handle_visibility_changed(state, event.window);
                if let Some(window) = self.get_window(event.window) {
                    window.activate_on_map(None).log_err();
                }
            }
            Event::VisibilityNotify(event) => {
                let mut state = self.0.borrow_mut();
                if let Some(window_ref) = state.windows.get_mut(&event.window) {
                    window_ref.last_visibility = event.state;
                }
                handle_visibility_changed(state, event.window);
            }
            Event::ClientMessage(event) => {
                let window = self.get_window(event.window)?;
                let [atom, arg1, arg2, arg3, arg4] = event.data.as_data32();
                let delete_window_atom = self.0.borrow().atoms.WM_DELETE_WINDOW;

                if atom == delete_window_atom {
                    if window.should_close() {
                        // window "x" button clicked by user
                        // Rest of the close logic is handled in drop_window()
                        window.close();
                    }
                    return Some(());
                }

                let mut state = self.0.borrow_mut();
                if atom == state.atoms._NET_WM_SYNC_REQUEST {
                    window.state.borrow_mut().last_sync_counter =
                        Some(x11rb::protocol::sync::Int64 {
                            lo: arg2,
                            hi: arg3 as i32,
                        })
                }

                if event.type_ == state.atoms.XdndEnter {
                    let offers_paths = if (arg1 & 0x1) == 0x1 {
                        xdnd_offers_paths(&state.xcb_connection, &state.atoms, atom)
                    } else {
                        [arg2, arg3, arg4].contains(&state.atoms.TextUriList)
                    };
                    let previous = state.cancel_xdnd();
                    state.xdnd_state = Xdnd {
                        other_window: atom,
                        target_window: event.window,
                        offers_paths,
                        ..Xdnd::default()
                    };
                    drop(state);
                    if let Some(window) = self.get_window(previous.target_window) {
                        if previous.retrieved {
                            window.handle_input(PlatformInput::FileDrop(FileDropEvent::Exited {}));
                        }
                        previous.finish_release(&window);
                    }
                } else if state.xdnd_state.other_window != atom
                    || state.xdnd_state.target_window != event.window
                    || state.xdnd_state.drop_timeout.is_some()
                {
                    return Some(());
                } else if event.type_ == state.atoms.XdndLeave {
                    let retrieved = std::mem::take(&mut state.xdnd_state).retrieved;
                    drop(state);
                    if retrieved {
                        window.handle_input(PlatformInput::FileDrop(FileDropEvent::Exited {}));
                    }
                } else if event.type_ == state.atoms.XdndPosition {
                    // Use the position from the drag event, not where the
                    // pointer may have moved since the release.
                    let root = state.xcb_connection.setup().roots[state.x_root_index].root;
                    let (root_x, root_y) = ((arg2 >> 16) as i16, arg2 as i16);
                    let position = get_reply(
                        || "Failed to translate drag position",
                        state.xcb_connection.translate_coordinates(root, event.window, root_x, root_y),
                    )
                    .ok()
                    .filter(|pos| pos.same_screen)
                    .map(|pos| Point::new(
                        px(pos.dst_x as f32 / state.scale_factor),
                        px(pos.dst_y as f32 / state.scale_factor),
                    ));
                    state.xdnd_state.position = position;
                    let retrieved = state.xdnd_state.retrieved;
                    let offers_paths = state.xdnd_state.offers_paths;
                    if offers_paths && position.is_some() && state.xdnd_state.requested_at.is_none() {
                        state.xdnd_state.requested_at = Some(arg3);
                        check_reply(
                            || "Failed to convert selection for drag and drop",
                            state.xcb_connection.convert_selection(
                                event.window,
                                state.atoms.XdndSelection,
                                state.atoms.TextUriList,
                                state.atoms.XDND_DATA,
                                arg3,
                            ),
                        )
                        .log_err();
                    }
                    xdnd_send_status(
                        &state.xcb_connection,
                        &state.atoms,
                        event.window,
                        state.xdnd_state.other_window,
                        offers_paths && position.is_some(),
                    );
                    drop(state);
                    // GPUI turns Pending into mouse motion. Don't send it before
                    // Entered has installed the file drag in the window.
                    if retrieved && let Some(position) = position {
                        window.handle_input(PlatformInput::FileDrop(FileDropEvent::Pending { position }));
                    }
                } else if event.type_ == state.atoms.XdndDrop {
                    let drag = &mut state.xdnd_state;
                    let release = drag.position.filter(|_| drag.offers_paths).map(|position| {
                        let id = FileDropId::allocate();
                        drag.release = Some(id);
                        PlatformInput::FileDrop(FileDropEvent::Released { id, position })
                    });
                    if drag.offers_paths
                        && drag.position.is_some()
                        && drag.requested_at.is_some()
                        && !drag.retrieved
                    {
                        // The source must keep its selection until we send Finished.
                        let client = Rc::downgrade(&self.0);
                        if let Some(token) = state
                            .loop_handle
                            .insert_source(Timer::from_duration(XDND_DROP_TIMEOUT), move |_, _, _| {
                                if let Some(client) = client.upgrade() {
                                    let mut state = client.borrow_mut();
                                    let drag = std::mem::take(&mut state.xdnd_state);
                                    state.send_xdnd_finished(&drag, false);
                                    let window = state.windows.get(&drag.target_window).map(|w| w.window.clone());
                                    drop(state);
                                    if let Some(window) = window {
                                        drag.finish_release(&window);
                                    }
                                }
                                TimeoutAction::Drop
                            })
                            .log_err()
                        {
                            state.xdnd_state.drop_timeout = Some(token);
                            drop(state);
                            if let Some(release) = release {
                                window.handle_input(release);
                            }
                            return Some(());
                        }
                    }
                    let drag = state.take_xdnd();
                    let position = drag.position.filter(|_| drag.retrieved);
                    state.send_xdnd_finished(&drag, position.is_some());
                    drop(state);
                    if let Some(release) = release {
                        window.handle_input(release);
                    }
                    if let Some(position) = position {
                        window.handle_input(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
                    } else if drag.retrieved {
                        window.handle_input(PlatformInput::FileDrop(FileDropEvent::Exited {}));
                    }
                    drag.finish_release(&window);
                }
            }
            Event::SelectionNotify(event) => {
                let window = self.get_window(event.requestor)?;
                let mut state = self.0.borrow_mut();
                let position = state.xdnd_state.position?;
                if state.xdnd_state.target_window != event.requestor
                    || state.xdnd_state.requested_at != Some(event.time)
                    || !state.xdnd_state.offers_paths
                    || state.xdnd_state.retrieved
                    || event.selection != state.atoms.XdndSelection
                    || event.target != state.atoms.TextUriList
                    || (event.property != state.atoms.XDND_DATA && event.property != x11rb::NONE)
                {
                    return Some(());
                }
                let paths = (event.property == state.atoms.XDND_DATA)
                    .then(|| state.read_xdnd_paths(event.requestor))
                    .flatten();
                let Some(paths) = paths else {
                    if state.xdnd_state.drop_timeout.is_some() {
                        let drag = state.cancel_xdnd();
                        drop(state);
                        drag.finish_release(&window);
                    } else {
                        state.xdnd_state.offers_paths = false;
                    }
                    return Some(());
                };
                let released = state
                    .xdnd_state
                    .drop_timeout
                    .is_some()
                    .then(|| state.take_xdnd());
                if released.is_none() {
                    state.xdnd_state.retrieved = true;
                }
                drop(state);
                window.handle_input(PlatformInput::FileDrop(FileDropEvent::Entered {
                    position,
                    paths,
                }));
                if let Some(drag) = released {
                    window.handle_input(PlatformInput::FileDrop(FileDropEvent::Submit { position }));
                    self.0.borrow().send_xdnd_finished(&drag, true);
                    drag.finish_release(&window);
                }
            }
            Event::ConfigureNotify(event) => {
                let window = self.get_window(event.window)?;
                let (bounds, geometry_changed) = window.configure_scroll_bounds(event);
                if geometry_changed {
                    self.0.borrow_mut().cancel_finger_scroll_in(event.window);
                }
                window
                    .set_bounds(bounds)
                    .context("X11: Failed to set window bounds")
                    .log_err();
            }
            Event::ReparentNotify(event) => {
                let window = self.get_window(event.window)?;
                window.reparent_scroll_bounds(event.x, event.y);
                self.0.borrow_mut().cancel_finger_scroll_in(event.window);
            }
            Event::PropertyNotify(event) => {
                let state = self.0.borrow();
                let window = state.windows.get(&event.window)?;
                let check_activation = event.atom == state.atoms.WM_STATE && window.is_mapped;
                let window = window.window.clone();
                drop(state);
                if check_activation {
                    window.activate_on_map(sequence).log_err();
                }
                window
                    .property_notify(event)
                    .context("X11: Failed to handle property notify")
                    .log_err();
            }
            Event::FocusIn(event) => {
                let window = self.get_window(event.event)?;
                window.set_active(true);
                let mut state = self.0.borrow_mut();
                state.keyboard_focused_window = Some(event.event);
                if let Some(handler) = state.xim_handler.as_mut() {
                    handler.window = event.event;
                }
                drop(state);
                self.enable_ime();
                // Focus can return while the chord is still down, without a state notification.
                self.refresh_keyboard_modifiers(true);
            }
            Event::KeymapNotify(event) => {
                let mut state = self.0.borrow_mut();
                if state.keyboard_focused_window.is_some() {
                    // The server sends this snapshot with FocusIn before later key events.
                    // Forget releases we missed, not presses that still own repeats.
                    state.pressed_keys.retain(|&code| keymap_key_is_down(&event.keys, code));
                    state.compose_rejected_keys.retain(|&code| keymap_key_is_down(&event.keys, code));
                }
            }
            Event::FocusOut(event) => {
                let window = self.get_window(event.event)?;
                clear_keyboard_preview();
                self.0.borrow_mut().cancel_finger_scroll_in(event.event);
                window.set_active(false);
                let mut state = self.0.borrow_mut();
                // Set last scroll values to `None` so that a large delta isn't created if scrolling is done outside the window (the valuator is global)
                reset_all_pointer_device_scroll_positions(&mut state.pointer_device_states);
                state.keyboard_focused_window = None;
                if let Some(compose_state) = state.compose_state.as_mut() {
                    compose_state.reset();
                }
                state.pre_edit_text.take();
                state.restore_cursor_after_hide();
                drop(state);
                self.reset_ime();
                window.handle_ime_delete();
            }
            Event::XkbNewKeyboardNotify(_) | Event::XkbMapNotify(_) => {
                let mut state = self.0.borrow_mut();
                let xkb_state = {
                    let xkb_keymap = xkbc::x11::keymap_new_from_device(
                        &state.xkb_context,
                        &state.xcb_connection,
                        state.xkb_device_id,
                        xkbc::KEYMAP_COMPILE_NO_FLAGS,
                    );
                    xkbc::x11::state_new_from_device(
                        &xkb_keymap,
                        &state.xcb_connection,
                        state.xkb_device_id,
                    )
                };
                state.xkb = xkb_state;
                drop(state);
                self.refresh_keyboard_modifiers(true);
                self.handle_keyboard_layout_change();
            }
            Event::XkbStateNotify(event) => {
                let mut state = self.0.borrow_mut();
                let old_layout = state.xkb.serialize_layout(STATE_LAYOUT_EFFECTIVE);
                let new_layout = u32::from(event.group);
                state.xkb.update_mask(
                    event.base_mods.into(),
                    event.latched_mods.into(),
                    event.locked_mods.into(),
                    event.base_group as u32,
                    event.latched_group as u32,
                    event.locked_group.into(),
                );
                drop(state);
                self.refresh_keyboard_modifiers(false);

                if new_layout != old_layout {
                    self.handle_keyboard_layout_change();
                }
            }
            Event::KeyPress(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();

                let modifiers = modifiers_from_state(event.state);
                state.modifiers = modifiers;
                state.pre_key_char_down.take();
                let key_event_state = xkb_state_for_key_event(&state.xkb, event.state);
                let altgr = altgr_from_xkb(&key_event_state);

                let (keystroke, code, unshifted, is_held, altgr_text) = {
                    let code = event.detail.into();
                    let (mut keystroke, altgr_text) =
                        keystroke_from_xkb(&key_event_state, modifiers, code);
                    let keysym = key_event_state.key_get_one_sym(code);

                    if keysym.is_modifier_key() {
                        return Some(());
                    }
                    let unshifted = unshifted_utf32_from_xkb(&key_event_state, code);
                    let is_held = !state.pressed_keys.insert(event.detail);

                    // A repeat belongs to the original press even if app focus moved.
                    if !state.compose_rejected_keys.contains(&event.detail)
                        && let Some(mut compose_state) = state.compose_state.take()
                    {
                        let mut pre_edit = state.pre_edit_text.take();
                        drop(state);
                        // The first keysym may do nothing in Compose, but releasing a
                        // modifier can turn a repeat of the same keycode into a prefix.
                        let mut rejected = !is_held && !window.accepts_focused_text_input();
                        let status = feed_xkb_compose(&mut compose_state, keysym, &mut pre_edit, || {
                            if is_held {
                                rejected = !window.accepts_focused_text_input();
                            }
                            !rejected
                        });
                        state = self.0.borrow_mut();
                        if rejected {
                            state.compose_rejected_keys.insert(event.detail);
                        }
                        state.pre_edit_text = pre_edit;
                        match status {
                            xkbc::Status::Composed => {
                                state.pre_edit_text.take();
                                keystroke.key_char = compose_state.utf8();
                                if let Some(keysym) = compose_state.keysym() {
                                    keystroke.key = xkbc::keysym_get_name(keysym);
                                }
                            }
                            xkbc::Status::Composing => {
                                keystroke.key_char = None;
                                state.pre_edit_text = compose_state
                                    .utf8()
                                    .or(keystroke_underlying_dead_key(keysym));
                                let pre_edit =
                                    state.pre_edit_text.clone().unwrap_or(String::default());
                                drop(state);
                                window.handle_ime_preedit(pre_edit);
                                state = self.0.borrow_mut();
                            }
                            xkbc::Status::Cancelled => {
                                let pre_edit = state.pre_edit_text.take();
                                drop(state);
                                if let Some(pre_edit) = pre_edit {
                                    window.handle_ime_commit(pre_edit);
                                }
                                if let Some(current_key) = keystroke_underlying_dead_key(keysym) {
                                    window.handle_ime_preedit(current_key);
                                }
                                state = self.0.borrow_mut();
                                compose_state.feed(keysym);
                            }
                            xkbc::Status::Nothing => {}
                        }
                        state.compose_state = Some(compose_state);
                    }
                    let altgr_text = altgr_text && keystroke.key_char.is_some();
                    (keystroke, code, unshifted, is_held, altgr_text)
                };
                drop(state);
                record_key_down(code, unshifted, modifiers.shift, altgr, altgr_text, is_held);
                window.handle_input(PlatformInput::KeyDown(gpui::KeyDownEvent {
                    keystroke,
                    is_held,
                    prefer_character_input: altgr_text,
                }));
            }
            Event::KeyRelease(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                state.pressed_keys.remove(&event.detail);
                state.compose_rejected_keys.remove(&event.detail);

                let modifiers = modifiers_from_state(event.state);
                state.modifiers = modifiers;
                let key_event_state = xkb_state_for_key_event(&state.xkb, event.state);

                let code = event.detail.into();
                let keystroke = {
                    let (keystroke, _) = keystroke_from_xkb(&key_event_state, modifiers, code);
                    let keysym = key_event_state.key_get_one_sym(code);

                    if keysym.is_modifier_key() {
                        return Some(());
                    }

                    keystroke
                };
                drop(state);
                crate::linux::record_key_up(code.raw(), modifiers, || {
                    window.handle_input(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }));
                });
            }
            Event::XinputButtonPress(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();

                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;

                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );

                if state.composing && state.ximc.is_some() {
                    drop(state);
                    self.reset_ime();
                    window.handle_ime_unmark();
                    state = self.0.borrow_mut();
                } else if let Some(text) = state.pre_edit_text.take() {
                    if let Some(compose_state) = state.compose_state.as_mut() {
                        compose_state.reset();
                    }
                    drop(state);
                    window.handle_ime_commit(text);
                    state = self.0.borrow_mut();
                }
                match button_or_scroll_from_event_detail(event.detail) {
                    Some(ButtonOrScroll::Button(button)) => {
                        state.observe_scroll_pointer(event.sourceid, event.event, position);
                        let click_elapsed = state.last_click.elapsed();
                        if click_elapsed < DOUBLE_CLICK_INTERVAL
                            && state
                                .last_mouse_button
                                .is_some_and(|prev_button| prev_button == button)
                            && is_within_click_distance(state.last_location, position)
                        {
                            state.current_count += 1;
                        } else {
                            state.current_count = 1;
                        }

                        state.last_click = Instant::now();
                        state.last_mouse_button = Some(button);
                        state.last_location = position;
                        let current_count = state.current_count;

                        drop(state);
                        window.handle_input(PlatformInput::MouseDown(gpui::MouseDownEvent {
                            button,
                            position,
                            modifiers,
                            click_count: current_count,
                            first_mouse: false,
                        }));
                    }
                    Some(ButtonOrScroll::Scroll(direction)) => {
                        if let Some(scroll) = button_scroll(&direction, &event, position, modifiers) {
                            state.cancel_finger_scroll();
                            drop(state);
                            window.handle_input(PlatformInput::Scroll(scroll));
                        }
                    }
                    None => {
                        log::error!("Unknown x11 button: {}", event.detail);
                    }
                }
            }
            Event::XinputButtonRelease(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;

                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                match button_or_scroll_from_event_detail(event.detail) {
                    Some(ButtonOrScroll::Button(button)) => {
                        state.observe_scroll_pointer(event.sourceid, event.event, position);
                        let click_count = state.current_count;
                        drop(state);
                        window.handle_input(PlatformInput::MouseUp(gpui::MouseUpEvent {
                            button,
                            position,
                            modifiers,
                            click_count,
                        }));
                    }
                    Some(ButtonOrScroll::Scroll(_)) => {}
                    None => {}
                }
            }
            Event::XinputMotion(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                state.finger_scroll.observe_motion(&event);
                state.restore_cursor_after_hide();
                if window.is_blocked() {
                    // We want to set the cursor to the default arrow
                    // when the window is blocked
                    let style = CursorStyle::Arrow;

                    let current_style = state
                        .cursor_styles
                        .get(&window.x_window)
                        .unwrap_or(&CursorStyle::Arrow);
                    if *current_style != style
                        && let Some(cursor) = state.get_cursor_icon(style)
                    {
                        state.cursor_styles.insert(window.x_window, style);
                        check_reply(
                            || "Failed to set cursor style",
                            state.xcb_connection.change_window_attributes(
                                window.x_window,
                                &ChangeWindowAttributesAux {
                                    cursor: Some(cursor),
                                    ..Default::default()
                                },
                            ),
                        )
                        .log_err();
                        state.xcb_connection.flush().log_err();
                    };
                }
                let pressed_button = pressed_button_from_mask(event.button_mask.first().copied().unwrap_or(0));
                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;
                state.observe_scroll_pointer(event.sourceid, event.event, position);
                drop(state);

                if event.valuator_mask.first().is_some_and(|mask| mask & 3 != 0) {
                    window.handle_input(PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position,
                        pressed_button,
                        modifiers,
                    }));
                }

                self.dispatch_smooth_scroll(&event, window, position, modifiers);
            }
            Event::XinputEnter(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                state.finger_scroll.enter_window(event.deviceid, event.event, event.mode);
                state.cancel_unhovered_finger_scroll();
                if event.mode == xinput::NotifyMode::NORMAL {
                    state.mouse_focused_window = Some(event.event);
                    state.restore_cursor_after_hide();
                    drop(state);
                    window.set_hovered(true);
                }
            }
            Event::XinputLeave(event) => {
                let mut state = self.0.borrow_mut();
                state.finger_scroll.leave_window(event.deviceid, event.event);
                state.cancel_unhovered_finger_scroll();
                // The master can scroll elsewhere while a grab redirects its input.
                reset_master_scroll_positions(&mut state.pointer_device_states, event.deviceid);
                if event.mode != xinput::NotifyMode::NORMAL {
                    return Some(());
                }

                state.mouse_focused_window = None;
                let pressed_button = pressed_button_from_mask(event.buttons[0]);
                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;
                drop(state);

                let window = self.get_window(event.event)?;
                window.handle_input(PlatformInput::MouseExited(gpui::MouseExitEvent {
                    pressed_button,
                    position,
                    modifiers,
                }));
                window.set_hovered(false);
            }
            Event::XinputHierarchy(event) => {
                let mut state = self.0.borrow_mut();
                state.cancel_finger_scroll();
                // Temporarily use `state.pointer_device_states` to only store pointers that still have valid scroll values.
                // Any change to a device invalidates its scroll values.
                for info in event.infos {
                    if !info.enabled || info.flags.contains(xinput::HierarchyMask::MASTER_REMOVED) {
                        state.finger_scroll.forget_master(info.deviceid);
                    }
                    if is_pointer_device(info.type_) {
                        state.pointer_device_states.remove(&info.deviceid);
                    }
                }
                if let Some(pointer_device_states) = current_pointer_device_states(
                    &state.xcb_connection,
                    &state.pointer_device_states,
                ) {
                    state.pointer_device_states = pointer_device_states;
                }
            }
            Event::XinputDeviceChanged(event) => {
                let mut state = self.0.borrow_mut();
                if let Some(pointer) = state.pointer_device_states.get_mut(&event.sourceid) {
                    reset_pointer_device_scroll_positions(pointer);
                }
                // SLAVE_SWITCH also arrives when the active keyboard changes. Its classes
                // describe the new source, not a change to the cached device capabilities.
                if event.reason == xinput::ChangeReason::DEVICE_CHANGE {
                    state.cancel_finger_scroll();
                    for id in [event.deviceid, event.sourceid] {
                        if let Some(pointer) = state.pointer_device_states.get_mut(&id) {
                            reset_pointer_device_scroll_positions(pointer);
                            pointer.finger_scroll = false;
                        }
                    }
                    if let Some(pointers) =
                        current_pointer_device_states(&state.xcb_connection, &state.pointer_device_states)
                    {
                        state.pointer_device_states = pointers;
                    }
                } else if event.classes.iter().any(|class| {
                    matches!(class.data, xinput::DeviceClassData::Button(_) | xinput::DeviceClassData::Valuator(_))
                }) && state
                    .finger_scroll
                    .active()
                    .is_some_and(|burst| burst.id.target.device != event.sourceid)
                {
                    state.cancel_finger_scroll();
                }
            }
            Event::XinputGesturePinchBegin(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                state.cancel_finger_scroll();
                state.pinch_scale = 1.0;
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;
                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                drop(state);
                window.handle_input(PlatformInput::Pinch(gpui::PinchEvent {
                    position,
                    delta: 0.0,
                    modifiers,
                    phase: gpui::TouchPhase::Started,
                }));
            }
            Event::XinputGesturePinchUpdate(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;
                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                // scale is in FP16.16 format: divide by 65536 to get the float value
                let new_absolute_scale = event.scale as f32 / 65536.0;
                let previous_scale = state.pinch_scale;
                let zoom_delta = new_absolute_scale - previous_scale;
                state.pinch_scale = new_absolute_scale;
                drop(state);
                window.handle_input(PlatformInput::Pinch(gpui::PinchEvent {
                    position,
                    delta: zoom_delta,
                    modifiers,
                    phase: gpui::TouchPhase::Moved,
                }));
            }
            Event::XinputGesturePinchEnd(event) => {
                let window = self.get_window(event.event)?;
                let mut state = self.0.borrow_mut();
                state.pinch_scale = 1.0;
                let modifiers = modifiers_from_xinput_info(event.mods);
                state.modifiers = modifiers;
                let position = point(
                    px(event.event_x as f32 / u16::MAX as f32 / state.scale_factor),
                    px(event.event_y as f32 / u16::MAX as f32 / state.scale_factor),
                );
                drop(state);
                window.handle_input(PlatformInput::Pinch(gpui::PinchEvent {
                    position,
                    delta: 0.0,
                    modifiers,
                    phase: gpui::TouchPhase::Ended,
                }));
            }
            _ => {}
        };

        Some(())
    }

    fn handle_xim_callback_event(&self, event: XimCallbackEvent) {
        match event {
            XimCallbackEvent::XimXEvent(event) => {
                self.handle_event(event, None);
            }
            XimCallbackEvent::XimCommitEvent(window, text) => {
                self.xim_handle_commit(window, text);
            }
            XimCallbackEvent::XimPreeditEvent(window, text) => {
                self.xim_handle_preedit(window, text);
            }
        };
    }

    fn xim_handle_event(&self, event: Event, sequence: RequestSequence) -> Option<()> {
        match event {
            Event::KeyPress(event) | Event::KeyRelease(event) => {
                let mut state = self.0.borrow_mut();
                let (keystroke, _) =
                    keystroke_from_xkb(&state.xkb, state.modifiers, event.detail.into());
                state.pre_key_char_down = Some(keystroke);
                let (mut ximc, mut xim_handler) = state.take_xim()?;
                drop(state);
                xim_handler.window = event.event;
                ximc.forward_event(
                    xim_handler.im_id,
                    xim_handler.ic_id,
                    xim::ForwardEventFlag::empty(),
                    &event,
                )
                .context("X11: Failed to forward XIM event")
                .log_err();
                let mut state = self.0.borrow_mut();
                state.restore_xim(ximc, xim_handler);
                drop(state);
            }
            event => {
                self.handle_event(event, Some(sequence));
            }
        }
        Some(())
    }

    fn xim_handle_commit(&self, window: xproto::Window, text: String) -> Option<()> {
        let Some(window) = self.get_window(window) else {
            log::error!("bug: Failed to get window for XIM commit");
            return None;
        };
        let mut state = self.0.borrow_mut();
        state.composing = false;
        drop(state);
        window.handle_ime_commit(text);
        Some(())
    }

    fn xim_handle_preedit(&self, window: xproto::Window, text: String) -> Option<()> {
        let Some(window) = self.get_window(window) else {
            log::error!("bug: Failed to get window for XIM preedit");
            return None;
        };

        let mut state = self.0.borrow_mut();
        let (mut ximc, xim_handler) = state.take_xim()?;
        state.composing = !text.is_empty();
        drop(state);
        window.handle_ime_preedit(text);

        if let Some(scaled_area) = window.get_ime_area() {
            let ic_attributes = ximc
                .build_ic_attributes()
                .push(
                    xim::AttributeName::InputStyle,
                    xim::InputStyle::PREEDIT_CALLBACKS,
                )
                .push(xim::AttributeName::ClientWindow, xim_handler.window)
                .push(xim::AttributeName::FocusWindow, xim_handler.window)
                .nested_list(xim::AttributeName::PreeditAttributes, |b| {
                    b.push(
                        xim::AttributeName::SpotLocation,
                        xim::Point {
                            x: u32::from(scaled_area.origin.x + scaled_area.size.width) as i16,
                            y: u32::from(scaled_area.origin.y + scaled_area.size.height) as i16,
                        },
                    );
                })
                .build();
            ximc.set_ic_values(xim_handler.im_id, xim_handler.ic_id, ic_attributes)
                .ok();
        }
        let mut state = self.0.borrow_mut();
        state.restore_xim(ximc, xim_handler);
        drop(state);
        Some(())
    }

    fn handle_keyboard_layout_change(&self) {
        let mut state = self.0.borrow_mut();
        let layout_idx = state.xkb.serialize_layout(STATE_LAYOUT_EFFECTIVE);
        let keymap = state.xkb.get_keymap();
        let layout_name = keymap.layout_get_name(layout_idx);
        if layout_name != state.keyboard_layout.name() {
            state.keyboard_layout = LinuxKeyboardLayout::new(layout_name.to_string().into());
            let callback = state
                .common
                .borrow_mut()
                .callbacks
                .keyboard_layout_change
                .take();
            if let Some(mut callback) = callback {
                drop(state);
                callback();
                state = self.0.borrow_mut();
                state.common.borrow_mut().callbacks.keyboard_layout_change = Some(callback);
            }
        }
    }
}

impl X11Client {
    pub(crate) fn compositor_name(&self) -> &'static str {
        "X11"
    }

    pub(crate) fn with_common<R>(&self, f: impl FnOnce(&mut LinuxCommon) -> R) -> R {
        let common = self.0.borrow().common.clone();
        f(&mut common.borrow_mut())
    }

    pub(crate) fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        let state = self.0.borrow();
        Box::new(state.keyboard_layout.clone())
    }

    pub(crate) fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        let state = self.0.borrow();
        let setup = state.xcb_connection.setup();
        setup
            .roots
            .iter()
            .enumerate()
            .filter_map(|(root_id, _)| {
                Some(Rc::new(
                    X11Display::new(&state.xcb_connection, state.scale_factor, root_id).ok()?,
                ) as Rc<dyn PlatformDisplay>)
            })
            .collect()
    }

    pub(crate) fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        let state = self.0.borrow();
        X11Display::new(
            &state.xcb_connection,
            state.scale_factor,
            state.x_root_index,
        )
        .log_err()
        .map(|display| Rc::new(display) as Rc<dyn PlatformDisplay>)
    }

    #[cfg(feature = "screen-capture")]
    pub(crate) fn is_screen_capture_supported(&self) -> bool {
        true
    }

    #[cfg(feature = "screen-capture")]
    pub(crate) fn screen_capture_sources(
        &self,
    ) -> futures::channel::oneshot::Receiver<anyhow::Result<Vec<Rc<dyn gpui::ScreenCaptureSource>>>>
    {
        let foreground_executor = self.0.borrow().common.borrow().foreground_executor.clone();
        gpui::scap_screen_capture::scap_screen_sources(&foreground_executor)
    }

    pub(crate) fn open_window(
        &self,
        handle: AnyWindowHandle,
        params: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let mut state = self.0.borrow_mut();
        let parent_window = state
            .keyboard_focused_window
            .and_then(|focused_window| state.windows.get(&focused_window))
            .map(|w| w.window.clone());
        let x_window = state
            .xcb_connection
            .generate_id()
            .context("X11: Failed to generate window ID")?;

        let xcb_connection = state.xcb_connection.clone();
        let client_side_decorations_supported = state.client_side_decorations_supported;
        let x_root_index = state.x_root_index;
        let atoms = state.atoms;
        let scale_factor = state.scale_factor;
        let appearance = state.common.borrow().appearance;
        if params.kind == gpui::WindowKind::Dialog
            && let Some(parent) = &parent_window
        {
            state.cancel_finger_scroll_in(parent.x_window);
        }
        let supports_xinput_gestures = state.supports_xinput_gestures;
        let is_bgr = state
            .resource_database
            .get_string("Xft.rgba", "Xft.Rgba")
            .is_some_and(|v| v.eq_ignore_ascii_case("bgr"));
        let window = X11Window::new(
            handle,
            X11ClientStatePtr(Rc::downgrade(&self.0)),
            state.common.borrow().foreground_executor.clone(),
            state.gpu_context.clone(),
            params,
            &xcb_connection,
            client_side_decorations_supported,
            x_root_index,
            x_window,
            &atoms,
            scale_factor,
            appearance,
            parent_window,
            supports_xinput_gestures,
            is_bgr,
        )?;
        check_reply(
            || "Failed to set XdndAware property",
            state.xcb_connection.change_property32(
                xproto::PropMode::REPLACE,
                x_window,
                state.atoms.XdndAware,
                state.atoms.XA_ATOM,
                &[5],
            ),
        )
        .log_err();
        xcb_flush(&state.xcb_connection);

        let window_ref = WindowRef {
            window: window.0.clone(),
            refresh_state: None,
            frame_requested: true,
            last_visibility: Visibility::UNOBSCURED,
            is_mapped: false,
        };

        state.windows.insert(x_window, window_ref);
        Ok(Box::new(window))
    }

    pub(crate) fn set_cursor_style(&self, style: CursorStyle) {
        let mut state = self.0.borrow_mut();
        let Some(focused_window) = state.mouse_focused_window else {
            return;
        };
        let current_style = state
            .cursor_styles
            .get(&focused_window)
            .unwrap_or(&CursorStyle::Arrow);

        let window = state
            .mouse_focused_window
            .and_then(|w| state.windows.get(&w));

        let should_change = *current_style != style
            && (window.is_none() || window.is_some_and(|w| !w.is_blocked()));

        if !should_change {
            return;
        }

        state.cursor_styles.insert(focused_window, style);

        // Don't clobber the invisible cursor; restore reads back from `cursor_styles`.
        if state.cursor_hidden_window == Some(focused_window) {
            return;
        }

        let Some(cursor) = state.get_cursor_icon(style) else {
            return;
        };

        check_reply(
            || "Failed to set cursor style",
            state.xcb_connection.change_window_attributes(
                focused_window,
                &ChangeWindowAttributesAux {
                    cursor: Some(cursor),
                    ..Default::default()
                },
            ),
        )
        .log_err();
        state.xcb_connection.flush().log_err();
    }

    pub(crate) fn hide_cursor_until_mouse_moves(&self) {
        self.0.borrow_mut().hide_cursor_until_mouse_moves();
    }

    pub(crate) fn is_cursor_visible(&self) -> bool {
        self.0.borrow().cursor_hidden_window.is_none()
    }

    pub(crate) fn open_uri(&self, uri: &str, result: Option<LaunchResultSender>) {
        open_uri_internal(
            self.with_common(|c| c.background_executor.clone()),
            uri,
            None,
            self.graphical_environment(),
            result,
        );
    }

    pub(crate) fn reveal_path(&self, path: PathBuf, result: Option<LaunchResultSender>) {
        reveal_path_internal(
            self.with_common(|c| c.background_executor.clone()),
            path,
            None,
            self.graphical_environment(),
            result,
        );
    }

    pub(crate) fn write_to_primary(&self, item: gpui::ClipboardItem) {
        let state = self.0.borrow_mut();
        state
            .clipboard
            .set_text(
                std::borrow::Cow::Owned(item.text().unwrap_or_default()),
                clipboard::ClipboardKind::Primary,
                clipboard::WaitConfig::None,
            )
            .context("X11 Failed to write to clipboard (primary)")
            .log_with_level(log::Level::Debug);
    }

    pub(crate) fn write_to_clipboard(&self, item: gpui::ClipboardItem) {
        let mut state = self.0.borrow_mut();
        state
            .clipboard
            .set_text(
                std::borrow::Cow::Owned(item.text().unwrap_or_default()),
                clipboard::ClipboardKind::Clipboard,
                clipboard::WaitConfig::None,
            )
            .context("X11: Failed to write to clipboard (clipboard)")
            .log_with_level(log::Level::Debug);
        state.clipboard_item.replace(Rc::new(item));
    }

    pub(crate) fn read_from_primary(&self) -> Option<gpui::ClipboardItem> {
        let state = self.0.borrow_mut();
        state
            .clipboard
            .get_any(clipboard::ClipboardKind::Primary)
            .context("X11: Failed to read from clipboard (primary)")
            .log_with_level(log::Level::Debug)
    }

    pub(crate) fn read_from_clipboard(&self) -> Option<gpui::ClipboardItem> {
        let state = self.0.borrow_mut();
        // if the last copy was from this app, return our cached item
        // which has metadata attached.
        if state
            .clipboard
            .is_owner(clipboard::ClipboardKind::Clipboard)
        {
            return state.clipboard_item.as_deref().cloned();
        }
        state
            .clipboard
            .get_any(clipboard::ClipboardKind::Clipboard)
            .context("X11: Failed to read from clipboard (clipboard)")
            .log_with_level(log::Level::Debug)
    }

    pub(crate) fn begin_pane_clipboard(&self, limit: usize, allow_image: bool) -> crate::linux::PaneClipboardOffer {
        let state = self.0.borrow();
        state.clipboard.begin_pane_read(state.clipboard_item.as_ref(), limit, allow_image)
    }

    pub(crate) fn active_window(&self) -> Option<AnyWindowHandle> {
        let state = self.0.borrow();
        state.keyboard_focused_window.and_then(|focused_window| {
            state
                .windows
                .get(&focused_window)
                .map(|window| window.handle())
        })
    }

    pub(crate) fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        let state = self.0.borrow();
        let root = state.xcb_connection.setup().roots[state.x_root_index].root;

        let reply = state
            .xcb_connection
            .get_property(
                false,
                root,
                state.atoms._NET_CLIENT_LIST_STACKING,
                xproto::AtomEnum::WINDOW,
                0,
                u32::MAX,
            )
            .ok()?
            .reply()
            .ok()?;

        let window_ids = reply
            .value
            .chunks_exact(4)
            .filter_map(|chunk| chunk.try_into().ok().map(u32::from_ne_bytes))
            .collect::<Vec<xproto::Window>>();

        let mut handles = Vec::new();

        // We need to reverse, since _NET_CLIENT_LIST_STACKING has
        // a back-to-front order.
        // See: https://specifications.freedesktop.org/wm-spec/1.3/ar01s03.html
        for window_ref in window_ids
            .iter()
            .rev()
            .filter_map(|&win| state.windows.get(&win))
        {
            handles.push(window_ref.handle());
        }

        Some(handles)
    }

    pub(crate) fn window_identifier(
        &self,
    ) -> impl Future<Output = Option<WindowIdentifier>> + Send + 'static {
        let state = self.0.borrow();
        state
            .keyboard_focused_window
            .and_then(|focused_window| state.windows.get(&focused_window))
            .map(|window| window.window.x_window as u64)
            .map(|x_window| std::future::ready(Some(WindowIdentifier::from_xid(x_window))))
            .unwrap_or(std::future::ready(None))
    }
}

impl X11ClientState {
    fn scroll_target_is_live(&self, target: ScrollTarget) -> bool {
        self.pointer_device_states
            .get(&target.device)
            .is_some_and(|pointer| self.finger_scroll.is_over(pointer.master, target.window))
            && self.windows.get(&target.window).is_some_and(|window| window.is_mapped && !window.is_blocked())
    }

    fn cancel_unhovered_finger_scroll(&mut self) {
        if self.finger_scroll.active().is_some_and(|burst| !self.scroll_target_is_live(burst.id.target)) {
            self.cancel_finger_scroll();
        }
    }

    fn observe_scroll_pointer(
        &mut self,
        device: xinput::DeviceId,
        window: xproto::Window,
        position: Point<Pixels>,
    ) {
        if let Some(burst) = self.finger_scroll.active() {
            if burst.id.target == (ScrollTarget { device, window }) && self.scroll_target_is_live(burst.id.target) {
                self.finger_scroll.update_position(position);
            } else {
                self.cancel_finger_scroll();
            }
        }
    }

    fn forget_finger_scroll_window(&mut self, window: xproto::Window) {
        self.finger_scroll.forget_window(window);
        self.cancel_finger_scroll_in(window);
    }

    fn cancel_finger_scroll_in(&mut self, window: xproto::Window) {
        if self.finger_scroll.active().is_some_and(|burst| burst.id.target.window == window) {
            self.cancel_finger_scroll();
        }
    }

    fn cancel_finger_scroll(&mut self) {
        self.finger_scroll.clear();
        self.remove_finger_scroll_timer();
    }

    fn remove_finger_scroll_timer(&mut self) {
        if let Some(timer) = self.finger_scroll_timer.take() {
            self.loop_handle.remove(timer);
        }
    }

    fn arm_finger_scroll_timer(&mut self, burst: Burst) {
        self.remove_finger_scroll_timer();
        let this = self.this.clone();
        // Motion only updates the deadline. An early wake moves this one source forward.
        self.finger_scroll_timer = self
            .loop_handle
            .insert_source(Timer::from_deadline(burst.deadline), move |_, _, _| {
                this.get_client().map_or(TimeoutAction::Drop, |client| client.finish_idle_finger_scroll(burst.id))
            })
            .log_err();
        if self.finger_scroll_timer.is_none() {
            self.finger_scroll.clear();
        }
    }

    fn take_xdnd(&mut self) -> Xdnd {
        let mut drag = std::mem::take(&mut self.xdnd_state);
        if let Some(token) = drag.drop_timeout.take() {
            self.loop_handle.remove(token);
        }
        drag
    }

    fn cancel_xdnd(&mut self) -> Xdnd {
        let released = self.xdnd_state.drop_timeout.is_some();
        let drag = self.take_xdnd();
        if released {
            self.send_xdnd_finished(&drag, false);
        }
        drag
    }

    fn send_xdnd_finished(&self, drag: &Xdnd, accepted: bool) {
        xdnd_send_finished(
            &self.xcb_connection,
            &self.atoms,
            drag.target_window,
            drag.other_window,
            accepted,
        );
    }

    fn read_xdnd_paths(&self, requestor: xproto::Window) -> Option<gpui::ExternalPaths> {
        let reply = get_reply(
            || "Failed to get XDND_DATA",
            self.xcb_connection.get_property(
                true,
                requestor,
                self.atoms.XDND_DATA,
                self.atoms.TextUriList,
                0,
                256 * 1024,
            ),
        )
        .log_err()?;
        // A truncated URI could refer to a different file.
        if reply.type_ != self.atoms.TextUriList || reply.bytes_after != 0 {
            return None;
        }
        let paths: SmallVec<[_; 2]> = str::from_utf8(&reply.value)
            .ok()?
            .lines()
            .filter_map(|path| Url::parse(path).log_err())
            .filter_map(|url| match url.to_file_path() {
                Ok(path) => Some(path),
                Err(()) => {
                    log::error!("Failed turn {url:?} into a file path");
                    None
                }
            })
            .collect();
        (!paths.is_empty()).then_some(gpui::ExternalPaths(paths))
    }

    fn has_xim(&self) -> bool {
        self.ximc.is_some() && self.xim_handler.is_some()
    }

    fn take_xim(&mut self) -> Option<(X11rbClient<Rc<XCBConnection>>, XimHandler)> {
        let ximc = self
            .ximc
            .take()
            .ok_or(anyhow!("bug: XIM connection not set"))
            .log_err()?;
        if let Some(xim_handler) = self.xim_handler.take() {
            Some((ximc, xim_handler))
        } else {
            self.ximc = Some(ximc);
            log::error!("bug: XIM handler not set");
            None
        }
    }

    fn restore_xim(&mut self, ximc: X11rbClient<Rc<XCBConnection>>, xim_handler: XimHandler) {
        self.ximc = Some(ximc);
        self.xim_handler = Some(xim_handler);
    }

    fn update_refresh_loop(&mut self, x_window: xproto::Window) {
        let Some(window_ref) = self.windows.get_mut(&x_window) else {
            return;
        };
        let is_visible = window_ref.visibility().is_visible();
        let frame_requested = window_ref.frame_requested;
        let current = window_ref.refresh_state.take();

        if !is_visible {
            window_ref.refresh_state = match current {
                Some(RefreshState::PeriodicRefresh {
                    refresh_rate,
                    event_loop_token,
                }) => {
                    self.loop_handle.remove(event_loop_token);
                    Some(RefreshState::Hidden { refresh_rate })
                }
                Some(RefreshState::Idle { refresh_rate }) => {
                    Some(RefreshState::Hidden { refresh_rate })
                }
                state => state,
            };
            return;
        }

        match current {
            Some(state @ RefreshState::PeriodicRefresh { .. }) => {
                window_ref.refresh_state = Some(state);
            }
            Some(RefreshState::Idle { refresh_rate }) if !frame_requested => {
                window_ref.refresh_state = Some(RefreshState::Idle { refresh_rate });
            }
            Some(RefreshState::Idle { refresh_rate })
            | Some(RefreshState::Hidden { refresh_rate }) => {
                window_ref.frame_requested = false;
                let event_loop_token = self.start_refresh_loop(x_window, refresh_rate);
                let Some(window_ref) = self.windows.get_mut(&x_window) else {
                    return;
                };
                window_ref.refresh_state = Some(RefreshState::PeriodicRefresh {
                    refresh_rate,
                    event_loop_token,
                });
            }
            None => {
                let Some(screen_resources) = get_reply(
                    || "Failed to get screen resources",
                    self.xcb_connection
                        .randr_get_screen_resources_current(x_window),
                )
                .log_err() else {
                    return;
                };

                // Ideally this would be re-queried when the window changes screens, but there
                // doesn't seem to be an efficient / straightforward way to do this. Should also be
                // updated when screen configurations change.
                let mode_info = screen_resources.crtcs.iter().find_map(|crtc| {
                    let crtc_info = self
                        .xcb_connection
                        .randr_get_crtc_info(*crtc, x11rb::CURRENT_TIME)
                        .ok()?
                        .reply()
                        .ok()?;

                    screen_resources
                        .modes
                        .iter()
                        .find(|m| m.id == crtc_info.mode)
                });
                let refresh_rate = match mode_info {
                    Some(mode_info) => mode_refresh_rate(mode_info),
                    None => {
                        log::error!(
                            "Failed to get screen mode info from xrandr, \
                            defaulting to 60hz refresh rate."
                        );
                        Duration::from_micros(1_000_000 / 60)
                    }
                };

                window_ref.frame_requested = false;
                let event_loop_token = self.start_refresh_loop(x_window, refresh_rate);
                let Some(window_ref) = self.windows.get_mut(&x_window) else {
                    return;
                };
                window_ref.refresh_state = Some(RefreshState::PeriodicRefresh {
                    refresh_rate,
                    event_loop_token,
                });
            }
        }
    }

    #[must_use]
    fn start_refresh_loop(
        &self,
        x_window: xproto::Window,
        refresh_rate: Duration,
    ) -> RegistrationToken {
        self.loop_handle
            .insert_source(calloop::timer::Timer::immediate(), {
                let this = self.this.clone();
                move |mut instant, (), _| {
                    let Some(client) = this.get_client() else {
                        return calloop::timer::TimeoutAction::Drop;
                    };
                    let (xcb_connection, keep_running) = {
                        let mut state = client.0.borrow_mut();
                        let xcb_connection = state.xcb_connection.clone();
                        let Some(window_ref) = state.windows.get_mut(&x_window) else {
                            return calloop::timer::TimeoutAction::Drop;
                        };
                        window_ref.frame_requested = false;
                        let window = window_ref.window.clone();
                        drop(state);
                        window.refresh(RequestFrameOptions {
                            require_presentation: false,
                            force_render: false,
                            signal_at: PlatformFrameSignal::capture(|| instant),
                            signal_source: FrameRequestSource::LocalSchedule,
                        });
                        let mut state = client.0.borrow_mut();
                        let Some(window_ref) = state.windows.get_mut(&x_window) else {
                            return calloop::timer::TimeoutAction::Drop;
                        };
                        let recovery_pending =
                            window_ref.window.state.borrow().force_render_after_recovery;
                        let keep_running = window_ref.frame_requested || recovery_pending;
                        if !keep_running {
                            window_ref.refresh_state = Some(RefreshState::Idle { refresh_rate });
                        }
                        (xcb_connection, keep_running)
                    };
                    client.process_x11_events(&xcb_connection).log_err();
                    if !keep_running {
                        return calloop::timer::TimeoutAction::Drop;
                    }
                    // Keep work aligned to the monitor cadence if a frame took longer than
                    // one interval. A frame-demand wake starts this same paced loop.
                    let now = Instant::now();
                    while instant < now {
                        instant += refresh_rate;
                    }
                    calloop::timer::TimeoutAction::ToInstant(instant)
                }
            })
            .expect("Failed to initialize window refresh timer")
    }

    fn get_cursor_icon(&mut self, style: CursorStyle) -> Option<xproto::Cursor> {
        if let Some(cursor) = self.cursor_cache.get(&style) {
            return *cursor;
        }

        let result = 'outer: {
            let mut errors = String::new();
            let cursor_icon_names = cursor_style_to_icon_names(style);
            for cursor_icon_name in cursor_icon_names {
                match self
                    .cursor_handle
                    .load_cursor(&self.xcb_connection, cursor_icon_name)
                {
                    Ok(loaded_cursor) => {
                        if loaded_cursor != x11rb::NONE {
                            break 'outer Ok(loaded_cursor);
                        }
                    }
                    Err(err) => {
                        errors.push_str(&err.to_string());
                        errors.push('\n');
                    }
                }
            }
            if errors.is_empty() {
                Err(anyhow!(
                    "errors while loading cursor icons {:?}:\n{}",
                    cursor_icon_names,
                    errors
                ))
            } else {
                Err(anyhow!("did not find cursor icons {:?}", cursor_icon_names))
            }
        };

        let cursor = match result {
            Ok(cursor) => Some(cursor),
            Err(err) => {
                match self
                    .cursor_handle
                    .load_cursor(&self.xcb_connection, DEFAULT_CURSOR_ICON_NAME)
                {
                    Ok(default) => {
                        log_cursor_icon_warning(err.context(format!(
                            "X11: error loading cursor icon, falling back on default icon '{}'",
                            DEFAULT_CURSOR_ICON_NAME
                        )));
                        Some(default)
                    }
                    Err(default_err) => {
                        log_cursor_icon_warning(err.context(default_err).context(format!(
                            "X11: error loading default cursor fallback '{}'",
                            DEFAULT_CURSOR_ICON_NAME
                        )));
                        None
                    }
                }
            }
        };

        self.cursor_cache.insert(style, cursor);
        cursor
    }

    fn get_or_create_invisible_cursor(&mut self) -> Option<xproto::Cursor> {
        if let Some(cursor) = self.invisible_cursor_cache {
            return Some(cursor);
        }
        let cursor = create_invisible_cursor(&self.xcb_connection)
            .context("X11: error while creating invisible cursor")
            .log_err()?;
        self.invisible_cursor_cache = Some(cursor);
        Some(cursor)
    }

    fn hide_cursor_until_mouse_moves(&mut self) {
        if self.cursor_hidden_window.is_some() {
            return;
        }
        let Some(focused_window) = self.mouse_focused_window else {
            // No window to apply the per-window invisible cursor to.
            return;
        };
        let Some(invisible_cursor) = self.get_or_create_invisible_cursor() else {
            return;
        };
        check_reply(
            || "Failed to hide cursor",
            self.xcb_connection.change_window_attributes(
                focused_window,
                &ChangeWindowAttributesAux {
                    cursor: Some(invisible_cursor),
                    ..Default::default()
                },
            ),
        )
        .log_err();
        self.xcb_connection.flush().log_err();
        self.cursor_hidden_window = Some(focused_window);
    }

    fn restore_cursor_after_hide(&mut self) {
        let Some(hidden_window) = self.cursor_hidden_window.take() else {
            return;
        };
        let style = self
            .cursor_styles
            .get(&hidden_window)
            .copied()
            .unwrap_or(CursorStyle::Arrow);
        let Some(cursor) = self.get_cursor_icon(style) else {
            log::warn!(
                "X11: no cursor icon available to restore {:?} after hide; cursor may stay invisible",
                style
            );
            return;
        };
        check_reply(
            || "Failed to restore cursor style after hide",
            self.xcb_connection.change_window_attributes(
                hidden_window,
                &ChangeWindowAttributesAux {
                    cursor: Some(cursor),
                    ..Default::default()
                },
            ),
        )
        .log_err();
        self.xcb_connection.flush().log_err();
    }
}

// Adapted from:
// https://docs.rs/winit/0.29.11/src/winit/platform_impl/linux/x11/monitor.rs.html#103-111
pub fn mode_refresh_rate(mode: &randr::ModeInfo) -> Duration {
    if mode.dot_clock == 0 || mode.htotal == 0 || mode.vtotal == 0 {
        return Duration::from_millis(16);
    }

    let millihertz = mode.dot_clock as u64 * 1_000 / (mode.htotal as u64 * mode.vtotal as u64);
    let micros = 1_000_000_000 / millihertz;
    log::info!("Refreshing every {}ms", micros / 1_000);
    Duration::from_micros(micros)
}

/// Applies a mapped/obscured change to the refresh loop and reports the
/// resulting visibility to the window. Consumes the client borrow because the
/// visibility callback re-enters GPUI.
fn handle_visibility_changed(mut state: RefMut<'_, X11ClientState>, x_window: xproto::Window) {
    state.update_refresh_loop(x_window);
    let Some(window_ref) = state.windows.get(&x_window) else {
        return;
    };
    let visibility = window_ref.visibility();
    let window = window_ref.window.clone();
    drop(state);
    window.set_visibility(visibility);
}

fn fp3232_to_f32(value: xinput::Fp3232) -> f32 {
    value.integral as f32 + value.frac as f32 / u32::MAX as f32
}

fn detect_compositor_gpu(
    xcb_connection: &XCBConnection,
    screen: &xproto::Screen,
) -> Option<CompositorGpuHint> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    xcb_connection
        .extension_information(dri3::X11_EXTENSION_NAME)
        .ok()??;

    let reply = dri3::open(xcb_connection, screen.root, 0)
        .ok()?
        .reply()
        .ok()?;
    let fd = reply.device_fd;

    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let metadata = std::fs::metadata(&path).ok()?;

    crate::linux::compositor_gpu_hint_from_dev_t(metadata.rdev())
}

fn check_compositor_present(xcb_connection: &XCBConnection, root: xproto::Window) -> bool {
    // Method 1: Check for _NET_WM_CM_S{root}
    let atom_name = format!("_NET_WM_CM_S{}", root);
    let atom1 = get_reply(
        || format!("Failed to intern {atom_name}"),
        xcb_connection.intern_atom(false, atom_name.as_bytes()),
    );
    let method1 = match atom1.log_with_level(Level::Debug) {
        Some(reply) if reply.atom != x11rb::NONE => {
            let atom = reply.atom;
            get_reply(
                || format!("Failed to get {atom_name} owner"),
                xcb_connection.get_selection_owner(atom),
            )
            .map(|reply| reply.owner != 0)
            .log_with_level(Level::Debug)
            .unwrap_or(false)
        }
        _ => false,
    };

    // Method 2: Check for _NET_WM_CM_OWNER
    let atom_name = "_NET_WM_CM_OWNER";
    let atom2 = get_reply(
        || format!("Failed to intern {atom_name}"),
        xcb_connection.intern_atom(false, atom_name.as_bytes()),
    );
    let method2 = match atom2.log_with_level(Level::Debug) {
        Some(reply) if reply.atom != x11rb::NONE => {
            let atom = reply.atom;
            get_reply(
                || format!("Failed to get {atom_name}"),
                xcb_connection.get_property(false, root, atom, xproto::AtomEnum::WINDOW, 0, 1),
            )
            .map(|reply| reply.value_len > 0)
            .unwrap_or(false)
        }
        _ => return false,
    };

    // Method 3: Check for _NET_SUPPORTING_WM_CHECK
    let atom_name = "_NET_SUPPORTING_WM_CHECK";
    let atom3 = get_reply(
        || format!("Failed to intern {atom_name}"),
        xcb_connection.intern_atom(false, atom_name.as_bytes()),
    );
    let method3 = match atom3.log_with_level(Level::Debug) {
        Some(reply) if reply.atom != x11rb::NONE => {
            let atom = reply.atom;
            get_reply(
                || format!("Failed to get {atom_name}"),
                xcb_connection.get_property(false, root, atom, xproto::AtomEnum::WINDOW, 0, 1),
            )
            .map(|reply| reply.value_len > 0)
            .unwrap_or(false)
        }
        _ => return false,
    };

    log::debug!(
        "Compositor detection: _NET_WM_CM_S?={}, _NET_WM_CM_OWNER={}, _NET_SUPPORTING_WM_CHECK={}",
        method1,
        method2,
        method3
    );

    method1 || method2 || method3
}

fn check_gtk_frame_extents_supported(
    xcb_connection: &XCBConnection,
    atoms: &XcbAtoms,
    root: xproto::Window,
) -> bool {
    let Some(supported_atoms) = get_reply(
        || "Failed to get _NET_SUPPORTED",
        xcb_connection.get_property(
            false,
            root,
            atoms._NET_SUPPORTED,
            xproto::AtomEnum::ATOM,
            0,
            1024,
        ),
    )
    .log_with_level(Level::Debug) else {
        return false;
    };

    let supported_atom_ids: Vec<u32> = supported_atoms
        .value
        .chunks_exact(4)
        .filter_map(|chunk| chunk.try_into().ok().map(u32::from_ne_bytes))
        .collect();

    supported_atom_ids.contains(&atoms._GTK_FRAME_EXTENTS)
}

fn xdnd_offers_paths(
    xcb_connection: &XCBConnection,
    supported_atoms: &XcbAtoms,
    target: xproto::Window,
) -> bool {
    if let Some(reply) = get_reply(
        || "Failed to get XDnD supported atoms",
        xcb_connection.get_property(
            false,
            target,
            supported_atoms.XdndTypeList,
            AtomEnum::ANY,
            0,
            1024,
        ),
    )
    .log_with_level(Level::Warn)
        && let Some(mut atoms) = reply.value32()
    {
        return atoms.any(|atom| atom == supported_atoms.TextUriList);
    }
    false
}

fn xdnd_send_finished(
    xcb_connection: &XCBConnection,
    atoms: &XcbAtoms,
    source: xproto::Window,
    target: xproto::Window,
    accepted: bool,
) {
    let action = if accepted { atoms.XdndActionCopy } else { 0 };
    let message = ClientMessageEvent {
        format: 32,
        window: target,
        type_: atoms.XdndFinished,
        data: ClientMessageData::from([source, u32::from(accepted), action, 0, 0]),
        sequence: 0,
        response_type: xproto::CLIENT_MESSAGE_EVENT,
    };
    check_reply(
        || "Failed to send XDnD finished event",
        xcb_connection.send_event(false, target, EventMask::default(), message),
    )
    .log_err();
    xcb_connection.flush().log_err();
}

fn xdnd_send_status(
    xcb_connection: &XCBConnection,
    atoms: &XcbAtoms,
    source: xproto::Window,
    target: xproto::Window,
    accepted: bool,
) {
    let action = if accepted { atoms.XdndActionCopy } else { 0 };
    let message = ClientMessageEvent {
        format: 32,
        window: target,
        type_: atoms.XdndStatus,
        data: ClientMessageData::from([source, u32::from(accepted), 0, 0, action]),
        sequence: 0,
        response_type: xproto::CLIENT_MESSAGE_EVENT,
    };
    check_reply(
        || "Failed to send XDnD status event",
        xcb_connection.send_event(false, target, EventMask::default(), message),
    )
    .log_err();
    xcb_connection.flush().log_err();
}

/// Recomputes `pointer_device_states` by querying all pointer devices.
/// When a device is present in `scroll_values_to_preserve`, its value for `ScrollAxisState.scroll_value` is used.
fn current_pointer_device_states(
    xcb_connection: &XCBConnection,
    scroll_values_to_preserve: &BTreeMap<xinput::DeviceId, PointerDeviceState>,
) -> Option<BTreeMap<xinput::DeviceId, PointerDeviceState>> {
    let devices_query_result = get_reply(
        || "Failed to query XInput devices",
        xcb_connection.xinput_xi_query_device(XINPUT_ALL_DEVICES),
    )
    .log_err()?;

    let mut pointer_device_states = BTreeMap::new();
    pointer_device_states.extend(
        devices_query_result.infos.iter().filter(|info| is_pointer_device(info.type_)).filter_map(|info| {
            pointer_device_state(info, scroll_values_to_preserve.get(&info.deviceid))
                .map(|state| (info.deviceid, state))
        }),
    );
    if pointer_device_states.is_empty() {
        log::error!("Found no xinput mouse pointers.");
    }
    Some(pointer_device_states)
}

fn pointer_device_state(
    info: &xinput::XIDeviceInfo,
    old_state: Option<&PointerDeviceState>,
) -> Option<PointerDeviceState> {
    let axis = |scroll_type, old| {
        info.classes
            .iter()
            .rev()
            .filter_map(|class| class.data.as_scroll())
            .find(|data| data.scroll_type == scroll_type)
            .map(|data| scroll_data_to_axis_state(data, old))
    };
    let horizontal = axis(xinput::ScrollType::HORIZONTAL, old_state.map(|state| &state.horizontal));
    let vertical = axis(xinput::ScrollType::VERTICAL, old_state.map(|state| &state.vertical));
    if horizontal.is_none() && vertical.is_none() {
        return None;
    }
    // These classes identify a capable device, not the contact count of a motion event.
    let finger_scroll = info.enabled
        && is_pointer_device(info.type_)
        && info.classes.iter().any(|class| {
            class.sourceid == info.deviceid
                && match &class.data {
                    xinput::DeviceClassData::Gesture(gesture) => gesture.num_touches >= 2,
                    xinput::DeviceClassData::Touch(touch) => {
                        touch.mode == xinput::TouchMode::DEPENDENT && touch.num_touches >= 2
                    }
                    _ => false,
                }
        });
    Some(PointerDeviceState {
        master: info.attachment,
        horizontal: horizontal.unwrap_or_default(),
        vertical: vertical.unwrap_or_default(),
        finger_scroll,
    })
}

/// Returns true if the device is a pointer device. Does not include pointer device groups.
fn is_pointer_device(type_: xinput::DeviceType) -> bool {
    type_ == xinput::DeviceType::SLAVE_POINTER
}

fn scroll_data_to_axis_state(
    data: &xinput::DeviceClassDataScroll,
    old_axis_state_with_valid_scroll_value: Option<&ScrollAxisState>,
) -> ScrollAxisState {
    ScrollAxisState {
        valuator_number: Some(data.number),
        multiplier: SCROLL_LINES / fp3232_to_f32(data.increment),
        scroll_value: old_axis_state_with_valid_scroll_value.and_then(|state| state.scroll_value),
    }
}

fn reset_all_pointer_device_scroll_positions(
    pointer_device_states: &mut BTreeMap<xinput::DeviceId, PointerDeviceState>,
) {
    pointer_device_states
        .iter_mut()
        .for_each(|(_, device_state)| reset_pointer_device_scroll_positions(device_state));
}

fn reset_master_scroll_positions(
    pointers: &mut BTreeMap<xinput::DeviceId, PointerDeviceState>,
    master: xinput::DeviceId,
) {
    for pointer in pointers.values_mut().filter(|pointer| pointer.master == master) {
        reset_pointer_device_scroll_positions(pointer);
    }
}

fn reset_pointer_device_scroll_positions(pointer: &mut PointerDeviceState) {
    pointer.horizontal.scroll_value = None;
    pointer.vertical.scroll_value = None;
}

/// Returns the scroll delta for a smooth scrolling motion event, or `None` if no scroll data is present.
fn get_scroll_delta_and_update_state(
    pointer: &mut PointerDeviceState,
    event: &xinput::MotionEvent,
) -> Option<Point<f32>> {
    let delta_x = get_axis_scroll_delta_and_update_state(event, &mut pointer.horizontal);
    let delta_y = get_axis_scroll_delta_and_update_state(event, &mut pointer.vertical);
    if delta_x.is_some() || delta_y.is_some() {
        Some(Point::new(delta_x.unwrap_or(0.0), delta_y.unwrap_or(0.0)))
    } else {
        None
    }
}

fn get_axis_scroll_delta_and_update_state(
    event: &xinput::MotionEvent,
    axis: &mut ScrollAxisState,
) -> Option<f32> {
    let axis_index = get_valuator_axis_index(&event.valuator_mask, axis.valuator_number?)?;
    if let Some(axis_value) = event.axisvalues.get(axis_index) {
        let new_scroll = fp3232_to_f32(*axis_value);
        let delta_scroll = axis
            .scroll_value
            .map(|old_scroll| (old_scroll - new_scroll) * axis.multiplier);
        axis.scroll_value = Some(new_scroll);
        delta_scroll
    } else {
        log::error!("Encountered invalid XInput valuator_mask, scrolling may not work properly.");
        None
    }
}

fn cancel_on_emulated_scroll(
    burst: &mut FingerScroll,
    pointer: &PointerDeviceState,
    event: &xinput::MotionEvent,
) -> bool {
    // A wheel can interrupt a burst even when its axis has no previous value to subtract.
    if burst.active().is_some()
        && event.flags.contains(xinput::PointerEventFlags::POINTER_EMULATED)
        && [pointer.horizontal.valuator_number, pointer.vertical.valuator_number]
            .into_iter()
            .flatten()
            .any(|axis| get_valuator_axis_index(&event.valuator_mask, axis).is_some())
    {
        burst.clear();
        return true;
    }
    false
}

fn smooth_scroll_event(
    pointer: &mut PointerDeviceState,
    event: &xinput::MotionEvent,
    position: Point<Pixels>,
    modifiers: Modifiers,
) -> Option<(gpui::ScrollEvent, bool)> {
    let delta = get_scroll_delta_and_update_state(pointer, event)?;
    let scroll = make_scroll_wheel_event(position, delta, modifiers);
    // Xorg can also convert discrete buttons into scroll valuator motion.
    let finger = pointer.finger_scroll
        && !event.flags.contains(xinput::PointerEventFlags::POINTER_EMULATED)
        && matches!(scroll.delta, ScrollDelta::Lines(delta)
        if delta.x.is_finite() && delta.y.is_finite() && delta != point(0.0, 0.0));
    Some((scroll, finger))
}

fn button_scroll(
    direction: &ScrollDirection,
    event: &xinput::ButtonPressEvent,
    position: Point<Pixels>,
    modifiers: Modifiers,
) -> Option<gpui::ScrollEvent> {
    // Ignore the button copy of a detent already handled by smooth motion.
    if event.flags.contains(xinput::PointerEventFlags::POINTER_EMULATED) {
        return None;
    }
    let delta = match direction {
        ScrollDirection::Up => point(0.0, SCROLL_LINES),
        ScrollDirection::Down => point(0.0, -SCROLL_LINES),
        ScrollDirection::Left => point(SCROLL_LINES, 0.0),
        ScrollDirection::Right => point(-SCROLL_LINES, 0.0),
    };
    Some(make_scroll_wheel_event(position, delta, modifiers))
}

fn finger_scroll_end(position: Point<Pixels>, modifiers: Modifiers) -> gpui::ScrollEvent {
    let mut end = make_scroll_wheel_event(position, point(0.0, 0.0), modifiers);
    end.touch_phase = TouchPhase::Ended;
    end
}

fn make_scroll_wheel_event(
    position: Point<Pixels>,
    scroll_delta: Point<f32>,
    modifiers: Modifiers,
) -> gpui::ScrollEvent {
    // When shift is held down, vertical scrolling turns into horizontal scrolling.
    let delta = if modifiers.shift {
        Point {
            x: scroll_delta.y,
            y: 0.0,
        }
    } else {
        scroll_delta
    };
    gpui::ScrollEvent {
        position,
        delta: ScrollDelta::Lines(delta),
        modifiers,
        touch_phase: TouchPhase::default(),
        source: gpui::ScrollSource::Pointer,
    }
}

fn create_invisible_cursor(
    connection: &XCBConnection,
) -> anyhow::Result<crate::linux::x11::client::xproto::Cursor> {
    let empty_pixmap = connection.generate_id()?;
    let root = connection.setup().roots[0].root;
    connection.create_pixmap(1, empty_pixmap, root, 1, 1)?;

    let cursor = connection.generate_id()?;
    connection.create_cursor(cursor, empty_pixmap, empty_pixmap, 0, 0, 0, 0, 0, 0, 0, 0)?;

    connection.free_pixmap(empty_pixmap)?;

    xcb_flush(connection);
    Ok(cursor)
}

enum DpiMode {
    Randr,
    Scale(f32),
    NotSet,
}

fn get_scale_factor(
    connection: &XCBConnection,
    resource_database: &Database,
    screen_index: usize,
) -> f32 {
    let env_dpi = std::env::var(GPUI_X11_SCALE_FACTOR_ENV)
        .ok()
        .map(|var| {
            if var.to_lowercase() == "randr" {
                DpiMode::Randr
            } else if let Ok(scale) = var.parse::<f32>() {
                if valid_scale_factor(scale) {
                    DpiMode::Scale(scale)
                } else {
                    panic!(
                        "`{}` must be a positive normal number or `randr`. Got `{}`",
                        GPUI_X11_SCALE_FACTOR_ENV, var
                    );
                }
            } else if var.is_empty() {
                DpiMode::NotSet
            } else {
                panic!(
                    "`{}` must be a positive number or `randr`. Got `{}`",
                    GPUI_X11_SCALE_FACTOR_ENV, var
                );
            }
        })
        .unwrap_or(DpiMode::NotSet);

    match env_dpi {
        DpiMode::Scale(scale) => {
            log::info!(
                "Using scale factor from {}: {}",
                GPUI_X11_SCALE_FACTOR_ENV,
                scale
            );
            return scale;
        }
        DpiMode::Randr => {
            if let Some(scale) = get_randr_scale_factor(connection, screen_index) {
                log::info!(
                    "Using RandR scale factor from {}=randr: {}",
                    GPUI_X11_SCALE_FACTOR_ENV,
                    scale
                );
                return scale;
            }
            log::warn!("Failed to calculate RandR scale factor, falling back to default");
            return 1.0;
        }
        DpiMode::NotSet => {}
    }

    // TODO: Use scale factor from XSettings here

    if let Some(dpi) = resource_database
        .get_value::<f32>("Xft.dpi", "Xft.dpi")
        .ok()
        .flatten()
    {
        let scale = dpi / 96.0; // base dpi
        log::info!("Using scale factor from Xft.dpi: {}", scale);
        return scale;
    }

    if let Some(scale) = get_randr_scale_factor(connection, screen_index) {
        log::info!("Using RandR scale factor: {}", scale);
        return scale;
    }

    log::info!("Using default scale factor: 1.0");
    1.0
}

fn get_randr_scale_factor(connection: &XCBConnection, screen_index: usize) -> Option<f32> {
    let root = connection.setup().roots.get(screen_index)?.root;

    let version_cookie = connection.randr_query_version(1, 6).ok()?;
    let version_reply = version_cookie.reply().ok()?;
    if version_reply.major_version < 1
        || (version_reply.major_version == 1 && version_reply.minor_version < 5)
    {
        return legacy_get_randr_scale_factor(connection, root); // for randr <1.5
    }

    let monitors_cookie = connection.randr_get_monitors(root, true).ok()?; // true for active only
    let monitors_reply = monitors_cookie.reply().ok()?;

    let mut fallback_scale: Option<f32> = None;
    for monitor in monitors_reply.monitors {
        if monitor.width_in_millimeters == 0 || monitor.height_in_millimeters == 0 {
            continue;
        }
        let scale_factor = get_dpi_factor(
            (monitor.width as u32, monitor.height as u32),
            (
                monitor.width_in_millimeters as u64,
                monitor.height_in_millimeters as u64,
            ),
        );
        if monitor.primary {
            return Some(scale_factor);
        } else if fallback_scale.is_none() {
            fallback_scale = Some(scale_factor);
        }
    }

    fallback_scale
}

fn legacy_get_randr_scale_factor(connection: &XCBConnection, root: u32) -> Option<f32> {
    let primary_cookie = connection.randr_get_output_primary(root).ok()?;
    let primary_reply = primary_cookie.reply().ok()?;
    let primary_output = primary_reply.output;

    let primary_output_cookie = connection
        .randr_get_output_info(primary_output, x11rb::CURRENT_TIME)
        .ok()?;
    let primary_output_info = primary_output_cookie.reply().ok()?;

    // try primary
    if primary_output_info.connection == randr::Connection::CONNECTED
        && primary_output_info.mm_width > 0
        && primary_output_info.mm_height > 0
        && primary_output_info.crtc != 0
    {
        let crtc_cookie = connection
            .randr_get_crtc_info(primary_output_info.crtc, x11rb::CURRENT_TIME)
            .ok()?;
        let crtc_info = crtc_cookie.reply().ok()?;

        if crtc_info.width > 0 && crtc_info.height > 0 {
            let scale_factor = get_dpi_factor(
                (crtc_info.width as u32, crtc_info.height as u32),
                (
                    primary_output_info.mm_width as u64,
                    primary_output_info.mm_height as u64,
                ),
            );
            return Some(scale_factor);
        }
    }

    // fallback: full scan
    let resources_cookie = connection.randr_get_screen_resources_current(root).ok()?;
    let screen_resources = resources_cookie.reply().ok()?;

    let mut crtc_cookies = Vec::with_capacity(screen_resources.crtcs.len());
    for &crtc in &screen_resources.crtcs {
        if let Ok(cookie) = connection.randr_get_crtc_info(crtc, x11rb::CURRENT_TIME) {
            crtc_cookies.push((crtc, cookie));
        }
    }

    let mut crtc_infos: FxHashMap<randr::Crtc, randr::GetCrtcInfoReply> = FxHashMap::default();
    let mut valid_outputs: FxHashSet<randr::Output> = FxHashSet::default();
    for (crtc, cookie) in crtc_cookies {
        if let Ok(reply) = cookie.reply()
            && reply.width > 0
            && reply.height > 0
            && !reply.outputs.is_empty()
        {
            crtc_infos.insert(crtc, reply.clone());
            valid_outputs.extend(&reply.outputs);
        }
    }

    if valid_outputs.is_empty() {
        return None;
    }

    let mut output_cookies = Vec::with_capacity(valid_outputs.len());
    for &output in &valid_outputs {
        if let Ok(cookie) = connection.randr_get_output_info(output, x11rb::CURRENT_TIME) {
            output_cookies.push((output, cookie));
        }
    }
    let mut output_infos: FxHashMap<randr::Output, randr::GetOutputInfoReply> =
        FxHashMap::default();
    for (output, cookie) in output_cookies {
        if let Ok(reply) = cookie.reply() {
            output_infos.insert(output, reply);
        }
    }

    let mut fallback_scale: Option<f32> = None;
    for crtc_info in crtc_infos.values() {
        for &output in &crtc_info.outputs {
            if let Some(output_info) = output_infos.get(&output) {
                if output_info.connection != randr::Connection::CONNECTED {
                    continue;
                }

                if output_info.mm_width == 0 || output_info.mm_height == 0 {
                    continue;
                }

                let scale_factor = get_dpi_factor(
                    (crtc_info.width as u32, crtc_info.height as u32),
                    (output_info.mm_width as u64, output_info.mm_height as u64),
                );

                if output != primary_output && fallback_scale.is_none() {
                    fallback_scale = Some(scale_factor);
                }
            }
        }
    }

    fallback_scale
}

fn get_dpi_factor((width_px, height_px): (u32, u32), (width_mm, height_mm): (u64, u64)) -> f32 {
    let ppmm = ((width_px as f64 * height_px as f64) / (width_mm as f64 * height_mm as f64)).sqrt(); // pixels per mm

    const MM_PER_INCH: f64 = 25.4;
    const BASE_DPI: f64 = 96.0;
    const QUANTIZE_STEP: f64 = 12.0; // e.g. 1.25 = 15/12, 1.5 = 18/12, 1.75 = 21/12, 2.0 = 24/12
    const MIN_SCALE: f64 = 1.0;
    const MAX_SCALE: f64 = 20.0;

    let dpi_factor =
        ((ppmm * (QUANTIZE_STEP * MM_PER_INCH / BASE_DPI)).round() / QUANTIZE_STEP).max(MIN_SCALE);

    let validated_factor = if dpi_factor <= MAX_SCALE {
        dpi_factor
    } else {
        MIN_SCALE
    };

    if valid_scale_factor(validated_factor as f32) {
        validated_factor as f32
    } else {
        log::warn!(
            "Calculated DPI factor {} is invalid, using 1.0",
            validated_factor
        );
        1.0
    }
}

#[inline]
fn valid_scale_factor(scale_factor: f32) -> bool {
    scale_factor.is_sign_positive() && scale_factor.is_normal()
}

fn keymap_key_is_down(keys: &[u8; 31], code: u8) -> bool {
    // KeymapNotify omits byte zero: the first bit describes keycode 8.
    code >= 8 && keys[usize::from(code / 8 - 1)] & (1 << (code % 8)) != 0
}

#[inline]
fn xkb_state_for_key_event(xkb: &xkbc::State, event_state: xproto::KeyButMask) -> xkbc::State {
    let keymap = xkb.get_keymap();
    let mut key_event_state = xkbc::State::new(&keymap);

    let latched_modifiers = xkb.serialize_mods(xkbc::STATE_MODS_LATCHED);
    let locked_modifiers = xkb.serialize_mods(xkbc::STATE_MODS_LOCKED);
    let active_modifier_mask: xkbc::ModMask = u16::from(
        event_state
            & (xproto::KeyButMask::SHIFT
                | xproto::KeyButMask::LOCK
                | xproto::KeyButMask::CONTROL
                | xproto::KeyButMask::MOD1
                | xproto::KeyButMask::MOD2
                | xproto::KeyButMask::MOD3
                | xproto::KeyButMask::MOD4
                | xproto::KeyButMask::MOD5),
    )
    .into();
    let depressed_modifiers = active_modifier_mask & !(latched_modifiers | locked_modifiers);

    key_event_state.update_mask(
        depressed_modifiers,
        latched_modifiers,
        locked_modifiers,
        xkb.serialize_layout(xkbc::STATE_LAYOUT_DEPRESSED),
        xkb.serialize_layout(xkbc::STATE_LAYOUT_LATCHED),
        xkb.serialize_layout(xkbc::STATE_LAYOUT_LOCKED),
    );

    key_event_state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keymap_notify_reports_held_physical_keys() {
        let mut keys = [0; 31];
        keys[0] = 1;
        keys[3] = 1 << 4; // Return on a US XKB layout.
        keys[30] = 1 << 7;
        let mut tracked = std::collections::HashSet::from([7, 8, 36, 135, 255]);
        tracked.retain(|&code| keymap_key_is_down(&keys, code));
        assert_eq!(tracked, std::collections::HashSet::from([8, 36, 255]));
    }

    const TEST_POSITION: Point<Pixels> = point(px(10.0), px(20.0));

    fn fp(integral: i32) -> xinput::Fp3232 {
        xinput::Fp3232 { integral, frac: 0 }
    }

    fn scroll_device() -> xinput::XIDeviceInfo {
        let mut classes = Vec::new();
        for (number, scroll_type) in [(2, xinput::ScrollType::VERTICAL), (3, xinput::ScrollType::HORIZONTAL)] {
            classes.push(xinput::DeviceClass {
                len: 6,
                sourceid: 10,
                data: xinput::DeviceClassData::Scroll(xinput::DeviceClassDataScroll {
                    number,
                    scroll_type,
                    flags: xinput::ScrollFlags::default(),
                    increment: fp(6),
                }),
            });
        }
        xinput::XIDeviceInfo {
            deviceid: 10,
            type_: xinput::DeviceType::SLAVE_POINTER,
            attachment: 2,
            enabled: true,
            // The name and the fractional deltas are the same in every test case.
            name: b"Generic pointer".to_vec(),
            classes,
        }
    }

    fn gesture_class(num_touches: u8) -> xinput::DeviceClassData {
        xinput::DeviceClassData::Gesture(xinput::DeviceClassDataGesture { num_touches })
    }

    fn touch_class(mode: xinput::TouchMode, num_touches: u8) -> xinput::DeviceClassData {
        xinput::DeviceClassData::Touch(xinput::DeviceClassDataTouch { mode, num_touches })
    }

    fn motion(vertical: i32, horizontal: i32) -> xinput::MotionEvent {
        xinput::MotionEvent {
            sourceid: 10,
            event: 100,
            valuator_mask: vec![(1 << 2) | (1 << 3)],
            axisvalues: vec![fp(vertical), fp(horizontal)],
            ..Default::default()
        }
    }

    fn assert_lines(event: &gpui::ScrollEvent, x: f32, y: f32) {
        assert!(matches!(event.delta, ScrollDelta::Lines(delta) if delta == point(x, y)));
        assert_eq!(event.source, gpui::ScrollSource::Pointer);
    }

    #[test]
    fn first_smooth_finger_delta_starts_a_burst() {
        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(2) });
        let mut pointer = pointer_device_state(&info, None).unwrap();
        let event = |pointer: &mut PointerDeviceState, sample: &xinput::MotionEvent| {
            smooth_scroll_event(pointer, sample, TEST_POSITION, Modifiers::default())
        };
        assert!(event(&mut pointer, &motion(1, 2)).is_none());
        let (delta, finger) = event(&mut pointer, &motion(2, 1)).unwrap();
        assert!(finger);
        assert_lines(&delta, 0.5, -0.5);
        let mut burst = FingerScroll::default();
        let target = ScrollTarget { device: 10, window: 100 };
        let now = Instant::now();
        assert_eq!(burst.sample(target, TEST_POSITION, 100, now), (false, TouchPhase::Started));

        let (delta, finger) = event(&mut pointer, &motion(2, 1)).unwrap();
        assert!(!finger);
        assert_lines(&delta, 0.0, 0.0);
        let (delta, finger) = event(&mut pointer, &motion(1, 2)).unwrap();
        assert!(finger);
        assert_lines(&delta, -0.5, 0.5);
        assert_eq!(burst.sample(target, TEST_POSITION, 110, now), (false, TouchPhase::Moved));
    }

    #[test]
    fn emulated_motion_keeps_its_delta_and_baseline_without_finger_provenance() {
        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(2) });
        let mut pointer = pointer_device_state(&info, None).unwrap();
        let mut detent = motion(7, 2);
        detent.flags = xinput::PointerEventFlags::POINTER_EMULATED;
        let scroll = |pointer: &mut PointerDeviceState, sample: &xinput::MotionEvent| {
            smooth_scroll_event(pointer, sample, TEST_POSITION, Modifiers::default())
        };

        assert!(scroll(&mut pointer, &motion(1, 2)).is_none());
        let (event, finger) = scroll(&mut pointer, &detent).unwrap();
        assert_lines(&event, 0.0, -SCROLL_LINES);
        assert_eq!(event.touch_phase, TouchPhase::Moved);
        assert!(!finger);
        let (event, finger) = scroll(&mut pointer, &motion(6, 3)).unwrap();
        assert_lines(&event, -0.5, 0.5);
        assert!(finger);
    }

    #[test]
    fn first_emulated_sample_on_another_axis_also_interrupts_the_burst() {
        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(2) });
        let mut pointer = pointer_device_state(&info, None).unwrap();
        let sample = |axis, value, flags| xinput::MotionEvent {
            flags, valuator_mask: vec![1u32 << axis], axisvalues: vec![fp(value)], ..motion(0, 0)
        };
        let smooth = |pointer: &mut PointerDeviceState, event: &xinput::MotionEvent| {
            smooth_scroll_event(pointer, event, TEST_POSITION, Modifiers::default())
        };
        let target = ScrollTarget { device: 10, window: 100 };
        let now = Instant::now();
        let mut burst = FingerScroll::default();
        let flags = xinput::PointerEventFlags::default();
        assert!(smooth(&mut pointer, &sample(2, 1, flags)).is_none());
        let vertical = sample(2, 2, flags);
        assert!(smooth(&mut pointer, &vertical).unwrap().1);
        burst.sample(target, TEST_POSITION, 0, now);
        let old = burst.active().unwrap();
        assert!(!cancel_on_emulated_scroll(&mut burst, &pointer, &vertical));

        let emulated = xinput::PointerEventFlags::POINTER_EMULATED;
        assert!(!cancel_on_emulated_scroll(&mut burst, &pointer, &sample(0, 1, emulated)));
        let wheel = sample(3, 10, emulated);
        assert!(cancel_on_emulated_scroll(&mut burst, &pointer, &wheel));
        assert!(smooth(&mut pointer, &wheel).is_none());
        assert!(smooth(&mut pointer, &sample(2, 3, flags)).unwrap().1);
        assert_eq!(burst.sample(target, TEST_POSITION, 10, now).1, TouchPhase::Started);
        assert!(burst.expire(old.id, old.deadline).is_none());
    }

    #[test]
    fn losing_pointer_delivery_reseeds_only_the_departing_masters_axes() {
        let mut pointers = BTreeMap::new();
        for (device, master) in [(10, 2), (11, 2), (12, 8)] {
            let mut info = scroll_device();
            info.deviceid = device;
            info.attachment = master;
            let mut pointer = pointer_device_state(&info, None).unwrap();
            assert!(get_scroll_delta_and_update_state(&mut pointer, &motion(1, 2)).is_none());
            pointers.insert(device, pointer);
        }
        reset_master_scroll_positions(&mut pointers, 2);
        for (device, pointer) in &mut pointers {
            let delta = get_scroll_delta_and_update_state(pointer, &motion(51, 72));
            assert_eq!(delta.is_some(), *device == 12);
        }
    }

    #[test]
    fn only_scroll_devices_with_positive_xi_capability_qualify() {
        for (classes, expected) in [
            (vec![], false),
            (vec![(10, gesture_class(1))], false),
            (vec![(10, gesture_class(2))], true),
            (vec![(11, gesture_class(2))], false),
            (vec![(10, touch_class(xinput::TouchMode::DEPENDENT, 1))], false),
            (vec![(10, touch_class(xinput::TouchMode::DEPENDENT, 2))], true),
            (vec![(10, touch_class(xinput::TouchMode::DIRECT, 10))], false),
            (vec![(10, touch_class(xinput::TouchMode::from(0u8), 10))], false),
        ] {
            let mut info = scroll_device();
            for (sourceid, data) in classes {
                info.classes.push(xinput::DeviceClass { len: 2, sourceid, data });
            }
            let mut pointer = pointer_device_state(&info, None).unwrap();
            let scroll = |pointer: &mut PointerDeviceState, sample: &xinput::MotionEvent| {
                smooth_scroll_event(pointer, sample, TEST_POSITION, Modifiers::default())
            };
            assert!(scroll(&mut pointer, &motion(1, 2)).is_none());
            let (event, tagged) = scroll(&mut pointer, &motion(2, 1)).unwrap();
            assert_eq!(tagged, expected);
            assert_lines(&event, 0.5, -0.5);
        }

        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(4) });
        info.type_ = xinput::DeviceType::MASTER_POINTER;
        assert!(!pointer_device_state(&info, None).unwrap().finger_scroll);
        info.type_ = xinput::DeviceType::SLAVE_POINTER;
        info.enabled = false;
        assert!(!pointer_device_state(&info, None).unwrap().finger_scroll);
        info.enabled = true;
        info.classes.retain(|class| class.data.as_scroll().is_none());
        assert!(pointer_device_state(&info, None).is_none());
    }

    #[test]
    fn changed_device_reseeds_valuators_and_rechecks_capability() {
        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(2) });
        let mut pointer = pointer_device_state(&info, None).unwrap();
        assert!(pointer.finger_scroll);
        assert!(get_scroll_delta_and_update_state(&mut pointer, &motion(1, 2)).is_none());
        reset_pointer_device_scroll_positions(&mut pointer);
        info.classes.pop();
        let mut pointer = pointer_device_state(&info, Some(&pointer)).unwrap();
        assert!(!pointer.finger_scroll);
        assert!(get_scroll_delta_and_update_state(&mut pointer, &motion(5, 7)).is_none());
    }

    #[test]
    fn xi_buttons_keep_their_discrete_deltas_and_ignore_emulated_duplicates() {
        for (button, x, y) in
            [(4, 0.0, SCROLL_LINES), (5, 0.0, -SCROLL_LINES), (6, SCROLL_LINES, 0.0), (7, -SCROLL_LINES, 0.0)]
        {
            let Some(ButtonOrScroll::Scroll(direction)) = button_or_scroll_from_event_detail(button) else {
                panic!("not a scroll button: {button}");
            };
            let mut event = xinput::ButtonPressEvent { detail: button, ..Default::default() };
            let scroll = button_scroll(&direction, &event, TEST_POSITION, Modifiers::default()).unwrap();
            assert_eq!(scroll.touch_phase, TouchPhase::Moved);
            assert_lines(&scroll, x, y);
            event.flags = xinput::PointerEventFlags::POINTER_EMULATED;
            assert!(button_scroll(&direction, &event, TEST_POSITION, Modifiers::default()).is_none());
        }
    }

    #[test]
    fn shift_remapping_and_idle_end_keep_line_units() {
        let mut info = scroll_device();
        info.classes.push(xinput::DeviceClass { len: 2, sourceid: 10, data: gesture_class(2) });
        let mut pointer = pointer_device_state(&info, None).unwrap();
        let mods = Modifiers { shift: true, alt: true, ..Default::default() };
        assert!(smooth_scroll_event(&mut pointer, &motion(1, 2), TEST_POSITION, mods).is_none());
        let (event, finger) = smooth_scroll_event(&mut pointer, &motion(2, 1), TEST_POSITION, mods).unwrap();
        assert!(finger);
        assert_lines(&event, -0.5, 0.0);
        let (event, finger) = smooth_scroll_event(&mut pointer, &motion(2, 3), TEST_POSITION, mods).unwrap();
        assert!(!finger);
        assert_lines(&event, 0.0, 0.0);
        let end = finger_scroll_end(TEST_POSITION, mods);
        assert_eq!(end.touch_phase, TouchPhase::Ended);
        assert_eq!(end.modifiers, mods);
        assert_eq!(end.position, TEST_POSITION);
        assert_lines(&end, 0.0, 0.0);
    }

    fn test_keymap(layouts: &str) -> xkbc::Keymap {
        test_keymap_with_variant(layouts, "")
    }

    fn test_keymap_with_variant(layouts: &str, variant: &str) -> xkbc::Keymap {
        // These fixtures compile layout names from local files, unlike server keymaps.
        let context = xkbc::Context::new(xkbc::CONTEXT_NO_FLAGS);
        assert!(!context.get_raw_ptr().is_null());
        xkbc::Keymap::new_from_names(
            &context,
            "",
            "pc105",
            layouts,
            variant,
            None,
            xkbc::COMPILE_NO_FLAGS,
        )
        .expect("test keymap should compile")
    }

    // Returns a state where the second layout is active via a temporary
    // mechanism (holding a key down or one-shot), not a permanent toggle.
    fn state_with_non_locked_layout(keymap: &xkbc::Keymap) -> xkbc::State {
        let mut depressed_layout_state = xkbc::State::new(keymap);
        depressed_layout_state.update_mask(0, 0, 0, 1, 0, 0);
        if depressed_layout_state.serialize_layout(STATE_LAYOUT_EFFECTIVE) == 1 {
            return depressed_layout_state;
        }

        let mut latched_layout_state = xkbc::State::new(keymap);
        latched_layout_state.update_mask(0, 0, 0, 0, 1, 0);
        if latched_layout_state.serialize_layout(STATE_LAYOUT_EFFECTIVE) == 1 {
            return latched_layout_state;
        }

        panic!("test keymap should support a non-locked secondary layout");
    }

    #[test]
    fn key_event_state_uses_event_modifiers_without_mutating_server_state() {
        let keymap = test_keymap("us");
        let server_state = xkbc::State::new(&keymap);
        // The "9" key on a US keyboard.
        let keycode = keymap
            .key_by_name("AE09")
            .expect("test key should exist in the keymap");

        // Simulate pressing Shift+9 (which should produce "(").
        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::SHIFT);
        let (keystroke, _) = keystroke_from_xkb(
            &key_event_state,
            modifiers_from_state(xproto::KeyButMask::SHIFT),
            keycode,
        );

        // Assert Shift+9 produces "(" on US layout.
        assert_eq!(keystroke.key, "(");
        assert_eq!(keystroke.key_char.as_deref(), Some("("));
        // Assert the long-lived server state was not mutated by the key event.
        assert_eq!(server_state.key_get_utf8(keycode), "9");
    }

    #[test]
    fn key_event_state_ignores_pointer_button_bits() {
        let keymap = test_keymap("us");
        let server_state = xkbc::State::new(&keymap);
        // The "9" key on a US keyboard.
        let keycode = keymap
            .key_by_name("AE09")
            .expect("test key should exist in the keymap");

        // Simulate Shift held down.
        let shifted_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::SHIFT);
        // Simulate Shift held down while also clicking the left mouse button.
        let shifted_with_button_state = xkb_state_for_key_event(
            &server_state,
            xproto::KeyButMask::SHIFT | xproto::KeyButMask::BUTTON1,
        );

        // Assert the mouse button has no effect on modifier state.
        assert_eq!(
            shifted_with_button_state.serialize_mods(xkbc::STATE_MODS_EFFECTIVE),
            shifted_state.serialize_mods(xkbc::STATE_MODS_EFFECTIVE)
        );
        // Assert both cases produce the same character.
        assert_eq!(
            shifted_with_button_state.key_get_utf8(keycode),
            shifted_state.key_get_utf8(keycode)
        );
    }

    #[test]
    fn key_event_state_preserves_non_locked_layout_components() {
        // US + Russian dual-layout keyboard.
        let keymap = test_keymap("us,ru");
        // Simulate the Russian layout being active via a temporary layout
        // switch (holding a key), not a permanent toggle.
        let server_state = state_with_non_locked_layout(&keymap);
        // The "Q" key position, which produces a Cyrillic character in Russian layout.
        let keycode = keymap
            .key_by_name("AD01")
            .expect("test key should exist in the keymap");

        let expected_text = server_state.key_get_utf8(keycode);
        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::default());

        // Assert the temporary layout switch is preserved.
        assert_eq!(
            key_event_state.serialize_layout(STATE_LAYOUT_EFFECTIVE),
            server_state.serialize_layout(STATE_LAYOUT_EFFECTIVE)
        );
        // Assert the key produces the same character as expected from the
        // Russian layout.
        assert_eq!(key_event_state.key_get_utf8(keycode), expected_text);
    }

    // https://github.com/zed-industries/zed/issues/14282
    #[test]
    fn capslock_toggle_produces_uppercase() {
        let keymap = test_keymap("us");
        let mut server_state = xkbc::State::new(&keymap);
        // The "A" key position on a US keyboard.
        let keycode = keymap
            .key_by_name("AC01")
            .expect("'a' key should exist in the keymap");

        // Simulate the user having toggled CapsLock on (it's now permanently
        // active until pressed again).
        let lock_mod = u16::from(xproto::KeyButMask::LOCK) as xkbc::ModMask;
        server_state.update_mask(0, 0, lock_mod, 0, 0, 0);

        // Simulate pressing the "a" key while CapsLock is on.
        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::LOCK);

        // Assert CapsLock is treated as a toggle (locked), not as a held key
        // (depressed). This distinction matters because XKB only applies
        // capitalization when CapsLock is in the "locked" state.
        assert_eq!(
            key_event_state.serialize_mods(xkbc::STATE_MODS_LOCKED) & lock_mod,
            lock_mod,
        );
        // Assert typing "a" with CapsLock on produces "A".
        assert_eq!(key_event_state.key_get_utf8(keycode), "A");
    }

    // https://github.com/zed-industries/zed/issues/14282
    #[test]
    fn neo2_level3_via_capslock_produces_ellipsis() {
        // Neo 2 is a German keyboard layout that repurposes CapsLock as a
        // "level 3" modifier key for accessing additional characters.
        let keymap = test_keymap_with_variant("de", "neo");
        let server_state = xkbc::State::new(&keymap);
        // The key in the "Q" position, which produces "x" on Neo 2 base layer.
        let keycode = keymap
            .key_by_name("AD01")
            .expect("test key should exist in the keymap");

        // Simulate holding CapsLock, which in Neo 2 activates the "level 3"
        // layer (mapped to the Mod5 modifier internally).
        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::MOD5);

        // Assert holding CapsLock + pressing the "x" key produces "..."
        // (ellipsis), which is the level 3 character on that key in Neo 2.
        assert_eq!(key_event_state.key_get_utf8(keycode), "\u{2026}");
    }

    // https://github.com/zed-industries/zed/issues/14282
    #[test]
    fn neo2_latched_mod5_preserved() {
        // Neo 2 also supports "latching" the level 3 modifier (via Caps+Tab),
        // which activates it for only the next keypress and then deactivates.
        let keymap = test_keymap_with_variant("de", "neo");
        let mut server_state = xkbc::State::new(&keymap);
        let keycode = keymap
            .key_by_name("AD01")
            .expect("test key should exist in the keymap");

        // Simulate the level 3 modifier being latched (one-shot active).
        let mod5 = u16::from(xproto::KeyButMask::MOD5) as xkbc::ModMask;
        server_state.update_mask(0, mod5, 0, 0, 0, 0);

        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::MOD5);

        // Assert the modifier stays classified as "latched" (one-shot) rather
        // than being reclassified as "depressed" (held down). This matters
        // because latched modifiers auto-deactivate after one keypress.
        assert_eq!(
            key_event_state.serialize_mods(xkbc::STATE_MODS_LATCHED) & mod5,
            mod5,
        );
        // Assert the latched level 3 still produces the ellipsis character.
        assert_eq!(key_event_state.key_get_utf8(keycode), "\u{2026}");
    }

    #[test]
    fn german_level_three_text_survives_control() {
        let keymap = test_keymap("de");
        let server_state = xkbc::State::new(&keymap);
        for (name, text, shift) in [
            ("AD01", "@", xproto::KeyButMask::default()),
            ("AE07", "{", xproto::KeyButMask::default()),
            ("AD08", "ı", xproto::KeyButMask::SHIFT),
        ] {
            let keycode = keymap.key_by_name(name).unwrap();
            for held in [xproto::KeyButMask::default(), xproto::KeyButMask::CONTROL] {
                let mask = held | shift | xproto::KeyButMask::MOD5;
                let state = xkb_state_for_key_event(&server_state, mask);
                assert!(altgr_from_xkb(&state));
                let (keystroke, altgr_text) =
                    keystroke_from_xkb(&state, modifiers_from_state(mask), keycode);
                assert!(altgr_text);
                assert!(!keystroke.modifiers.alt);
                assert_eq!(keystroke.key_char.as_deref(), Some(text));
            }
            for mask in [xproto::KeyButMask::MOD1, xproto::KeyButMask::CONTROL] {
                let state = xkb_state_for_key_event(&server_state, mask);
                assert!(!altgr_from_xkb(&state));
            }
        }
        let mask = xproto::KeyButMask::CONTROL | xproto::KeyButMask::MOD5;
        let state = xkb_state_for_key_event(&server_state, mask);
        let space = keymap.key_by_name("SPCE").unwrap();
        let (keystroke, altgr_text) = keystroke_from_xkb(&state, modifiers_from_state(mask), space);
        assert!(!altgr_text);
        assert_eq!(keystroke.key_char, None);
    }

    #[test]
    fn uk_altgr_selects_pipe_even_though_shift_also_types_it() {
        let keymap = test_keymap("gb");
        let server_state = xkbc::State::new(&keymap);
        let keycode = keymap.key_by_name("LSGT").unwrap();
        let mask = xproto::KeyButMask::MOD5 | xproto::KeyButMask::CONTROL;
        let state = xkb_state_for_key_event(&server_state, mask);
        let (keystroke, altgr_text) = keystroke_from_xkb(&state, modifiers_from_state(mask), keycode);
        assert!(altgr_text);
        assert_eq!(keystroke.key_char.as_deref(), Some("|"));
    }

    #[test]
    fn us_international_altgr_leaves_basic_text_unchanged() {
        let keymap = test_keymap_with_variant("us", "intl");
        let server_state = xkbc::State::new(&keymap);
        let mask = xproto::KeyButMask::CONTROL | xproto::KeyButMask::MOD5;
        for (name, mask, text) in [
            ("AB05", mask, None),
            ("KP1", mask | xproto::KeyButMask::MOD2, Some("1")),
        ] {
            let state = xkb_state_for_key_event(&server_state, mask);
            assert!(altgr_from_xkb(&state));
            let keycode = keymap.key_by_name(name).unwrap();
            let (keystroke, altgr_text) =
                keystroke_from_xkb(&state, modifiers_from_state(mask), keycode);
            assert!(!altgr_text);
            assert_eq!(keystroke.key_char.as_deref(), text);
        }
    }

    // https://github.com/zed-industries/zed/pull/31193
    #[test]
    fn german_layout_correct_key_resolution() {
        // Standard German keyboard layout.
        let keymap = test_keymap("de");
        let server_state = xkbc::State::new(&keymap);
        // The "7" key on the number row.
        let keycode = keymap
            .key_by_name("AE07")
            .expect("'7' key should exist in the keymap");

        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::default());

        // Assert pressing the "7" key on a German layout produces "7".
        assert_eq!(key_event_state.key_get_utf8(keycode), "7");
    }

    // https://github.com/zed-industries/zed/issues/26468
    // https://github.com/zed-industries/zed/issues/16667
    #[test]
    fn space_works_with_cyrillic_layout_active() {
        // US + Russian dual-layout keyboard.
        let keymap = test_keymap("us,ru");
        let mut server_state = xkbc::State::new(&keymap);
        let space = keymap
            .key_by_name("SPCE")
            .expect("space key should exist in the keymap");

        // Simulate the user having switched to the Russian layout
        // (e.g. via a keyboard shortcut like Super+Space).
        server_state.update_mask(0, 0, 0, 0, 0, 1);

        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::default());

        // Assert the Russian layout is still active after constructing the
        // key event state (not accidentally reset to US).
        assert_eq!(key_event_state.serialize_layout(STATE_LAYOUT_EFFECTIVE), 1);
        // Assert pressing space while on the Russian layout still types a space.
        assert_eq!(key_event_state.key_get_utf8(space), " ");
    }

    // https://github.com/zed-industries/zed/issues/40678
    #[test]
    fn macro_shift_bracket_produces_brace() {
        let keymap = test_keymap("us");
        let server_state = xkbc::State::new(&keymap);
        // The "]" key on a US keyboard.
        let bracket = keymap
            .key_by_name("AD12")
            .expect("']' key should exist in the keymap");

        // Simulate a keyboard macro (e.g. from a ZMK/QMK firmware keyboard)
        // that sends Shift + "]" very rapidly. The modifier state notification
        // for Shift hasn't reached us yet, so the server state has no
        // modifiers. But the key event itself carries the correct Shift state.
        assert_eq!(server_state.serialize_mods(xkbc::STATE_MODS_EFFECTIVE), 0);
        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::SHIFT);

        // Assert Shift+"]" produces "}" even when the Shift notification
        // arrived late.
        assert_eq!(key_event_state.key_get_utf8(bracket), "}");
    }

    // https://github.com/zed-industries/zed/issues/49329
    #[test]
    fn sequential_key_events_do_not_corrupt_state() {
        let keymap = test_keymap("us");
        let server_state = xkbc::State::new(&keymap);

        // Simulate typing "a s d" with spaces in between, all without any
        // modifier keys held.
        let keys: &[(&str, &str)] = &[
            ("AC01", "a"),
            ("SPCE", " "),
            ("AC02", "s"),
            ("SPCE", " "),
            ("AC03", "d"),
        ];

        for &(key_name, expected_utf8) in keys {
            let keycode = keymap
                .key_by_name(key_name)
                .expect("test key should exist in the keymap");

            let key_event_state =
                xkb_state_for_key_event(&server_state, xproto::KeyButMask::default());

            // Assert each key in the sequence produces the expected character
            // (no dropped or garbled input from state corruption).
            assert_eq!(
                key_event_state.key_get_utf8(keycode),
                expected_utf8,
                "key {key_name} should produce {expected_utf8:?}",
            );
        }

        // Assert the server state is completely untouched after processing
        // all key events.
        assert_eq!(server_state.serialize_mods(xkbc::STATE_MODS_EFFECTIVE), 0);
        assert_eq!(server_state.serialize_layout(STATE_LAYOUT_EFFECTIVE), 0);
    }

    // https://github.com/zed-industries/zed/issues/26468
    #[test]
    fn space_works_with_czech_layout_active() {
        // US + Czech dual-layout keyboard.
        let keymap = test_keymap("us,cz");
        let mut server_state = xkbc::State::new(&keymap);
        let space = keymap
            .key_by_name("SPCE")
            .expect("space key should exist in the keymap");

        // Simulate the user having switched to the Czech layout.
        server_state.update_mask(0, 0, 0, 0, 0, 1);

        let key_event_state = xkb_state_for_key_event(&server_state, xproto::KeyButMask::default());

        // Assert pressing space while on the Czech layout still types a space.
        assert_eq!(key_event_state.key_get_utf8(space), " ");
    }
}

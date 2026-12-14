//! GPUI maps X11 windows before calling the view constructor. Minimizing there
//! would first show (and possibly focus) the workspace. Set the initial state
//! between native creation and map, only for the idle handoff's windows.

use futures::channel::oneshot;
use gpui_kit::*;
use raw_window_handle::RawWindowHandle;
use std::{
    cell::Cell,
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use x11rb::{
    connection::Connection,
    properties::{WmHints, WmHintsState},
    protocol::xproto::{AtomEnum, ConnectionExt},
};

pub(crate) fn qualified(cx: &App) -> bool {
    match cx.compositor_name() {
        "X11" => openbox().unwrap_or(false),
        "Wayland" => std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|name| name.split(':').any(|part| part == "GNOME")),
        _ => false,
    }
}

fn openbox() -> anyhow::Result<bool> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let atom = |name: &[u8]| Ok::<_, anyhow::Error>(conn.intern_atom(true, name)?.reply()?.atom);
    let check = atom(b"_NET_SUPPORTING_WM_CHECK")?;
    let owner = |window| -> anyhow::Result<_> {
        let reply = conn.get_property(false, window, check, AtomEnum::WINDOW, 0, 1)?.reply()?;
        reply.value32().and_then(|mut ids| ids.next()).ok_or_else(|| anyhow::anyhow!("missing window manager"))
    };
    let wm = owner(root)?;
    let name = conn.get_property(false, wm, atom(b"_NET_WM_NAME")?, atom(b"UTF8_STRING")?, 0, 32)?.reply()?;
    Ok(owner(wm)? == wm && name.value == b"Openbox")
}

pub(super) fn iconic(window: &Window) -> bool {
    fn state(window: &Window) -> Option<u32> {
        use raw_window_handle::HasWindowHandle;
        let RawWindowHandle::Xcb(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw() else { return None };
        let (conn, _) = x11rb::connect(None).ok()?;
        let atom = conn.intern_atom(true, b"WM_STATE").ok()?.reply().ok()?.atom;
        let reply = conn.get_property(false, handle.window.get(), atom, atom, 0, 1).ok()?.reply().ok()?;
        reply.value32()?.next()
    }
    state(window) == Some(3)
}

pub(crate) struct RestorePlatform(pub Rc<dyn Platform>, pub Cell<usize>);

// Forward Linux services to the same platform that owns the event loop and
// activation registry. Only the pre-map hook differs for the initial roster.
macro_rules! forward {
    ($($name:ident($($arg:ident: $ty:ty),*) $(-> $result:ty)?;)*) => {
        $(fn $name(&self, $($arg: $ty),*) $(-> $result)? { self.0.$name($($arg),*) })*
    };
}

impl Platform for RestorePlatform {
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        mut options: WindowParams,
    ) -> anyhow::Result<Box<dyn PlatformWindow>> {
        let Some(left) = self.1.get().checked_sub(1) else { return self.0.open_window(handle, options) };
        self.1.set(left);
        options.focus = false;
        let window = self.0.open_window(handle, options)?;
        match window.window_handle().map_err(|_| anyhow::anyhow!("missing native window"))?.as_raw() {
            RawWindowHandle::Xcb(handle) => {
                let (conn, _) = x11rb::connect(None)?;
                let id = handle.window.get();
                let mut hints = WmHints::get(&conn, id)?.reply()?.unwrap_or_default();
                hints.initial_state = Some(WmHintsState::Iconic);
                hints.set(&conn, id)?.check()?;
            }
            RawWindowHandle::Wayland(_) => window.minimize(),
            _ => anyhow::bail!("unsupported desktop"),
        }
        Ok(window)
    }

    forward! {
        platform_info() -> PlatformInfo;
        background_executor() -> BackgroundExecutor;
        foreground_executor() -> ForegroundExecutor;
        text_system() -> Arc<dyn PlatformTextSystem>;
        run(callback: Box<dyn FnOnce()>);
        quit();
        set_initial_windowing(request: WindowingRequest);
        request_windowing(request: WindowingRequest) -> Task<anyhow::Result<()>>;
        restart(path: Option<PathBuf>, args: Vec<OsString>);
        activate(ignore: bool);
        hide(); hide_other_apps(); unhide_other_apps();
        displays() -> Vec<Rc<dyn PlatformDisplay>>;
        primary_display() -> Option<Rc<dyn PlatformDisplay>>;
        on_displays_changed(callback: Box<dyn FnMut()>);
        active_window() -> Option<AnyWindowHandle>;
        window_stack() -> Option<Vec<AnyWindowHandle>>;
        window_appearance() -> WindowAppearance;
        button_layout() -> Option<WindowButtonLayout>;
        text_scale_factor() -> f32;
        on_text_scale_factor_change(callback: Box<dyn FnMut()>);
        open_url(url: &str);
        on_open_urls(callback: Box<dyn FnMut(Vec<String>)>);
        register_url_scheme(url: &str) -> Task<anyhow::Result<()>>;
        prompt_for_paths(options: PathPromptOptions) -> oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>>;
        prompt_for_new_path(directory: &Path, name: Option<&str>) -> oneshot::Receiver<anyhow::Result<Option<PathBuf>>>;
        can_select_mixed_files_and_dirs() -> bool;
        reveal_path(path: &Path);
        open_with_system(path: &Path);
        on_quit(callback: Box<dyn FnMut() -> bool>);
        on_reopen(callback: Box<dyn FnMut()>);
        on_system_sleep(callback: Box<dyn FnMut()>);
        on_system_wake(callback: Box<dyn FnMut()>);
        set_menus(menus: Vec<Menu>, keymap: &Keymap);
        get_menus() -> Option<Vec<OwnedMenu>>;
        set_dock_menu(menu: Vec<MenuItem>, keymap: &Keymap);
        on_app_menu_action(callback: Box<dyn FnMut(&dyn Action)>);
        on_will_open_app_menu(callback: Box<dyn FnMut()>);
        on_validate_app_menu_command(callback: Box<dyn FnMut(&dyn Action) -> bool>);
        thermal_state() -> ThermalState;
        on_thermal_state_change(callback: Box<dyn FnMut()>);
        prevent_idle_sleep(reason: &str) -> Task<anyhow::Result<ActivityGuard>>;
        power_mode() -> PowerMode;
        on_power_mode_change(callback: Box<dyn FnMut()>);
        set_app_identity(id: &str, name: &str);
        show_system_notification(notification: SystemNotification);
        dismiss_system_notification(tag: &str) -> Task<()>;
        on_system_notification_response(callback: Box<dyn FnMut(SystemNotificationResponse)>);
        compositor_name() -> &'static str;
        graphical_environment() -> Option<GraphicalEnvironment>;
        app_path() -> anyhow::Result<PathBuf>;
        path_for_auxiliary_executable(name: &str) -> anyhow::Result<PathBuf>;
        set_cursor_style(style: CursorStyle);
        hide_cursor_until_mouse_moves();
        is_cursor_visible() -> bool;
        should_auto_hide_scrollbars() -> bool;
        read_from_clipboard() -> Option<ClipboardItem>;
        write_to_clipboard(item: ClipboardItem);
        read_from_primary() -> Option<ClipboardItem>;
        write_to_primary(item: ClipboardItem);
        write_credentials(url: &str, username: &str, password: &[u8]) -> Task<anyhow::Result<()>>;
        read_credentials(url: &str) -> Task<anyhow::Result<Option<(String, Vec<u8>)>>>;
        delete_credentials(url: &str) -> Task<anyhow::Result<()>>;
        keyboard_layout() -> Box<dyn PlatformKeyboardLayout>;
        keyboard_mapper() -> Rc<dyn PlatformKeyboardMapper>;
        on_keyboard_layout_change(callback: Box<dyn FnMut()>);
    }
}

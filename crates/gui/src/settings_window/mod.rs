//! Standalone Rex Settings window matching Rex Beta (b01–b07).

mod advanced_font_page;
mod default_folder;
mod detail_focus;
mod developer_page;
pub(crate) mod drawings;
pub(crate) mod font_picker;
#[cfg(test)]
mod frame_tests;
mod general_page;
mod geometry;
mod host_add;
mod host_dialogs;
mod host_discovery;
mod host_form;
mod host_forwards;
mod host_menu;
mod host_status;
mod host_trust;
pub(crate) mod integrations_page;
pub(crate) mod interface_page;
pub mod kit;
#[cfg(test)]
mod legible_tests;
mod listeners;
pub mod model;
mod notifications_page;
mod option_menu;
mod page_list;
mod pages_more;
mod pairing_sheet;
mod panes_page;
mod remote_control;
mod remote_hosts_page;
#[cfg(test)]
mod scrollbar_tests;
use crate::scrollbars;
mod search;
mod search_marks;
#[cfg(test)]
mod secondary_focus_tests;
mod server_binary;
mod server_page;
mod shell;
mod shortcut_inspection;
mod shortcuts_page;
#[cfg(test)]
mod shortcuts_tests;
mod ssh_agent;
mod tabs_page;
mod terminal_page;
mod theme_actions;
mod theme_editor;
mod theme_portal;
pub(crate) mod themes_page;

use std::{cell::RefCell, rc::Rc, time::Instant};

use gpui_kit::{
    component::input::{InputEvent, InputState, TextareaState},
    prelude::*,
    *,
};

pub use self::font_picker::{FontPickerTab, FontPickerTarget};
pub(crate) use self::host_add::{broadcast as publish_host_settings, home_list_read as publish_home_list_read};
pub(crate) use self::host_discovery::{peer_markers, tailnet_message};
pub use self::host_form::{HostEditContext, HostTest};
use self::host_forwards::parse_host_forward_port;
pub use self::host_menu::HostMenu;
use self::host_trust::{KeyReview, ssh_target};
pub use self::model::Section;
use self::model::{Modal, NavHistory, Page, ServerSnapshot};
use self::page_list::PageList;
use self::search_marks::{ScrollId, SearchLanding};
use self::ssh_agent::SshAgentCheck;
use crate::{
    desktop_a11y::SystemContrast,
    keybind::Keymap,
    settings::Settings,
    stage::{FONT_FAMILY, Metrics},
    theme::Theme,
    workspace::{Workspace, is_dark, sync_component_theme},
};

pub type SettingsChangeHook = Box<dyn Fn(Settings, &mut App)>;

pub(crate) enum PairRequest {
    CurrentServer,
    Workspace { endpoint: String, report: Box<crate::diagnostics::Report> },
}

fn can_open_pair(modal: Option<&Modal>, theme_write_pending: bool, theme_import_active: bool) -> bool {
    matches!(modal, None | Some(Modal::Pair)) && !theme_write_pending && !theme_import_active
}

struct ShortcutSource {
    id: EntityId,
    _updated: Subscription,
    _closed: Subscription,
}

pub struct SettingsWindow {
    pub data: Settings,
    download_default: Option<bool>,
    saved_base: Settings,
    window_handle: WindowHandle<Self>,
    on_change: Option<SettingsChangeHook>,
    pub server: ServerSnapshot,
    /// The versions and environment the Developer page reports.
    pub report: crate::diagnostics::Report,
    pub theme: Theme,
    pub system_dark: bool,
    high_contrast: bool,
    pub nav: NavHistory,
    page_list: PageList,
    back_focus: FocusHandle,
    forward_focus: FocusHandle,
    pub modal: Option<Modal>,
    modal_focus: FocusHandle,
    modal_prior_focus: Option<FocusHandle>,
    modal_was_open: bool,
    theme_confirmation_was_open: bool,
    open_menu: Option<option_menu::OpenMenu>,
    pub host_menu: Option<HostMenu>,
    pub toast: Option<(crate::keycaps::Message, Instant)>,
    pub focus: FocusHandle,
    pub title_press: bool,

    pub search_input: Entity<InputState>,
    pub search_query: String,
    pub search_selected: usize,
    /// The page the results page is narrowed to, or `None` for all of them.
    pub search_filter: Option<Section>,
    landing: SearchLanding,
    page_heading: FocusHandle,
    /// The arrow keys moved the results page's selection, which the content
    /// area then brings into view.
    pub search_scroll_pending: bool,
    system_motion: crate::motion::Style,
    /// Where the content area is scrolled, one handle per page and one for
    /// the results page: GPUI keeps a scroll offset per element id, and the
    /// content area has one id per thing it shows.
    detail_scrolls: Vec<(ScrollId, ScrollHandle)>,
    detail_tab_reveal: Option<Rc<detail_focus::TabReveal>>,
    search_results_anchor: ScrollAnchor,

    pub show_server_details: bool,
    pub server_state: model::ServerPageState,
    pub(super) pair_sheet: Option<pairing_sheet::PairingSheet>,
    server_uptime_task: Option<Task<()>>,
    pub client_label_input: Entity<InputState>,
    pub client_label_error: Option<String>,
    pub ts_hostname_input: Entity<InputState>,
    pub ts_enable_limit_access: bool,
    pub server_modal_error: Option<String>,
    pub themes_light: Vec<Theme>,
    pub themes_dark: Vec<Theme>,
    /// The label each theme shows, by file name, computed with the catalog so
    /// no page reads a theme file as it draws.
    pub theme_labels: std::collections::BTreeMap<String, String>,
    /// The loaded themes that are custom theme files, computed once with the
    /// catalog so the strips don't stat every theme file as they draw.
    pub custom_themes: std::collections::HashSet<String>,
    /// The catalog has loaded once, so the strips took their opening offsets.
    theme_catalog_loaded: bool,
    /// Saved choices the catalog lacks, as read from disk. `None` for one that does not load.
    unlisted_themes: std::cell::RefCell<std::collections::HashMap<String, Option<Theme>>>,
    themes_page_visible: bool,
    theme_tile_cursor: [Option<theme_actions::ThemeTile<String>>; 2],
    /// Scroll positions of the Light and Dark theme strips, kept per window so
    /// the strip can bring the selected theme back into view.
    pub light_strip: ScrollHandle,
    pub dark_strip: ScrollHandle,

    /// Monospace families fontconfig reports as installed.
    pub mono_fonts: Vec<String>,
    /// Every family the text system can draw, to tell an installed custom
    /// font from a missing one.
    pub installed_fonts: Vec<String>,
    font_preview_metrics: RefCell<Option<Rc<Metrics>>>,

    startup_command_input: Entity<TextareaState>,
    default_folder_input: Entity<TextareaState>,
    default_folder_listing: default_folder::Listing,
    pub custom_font_input: Entity<InputState>,
    pub fallback_font_input: Entity<InputState>,
    pub font_search_input: Entity<InputState>,
    pub font_search: String,
    pub font_picker_target: FontPickerTarget,
    pub font_picker_tab: FontPickerTab,
    font_picker_scroll: UniformListScrollHandle,
    /// The min and max of the chosen font's `wght` axis, when it has one.
    pub font_weight_axis: Option<(u16, u16)>,
    /// The faces the terminal font installs, in the order the Font style menu
    /// lists them, or `None` while they aren't known or for a family whose
    /// weight is a variable axis.
    pub font_faces: model::FaceList,
    theme_editor: Option<theme_editor::ThemeEditor>,
    /// The editor was asked to close with unsaved changes and waits for an answer.
    pub discard_theme_confirm: bool,
    theme_menu: Option<crate::contextmenu::ContextMenu<theme_actions::TileAction>>,
    theme_import_task: Option<Task<()>>,
    theme_catalog_task: Option<Task<()>>,
    pending_theme_write: Option<theme_actions::PendingThemeWrite>,
    pub import_path_input: Entity<InputState>,
    import_generation: u64,
    pub theme_error: Option<String>,
    pub import_error: Option<String>,

    pub host_name_input: Entity<InputState>,
    pub host_address_input: Entity<InputState>,
    /// The port the Edit sheet's Forwards section is about to forward.
    pub host_forward_input: Entity<InputState>,
    /// The row a host dragged over the list would land on.
    pub host_drop_target: Option<usize>,
    /// The disconnected-host generation whose effect is already shown.
    host_links_seen: u64,
    /// The trusted links as last read, or why they couldn't be.
    pub trusted_links: Result<Vec<crate::links::CustomUri>, String>,
    /// The trusted-links generation, whether Terminal was the page and
    /// whether the window was active, when they were last read.
    trusted_links_seen: Option<(u64, bool, bool)>,
    pub host_icon: crate::settings::HostIcon,
    pub host_error: Option<String>,
    pub host_test: HostTest,
    host_test_busy: bool,
    host_discovery: host_discovery::HostDiscovery,
    key_review: KeyReview,
    host_probe_generation: u64,
    pub ssh_agent_input: Entity<InputState>,
    /// The Custom socket choice is shown, even before a path is saved.
    pub ssh_agent_custom: bool,
    ssh_agent_check: SshAgentCheck,
    pub host_statuses: std::collections::HashMap<String, model::RemoteHostStatus>,
    pub host_probe_seq: u64,
    pub host_probe_ids: std::collections::HashMap<String, u64>,
    pub local_server: String,
    pub home_sync: crate::home_sync::HomeSyncState,
    pub home_sync_seq: u64,
    pub host_edit_guard: Option<HostEditContext>,
    local_edit_base: Option<crate::settings::RemoteHost>,
    pub host_saving: bool,
    host_add_id: u64,
    /// Reading the host the form edits from its server, because nothing
    /// cached says what it looked like; Save waits for it.
    pub host_guard_loading: bool,

    effective_shortcuts: Option<Keymap>,
    shortcut_source: Option<ShortcutSource>,
    shortcut_map_stamp: Option<(u64, u64, bool)>,
    shortcut_modes: Option<shortcut_inspection::ActiveModes>,
    shortcut_host: Option<String>,
    host_bindings: Vec<shortcut_inspection::Row>,
    pub shortcut_filter: String,
    pub shortcut_filter_input: Entity<InputState>,
    /// The shortcut whose button waits for the next key press.
    pub recording_shortcut: Option<String>,
    pub show_rex_details: bool,
    developer_cli_path: String,
    pub agents: crate::integrations::IntegrationsState,
    /// Integrations' per-agent rows and Refresh, behind Details.
    pub agents_details_open: bool,

    _subs: Vec<Subscription>,
}

fn make_input(
    placeholder: &'static str,
    initial: &str,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) -> Entity<InputState> {
    let initial = initial.to_owned();
    cx.new(|cx| {
        let state = InputState::new(window, cx).placeholder(placeholder);
        if initial.is_empty() { state } else { state.default_value(initial) }
    })
}

pub fn open_window(
    initial: Section,
    initial_settings: Settings,
    server_endpoint: Option<String>,
    local_server: String,
    report: crate::diagnostics::Report,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<SettingsWindow>> {
    open_with(
        Page::Section(initial),
        true,
        initial_settings,
        server_endpoint,
        local_server,
        crate::home_sync::HomeSyncState::default(),
        report,
        None,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn open_linked_window(
    initial: Page,
    refresh_hosts: bool,
    initial_settings: Settings,
    server_endpoint: Option<String>,
    local_server: String,
    home_sync: crate::home_sync::HomeSyncState,
    report: crate::diagnostics::Report,
    on_change: SettingsChangeHook,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<SettingsWindow>> {
    open_with(
        initial,
        refresh_hosts,
        initial_settings,
        server_endpoint,
        local_server,
        home_sync,
        report,
        Some(on_change),
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn open_with(
    initial: Page,
    refresh_hosts: bool,
    initial_settings: Settings,
    server_endpoint: Option<String>,
    local_server: String,
    home_sync: crate::home_sync::HomeSyncState,
    report: crate::diagnostics::Report,
    on_change: Option<SettingsChangeHook>,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<SettingsWindow>> {
    let shadow = if cx.compositor_name() == "X11" { 2.0 * shell::WINDOW_SHADOW } else { 0.0 };
    let minimum = size(px(680. + shadow), px(480. + shadow));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(geometry::initial(cx, minimum))),
        window_min_size: Some(minimum),
        app_id: Some(crate::DESKTOP_APP_ID.into()),
        icon: crate::icons::window_icon(cx.compositor_name()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        ..gpui_kit::component::TitleBar::window_options()
    };
    let handle = cx.open_window_sync(options, |window, cx| {
        window.set_window_title("Settings");
        cx.new(|cx| {
            geometry::observe(window, cx);
            SettingsWindow::new(
                initial,
                refresh_hosts,
                initial_settings,
                server_endpoint,
                local_server,
                home_sync,
                report,
                on_change,
                window,
                cx,
            )
        })
    })?;
    cx.activate(true);
    Ok(handle)
}

impl SettingsWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        initial: Page,
        refresh_hosts: bool,
        data: Settings,
        server_endpoint: Option<String>,
        local_server: String,
        home_sync: crate::home_sync::HomeSyncState,
        report: crate::diagnostics::Report,
        on_change: Option<SettingsChangeHook>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = ServerSnapshot::detect(server_endpoint.as_deref());
        let system_dark = is_dark(window.appearance());
        let theme = data.active_theme(system_dark);

        let search_input = make_input("Search Settings", "", window, cx);
        // The single-line input strips pasted line breaks and tabs before
        // validation, which could change the command the user meant to enter.
        let startup_command_input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder("Default login shell").submit_on_enter(true);
            state.set_value(&data.startup_command, window, cx);
            state
        });
        let default_folder_input = cx.new(|cx| {
            // Validate the pasted path as written, rather than stripping tabs or line breaks.
            TextareaState::new(window, cx).placeholder("~").submit_on_enter(true).soft_wrap(false)
        });
        let custom_font_input = make_input("Custom font family", data.font_family.as_deref().unwrap_or(""), window, cx);
        let fallback_font_input = make_input("Fallback font family (e.g. Symbols Nerd Font)", "", window, cx);
        let font_search_input = make_input("Search fonts", "", window, cx);
        let import_path_input = make_input("/path/to/theme-file", "", window, cx);
        let shortcut_filter_input = make_input("Filter Shortcuts…", "", window, cx);
        let host_name_input = make_input("Host Name", "", window, cx);
        let host_forward_input = make_input("port", "", window, cx);
        let host_address_input = make_input("ssh://host, https://host, /sock", "", window, cx);
        let client_label_input = make_input("e.g. Framework Laptop", &data.client_label, window, cx);
        let ssh_agent_input = make_input("~/.1password/agent.sock", &data.ssh_agent_socket, window, cx);
        let ssh_agent_custom = !data.ssh_agent_socket.trim().is_empty();
        let ts_hostname_input = make_input("rex", "", window, cx);

        let settings = cx.weak_entity();
        let refresh_host_windows = move |cx: &mut App| {
            let _ = settings.update(cx, |sw, cx| {
                if sw.nav.current() == Page::Section(Section::RemoteHosts) || sw.is_editing_host() {
                    cx.notify();
                }
            });
        };
        let mut previous = crate::desktop_theme::snapshot();
        let subs = vec![
            cx.observe_global::<crate::motion::SystemMotion>(|sw, cx| {
                sw.system_motion = crate::motion::Style::system(cx);
                cx.notify();
            }),
            cx.observe_global::<SystemContrast>(|sw, cx| {
                sw.high_contrast = SystemContrast::enabled(cx);
                cx.notify();
            }),
            cx.observe_global::<crate::desktop_theme::DesktopTheme>(move |sw, cx| {
                let next = crate::desktop_theme::snapshot();
                sw.desktop_theme_changed(&previous, &next, cx);
                previous = next;
            }),
            // Reads of workspace roots track their state, but not windows opening,
            // closing or replacing their root when switching hosts.
            cx.observe_new::<Workspace>({
                let refresh_host_windows = refresh_host_windows.clone();
                move |_, _, cx| refresh_host_windows(cx)
            }),
            cx.on_window_closed(move |cx, _| cx.defer(refresh_host_windows.clone())),
            cx.subscribe_in(&search_input, window, |sw, entity, ev, window, cx| match ev {
                InputEvent::Change => {
                    let query = entity.read(cx).value().to_string();
                    if sw.search_query != query {
                        sw.cancel_search_landing(cx);
                        sw.search_query = query;
                        sw.search_selected = 0;
                        sw.search_scroll_pending = false;
                        // New results read from their first row.
                        sw.detail_scroll(ScrollId::Search).set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => sw.choose_search_index(sw.search_selected, window, cx),
                _ => {}
            }),
            cx.subscribe_in(&startup_command_input, window, |sw, _, ev, window, cx| match ev {
                InputEvent::Change => {
                    sw.dismiss_search_cue(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { secondary: false, shift: false } => sw.commit_startup_command(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&default_folder_input, window, |sw, _, ev, window, cx| match ev {
                InputEvent::Change => sw.list_default_folders(window, cx),
                InputEvent::PressEnter { secondary: false, shift: false } => sw.apply_default_folder(cx),
                _ => {}
            }),
            cx.subscribe_in(&custom_font_input, window, |sw, entity, ev, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    let val = entity.read(cx).value().trim().to_owned();
                    sw.choose_terminal_font(&val, cx);
                }
            }),
            cx.subscribe_in(&font_search_input, window, |sw, entity, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    sw.font_search = entity.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&fallback_font_input, window, |sw, _, ev, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    sw.add_fallback_font(window, cx);
                }
            }),
            cx.subscribe_in(&import_path_input, window, |sw, _, ev, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    sw.commit_import_theme(window, cx);
                }
            }),
            cx.subscribe_in(&shortcut_filter_input, window, |sw, entity, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    sw.shortcut_filter = entity.read(cx).value().to_string();
                    sw.detail_scroll(ScrollId::Page(Page::Section(Section::Shortcuts))).set_offset(Point::default());
                    cx.notify();
                }
            }),
            cx.subscribe_in(&client_label_input, window, |sw, _, ev, window, cx| match ev {
                InputEvent::Change => sw.dismiss_search_cue(cx),
                InputEvent::PressEnter { .. } => sw.commit_client_label(window, cx),
                _ => {}
            }),
            cx.subscribe(&ssh_agent_input, |sw, _, ev, cx| {
                if matches!(ev, InputEvent::Change) {
                    sw.dismiss_search_cue(cx);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&ts_hostname_input, window, |sw, _, ev, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. })
                    && let Some(Modal::ConfirmServer(act)) = sw.modal
                    && matches!(act, model::ServerAction::TailscaleEnable | model::ServerAction::TailscaleRename)
                {
                    sw.commit_server_action(act, cx);
                }
            }),
            cx.subscribe_in(&host_name_input, window, |sw, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    sw.host_error = None;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&host_address_input, window, |sw, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    sw.host_error = None;
                    sw.clear_host_test();
                    cx.notify();
                }
            }),
            cx.subscribe_in(&host_forward_input, window, |sw, _, ev, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. })
                    && let Some(Modal::Host { editing: Some(id) }) = sw.modal.clone()
                    && let Some(address) = sw.data.remote_hosts.iter().find(|h| h.id == id).map(|h| h.address.clone())
                {
                    sw.add_host_forward(&address, window, cx);
                }
            }),
        ];

        let detail_scrolls =
            vec![(ScrollId::Page(initial), ScrollHandle::new()), (ScrollId::Search, ScrollHandle::new())];
        let search_results_anchor = ScrollAnchor::for_handle(detail_scrolls[1].1.clone());
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        crate::chrome::watch_window_buttons(window);
        cx.observe_window_appearance(window, |sw, window, cx| {
            let system_dark = is_dark(window.appearance());
            if sw.system_dark != system_dark {
                sw.system_dark = system_dark;
                sw.apply_theme_from_data(cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_activation(window, |sw, window, cx| {
            if window.is_window_active() {
                Self::read_update_policy(cx);
            } else {
                sw.cancel_search_landing(cx);
            }
        })
        .detach();
        cx.on_focus_lost(window, |sw, window, cx| sw.focus.focus(window, cx)).detach();
        let bounds_window = window.window_handle().window_id().as_u64();
        cx.on_release(move |sw, cx| {
            sw.end_pair_sheet_on_window_release(cx);
            crate::bounds::close_window(bounds_window);
            if sw.editing_theme().is_some() {
                crate::workspace::set_editor_theme_preview(None, cx);
            }
        })
        .detach();

        let boot_family = data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
        let weight_axis = model::cached_weight_axis(&boot_family).flatten();
        let faces = model::cached_faces(&boot_family).flatten();
        Self::read_update_policy(cx);
        let mut sw = Self {
            download_default: None,
            saved_base: data.clone(),
            data,
            window_handle: window.window_handle().downcast::<Self>().expect("Settings window"),
            on_change,
            server,
            report,
            theme,
            system_dark,
            high_contrast: SystemContrast::enabled(cx),
            nav: NavHistory::new(initial),
            page_list: PageList::new(cx),
            back_focus: cx.focus_handle().tab_stop(true),
            forward_focus: cx.focus_handle().tab_stop(true),
            modal: None,
            modal_focus: cx.focus_handle(),
            modal_prior_focus: None,
            modal_was_open: false,
            theme_confirmation_was_open: false,
            open_menu: None,
            host_menu: None,
            toast: None,
            focus,
            title_press: false,
            search_input,
            search_query: String::new(),
            search_selected: 0,
            search_filter: None,
            landing: SearchLanding::default(),
            page_heading: cx.focus_handle(),
            search_scroll_pending: false,
            system_motion: crate::motion::Style::system(cx),
            detail_scrolls,
            detail_tab_reveal: None,
            search_results_anchor,
            show_server_details: false,
            server_state: model::ServerPageState::new(),
            pair_sheet: None,
            server_uptime_task: None,
            client_label_input,
            client_label_error: None,
            ts_hostname_input,
            ts_enable_limit_access: true,
            server_modal_error: None,
            themes_light: vec![Theme::paper()],
            themes_dark: vec![Theme::kiln()],
            theme_labels: std::collections::BTreeMap::new(),
            custom_themes: std::collections::HashSet::new(),
            theme_catalog_loaded: false,
            unlisted_themes: Default::default(),
            themes_page_visible: false,
            theme_tile_cursor: Default::default(),
            light_strip: ScrollHandle::new(),
            dark_strip: ScrollHandle::new(),
            mono_fonts: model::installed_mono_fonts(),
            installed_fonts: cx.text_system().all_font_names(),
            font_preview_metrics: RefCell::default(),
            startup_command_input,
            default_folder_input,
            default_folder_listing: Default::default(),
            custom_font_input,
            fallback_font_input,
            font_search_input,
            font_search: String::new(),
            font_picker_target: FontPickerTarget::Terminal,
            font_picker_tab: FontPickerTab::Monospaced,
            font_picker_scroll: UniformListScrollHandle::new(),
            font_weight_axis: weight_axis,
            font_faces: faces,
            theme_editor: None,
            discard_theme_confirm: false,
            theme_menu: None,
            theme_import_task: None,
            theme_catalog_task: None,
            pending_theme_write: None,
            import_path_input,
            import_generation: 0,
            theme_error: None,
            import_error: None,
            host_name_input,
            host_address_input,
            host_forward_input,
            host_drop_target: None,
            host_links_seen: crate::host_link::generation_value(),
            trusted_links: Ok(Vec::new()),
            trusted_links_seen: None,
            host_icon: crate::settings::HostIcon::default(),
            host_error: None,
            host_test: HostTest::Idle,
            host_test_busy: false,
            host_discovery: host_discovery::HostDiscovery::default(),
            key_review: KeyReview::Idle,
            host_probe_generation: 0,
            ssh_agent_custom,
            ssh_agent_input,
            ssh_agent_check: SshAgentCheck::default(),
            host_statuses: std::collections::HashMap::new(),
            host_probe_seq: 0,
            host_probe_ids: std::collections::HashMap::new(),
            local_server,
            home_sync,
            home_sync_seq: 0,
            host_edit_guard: None,
            local_edit_base: None,
            host_saving: false,
            host_add_id: 0,
            host_guard_loading: false,
            effective_shortcuts: None,
            shortcut_source: None,
            shortcut_map_stamp: None,
            shortcut_modes: None,
            shortcut_host: None,
            host_bindings: Vec::new(),
            shortcut_filter: String::new(),
            shortcut_filter_input,
            recording_shortcut: None,
            show_rex_details: false,
            developer_cli_path: String::new(),
            agents: crate::integrations::IntegrationsState::new(),
            agents_details_open: false,
            _subs: subs,
        };
        sw.defer_component_theme_sync(cx);
        model::remember_page(initial);
        sw.refresh_weight_axis(&boot_family, cx);
        sw.refresh_font_faces(&boot_family, cx);
        match initial {
            Page::Section(Section::Server) => sw.refresh_server_status(cx),
            Page::Section(Section::Developer) => sw.refresh_developer_cli_path(),
            Page::Section(Section::Integrations) => sw.refresh_agent_status(cx),
            Page::Section(Section::RemoteHosts) if refresh_hosts => {
                sw.refresh_remote_host_statuses(cx);
                sw.check_ssh_agent(cx);
            }
            _ => {}
        }
        sw
    }

    pub fn render_page(&self, page: &Page, theme: &Theme, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match *page {
            Page::Section(Section::Server) => self.render_server_page(theme, cx),
            Page::Section(Section::General) => self.render_general_page(theme, cx),
            Page::Section(Section::Interface) => self.render_interface_page(theme, cx),
            Page::Section(Section::Themes) => self.render_themes_page(theme, cx),
            Page::Section(Section::Terminal) => self.render_terminal_page(theme, cx),
            Page::Section(Section::Shortcuts) => self.render_shortcuts_page(theme, cx),
            Page::Section(Section::Integrations) => self.render_integrations_page(theme, cx),
            Page::Section(Section::Notifications) => self.render_notifications_page(theme, cx),
            Page::Section(Section::RemoteHosts) => self.render_remote_hosts_page(theme, cx),
            Page::Section(Section::Developer) => self.render_developer_page(theme, cx),
            Page::Tabs => self.render_tabs_subpage(theme, crate::toolbar::stack_step(window), cx),
            Page::Panes => self.render_panes_subpage(theme, cx),
            Page::AdvancedFont => self.render_advanced_font_subpage(theme, window.text_system(), cx),
            Page::NotificationEvent(kind) => self.render_notification_event_subpage(kind, theme, cx),
        }
    }

    pub fn render_modal(&self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let decorations = window.window_decorations();
        if let Some(confirmation) = self.render_theme_confirmation(&self.saved_interface_theme(), decorations, cx) {
            return Some(confirmation);
        }
        let modal = self.modal.clone()?;
        if let Modal::ConfirmPauseHost { id, active_windows, started_via_cli } = modal {
            return self.render_pause_host_confirm_modal(&id, active_windows, started_via_cli, theme, decorations, cx);
        }
        if let Modal::ConfirmRemoveHost { id } = &modal {
            return self.render_remove_host_confirm_modal(id, theme, decorations, cx);
        }
        if let Modal::ConfirmServer(action) = modal {
            return self.render_server_confirm_modal(action, theme, decorations, cx);
        }
        if let Modal::ConfirmRemoveDevice { id, name, endpoint } = &modal {
            return Some(self.render_remove_device_confirm_modal(
                id,
                name.as_deref(),
                endpoint,
                theme,
                decorations,
                cx,
            ));
        }
        if modal == Modal::Pair {
            return Some(self.render_pair_modal(theme, decorations, cx));
        }
        if modal == Modal::ConfirmResetShortcuts {
            return Some(self.render_reset_shortcuts_modal(theme, decorations, cx));
        }
        match modal {
            Modal::ThemeEditor => self.render_theme_editor(window, cx),
            Modal::ImportTheme { requested } => Some(self.render_import_modal(requested, theme, decorations, cx)),
            Modal::Host { editing } => self.render_host_modal(editing, theme, window, cx),
            Modal::DefaultFolder => Some(self.render_default_folder(theme, decorations, cx)),
            _ => None,
        }
    }

    pub fn on_capture_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_search_cue(cx);
        self.detail_tab_reveal = None;
        if let Some(id) = self.recording_shortcut.clone() {
            let key = ev.keystroke.key.as_str();
            let plain = ev.keystroke.modifiers == Modifiers::default();
            if key == "escape" && plain {
                self.recording_shortcut = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if (key == "backspace" || key == "delete") && plain {
                crate::keybind::clear(&mut self.data.shortcuts, &id);
                self.recording_shortcut = None;
                self.save_and_notify(cx);
                cx.stop_propagation();
                return;
            }
            // A press of only modifiers names no chord, so recording goes on.
            let Some(chord) = crate::keybind::Chord::from_keystroke(&ev.keystroke) else {
                cx.stop_propagation();
                return;
            };
            match crate::keybind::record_for_install(
                &mut self.data.shortcuts,
                &self.data.unavailable_shortcuts,
                &id,
                &chord,
            ) {
                Ok(()) => {
                    self.recording_shortcut = None;
                    self.save_and_notify(cx);
                }
                Err(reason) => self.show_toast(crate::keycaps::Message::recording(&chord, reason), cx),
            }
            cx.stop_propagation();
            return;
        }

        if self.theme_menu_key(ev, window, cx) || self.host_menu_key(ev, window, cx) {
            cx.stop_propagation();
            return;
        }
        if self.option_menu_key(ev, window, cx) {
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;

        if (self.modal.is_some() || self.pending_theme_write.is_some())
            && crate::a11y::dialog_tab(ev, &self.modal_focus, window, cx)
        {
            if matches!(self.modal, Some(Modal::Host { editing: None })) {
                self.reveal_host_tab(window, cx);
            } else if matches!(self.modal, Some(Modal::ThemeEditor)) {
                self.reveal_theme_reset_tab(window, cx);
            } else if matches!(self.modal, Some(Modal::DefaultFolder)) {
                self.reveal_default_folder_row(window, cx);
            }
            return;
        }

        // Cancel is the Remove confirmation's default, so Enter keeps the host.
        if key == "enter"
            && mods == Modifiers::default()
            && matches!(self.modal, Some(Modal::ConfirmRemoveHost { .. }))
            && self.modal_focus.is_focused(window)
        {
            self.close_modal(cx);
            cx.stop_propagation();
            return;
        }

        if key == "escape" && mods == Modifiers::default() {
            if self.discard_theme_confirm {
                self.discard_theme_confirm = false;
                self.focus_theme_editor_name(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.cancel_theme_overwrite(window, cx) || self.close_theme_picker(cx) {
                if matches!(self.modal, Some(Modal::ThemeEditor)) {
                    self.focus_theme_editor_name(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            if self.modal == Some(Modal::ThemeEditor) {
                self.request_close_theme_editor(cx);
                cx.stop_propagation();
                return;
            }
            if self.modal.is_some() {
                self.close_modal(cx);
                cx.stop_propagation();
                return;
            }
            if self.dismiss_open_menu(window, cx) {
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.startup_command_input.read(cx).focus_handle(cx).is_focused(window) {
                self.revert_startup_command(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.searching() {
                // Esc leaves the results page for the page that was behind it.
                self.clear_search(window, cx);
                cx.stop_propagation();
                return;
            }
        }

        if self.modal.is_none()
            && self.pending_theme_write.is_none()
            && mods.control
            && !mods.alt
            && !mods.shift
            && key.eq_ignore_ascii_case("f")
        {
            if self.open_menu.take().is_some() {
                cx.notify();
            }
            self.search_input.update(cx, |s, cx| s.focus(window, cx));
            cx.stop_propagation();
            return;
        }

        if key == "tab"
            && self.modal.is_none()
            && self.pending_theme_write.is_none()
            && (Modifiers { shift: mods.shift, ..Modifiers::default() }) == mods
        {
            let previous = window.focused(cx);
            if mods.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let next = window.focused(cx);
            if next != previous {
                let page_option = self.page_list.focused(window);
                if (page_option.is_some() || self.search_input.read(cx).focus_handle(cx).is_focused(window))
                    && self.open_menu.take().is_some()
                {
                    cx.notify();
                }
                if let Some(option) = page_option {
                    self.page_list.reveal(option, self.searching());
                    cx.notify();
                } else {
                    self.reveal_focused(window, cx);
                }
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }

        let navigation_available =
            self.modal.is_none() && self.pending_theme_write.is_none() && self.open_menu.is_none();
        if navigation_available && let Some(option) = self.page_list.focused(window) {
            if mods == Modifiers::default() && self.move_page_focus(option, key, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
            }
            // Enter and Space click the focused option, not a search result.
            return;
        }

        if navigation_available
            && self.searching()
            && !self.back_focus.is_focused(window)
            && !self.forward_focus.is_focused(window)
        {
            let count = self.search_hits().len();
            if count > 0 {
                if key == "down" {
                    self.search_selected = (self.search_selected + 1) % count;
                    self.search_scroll_pending = true;
                    cx.notify();
                    cx.stop_propagation();
                } else if key == "up" {
                    self.search_selected = if self.search_selected == 0 { count - 1 } else { self.search_selected - 1 };
                    self.search_scroll_pending = true;
                    cx.notify();
                    cx.stop_propagation();
                } else if key == "enter" {
                    self.choose_search_index(self.search_selected, window, cx);
                    cx.stop_propagation();
                }
            }
        }
    }

    pub(crate) fn request_pair(&mut self, request: PairRequest, window: &mut Window, cx: &mut Context<Self>) {
        if !can_open_pair(self.modal.as_ref(), self.pending_theme_write.is_some(), self.theme_import_task.is_some()) {
            self.toast("Close the open dialog first.", cx);
            return;
        }
        if let PairRequest::Workspace { endpoint, report } = request
            && !rex_core::server::same_server(&self.server.local_endpoint, &endpoint)
        {
            self.set_server_context(&endpoint, *report, cx);
        }
        if self.nav.current() != Page::Section(Section::Server) {
            self.navigate(Page::Section(Section::Server), cx);
        }
        self.reset_pair_sheet_for_request(cx);
        self.enter_modal_focus(window, cx);
        if self.searching() {
            self.clear_search(window, cx);
        }
        self.open_modal(Modal::Pair, window, cx);
        self.maybe_refresh_server_status(cx);
        self.sync_pair_sheet_after_status();
    }

    fn enter_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_search_landing(cx);
        if !std::mem::replace(&mut self.modal_was_open, true) {
            self.modal_prior_focus = window.focused(cx);
        }
        self.modal_focus.focus(window, cx);
        if matches!(self.modal, Some(Modal::ConfirmRemoveDevice { .. })) {
            let cancel = self.control_focus("srv-remove-device-cancel", cx);
            cancel.focus(window, cx);
        }
    }

    pub fn open_modal(&mut self, modal: Modal, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal == Some(Modal::Pair) && modal != Modal::Pair {
            self.end_pair_sheet_on_modal_close(cx);
        }
        self.enter_modal_focus(window, cx);
        self.default_folder_listing = Default::default();
        self.open_menu = None;
        self.host_menu = None;
        self.theme_menu = None;
        self.pending_theme_write = None;
        self.clear_theme_editor(cx);
        self.discard_theme_confirm = false;
        self.theme_error = None;
        self.import_error = None;

        if let Modal::ImportTheme { requested } = modal {
            self.theme_import_task = None;
            self.import_generation = self.import_generation.wrapping_add(1);
            if !requested {
                self.import_path_input.update(cx, |s, cx| {
                    s.set_value("", window, cx);
                    s.focus(window, cx);
                });
            }
        }

        let confirm_remove_device = matches!(modal, Modal::ConfirmRemoveDevice { .. });
        self.modal = Some(modal);
        if confirm_remove_device {
            let cancel = self.control_focus("srv-remove-device-cancel", cx);
            cancel.focus(window, cx);
        }
        cx.notify();
    }

    pub fn close_modal(&mut self, cx: &mut Context<Self>) {
        self.end_pair_sheet_on_modal_close(cx);
        if matches!(self.modal, Some(Modal::ImportTheme { .. })) {
            self.theme_import_task = None;
        }
        self.modal = None;
        self.default_folder_listing = Default::default();
        self.open_menu = None;
        self.host_menu = None;
        self.theme_menu = None;
        self.pending_theme_write = None;
        self.clear_theme_editor(cx);
        self.discard_theme_confirm = false;
        self.theme_error = None;
        self.import_error = None;
        self.host_error = None;
        self.host_discovery.reset();
        self.reset_host_probes();
        self.host_edit_guard = None;
        self.host_saving = false;
        self.host_guard_loading = false;
        self.server_modal_error = None;
        cx.notify();
    }

    /// How this window's tiles are finished, in `theme`, which is the
    /// theme editor's draft while one is open.
    pub fn icons(&self, theme: &Theme) -> kit::IconFinish {
        kit::IconFinish::new(self.data.icon_style, theme)
    }

    fn save_adjustment(&mut self, cx: &mut Context<Self>) {
        self.dismiss_search_cue(cx);
        self.save_and_notify(cx);
    }

    pub fn save_and_notify(&mut self, cx: &mut Context<Self>) -> bool {
        if let Err(err) = self.save_and_notify_result(cx) {
            self.toast(format!("Could not save settings: {err}"), cx);
            return false;
        }
        true
    }

    fn save_and_notify_result(&mut self, cx: &mut Context<Self>) -> std::io::Result<()> {
        let previous_command = self.saved_base.startup_command.clone();
        let previous_folder = self.saved_base.new_session_default_folder.clone();
        let previous_socket = self.saved_base.ssh_agent_socket.clone();
        let (next, error) = match self.data.save_changes(&self.saved_base) {
            Ok(saved) => {
                self.saved_base = saved.clone();
                (saved, None)
            }
            Err(err) => (self.saved_base.clone(), Some(err)),
        };
        if next != self.data {
            let socket_merged = error.is_none() && next.ssh_agent_socket != self.data.ssh_agent_socket;
            let inputs_changed = next.font_family != self.data.font_family
                || next.client_label != self.data.client_label
                || next.startup_command != self.data.startup_command;
            let folder_changed = next.new_session_default_folder != self.data.new_session_default_folder;
            self.adopt_settings(next, error.is_none(), cx);
            if inputs_changed || socket_merged || folder_changed {
                let handle = self.window_handle;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |sw, window, cx| {
                        if inputs_changed {
                            sw.sync_inputs(&previous_command, window, cx);
                        }
                        if folder_changed {
                            sw.sync_default_folder_input(&previous_folder, window, cx);
                        }
                        if socket_merged {
                            sw.sync_ssh_agent_input(window, cx);
                        }
                    });
                });
            }
        }
        if let Some(err) = error {
            return Err(err);
        }
        if self.data.ssh_agent_socket != previous_socket {
            self.ssh_agent_custom = !self.data.ssh_agent_socket.trim().is_empty();
            self.check_ssh_agent(cx);
        }
        crate::updates::notice::configure(&self.data, cx);
        if let Some(cb) = &self.on_change {
            cb(self.data.clone(), cx);
        }
        self.repaint_report_windows(cx);
        cx.notify();
        Ok(())
    }

    fn repaint_report_windows(&self, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        cx.defer(move |cx| {
            for handle in cx.windows() {
                if let Some(about) = handle.downcast::<crate::about::AboutWindow>() {
                    let _ = about.update(cx, |view, _, cx| view.apply_theme(theme.clone(), cx));
                } else if let Some(diagnostics) = handle.downcast::<crate::diagnostics_window::DiagnosticsWindow>() {
                    let _ = diagnostics.update(cx, |view, _, cx| view.apply_theme(theme.clone(), cx));
                }
            }
        });
    }

    // The installer or a standalone Settings window can change either half
    // of the default while this window is closed or in the background.
    fn read_update_policy(cx: &mut Context<Self>) {
        cx.spawn(async |this, cx| {
            let (default, saved) = cx
                .background_executor()
                .spawn(async {
                    let default = crate::updates::RunningCopy::download_default();
                    (default, default.and_then(|_| Settings::read_committed().ok()))
                })
                .await;
            let _ = this.update(cx, |sw, cx| {
                sw.download_default = default;
                if let Some(saved) = saved {
                    sw.sync_update_policy(&saved, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sync_update_policy(&mut self, saved: &Settings, cx: &mut Context<Self>) {
        for settings in [&mut self.saved_base, &mut self.data] {
            settings.check_for_updates_automatically = saved.check_for_updates_automatically;
            settings.download_updates_automatically = saved.download_updates_automatically;
            settings.install_updates_automatically = saved.install_updates_automatically;
        }
        cx.notify();
    }

    pub fn sync_from_workspace(&mut self, next: Settings, window: &mut Window, cx: &mut Context<Self>) {
        self.saved_base = next.clone();
        let previous_command = self.data.startup_command.clone();
        let previous_folder = self.data.new_session_default_folder.clone();
        let previous_socket = self.data.ssh_agent_socket.clone();
        self.adopt_settings(next, true, cx);
        self.sync_inputs(&previous_command, window, cx);
        self.sync_default_folder_input(&previous_folder, window, cx);
        if self.data.ssh_agent_socket != previous_socket {
            self.ssh_agent_custom = !self.data.ssh_agent_socket.trim().is_empty();
            self.sync_ssh_agent_input(window, cx);
            self.check_ssh_agent(cx);
        }
        cx.notify();
    }

    fn adopt_settings(&mut self, next: Settings, refresh_hosts: bool, cx: &mut Context<Self>) {
        let next_theme = if next.changes_only_tint_from(&self.data) {
            self.theme.clone()
        } else {
            next.active_theme(self.system_dark)
        };
        let component_theme_changed = self.theme != next_theme
            || self.data.tint_with_theme != next.tint_with_theme
            || self.data.effective_dark(self.system_dark) != next.effective_dark(self.system_dark);
        let theme_names_changed = self.data.theme_dark != next.theme_dark || self.data.theme_light != next.theme_light;
        let font_changed = next.font_family != self.data.font_family;
        let motion_changed = next.animation_style != self.data.animation_style;
        crate::kinetic::configure(next.scroll_momentum, cx);
        let prev_hosts = std::mem::replace(&mut self.data, next).remote_hosts;
        if motion_changed {
            crate::scrollbars::follow_motion(self.data.animation_style, cx);
        }
        self.theme = next_theme;
        if component_theme_changed {
            self.defer_component_theme_sync(cx);
        }
        // A migration run from the palette writes new tiles without opening
        // this window; show them if it is already on the Themes page.
        if theme_names_changed {
            self.refresh_theme_tiles(None, cx);
        } else {
            self.refresh_outdated_tiles(cx);
        }
        if refresh_hosts && prev_hosts != self.data.remote_hosts {
            let valid: std::collections::HashSet<String> =
                self.data.remote_hosts.iter().map(|h| h.id.clone()).collect();
            self.host_statuses.retain(|id, _| valid.contains(id));
            self.host_probe_ids.retain(|id, _| valid.contains(id));
            if self.nav.current() == Page::Section(Section::RemoteHosts) {
                self.refresh_host_probes_after_sync(&prev_hosts, cx);
            }
        }
        if font_changed {
            let family = self.data.font_family.clone().unwrap_or_else(|| FONT_FAMILY.to_owned());
            self.refresh_weight_axis(&family, cx);
            self.refresh_font_faces(&family, cx);
        }
    }

    fn sync_inputs(&mut self, previous_command: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_startup_command_input(previous_command, window, cx);
        let font = self.data.font_family.as_deref().unwrap_or_default();
        if self.custom_font_input.read(cx).value().as_ref() != font {
            self.custom_font_input.update(cx, |s, cx| s.set_value(font.to_owned(), window, cx));
        }
        let label = self.data.client_label.as_str();
        if self.client_label_input.read(cx).value().as_ref() != label {
            self.client_label_input.update(cx, |s, cx| s.set_value(label.to_owned(), window, cx));
        }
    }

    pub(crate) fn shortcut_source_is(&self, id: EntityId) -> bool {
        self.shortcut_source.as_ref().is_some_and(|source| source.id == id)
    }

    pub(crate) fn inspecting_shortcuts(&self) -> bool {
        self.nav.current() == Page::Section(Section::Shortcuts)
    }

    pub(crate) fn set_shortcut_source(
        &mut self,
        workspace: &Entity<Workspace>,
        source: &Workspace,
        cx: &mut Context<Self>,
    ) {
        let id = workspace.entity_id();
        if !self.shortcut_source_is(id) {
            self.shortcut_map_stamp = None;
            self.shortcut_modes = None;
            self.effective_shortcuts = None;
            self.host_bindings.clear();
            self.recording_shortcut = None;
            self.shortcut_source = Some(ShortcutSource {
                id,
                _updated: cx.observe(workspace, move |sw, workspace, cx| {
                    if sw.shortcut_source_is(id) && sw.update_shortcut_map(Some(workspace.read(cx))) {
                        cx.notify();
                    }
                }),
                _closed: cx.observe_release(workspace, move |sw, _, cx| {
                    if sw.shortcut_source_is(id) {
                        sw.shortcut_source = None;
                        sw.update_shortcut_map(None);
                        cx.notify();
                    }
                }),
            });
        }
        self.update_shortcut_map(Some(source));
        cx.notify();
    }

    fn update_shortcut_map(&mut self, workspace: Option<&Workspace>) -> bool {
        let stamp = workspace.and_then(Workspace::shortcut_inspection_stamp);
        let host = workspace.map(Workspace::numbered_host_name);
        let modes = workspace.map(|ws| ws.key_state.modes.as_slice()).unwrap_or_default();
        if stamp == self.shortcut_map_stamp
            && self.shortcut_host == host
            && self.shortcut_modes.as_ref().map(|m| m.modes()).unwrap_or_default() == modes
        {
            return false;
        }
        self.shortcut_host = host;
        self.shortcut_map_stamp = stamp;
        if let Some(ws) = workspace
            && let Some(map) = &ws.server_keymap
        {
            self.effective_shortcuts = Some(ws.keys.inspection(map, &ws.actions));
            self.host_bindings = shortcut_inspection::rows(map, &ws.actions);
            self.shortcut_modes = shortcut_inspection::ActiveModes::new(map, &ws.actions, modes);
        } else {
            self.effective_shortcuts = None;
            self.host_bindings.clear();
            self.shortcut_modes = None;
        }
        true
    }

    /// Keeps the host form open without leaving the Server page aimed at the old endpoint.
    pub(crate) fn follow_workspace(
        &mut self,
        endpoint: &str,
        report: crate::diagnostics::Report,
        cx: &mut Context<Self>,
    ) {
        self.set_server_context(endpoint, report, cx);
    }

    fn set_server_context(&mut self, endpoint: &str, report: crate::diagnostics::Report, cx: &mut Context<Self>) {
        let endpoint_changed = !rex_core::server::same_server(&self.server.local_endpoint, endpoint);
        if matches!(self.modal, Some(Modal::ConfirmRemoveDevice { .. })) {
            self.modal = None;
            self.server_modal_error = None;
        }
        if endpoint_changed {
            self.end_pair_sheet_for_server_change(cx);
        }
        self.server = ServerSnapshot::detect(Some(endpoint));
        // Discard in-flight results from the previous endpoint.
        self.server_state =
            model::ServerPageState { op_seq: self.server_state.op_seq + 1, ..model::ServerPageState::new() };
        self.server_uptime_task = None;
        self.report = report;
        if self.nav.current() == Page::Section(Section::Server) {
            self.refresh_server_status(cx);
        } else {
            cx.notify();
        }
    }

    /// The displayed server context can outlive a change of shortcut source.
    pub fn set_server_version(
        &mut self,
        endpoint: &str,
        version: rex_core::session::ServerVersion,
        cx: &mut Context<Self>,
    ) {
        if rex_core::server::same_server(&self.server.local_endpoint, endpoint) {
            self.report.server = Some(version);
            cx.notify();
        }
    }

    fn interface_theme(&self) -> Theme {
        self.project_interface_theme(self.displayed_theme())
    }

    fn saved_interface_theme(&self) -> Theme {
        self.project_interface_theme(&self.theme)
    }

    fn project_interface_theme(&self, theme: &Theme) -> Theme {
        theme.for_interface_with_contrast(
            self.data.tint_with_theme,
            self.data.effective_dark(self.system_dark),
            self.high_contrast,
        )
    }

    fn sync_component_theme(&self, cx: &mut App) {
        sync_component_theme(&self.theme, self.data.tint_with_theme, self.data.effective_dark(self.system_dark), cx);
    }

    fn defer_component_theme_sync(&self, cx: &mut Context<Self>) {
        let theme = self.theme.clone();
        let tint = self.data.tint_with_theme;
        let effective_dark = self.data.effective_dark(self.system_dark);
        cx.defer(move |cx| sync_component_theme(&theme, tint, effective_dark, cx));
    }

    fn desktop_theme_changed(
        &mut self,
        _previous: &crate::ghostty_config::source::follow::Palettes,
        next: &crate::ghostty_config::source::follow::Palettes,
        cx: &mut Context<Self>,
    ) {
        let dark = self.data.effective_dark(self.system_dark);
        let refresh_tiles =
            self.themes_page_visible && [false, true].into_iter().any(|slot| self.data.explicit_theme(slot).is_none());
        if refresh_tiles {
            self.refresh_theme_tiles(None, cx);
        }
        let active = &next.slot(dark).theme;
        if self.data.explicit_theme(dark).is_none()
            && !self.theme.same_colors(active, self.data.extended_palette_enabled(dark))
        {
            self.theme = active.clone();
            self.sync_component_theme(cx);
            cx.notify();
        } else if self.themes_page_visible {
            cx.notify();
        }
    }

    pub fn apply_theme_from_data(&mut self, cx: &mut Context<Self>) {
        self.theme = self.data.active_theme(self.system_dark);
        self.sync_component_theme(cx);
        self.refresh_outdated_tiles(cx);
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A host reconnected from the picker has to stop reading Disconnected
        // here too, so the rows follow the same generation the windows do.
        let links = crate::host_link::generation_value();
        if links != self.host_links_seen {
            self.host_links_seen = links;
            self.refresh_remote_host_statuses(cx);
        }
        // Read when the list changes, when Terminal is opened again and when
        // the window comes back to the front, where another window or
        // process may have changed it: never on every frame.
        let trust = (
            crate::trusted_links::generation(),
            self.nav.current() == Page::Section(Section::Terminal),
            window.is_window_active(),
        );
        if self.trusted_links_seen != Some(trust) {
            self.trusted_links_seen = Some(trust);
            self.reload_trusted_links();
        }
        self.render_shell(window, cx)
    }
}

fn expand_tilde(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return format!("{home}/{rest}");
    }
    path.to_owned()
}

#[cfg(test)]
mod pairing_tests {
    use super::{Modal, can_open_pair};

    #[::core::prelude::v1::test]
    fn pairing_respects_open_dialogs_and_theme_tasks() {
        let edit_host = Modal::Host { editing: Some("host-id".to_owned()) };
        assert!(!can_open_pair(Some(&edit_host), false, false));
        assert!(can_open_pair(None, false, false));
        assert!(can_open_pair(Some(&Modal::Pair), false, false));
        assert!(!can_open_pair(None, false, true));
        assert!(!can_open_pair(None, true, false));
    }
}

#[cfg(test)]
mod host_edit_tests {
    use super::*;
    use crate::workspace::tests::with_test_workspace;

    pub(super) fn with_saved_remote(
        module: &str,
        name: &str,
        test: impl FnOnce(WindowHandle<SettingsWindow>, &mut App) + 'static,
    ) {
        with_test_workspace(module, name, |_, cx| {
            let path = Settings::settings_path().unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                &path,
                r#"{"script_questions_version":1,"remote_hosts":[{"id":"remote","name":"Remote","address":"remote.example.test"}]}"#,
            )
            .unwrap();
            let local_server = path.with_file_name("local.sock").to_str().unwrap().to_owned();
            let report = crate::diagnostics::local(&local_server, false, true);
            let settings = open_with(
                Page::Section(Section::RemoteHosts),
                false,
                Settings::load(),
                None,
                local_server,
                Default::default(),
                report,
                None,
                cx,
            )
            .unwrap();
            test(settings, cx);
        });
    }

    #[::core::prelude::v1::test]
    fn settings_dialog_moves_focus_and_restores_the_search_field() {
        with_saved_remote(
            module_path!(),
            "settings_dialog_moves_focus_and_restores_the_search_field",
            |settings, cx| {
                settings
                    .update(cx, |sw, window, cx| {
                        let search = sw.search_input.read(cx).focus_handle(cx);
                        search.focus(window, cx);
                        sw.open_modal(Modal::ConfirmResetShortcuts, window, cx);
                        assert!(sw.modal_focus.is_focused(window));
                        sw.render_shell(window, cx);
                        assert!(sw.modal_focus.is_focused(window));
                        sw.close_modal(cx);
                        sw.render_shell(window, cx);
                        assert!(search.is_focused(window));
                    })
                    .unwrap();
            },
        );
    }
}

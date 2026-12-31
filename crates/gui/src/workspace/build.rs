//! Construct a workspace with its window subscriptions and data pumps.

use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

use gpui_kit::{component::input::InputState, prelude::*, *};
use tokio::{runtime::Handle, sync::mpsc};

use crate::{
    desktop_a11y::SystemContrast,
    motion::{self, Feel, Spring, Style, SystemMotion},
};

use super::{
    CloseBatchIssuer, ClosesWith, ControlState, Displayed, EditorThemePreview, EmptyPreedit, FocusOrder, Msg, Opening,
    SurfaceKey, SwitchState, TerminalDefaults, TerminalStreams, ThemeDelivery, Workspace, WorkspaceRole, is_dark,
    presenter_closes, presenter_window, remote_control, script_questions,
    settings_adoption::{terminal_family, use_ssh_agent},
    window_state,
};

impl Workspace {
    pub(super) fn refresh_motion(&mut self, cx: &mut App) -> bool {
        let next = motion::configured(self.settings.animation_style, cx);
        if next == self.motion {
            return false;
        }
        self.motion = next;
        if next == Style::Off {
            self.shine = None;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_base(
        rt: Handle,
        local_server: String,
        server: String,
        host_sessions: crate::switcher::HostSessionCache,
        opening: Option<&Opening>,
        started_via_cli_server: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let role =
            if matches!(opening, Some(Opening::QuickTerminal)) { WorkspaceRole::Quick } else { WorkspaceRole::Normal };
        let first_run = matches!(opening, Some(Opening::Welcome));
        let (terminals, (inbox, data_rx)) = TerminalStreams::new();
        let (msg_tx, msg_rx) = mpsc::unbounded_channel();
        let focus = cx.focus_handle();
        // A prompt can outlive the root that opened it, and it keeps the keys until it ends.
        let focus_after_prompt = window.has_active_prompt();
        if !focus_after_prompt {
            focus.focus(window, cx);
        }
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.on_blur(&focus, window, |ws, _, _| {
            ws.end_question_pause();
            ws.surface.typed_by = None;
            ws.surface.empty_preedit = EmptyPreedit::Idle;
        }));
        let toolbar_focus = cx.focus_handle();
        subscriptions.push(cx.on_focus_lost(window, |ws, window, cx| {
            if window.focus_lost_restore_target(cx).as_ref() == Some(&ws.toolbar.focus) {
                ws.surface.focus.focus(window, cx);
            }
        }));

        subscriptions.push(cx.on_app_quit(|ws, _| {
            ws.file_transfer.ready_export = None;
            ws.cancel_tiled_drag();
            ws.cancel_geometry_capture();
            std::future::ready(())
        }));

        // A platform resize can be followed by mouse-up before another layout.
        subscriptions.push(cx.observe_window_bounds(window, |ws, window, cx| {
            if !ws.is_quick_terminal() {
                window_state::observe(ws, window, cx, false);
            }
            ws.observe_window_viewport(window, cx);
            if ws.geometry_bounds_changed(window) {
                cx.notify();
            }
        }));

        // Kept current here, not only when drawing: a compositor can hide the
        // window without letting it draw again.
        crate::updates::idle::visibility(window, window.is_visible(), cx);
        subscriptions.push(cx.observe_in(&cx.entity(), window, |ws, _, window, cx| {
            crate::updates::idle::workspace_changed(ws, window, cx);
        }));
        subscriptions.push(cx.observe_window_activation(window, |ws, window, cx| {
            crate::updates::idle::interrupt(cx);
            ws.surface.window_active = window.is_window_active();
            ws.reset_cursor_blink_at(Instant::now());
            ws.badge_front_changed(cx);
            if ws.is_quick_terminal() {
                crate::quick_terminal::activation_changed(window, cx);
            } else {
                crate::activation::focus_changed(window, cx);
                // With several windows, the one used last is the one to reopen.
                if ws.surface.window_active {
                    if let Some(route) = &mut ws.restored_ssh {
                        route.revealed = true;
                    }
                    window_state::observe(ws, window, cx, true);
                    crate::global_shortcut::focused(window, cx);
                    ws.remember_shown();
                } else {
                    window_state::blur(window, cx);
                }
            }
            if !ws.surface.window_active {
                ws.surface.momentum.stop();
                ws.clear_shortcut_sequence();
                ws.end_question_pause();
                ws.onboarding_motion.release(cx.background_executor().now());
                // Ctrl can be released while another window has the keyboard.
                ws.surface.link_ctrl = false;
                ws.sidebar_swipe = Default::default();
                ws.surface.typed_by = None;
                ws.surface.empty_preedit = EmptyPreedit::Idle;
                ws.surface.held_terminal_keys.clear();
                if let Some(pending) = &mut ws.pending_attach {
                    pending.quick_keys.clear();
                }
                ws.sidebar_resize = None;
                ws.surface.header_press = None;
                ws.sidebar_top_press = None;
                // A platform grab can deliver the release after deactivation.
                #[cfg(feature = "terminal-bench")]
                crate::terminal_bench::tab_drag::while_held(window, "activation-loss");
                ws.cancel_shelf_press();
                ws.cancel_tiled_drag();
                ws.cancel_geometry_capture();
                ws.end_directional_hold(SurfaceKey::Main);
                ws.close_resume_card(window, cx);
                ws.tab_reorder.cancel();
            }
            cx.notify();
        }));
        subscriptions.push(cx.observe_window_visibility(window, |ws, visibility, window, cx| {
            crate::updates::idle::visibility(window, visibility.is_visible(), cx);
            // Wayland starts visible until the compositor reports suspension.
            if visibility.is_visible()
                && !ws.sidebar_window_visible
                && let Some(route) = &mut ws.restored_ssh
            {
                route.revealed = true;
            }
            ws.sidebar_window_visible = visibility.is_visible();
            if !visibility.is_visible() {
                ws.onboarding_motion.release(cx.background_executor().now());
            }
            ws.reset_cursor_blink_at(Instant::now());
            ws.reconcile_sidebar_hosts();
            cx.notify();
        }));
        subscriptions.push(cx.observe_window_appearance(window, |ws, window, cx| {
            ws.system_appearance_changed(is_dark(window.appearance()), cx);
        }));

        let settings = crate::settings::Settings::load();
        use_ssh_agent(&settings);
        Self::read_terminal_faces(terminal_family(&settings), cx);
        let message_pump = Self::pump_msgs(window.window_handle(), msg_rx, cx);
        Self::pump_data(inbox, data_rx, cx);
        // Settings > Remote Hosts connects to and disconnects from hosts the
        // window observes or shows, so a change there reaches every window.
        let host_links = {
            let mut links = crate::host_link::changes();
            let tx = msg_tx.clone();
            cx.spawn(async move |_, _| {
                while links.changed().await.is_ok() {
                    if tx.send(Msg::HostLinks).is_err() {
                        return;
                    }
                }
            })
        };
        let hover_tips = crate::tooltip::HoverTips::bind(cx);
        cx.on_release(|ws, cx| ws.retire_presenters(cx)).detach();
        let window_id = window.window_handle().window_id();
        let workspace = cx.weak_entity();
        subscriptions.push(cx.on_window_closed(move |cx, closed| {
            if closed == window_id {
                if role == WorkspaceRole::Quick {
                    crate::quick_terminal::closed(closed, cx);
                }
                presenter_window::retire_closed_workspace(workspace.clone(), cx);
                let _ = workspace.update(cx, |ws, _| {
                    ws.cancel_geometry_capture();
                    ws.connection_receipt.clear();
                    ws.file_choice = None;
                    if let Some(input) = ws.input.take() {
                        input.close();
                    }
                    ws.surface.held_terminal_keys.clear();
                });
            }
        }));

        // Port forwards belong to the window. A configured SSH transport may
        // still be serving sidebars in other windows.
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |ws, cx| {
                if ws.defer_transfer_close(window, cx) {
                    return false;
                }
                ws.stop_all_forwards();
                ws.prune_after_close(cx);
                true
            })
            .unwrap_or(true)
        });

        window.set_rem_size(px(14.0));
        crate::settings_window::kit::set_icon_style(settings.icon_style, cx);
        let animation = settings.animation_style;
        let motion = motion::configured(animation, cx);
        crate::scrollbars::follow_motion(settings.animation_style, cx);
        subscriptions.push(cx.observe_global::<SystemMotion>(|ws, cx| {
            if ws.refresh_motion(cx) {
                cx.notify();
            }
        }));
        match settings.host_name(&server) {
            None => window.set_window_title(crate::DESKTOP_APP_NAME),
            Some(name) => window.set_window_title(&format!("{} — {name}", crate::DESKTOP_APP_NAME)),
        }
        subscriptions.push(cx.observe_global::<SystemContrast>(|ws, cx| {
            ws.high_contrast = SystemContrast::enabled(cx);
            cx.notify();
        }));
        let appearance = settings.color_scheme.as_appearance();
        let system_dark = is_dark(window.appearance());
        let dark = settings.effective_dark(system_dark);
        let slot = settings.extended_palette_enabled(dark);
        let saved_theme = settings.themes().theme(dark);
        let local_theme = role.display_theme_override(&settings, system_dark);
        let theme = EditorThemePreview::get(cx).or(local_theme.as_ref()).unwrap_or(&saved_theme).clone();
        let saved_defaults = TerminalDefaults::new(&saved_theme, slot);
        let display_defaults =
            TerminalDefaults::new(&theme, settings.extended_palette_enabled(role.display_dark(&settings, system_dark)));
        subscriptions.push(cx.observe_global::<crate::desktop_theme::DesktopTheme>(Self::desktop_theme_changed));
        subscriptions.push(cx.observe_global::<EditorThemePreview>(Self::refresh_display_theme));
        subscriptions.push(cx.observe_global::<crate::desktop_text::DesktopTextSize>(|ws, cx| {
            if ws.settings.toolbar_layout.has_sidebar()
                && ws.settings.sidebar_text_size == crate::settings::SidebarTextSize::System
            {
                cx.notify();
            }
        }));
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = weak.update(cx, Self::sync_window_theme);
        });
        let sidebar_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let _sidebar_filter_sub = Self::subscribe_sidebar_filter(&sidebar_filter, window, cx);
        let attention = crate::attention::Store::open(&server);
        let remote_control = remote_control::State::new(&settings, &local_server, &server);
        Self {
            rt,
            local_server,
            restart_probe: Default::default(),
            file_transfer: Default::default(),
            image_paste: Default::default(),
            file_choice: None,
            released_drop: None,
            inspecting_drops: Vec::new(),
            attachments: None,
            clipboard_binding: None,
            sidebar_control_since: None,
            displayed: Displayed::default(),
            presenters: Default::default(),
            presenter_windows: presenter_window::Windows::new(cx),
            presenter_closes: presenter_closes::CloseGuards::default(),
            remote_control,
            pane_drop_methods: None,
            pane_drop_pending: Default::default(),
            float_tab: Default::default(),
            diagnostics_destination_epoch: 0,
            connection_receipt: Default::default(),
            control_state: ControlState::opening(server),
            control_events: None,
            pane_hosts: Default::default(),
            tab_transfers: Default::default(),
            local_pane_focus: None,
            directional_holds: HashMap::new(),
            directional_floors: HashMap::new(),
            badge_list_at: None,
            badge_views: HashMap::new(),
            sessions: Default::default(),
            repairs: Default::default(),
            session_rows: HashMap::new(),
            session_folds: HashMap::new(),
            leaving: Vec::new(),
            pending_create_notices: Vec::new(),
            ending: HashSet::new(),
            ends: Default::default(),
            implicit_end: crate::closing::ImplicitEnd::new(settings.last_tab_closing),
            #[cfg(test)]
            test_writes: Default::default(),
            terminals,
            theme_delivery: ThemeDelivery::default(),
            pane_availability: Default::default(),
            pane_availability_incarnation: 0,
            msg_tx,
            ordered_tx: None,
            focus_order: FocusOrder::default(),
            presenter_focus_order: FocusOrder::default(),
            post_restore: None,
            input: None,
            _subscriptions: subscriptions,
            _message_pump: message_pump,
            _host_links: host_links,
            theme,
            saved_theme,
            saved_defaults,
            display_defaults,
            picker_theme: None,
            motion,
            clock: Instant::now(),
            surface: crate::stage::Surface::new(focus, window),
            autobalance: Default::default(),
            hover_tips,
            resume_card: None,
            pending_resume_focus: None,
            resume_request_id: 0,
            host_filter_menu: false,
            sidebar_open: true,
            was_narrow: false,
            sidebar_before_narrow: true,
            sidebar: Spring::pixels(settings.sidebar_target_width(true), crate::motion::SIDEBAR_SHOW),
            sidebar_resize: None,
            sidebar_share: None,
            sidebar_window: Default::default(),
            sidebar_state: Default::default(),
            host_sidebar: Default::default(),
            sidebar_window_visible: window.is_visible(),
            sidebar_scroll: ScrollHandle::new(),
            sidebar_shown_tab: None,
            sidebar_reveal_pending: false,
            sidebar_reveal_layout: None,
            sidebar_filter,
            sidebar_filter_button: cx.focus_handle(),
            _sidebar_filter_sub,
            shine: None,
            chip: None,
            feedback_expiry: None,
            toast: None,
            plain_http_warning: None,
            pane_sizing: Default::default(),
            link_chip: Default::default(),
            restored_expiry: None,
            sidebar_swipe: Default::default(),
            row_springs: HashMap::new(),
            tab_highlight: None,
            title_press: false,
            sidebar_top_press: None,
            palette: None,
            favorite_tabs: Vec::new(),
            palette_snapshot: None,
            palette_flash: None,
            close_policy_pending: false,
            close_prompt: None,
            focus_after_prompt,
            close_batches: CloseBatchIssuer::default(),
            pending_action: None,
            pending_transfer_input: None,
            palette_tab_move_time: None,
            script_questions: script_questions::ScriptQuestions::new(window, cx),
            question_notices: Default::default(),
            appearance,
            rename: None,
            history: Default::default(),
            focus_navigation: Default::default(),
            renamed: None,
            leader: None,
            key_hints: None,
            activity: Default::default(),
            session_context: Default::default(),
            outcomes: HashMap::new(),
            session_outcomes: HashMap::new(),
            attention,
            unread_hold: Default::default(),
            ambient: false,
            stage_ambient: false,
            status_interval: None,
            ambient_tick: None,
            ghostty_migration_task: None,
            font_size: Spring::new(settings.font_size.unwrap_or(crate::stage::FONT_SIZE), Feel::Move),
            keys: crate::keybind::Keymap::new(&settings.shortcuts),
            actions: crate::actions::ClientActions::new(),
            server_keymap: None,
            keymap_request: 0,
            keymap_stamp: None,
            keymap_in_flight: None,
            keymap_changed_pending: None,
            creators: rex_core::refresh::CreatorCache::new(),
            block_calls: Default::default(),
            key_state: Default::default(),
            key_repeat: None,
            key_press_generation: 0,
            queued: Vec::new(),
            settings_base: settings.clone(),
            settings,
            font_moving: false,
            parked_surfaces: HashMap::new(),
            close_guard: Default::default(),
            navigation: 0,
            system_dark,
            high_contrast: SystemContrast::enabled(cx),
            toolbar: crate::toolbar::Toolbar::new(toolbar_focus),
            tab_reorder: Default::default(),
            switcher: None,
            host_sessions,
            switches: SwitchState::default(),
            home_sync: crate::home_sync::HomeSyncState::default(),
            home_sync_seq: 0,
            home_sync_repair: Default::default(),
            started_via_cli_server,
            activity_panel: None,
            activity_sidebar: false,
            sidebar_activity: Default::default(),
            activity_focus: cx.focus_handle(),
            activity_sidebar_labels: false,
            forwards: Vec::new(),
            retired_open_forwards: Vec::new(),
            forward_cleanup_connection: None,
            forward_gate: Default::default(),
            ssh_ask: None,
            restored_ssh: None,
            pending_terminal_link: None,
            consent_seq: 0,
            activity_grouping: Default::default(),
            tab_menu: None,
            _tab_menu_keys: Self::intercept_tab_menu_keys(window, cx),
            _list_row_keys: Self::intercept_list_row_keys(window, cx),
            settings_window: None,
            server_version: None,
            onboarding_steps: HashMap::new(),
            onboarding_migration: HashMap::new(),
            onboarding_themes: Default::default(),
            onboarding_motion: Default::default(),
            opening: (role == WorkspaceRole::Normal && opening.is_some())
                .then(|| crate::onboarding::Opening::first_launch(first_run, animation, window, cx))
                .flatten(),
            onboarding_stops: None,
            onboarding_return: None,
            onboarding_done: None,
            role,
            quick_generation: None,
            first_run,
            falls_back: false,
            closes_with_session: ClosesWith::Never,
            launch_window: false,
            pending_attach: None,
            record_held: false,
            onboarding_agents: None,
            onboarding_agy: None,
            onboarding_agents_probing: false,
            onboarding_agents_installing: false,
        }
    }
}

use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, *};
use rex_core::{control, session};
use tokio::{runtime::Handle, sync::mpsc};

use super::{
    Attachment, Command, ExactOpening, Link, Msg, NotificationRaise, Opening, Toast, Workspace, WorkspaceRole,
    attach_failure,
    connection_receipt::{AttemptKey, AttemptKind, Transition as ReceiptTransition},
    file_transfer, host_sidebar,
    notifications::activate_notification_window,
    pane_focus::FocusOrder,
    presenter_window, remote_control,
    switching::{PendingHostSwitch, SwitchIntent, same_in_flight_target},
    tiled_drag, workspace_windows,
};

/// A window reopening a remote host that couldn't be reached, while it
/// tries This Computer instead.
pub(super) struct RestoreFallback {
    pub(super) seq: u64,
    pub(super) host_name: String,
    /// Why the host couldn't be reached, shown if This Computer can't be
    /// either.
    pub(super) failure: attach_failure::StartupFailure,
}

pub(super) const HOST_SWITCH_TIMEOUT: Duration = Duration::from_secs(12);
/// An SSH host may first need to log in and set up its forward.
pub(super) const SSH_HOST_SWITCH_TIMEOUT: Duration = Duration::from_secs(12 + rex_core::ssh::SETUP_TIMEOUT.as_secs());

/// Uses the host's display label, not the address or any connection details from the error.
pub fn host_switch_error_toast(host_name: &str, error: &rex_core::session::HostSwitchError) -> String {
    match error {
        rex_core::session::HostSwitchError::SessionGone { label, .. } => {
            format!("Session “{label}” on {host_name} no longer exists")
        }
        rex_core::session::HostSwitchError::Connect(err) => {
            format!("Could not connect to {host_name}: {}", err.label())
        }
        rex_core::session::HostSwitchError::FolderCheckTimedOut => {
            "The default folder check timed out. No session was created.".into()
        }
        rex_core::session::HostSwitchError::CreateFailed => format!("Could not create session on {host_name}"),
        rex_core::session::HostSwitchError::CreateUnconfirmed => {
            format!("{host_name} did not confirm the new session (outcome unknown)")
        }
        rex_core::session::HostSwitchError::OpenCreatedSessionFailed => {
            format!("Session created on {host_name}, but could not open it")
        }
        rex_core::session::HostSwitchError::NewTabFailed => format!("Could not create tab on {host_name}"),
        rex_core::session::HostSwitchError::NewTabUnconfirmed => {
            format!("{host_name} did not confirm the new tab (outcome unknown)")
        }
        rex_core::session::HostSwitchError::TabGone { .. } => format!("That tab on {host_name} has closed or moved."),
        rex_core::session::HostSwitchError::FocusFailed => format!("Could not select the tab on {host_name}"),
        rex_core::session::HostSwitchError::AttachFailed => format!("Could not open session on {host_name}"),
    }
}

fn ssh_window_addresses<'a>(
    active: Option<&'a str>,
    pending: Option<&'a str>,
    local: &str,
    settings: &crate::settings::Settings,
) -> [Option<&'a str>; 2] {
    use rex_core::server::same_server;
    let pending = pending.filter(|address| {
        !settings.is_host_paused(address)
            && (same_server(local, address) || settings.remote_hosts.iter().any(|h| same_server(&h.address, address)))
    });
    [active, pending].map(|address| address.map(str::trim).filter(|address| address.starts_with("ssh://")))
}

/// `own` supplies addresses for the window being updated: it cannot be read
/// through its handle, and a closing or replaced workspace is not a consumer.
pub(super) fn prune_ssh_tunnels(
    rt: &Handle,
    skip: Option<WindowId>,
    own: impl IntoIterator<Item = String>,
    mut has_sidebar: bool,
    settings: &crate::settings::Settings,
    cx: &App,
) {
    let mut keep: Vec<_> = own.into_iter().collect();
    for window in workspace_windows(cx).into_iter().filter(|w| Some(w.window_id()) != skip) {
        if let Ok(ws) = window.read(cx) {
            has_sidebar |= ws.settings.toolbar_layout.has_sidebar();
            keep.extend(ws.ssh_keep_addresses(settings).into_iter().flatten().map(str::to_owned));
        }
    }
    keep.extend(crate::sidebar_ssh::keep_configured(&settings.remote_hosts, has_sidebar, &keep));
    keep.extend(crate::quick_terminal::kept_forward(settings));
    rt.spawn(async move { rex_core::ssh::close_others(&keep).await });
}

/// Drop unused probe forwards without interrupting active or in-progress switches.
pub fn prune_all_ssh_tunnels(rt: &Handle, settings: &crate::settings::Settings, cx: &App) {
    prune_ssh_tunnels(rt, None, [], false, settings, cx);
}

impl Workspace {
    /// A window on a host already attached to. `fallback` is the toast of a
    /// window opened on This Computer because the host it was reopening
    /// couldn't be reached.
    #[allow(clippy::too_many_arguments)]
    fn from_attached(
        rt: Handle,
        local_server: String,
        attached: rex_core::session::AttachedHost,
        remote_control_host: Option<crate::settings::remote_control::HostIdentity>,
        list_at: Instant,
        mut sidebar: host_sidebar::Handoff,
        fallback: Option<String>,
        intent: SwitchIntent,
        launch_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut ws = Self::build_base(
            rt,
            local_server,
            attached.server,
            std::mem::take(&mut sidebar.picker),
            None,
            false,
            window,
            cx,
        );
        ws.launch_window = launch_window;
        ws.remote_control.pin_host(remote_control_host);
        ws.restore_host_sidebar(sidebar, window, cx);
        if let Some(text) = fallback {
            ws.record_held = true;
            ws.toast(text, true);
        }
        ws.finish_attached(
            Attachment {
                quick: None,
                connection: attached.connection,
                instance_id: attached.instance_id,
                ctl: attached.ctl,
                events: attached.events,
                session_id: attached.session_id,
                view: attached.view,
                sessions: attached.sessions,
                seq: attached.seq,
                list_at,
            },
            cx,
        );
        if intent == SwitchIntent::Chosen {
            ws.unread_hold = Default::default();
        }
        ws.take_unseen();
        ws
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_host_switch_ready(
        &mut self,
        seq: u64,
        host_name: String,
        attached: session::AttachedHost,
        list_at: Instant,
        attach_outcome: Option<session::AttachOutcome>,
        folder_notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self
            .switches
            .exact_host_disconnected(seq, || attached.ctl.is_up() && attached.ctl.connection() == attached.connection)
        {
            attached.ctl.close();
            self.on_msg(
                Msg::HostSwitchFailed {
                    seq,
                    canonical: rex_core::server::canonical_address(&attached.server),
                    host_name,
                    error: session::HostSwitchError::Connect(control::ProbeError::Unavailable),
                    attach_outcome,
                },
                cx,
            );
            return;
        }
        let Some(mut pending) = self.switches.take_host(seq) else {
            attached.ctl.close();
            return;
        };
        if self.transfer_exit_pending(cx) {
            self.connection_receipt.fail_attempt(AttemptKey::Host(seq), attach_outcome, false);
            attached.ctl.close();
            return;
        }
        let intent = pending.intent;
        let notification_raise = pending.notification_raise;
        let sidebar_close = pending.sidebar_close.take();
        let fallback = self.switches.finish_host_fallback(|f| f.seq == seq);
        let paused = self.settings.is_host_paused(&attached.server);
        // A disconnect during preflight reaches the current workspace before the new one subscribes.
        let disconnected = crate::host_link::is_disconnected(&attached.server);
        let remote_control_host = pending.remote_control_host.take();
        let same_host_identity = remote_control::read_settings().is_some_and(|settings| {
            settings.remote_control_source(&self.local_server, &attached.server) == remote_control_host
        });
        let stale_cycle = self.switches.cycle_host == Some(seq)
            && (!rex_core::server::same_server(&pending.address, &attached.server)
                || !matches!(&pending.target, session::HostTarget::ExactSession { id, .. } if *id == attached.session_id)
                || !self.cycle_target_available(
                    &rex_core::server::canonical_address(&attached.server),
                    &attached.session_id,
                ));
        if !self.is_configured_target(&attached.server)
            || stale_cycle
            || !same_host_identity
            || paused
            || disconnected
            || (notification_raise.is_some() && self.file_transfer.needs_host_change_confirmation())
        {
            self.connection_receipt.fail_attempt(AttemptKey::Host(seq), attach_outcome, false);
            attached.ctl.close();
            match notification_raise {
                Some(NotificationRaise::OnFinish) => self.defer_notification_activation(cx),
                Some(NotificationRaise::Requested) => self.badge_front_changed(cx),
                None => self.toast(
                    if paused {
                        format!("Host “{host_name}” is paused")
                    } else if disconnected {
                        format!("Host “{host_name}” is disconnected")
                    } else if !same_host_identity {
                        format!("Host “{host_name}” changed while connecting")
                    } else if stale_cycle {
                        format!("That session on {host_name} is no longer available.")
                    } else {
                        format!("Host “{host_name}” was removed")
                    },
                    true,
                ),
            }
            if let Some(f) = fallback {
                self.control_state.startup_failed(f.failure.fallback_failed());
            }
            self.reconcile_switcher_hosts(cx);
            self.prune_unused_ssh_tunnels(cx);
            cx.notify();
            return;
        }
        let fallback =
            fallback.map(|f| format!("Could not connect to {}, so This Computer opened instead", f.host_name));
        let sidebar = self.take_host_sidebar(&attached.server);
        self.stop_transfer(true, cx);
        // Forwards belong to the old host's session.
        self.stop_all_forwards();
        self.drop_script_questions();
        // Taken first, so a close question still being prepared can't open over the new host.
        if let Some(ctl) = self.control_state.take_for_disconnect() {
            ctl.close();
        }
        let settings = self.settings_window.take();
        let settings_source = cx.entity_id();
        let rt = self.rt.clone();
        let local_server = self.local_server.clone();
        let win_handle = self.surface.window_handle.downcast::<Workspace>().expect("workspace window");
        let source = cx.entity_id();
        let mut attached = Some(attached);
        cx.defer(move |cx| {
            let _ = win_handle.update(cx, |ws, window, cx| {
                if cx.entity_id() == source
                    && let Some(att) = attached.take()
                {
                    let transfer_notice = ws.take_transfer_notice(cx);
                    let me = window.window_handle().window_id();
                    prune_ssh_tunnels(
                        &rt,
                        Some(me),
                        [att.server.trim().to_owned()],
                        ws.settings.toolbar_layout.has_sidebar(),
                        &ws.settings,
                        cx,
                    );
                    // Remember a committed host switch even if Diagnostics did not sample it.
                    let diagnostics_destination_epoch = ws.diagnostics_destination_epoch + 1;
                    let launch_window = ws.launch_window;
                    let image_paste = ws.image_paste.clone();
                    let file_choice = ws.file_choice.take();
                    let released_drop = ws.take_retired_file_drop();
                    let question_notices = std::mem::take(&mut ws.question_notices);
                    ws.connection_receipt.clear();
                    ws.retire_presenters(cx);
                    window.replace_root(cx, move |window, cx| {
                        let mut ws = Workspace::from_attached(
                            rt,
                            local_server,
                            att,
                            remote_control_host,
                            list_at,
                            sidebar,
                            fallback,
                            intent,
                            launch_window,
                            window,
                            cx,
                        );
                        ws.image_paste = image_paste;
                        ws.file_choice = file_choice;
                        ws.released_drop = released_drop;
                        ws.question_notices = question_notices;
                        let source = cx.entity();
                        if let Some(handle) = settings
                            && handle
                                .update(cx, |sw, settings_window, cx| {
                                    if !sw.shortcut_source_is(settings_source) {
                                        return false;
                                    }
                                    // Edit Host targets a saved host, not the workspace's active server.
                                    if !sw.is_editing_host() && !sw.inspecting_shortcuts() {
                                        settings_window.remove_window();
                                        return false;
                                    }
                                    sw.set_shortcut_source(&source, &ws, cx);
                                    sw.follow_workspace(ws.endpoint(), ws.report(window), cx);
                                    true
                                })
                                .unwrap_or(false)
                        {
                            ws.settings_window = Some(handle);
                        }
                        ws.restore_transfer_notice(transfer_notice, cx);
                        if let Some(notice) = folder_notice {
                            ws.toast_wrapped(notice, false);
                        }
                        ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                        if let Some((session, tab)) = sidebar_close
                            && session == ws.shown_id()
                        {
                            ws.command(Command::CloseTab(tab), cx);
                        }
                        ws
                    });
                    ws.expire_close_prompt(window, cx);
                    if notification_raise == Some(NotificationRaise::OnFinish) {
                        activate_notification_window(window, cx);
                    }
                }
            });
            if let Some(att) = attached.take() {
                att.ctl.close();
            }
        });
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_host_switch_failed(
        &mut self,
        seq: u64,
        canonical: String,
        host_name: String,
        error: session::HostSwitchError,
        attach_outcome: Option<session::AttachOutcome>,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.switches.take_host(seq) else { return };
        self.connection_receipt.fail_attempt(
            AttemptKey::Host(seq),
            attach_outcome,
            matches!(error, session::HostSwitchError::SessionGone { .. }),
        );
        match pending.notification_raise {
            Some(NotificationRaise::OnFinish) => self.defer_notification_activation(cx),
            Some(NotificationRaise::Requested) => self.badge_front_changed(cx),
            None => {}
        }
        if pending.notification_raise.is_some()
            && matches!(error, session::HostSwitchError::FocusFailed | session::HostSwitchError::SessionGone { .. })
        {
            self.prune_unused_ssh_tunnels(cx);
            return;
        }
        if self.switches.pause_fallback.take() == Some(seq) {
            return;
        }
        if let Some(f) = self.switches.restore_fallback.take_if(|f| f.seq == seq) {
            self.control_state.startup_failed(f.failure.fallback_failed());
            cx.notify();
            return;
        }
        self.report_host_switch_failure(&pending, &canonical, &host_name, &error, cx);
        cx.notify();
    }

    /// Drops this window's connection to its host, leaving nothing to draw
    /// until something connects again.
    pub(super) fn drop_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.control_events = None;
        self.reset_pane_hosts(None);
        self.presenters_transition(presenter_window::Transition::Gone, cx);
        if !self.has_chosen_host_switch() {
            self.connection_receipt.supersede(AttemptKind::Host);
            self.switches.cancel_host_with_restore_fallback();
        }
        self.connection_receipt.supersede(AttemptKind::Startup);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.supersede(AttemptKind::Session);
        self.switches.pause_fallback = None;
        self.switches.deferred_reopen = None;
        if let Some(pending) = &mut self.pending_attach {
            pending.suspend();
        }
        self.host_sessions.cancel_in_flight();
        self.drop_script_questions();
        self.close_resume_card(window, cx);
        self.close_switcher(window, cx);
        self.dismiss_palette(window, cx);
        self.close_tab_menu(cx);
        self.tab_reorder.disconnect();
        self.tab_transfers = Default::default();
        self.clear_geometry_drags();
        self.clear_shelf_tabs();
        self.sidebar_control_since = None;
        self.clipboard_binding = None;
        if let Some(ctl) = self.control_state.take_for_disconnect() {
            ctl.close();
        }
        self.clear_shortcut_sequence();
        self.connection_receipt.observe(ReceiptTransition::Disconnected, cx);
        self.ordered_tx = None;
        self.block_calls = Default::default();
        self.pane_drop_methods = None;
        self.pane_drop_pending = Default::default();
        self.for_each_surface(|ws| ws.surface.tiled_drop_presentation = tiled_drag::Presentation::default());
        self.reset_navigation();
        self.focus_order = FocusOrder::default();
        self.attachments = None;
        self.input = None;
        self.switches.attempt = None;
        self.recover_switch_input(false, cx);
        self.switches.choose();
        self.retain_key_releases(None);
        self.retire_pane_gestures(|_| true);
        self.terminals.disconnect_here();
        self.theme_delivery.suspend();
    }

    pub(super) fn reopen_host(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx)
            || self.confirm_transfer_host_change(file_transfer::HostChange::Reopen(opening.clone()), window, cx)
        {
            return;
        }
        let paused = matches!(self.status(), Link::Paused { .. });
        let reconnect = self.status().can_reconnect_here();
        if !paused && !reconnect {
            return;
        }
        self.choose_switch_target();
        // Claim the reopen before saving: adopting a merged host edit can also try to resume it.
        self.control_state.begin_retry();
        if paused && self.settings.set_host_paused(self.control_state.endpoint(), false) {
            self.save_settings(window, cx);
            if !matches!(self.status(), Link::Connecting) {
                return;
            }
        }
        if reconnect {
            crate::host_link::reconnect(self.endpoint());
            let canonical = rex_core::server::canonical_address(self.endpoint());
            self.reset_sidebar_host_backoff(&canonical);
        }
        use attach_failure::{PendingAttach, RetryTarget};
        if let Some(target) = self.pending_attach.as_ref().and_then(PendingAttach::target) {
            if matches!(opening, Opening::Exact(_)) {
                self.resume_initial_attach(RetryTarget::Original(opening), cx);
                return;
            }
            if !matches!(target, RetryTarget::Original(Opening::Exact(_))) {
                self.resume_initial_attach(target, cx);
                return;
            }
            // An ordinary reopen must not replay an explicit focus interrupted by disconnect.
            self.pending_attach = None;
        }
        let old_root = cx.entity();
        let (rt, local_server, server, cli) =
            (self.rt.clone(), self.local_server.clone(), self.endpoint().to_owned(), self.started_via_cli_server);
        let reopen = self.navigation;
        self.switches.deferred_reopen = Some(reopen);
        let launch_window = self.launch_window;
        let diagnostics_destination_epoch = self.diagnostics_destination_epoch;
        let image_paste = self.image_paste.clone();
        window.defer(cx, move |window, cx| {
            let handoff = old_root.update(cx, |ws, cx| {
                if ws.switches.deferred_reopen != Some(reopen) || !matches!(ws.status(), Link::Connecting) {
                    return None;
                }
                ws.switches.deferred_reopen = None;
                ws.drop_script_questions();
                ws.connection_receipt.clear();
                ws.retire_presenters(cx);
                Some((
                    ws.take_transfer_notice(cx),
                    std::mem::take(&mut ws.question_notices),
                    ws.file_choice.take(),
                    ws.take_retired_file_drop(),
                    ws.switches.take_startup_exact(None),
                    ws.surface.float_shelf.take_presentation(),
                ))
            });
            let Some((transfer_notice, question_notices, file_choice, released_drop, choice, presentation)) = handoff
            else {
                return;
            };
            window.replace_root(cx, move |window, cx| {
                let mut ws =
                    Self::build_base(rt, local_server, server, Default::default(), Some(&opening), cli, window, cx);
                ws.launch_window = launch_window;
                ws.start_opening(opening);
                if let Some(choice) = choice
                    && let Some(id) = ws.pending_attach.as_ref().and_then(PendingAttach::active_id)
                {
                    ws.switches.hold_startup_exact(Some(id), choice);
                }
                ws.image_paste = image_paste;
                ws.file_choice = file_choice;
                ws.released_drop = released_drop;
                ws.question_notices = question_notices;
                ws.diagnostics_destination_epoch = diagnostics_destination_epoch;
                ws.surface.float_shelf = presentation;
                ws.restore_transfer_notice(transfer_notice, cx);
                ws
            });
        });
    }

    pub(super) fn start_pre_flight_switch(
        &mut self,
        server: String,
        host_name: String,
        target: session::HostTarget,
        intent: SwitchIntent,
    ) -> u64 {
        self.clear_shortcut_sequence();
        let seq = self.switches.next_host_seq();
        self.connection_receipt.start_attempt(AttemptKey::Host(seq));
        let is_ssh = server.trim().starts_with("ssh://");
        if intent == SwitchIntent::Chosen && (is_ssh || !matches!(target, session::HostTarget::ExactPane { .. })) {
            self.show_host_switch_progress(seq, &host_name);
        }
        let canonical = rex_core::server::canonical_address(&server);
        let address = server.clone();
        let tx = self.msg_tx.clone();
        let client_label = self.settings.client_label.clone();
        let display_name = host_name;
        let attach_target = target.clone();
        let remote_control_host = self.settings.remote_control_source(&self.local_server, &server);
        let argv = self.startup_argv(&server);
        let folder = self.new_session_folder(&server);
        let handle = self.rt.spawn(async move {
            let label = (!client_label.trim().is_empty()).then_some(client_label.trim());
            let limit = if is_ssh { SSH_HOST_SWITCH_TIMEOUT } else { HOST_SWITCH_TIMEOUT };
            let list_at = Instant::now();
            let mut attach_outcome = None;
            let mut folder_notice = None;
            let shell = session::HostShell {
                argv: argv.as_deref(),
                new_session_cwd: folder.as_deref().map(|folder| {
                    let notice = &mut folder_notice;
                    Box::pin(async move {
                        let (cwd, fallback) = super::shell_creation::resolve_new_session_folder(Some(folder)).await;
                        *notice = fallback;
                        cwd
                    }) as _
                }),
            };
            match session::connect_host_target_with_shell(
                &server,
                "rex-gui",
                label,
                attach_target,
                limit,
                shell,
                &mut attach_outcome,
            )
            .await
            {
                Ok(attached) => {
                    if let Err(mpsc::error::SendError(Msg::HostSwitchReady { attached, .. })) =
                        tx.send(Msg::HostSwitchReady {
                            seq,
                            host_name: display_name,
                            attached,
                            list_at,
                            attach_outcome,
                            folder_notice,
                        })
                    {
                        attached.ctl.close();
                    }
                }
                Err(error) => {
                    let _ = tx.send(Msg::HostSwitchFailed {
                        seq,
                        canonical,
                        host_name: display_name,
                        error,
                        attach_outcome,
                    });
                }
            }
        });
        self.switches.host = Some(PendingHostSwitch {
            seq,
            address,
            remote_control_host,
            target,
            intent,
            handle,
            sidebar_close: None,
            notification_raise: None,
        });
        seq
    }

    fn show_host_switch_progress(&mut self, seq: u64, host_name: &str) {
        if !self.toast.as_ref().is_some_and(|toast| toast.host_switch_seq == Some(seq)) {
            self.toast = Some(Toast {
                host_switch_seq: Some(seq),
                ..Toast::message(format!("Connecting to {host_name}…"), false)
            });
        }
    }

    pub(super) fn cancel_host_switch(&mut self) {
        self.connection_receipt.supersede(AttemptKind::Host);
        self.switches.cancel_host();
    }

    pub fn pause_active_connection(&mut self, host_name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx) {
            return;
        }
        let resume_session = (!self.shown_id().is_empty()).then(|| self.shown_id().to_owned());
        self.drop_connection(window, cx);
        self.control_state.pause(host_name, resume_session);
        self.prune_unused_ssh_tunnels(cx);
        let removed = !self.is_configured_target(self.endpoint());
        if removed {
            self.stop_all_forwards();
        }
        self.reset_sidebar_hosts();
        if self.role != WorkspaceRole::Quick
            && !self.pending_attach.as_ref().is_some_and(|pending| pending.transferred)
            && !self.has_chosen_host_switch()
            && (removed || !self.started_via_cli_server)
            && !rex_core::server::same_server(self.endpoint(), &self.local_server)
        {
            let seq = self.start_pre_flight_switch(
                self.local_server.clone(),
                "This Computer".to_owned(),
                session::HostTarget::Default,
                SwitchIntent::Automatic,
            );
            self.switches.pause_fallback = Some(seq);
        }
        cx.notify();
    }

    /// Settings > Remote Hosts connected to or disconnected from a host.
    /// Observers of that host stop or start, and a window showing it closes
    /// or opens its connection.
    pub(super) fn host_links_changed(&mut self, cx: &mut Context<Self>) {
        // A probe already in flight would dial a host that has just been
        // disconnected, so it is dropped like a paused host's.
        for h in &self.settings.remote_hosts {
            if crate::host_link::is_disconnected(&h.address) {
                self.host_sessions.cancel_host(&rex_core::server::canonical_address(&h.address));
            }
        }
        self.reset_sidebar_hosts();
        if self.switcher.is_some() {
            self.switcher_clamp_selection(cx);
        }
        let Some(handle) = self.surface.window_handle.downcast::<Workspace>() else {
            cx.notify();
            return;
        };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |ws, window, cx| ws.apply_host_link(window, cx));
        });
        cx.notify();
    }

    /// Acts on the disconnect (or reconnect) of the host this window shows.
    fn apply_host_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.pending_restart() {
            self.check_restart_host(&target, window, cx);
        } else if crate::host_link::is_disconnected(self.endpoint()) {
            self.disconnect_here(window, cx);
        } else if matches!(self.status(), Link::Disconnected { .. }) && self.is_configured_target(self.endpoint()) {
            self.reconnect_here(None, window, cx);
        }
    }

    /// Closes this window's connection to its host and keeps the window on
    /// it, waiting to be connected again. Unlike a pause it doesn't move the
    /// window to This Computer: the host is still listed and one click away.
    fn disconnect_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfer_exit_pending(cx) || matches!(self.status(), Link::Paused { .. } | Link::Disconnected { .. }) {
            return;
        }
        let host_name = self.settings.host_name(self.endpoint()).unwrap_or_else(|| "Remote host".to_owned());
        let resume_session = (!self.shown_id().is_empty()).then(|| self.shown_id().to_owned());
        // A forward needs the connection it was made over, so it ends before
        // the connection does.
        self.stop_all_forwards();
        self.drop_connection(window, cx);
        self.control_state.disconnect_here(host_name, resume_session);
        self.prune_unused_ssh_tunnels(cx);
        self.reset_sidebar_hosts();
        cx.notify();
    }

    fn reconnect_here(&mut self, exact: Option<ExactOpening>, window: &mut Window, cx: &mut Context<Self>) {
        let resume_session = match self.status() {
            Link::Disconnected { resume_session, .. } => resume_session.clone(),
            Link::Failed(control::Disconnect::DevicePolicy) => {
                (!self.shown_id().is_empty()).then(|| self.shown_id().to_owned())
            }
            _ => return,
        };
        let opening = match exact {
            _ if self.role == WorkspaceRole::Quick => Opening::QuickTerminal,
            Some(exact) => Opening::Exact(exact),
            None => resume_session.map_or(Opening::Pick(None), Opening::Restore),
        };
        self.reopen_host(opening, window, cx);
    }

    /// Reconnects this window to its host, for the banner's button.
    pub fn reconnect_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reconnect_here(None, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn observe_test_host_lost(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_event(rex_core::control::Event::Lost("fixture".into()), window, cx);
    }

    #[cfg(test)]
    pub(crate) fn observe_test_host_gone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_event(rex_core::control::Event::Gone("fixture".into()), window, cx);
    }

    pub fn resume_paused_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_configured_target(self.endpoint()) {
            return;
        }
        let Link::Paused { resume_session, .. } = self.status() else {
            return;
        };
        // A previously shown session may have closed while the host was paused.
        let opening = match self.role {
            WorkspaceRole::Quick => Opening::QuickTerminal,
            WorkspaceRole::Normal => resume_session.clone().map_or(Opening::Pick(None), Opening::Restore),
        };
        self.reopen_host(opening, window, cx);
    }

    /// Connects to `server` and resolves `target` before replacing this window,
    /// keeping the active workspace intact if connecting, creating, or attaching fails.
    pub fn switch_host_to(
        &mut self,
        server: String,
        host_name: String,
        target: rex_core::session::HostTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_host_with_close(server, host_name, target, None, window, cx);
    }

    pub(super) fn switch_host_with_close(
        &mut self,
        server: String,
        host_name: String,
        target: session::HostTarget,
        sidebar_close: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.role == WorkspaceRole::Quick || self.transfer_exit_pending(cx) {
            return;
        }
        let host_name = crate::host_picker::redacted_endpoint_label(&server).unwrap_or(host_name);
        let same_host = rex_core::server::same_server(&server, self.endpoint());
        let paused =
            self.settings.is_host_paused(&server) || (same_host && matches!(self.status(), Link::Paused { .. }));
        if !paused
            && let Some(pending) = self.switches.host.as_mut().filter(|pending| {
                rex_core::server::same_server(&pending.address, &server)
                    && same_in_flight_target(&pending.target, &target)
            })
        {
            pending.sidebar_close = sidebar_close;
            let seq = pending.seq;
            // A repeat selection reconnects the host without submitting the request twice.
            if crate::host_link::reconnect(&server) {
                self.reset_sidebar_host_backoff(&rex_core::server::canonical_address(&server));
            }
            self.show_host_switch_progress(seq, &host_name);
            cx.notify();
            return;
        }
        if !same_host
            && !paused
            && self.confirm_transfer_host_change(
                file_transfer::HostChange::Switch {
                    server: server.clone(),
                    host_name: host_name.clone(),
                    target: target.clone(),
                    sidebar_close: sidebar_close.clone(),
                },
                window,
                cx,
            )
        {
            return;
        }
        if same_host && self.status().can_reconnect_here() {
            // Choosing the host it shows is one way to connect to it again.
            self.reconnect_here(ExactOpening::from_target(&target), window, cx);
            cx.notify();
            return;
        }
        if same_host
            && matches!(self.status(), Link::Connecting)
            && let Some(exact) = ExactOpening::from_target(&target)
        {
            let id = self.pending_attach.as_ref().and_then(attach_failure::PendingAttach::active_id);
            if id.is_some() || self.switches.deferred_reopen.is_some() {
                self.choose_switch_target();
                self.switches.hold_startup_exact(id, exact);
                cx.notify();
                return;
            }
        }
        if same_host {
            if matches!(self.status(), Link::Paused { .. }) {
                return;
            }
            let connected = self.is_connected();
            match target {
                rex_core::session::HostTarget::Default => {
                    self.choose_switch_target();
                }
                rex_core::session::HostTarget::ExactSession { id, .. } => {
                    if connected {
                        self.switch_to(id);
                    } else {
                        self.toast(format!("Not connected to {host_name}"), true);
                    }
                }
                rex_core::session::HostTarget::ExactTab { id, window, .. } => {
                    if connected {
                        self.switch_to_tab(id, Some(window));
                    } else {
                        self.toast(format!("Not connected to {host_name}"), true);
                    }
                }
                rex_core::session::HostTarget::ExactPane { id, block, .. } => {
                    if connected {
                        self.switch_to_exact_pane(id, block);
                    }
                }
                rex_core::session::HostTarget::NewTabIn { id, .. } => self.new_tab_in(id, cx),
                rex_core::session::HostTarget::CreateSession(Some(name)) => {
                    if connected {
                        self.create_session(name);
                    } else {
                        self.toast(format!("Not connected to {host_name}"), true);
                    }
                }
                rex_core::session::HostTarget::CreateSession(None) => {
                    if connected {
                        self.new_session();
                    } else {
                        self.toast(format!("Not connected to {host_name}"), true);
                    }
                }
            }
            cx.notify();
            return;
        }
        self.choose_switch_target();
        if paused {
            self.toast(format!("Host “{host_name}” is paused"), true);
            cx.notify();
            return;
        }
        // Switching to a host that was disconnected from Settings connects
        // to it, and lets every window observe it again.
        crate::host_link::reconnect(&server);
        self.reset_sidebar_host_backoff(&rex_core::server::canonical_address(&server));
        self.close_resume_card(window, cx);
        self.start_pre_flight_switch(server, host_name, target, SwitchIntent::Chosen);
        if let Some(pending) = self.switches.host.as_mut() {
            pending.sidebar_close = sidebar_close;
        }
        cx.notify();
    }

    /// Points this window at another server: pre-flights the connection and
    /// opens the first session on `server`.
    pub fn switch_host(&mut self, server: String, window: &mut Window, cx: &mut Context<Self>) {
        let host_name = self.settings.host_name(&server).unwrap_or_else(|| {
            if rex_core::server::same_server(&server, &self.local_server) {
                "This Computer".to_owned()
            } else {
                "Remote Host".to_owned()
            }
        });
        self.switch_host_to(server, host_name, session::HostTarget::Default, window, cx);
    }

    fn ssh_keep_addresses(&self, settings: &crate::settings::Settings) -> [Option<&str>; 2] {
        let active = matches!(self.status(), Link::Connecting | Link::Up | Link::Lost(_) | Link::Restored(_))
            .then_some(self.endpoint());
        let pending = self.switches.host.as_ref().map(|switch| switch.address.as_str());
        ssh_window_addresses(active, pending, &self.local_server, settings)
    }

    pub(super) fn prune_after_close(&mut self, cx: &App) {
        // A closing window can stop receiving input before the ordered worker stops.
        self.cancel_geometry_capture();
        self.switches.host = None;
        prune_ssh_tunnels(&self.rt, Some(self.surface.window_handle.window_id()), [], false, &self.settings, cx);
    }

    pub(crate) fn prune_unused_ssh_tunnels(&self, cx: &App) {
        let own = self.ssh_keep_addresses(&self.settings).into_iter().flatten().map(str::to_owned);
        prune_ssh_tunnels(
            &self.rt,
            Some(self.surface.window_handle.window_id()),
            own,
            self.settings.toolbar_layout.has_sidebar(),
            &self.settings,
            cx,
        );
    }

    pub(super) fn report_host_switch_failure(
        &mut self,
        pending: &PendingHostSwitch,
        canonical: &str,
        host_name: &str,
        error: &session::HostSwitchError,
        cx: &mut Context<Self>,
    ) {
        match error {
            rex_core::session::HostSwitchError::TabGone { revision } => {
                if let session::HostTarget::ExactTab { id, window, .. } = &pending.target {
                    self.sidebar_tab_missing(canonical, id, window, *revision);
                }
            }
            rex_core::session::HostSwitchError::FocusFailed => {
                self.retry_sidebar_host(canonical);
            }
            rex_core::session::HostSwitchError::SessionGone { refreshed_sessions: Some(sessions), .. } => {
                self.sidebar_sessions_confirmed(canonical, sessions);
                self.retry_sidebar_host(canonical);
                self.host_sessions.set_loaded(canonical, sessions.clone(), Instant::now())
            }
            rex_core::session::HostSwitchError::Connect(probe_err) => {
                self.host_sessions.set_failed(canonical, *probe_err, Instant::now());
            }
            _ => {}
        }
        self.toast(host_switch_error_toast(host_name, error), true);
        if self.switcher.as_ref().is_some_and(|s| !s.reveal.closing) {
            self.switcher_clamp_selection(cx);
        }
    }
}

#[cfg(test)]
mod tests;

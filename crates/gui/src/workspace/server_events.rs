//! Routes control connection events to the shown session, the other sessions
//! and the connection's own state.

use std::time::{Duration, Instant};

use gpui_kit::{Context, Window};
use rex_core::{
    control::{self, Control},
    session,
};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::motion::{Feel, Spring};

use super::{
    AttemptKey, AttemptKind, Back, Handshake, Link, Msg, RESTORED, ReceiptTransition, Workspace, WorkspaceRole,
    badge_sources, clipboard, presenter_window, read_activity,
};

impl Workspace {
    pub(super) fn dispatch_control_event(
        &mut self,
        ev: control::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let gone = matches!(ev, control::Event::Gone(_));
        let relevant = badge_sources::badge_event(&ev);
        self.on_event(ev, window, cx);
        if relevant {
            self.badge_front_changed(cx);
        }
        !gone
    }

    pub(super) fn on_event(&mut self, ev: control::Event, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.status(), Link::Paused { .. }) {
            return;
        }
        if matches!(ev, control::Event::Lost(_) | control::Event::Gone(_)) {
            self.discard_action_keys();
            self.invalidate_path_browser(window, cx);
        }
        match ev {
            control::Event::Server { connection, seq, event, received_at } => match event["type"].as_str() {
                Some("client_prompt_requested") => {
                    self.prompt_requested(connection, &event["payload"], received_at, window, cx);
                }
                Some("client_prompt_ended") => self.prompt_ended(connection, &event["payload"], cx),
                Some("client_perform_requested") => self.perform_requested(connection, &event["payload"], cx),
                Some("client_call_requested") => {
                    if let Some(ctl) = self.installed_control()
                        && let Some(reply) = rex_core::prompt::decline_interactive_request(
                            &event,
                            "This client does not support cross-server calls.",
                        )
                    {
                        drop(ctl.request_on_connection(connection, "client.reply", reply));
                    }
                }
                Some("event_dropped") => self.recover_dropped_event(connection, seq, &event, cx),
                _ => {
                    if self.current_control(connection) {
                        self.note_repair_event(seq, &event);
                    }
                    self.forward_port_event(connection, seq, &event);
                    self.on_server_event(seq, &event, (connection, received_at, window), cx);
                }
            },
            control::Event::Lost(why) => {
                self.clear_shortcut_sequence();
                self.note_sidebar_control_lost();
                self.connection_receipt.observe(ReceiptTransition::Lost, cx);
                self.reset_navigation();
                self.drop_script_questions();
                // The socket can already be back before the workspace drains this event.
                let live = self.installed_control().filter(|ctl| ctl.is_up()).map(Control::connection);
                self.retain_key_releases(live);
                self.clear_geometry_drags();
                self.clear_shelf_tabs();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                if !matches!(self.status(), Link::Lost(_)) {
                    self.link_chip = crate::chrome::LinkChip::lost(cx.background_executor().now());
                }
                self.control_state.lost(why);
                self.reset_pane_hosts(None);
                self.presenters_transition(presenter_window::Transition::Lost, cx);
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                self.restored_expiry = None;
            }
            control::Event::Back { resumed, connection } => self.on_back(connection, resumed, cx),
            control::Event::Gone(why) => {
                self.clear_shortcut_sequence();
                self.clipboard_binding = None;
                self.connection_receipt.observe(ReceiptTransition::Gone, cx);
                self.connection_receipt.supersede(AttemptKind::Session);
                self.connection_receipt.supersede(AttemptKind::Recovery);
                self.retire_pane_gestures(|_| true);
                self.clear_geometry_drags();
                self.reset_navigation();
                self.drop_script_questions();
                self.retain_key_releases(None);
                self.clear_shelf_tabs();
                self.theme_delivery.suspend();
                self.suspend_open_forwards();
                self.switches.cancel_session();
                self.control_state.gone(why);
                self.control_events = None;
                self.reset_pane_hosts(None);
                self.presenters_transition(presenter_window::Transition::Gone, cx);
                self.recover_switch_input(false, cx);
                self.show_pending_create_notices();
                self.retire_resume_if_moved();
                self.tab_reorder.disconnect();
                self.tab_transfers.connection_lost();
                if self.endpoint().trim().starts_with("ssh://") {
                    self.prune_unused_ssh_tunnels(cx);
                }
            }
        }
        cx.notify();
    }

    /// Events from every session arrive here. Only the shown session's
    /// change the tabs and panes; the others' change the list of sessions
    /// and their activity.
    pub(super) fn on_server_event(
        &mut self,
        seq: u64,
        ev: &Value,
        source: clipboard::Source<'_>,
        cx: &mut Context<Self>,
    ) {
        // A queued destruction from an old socket cannot close a restored Quick Terminal.
        if self.role == WorkspaceRole::Quick && ev["type"] == "session_destroyed" && !self.current_control(source.0) {
            return;
        }
        let before = self.sessions.entries.clone();
        let sessions_changed = self.sessions.apply(seq, ev);
        if sessions_changed {
            self.badge_list_at = Some(Instant::now());
            self.animate_sessions(&before);
            // A move shows as the row arriving in its new place.
            if ev["type"] == "session_moved"
                && let Some(id) = ev["payload"]["session_id"].as_str()
            {
                let row = self.session_rows.entry(id.to_owned()).or_insert_with(|| Spring::new(1.0, Feel::Move));
                row.snap(0.0);
                row.set(1.0);
            }
        }
        match ev["type"].as_str() {
            Some("keymap_changed") if self.current_control(source.0) => self.on_keymap_changed(ev),
            Some("block_creators_changed") if self.current_control(source.0) => {
                self.on_block_creators_changed(seq, ev, source.0)
            }
            Some("hosts_changed") => {
                if self.current_control(source.0) {
                    self.on_pane_hosts_changed(source.0, seq, ev, cx);
                }
                self.on_home_hosts_changed(ev, cx);
            }
            Some("tailscale_status_changed") => self.on_tailscale_status(ev, cx),
            Some("session_created") => {
                if let Some(id) = ev["payload"]["session"]["session_id"].as_str() {
                    // Undo Close brings a session back under its old IDs, so
                    // reads and events for its blocks count again.
                    self.activity.reopen_session(id);
                    if id != self.displayed.shown_id() {
                        self.request_session_view(id, u64::MAX);
                    }
                }
            }
            Some("session_destroyed") => {
                let id = ev["payload"]["session_id"].as_str().unwrap_or_default();
                // The shown one is still ending until the window has moved on.
                if self.displayed.mark_destroyed(id) {
                    self.presenters_transition(presenter_window::Transition::Destroyed, cx);
                    self.retire_tab_menu();
                    self.recover_switch_input(false, cx);
                    self.retire_pane_gestures(|_| true);
                    self.cancel_navigation_step();
                    self.clear_geometry_drags();
                    self.retain_key_releases(None);
                    self.retire_file_targets_if_moved();
                    self.retire_resume_if_moved();
                } else {
                    self.ending.remove(id);
                }
                self.activity.forget_session(id);
                self.session_outcomes.remove(id);
                self.tab_reorder.retain_pending(|session| session != id);
                self.attention.forget_session(id);
                self.displayed.forget_announcements(id);
                self.badge_views.remove(id);
                self.sidebar_state.forget_session(id);
                if self.role == WorkspaceRole::Quick && id == self.shown_id() && !id.is_empty() {
                    self.quick_session_destroyed(cx);
                    return;
                }
            }
            Some("session_event") => {
                let session = ev["payload"]["session_id"].as_str().unwrap_or_default();
                let inner = &ev["payload"]["event"];
                if inner["type"] == "creator_changed" && self.current_control(source.0) {
                    self.on_creator_changed(seq, source.0);
                }
                if inner["type"] == "block_closed"
                    && let Some(block) = inner["payload"]["block_id"].as_str()
                {
                    self.forwards.retain(|f| f.tunnel.block != block);
                }
                if inner["type"] == "session_view_changed" && !self.current_control(source.0) {
                    return;
                }
                if inner["type"] == "session_view_changed"
                    && let Some(rev) = inner["payload"]["revision"].as_u64()
                {
                    self.displayed.announce(session, rev);
                }
                if session == self.displayed.shown_id() {
                    self.on_shown_session_event(seq, inner, source, cx);
                } else {
                    self.on_other_session_event(seq, session, inner, cx);
                }
            }
            _ => {}
        }
        if sessions_changed || self.was_destroyed() {
            self.check_shown();
        }
    }

    pub(super) fn on_shown_session_event(
        &mut self,
        seq: u64,
        ev: &Value,
        source: clipboard::Source<'_>,
        cx: &mut Context<Self>,
    ) {
        match ev["type"].as_str() {
            Some("session_view_changed") => {
                let rev = ev["payload"]["revision"].as_u64().unwrap_or(u64::MAX);
                if rev > self.displayed.view_floor() {
                    if ev["payload"]["revision"].is_u64() {
                        self.refresh_announced_view();
                    } else {
                        self.refresh_view();
                    }
                }
            }
            Some("block_event") => self.on_block_event(seq, &ev["payload"], source, cx),
            Some("block_availability_changed") => self.on_block_availability(source.0, &ev["payload"], cx),
            Some("block_closed") => {
                if let Some(b) = ev["payload"]["block_id"].as_str() {
                    // The availability sync must see the closure before validating the undo origin.
                    self.terminals.control_closed(b);
                    self.forget_pane_availability(b);
                    self.retire_file_targets_if_moved();
                    self.retire_resume_if_moved();
                    self.terminals.forget_closed_mirror(b);
                    self.activity.forget(self.displayed.shown_id(), b);
                    for (tab, pending) in &mut self.outcomes {
                        pending.close_pane(b, tab);
                    }
                    self.for_each_surface(|ws| {
                        ws.close_tiled_source(b);
                        ws.surface.note_bounds.remove(b);
                    });
                    self.retire_pane_gestures(|block| block == b);
                    self.terminals.retire_follower(b);
                    self.theme_delivery.forget(b);
                    self.terminals.cancel_size_candidate(b);
                }
            }
            _ => {}
        }
    }

    /// Another session's program news goes to its row in the sidebar.
    /// Its bells and clipboard writes stay with it: they're about a screen
    /// nobody here is looking at.
    pub(super) fn on_other_session_event(&mut self, seq: u64, session: &str, ev: &Value, cx: &mut Context<Self>) {
        let previous = (ev["type"] == "window_label_changed").then(|| self.cached_title_targets(session));
        if let Some(rev) = self.sidebar_state.apply_other_session_event(session, ev) {
            self.request_session_view(session, rev);
        }
        if let Some(previous) = previous {
            self.load_new_sidebar_titles(session, &previous);
        }
        self.apply_other_session_activity(seq, session, ev, cx);
    }

    pub(super) fn on_block_event(
        &mut self,
        seq: u64,
        ev: &Value,
        source: clipboard::Source<'_>,
        cx: &mut Context<Self>,
    ) {
        let fields = &ev["payload"];
        match ev["name"].as_str() {
            Some("child_exited") => {
                if let Some(block) = ev["block_id"].as_str() {
                    self.ends.child_exited(block);
                    self.terminals.program_exited(block, fields["error"].as_str());
                    cx.notify();
                }
            }
            Some("clipboard_written") => self.on_clipboard_written(ev, source, cx),
            Some("desktop_notification") => self.on_shown_desktop_notification(ev, fields, cx),
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                self.on_shown_program_status(seq, ev, fields, name, cx);
            }
            Some("process_changed") => {
                if let Some(block) = ev["block_id"].as_str()
                    && self.activity.apply_front(self.displayed.shown_id(), block, fields, seq)
                {
                    // The saved exit error comes from a control event too, and
                    // control events arrive in order, so a foreground process
                    // reported here came after that exit. The capsule's hit area
                    // follows the painted frame instead, because the exit code
                    // that draws it comes from the data stream.
                    if fields["foreground"]["pid"].is_u64() {
                        self.terminals.program_started(block);
                    }
                    self.invalidate_anything();
                    self.sync_pane_window_title(block, cx);
                }
            }
            Some("title_changed") => {
                if let Some(block) = ev["block_id"].as_str() {
                    let shown = self.shown_id().to_owned();
                    self.note_terminal_title(&shown, block, fields, seq);
                    self.sync_pane_window_title(block, cx);
                }
            }
            Some("step_changed") => self.onboarding_step_changed(ev, cx),
            _ => {}
        }
    }

    pub(super) fn mark_link_restored(&mut self, cx: &mut Context<Self>) {
        let executor = cx.background_executor();
        self.control_state.restored_at(executor.now());
        // Expiry is strict, including on clocks that land exactly on the deadline.
        let timer = executor.timer(RESTORED + Duration::from_nanos(1));
        self.restored_expiry = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let now = cx.background_executor().now();
            let _ = this.update(cx, |ws, cx| {
                if ws.control_state.expire_restored(now) {
                    cx.notify();
                }
            });
        }));
    }

    /// Events sent while disconnected are lost, so the view is read again.
    /// Requests made while it was down were dropped, so sizes and colors are
    /// asked for again. A new client also has to attach again and take back
    /// the terminals.
    ///
    /// Event numbers start over on a new connection, and the sessions and
    /// what their programs are doing are read again too.
    pub(super) fn on_back(&mut self, connection: u64, resumed: bool, cx: &mut Context<Self>) {
        let (Some(ctl), Some(attachments)) = (self.installed_control().cloned(), self.attachments.clone()) else {
            return;
        };
        let (admitted, client_since) = match self.control_state.observe_back(connection, resumed) {
            Back::Accepted { admitted, client_since } => (admitted, client_since),
            Back::Skipped => {
                self.connection_receipt.observe(ReceiptTransition::SkippedBack, cx);
                return;
            }
            Back::Duplicate => return,
        };
        let handshake = if resumed { Handshake::Resumed } else { Handshake::Fresh };
        self.connection_receipt.supersede(AttemptKind::Session);
        self.connection_receipt.supersede(AttemptKind::Recovery);
        self.connection_receipt.observe_back(connection, handshake, cx);
        self.clear_shortcut_sequence();
        self.retain_key_releases(Some(connection));
        self.clear_geometry_drags();
        self.reset_navigation();
        let back = self.control_state.accept_back(admitted);
        self.reset_pane_hosts(Some(connection));
        let continuous = back.continuous();
        // The view still on screen is the authority until another arrives.
        self.settle_pane_availability();
        self.sidebar_control_since = Some(Instant::now());
        self.fetch_pane_drop_methods();
        self.ensure_creator_list();
        self.block_calls = Default::default();
        self.local_pane_focus = None;
        let fresh_display = self.displayed.begin_back(back);
        self.presenters_transition(presenter_window::Transition::AcceptedBack { continuous }, cx);
        self.clear_shelf_tabs();
        self.queue_open_forward_cleanup();
        self.tab_reorder.disconnect();
        self.tab_transfers.connection_lost();
        self.mark_link_restored(cx);
        self.remote_control.await_view();
        let endpoint = self.endpoint().to_owned();
        cx.defer(move |cx| {
            if let Some(handle) =
                cx.windows().into_iter().find_map(|w| w.downcast::<crate::settings_window::SettingsWindow>())
            {
                let _ = handle.update(cx, |sw, _, cx| sw.server_connection_restored(&endpoint, cx));
            }
        });
        if self.palette.as_ref().is_some_and(|p| p.mode == crate::palette::Mode::Commands) {
            self.probe_server_restart(cx);
            self.probe_transfer_support(cx);
        }
        crate::sidebar_ssh::note_attachment(self.endpoint(), ctl.ssh_attachment(connection));
        self.switches.reconnect();
        let (restoring, restore_cancelled) = self.displayed.restore_on_back(connection);
        let control_id = self.incarnation();
        if !restore_cancelled {
            self.connection_receipt.start_attempt(AttemptKey::Recovery { connection, control_id });
        }
        self.displayed.retire_probe_on_back();
        self.show_pending_create_notices();
        self.ending.clear();
        self.ends = self.closes_with_session.fresh_ends(self.displayed.shown_id());
        if let Some(fresh_display) = fresh_display {
            self.pane_sizing.new_attachment();
            self.retire_pane_gestures(|_| true);
            self.displayed.finish_fresh_back(fresh_display);
            self.sidebar_state.reset_tab_transfer_floors();
            let (inbox, data_rx) = self.terminals.fresh_client();
            Self::pump_data(inbox, data_rx, cx);
        }
        // On an unproven socket, install the keymap's process identity before subscribing.
        let (ready, proof) = (!self.resume_clipboard(&ctl, connection)).then(oneshot::channel).unzip();
        self.fetch_keymap_with_completion(ready);
        self.sync_home_hosts(true, cx);
        self.terminals.reset_requested();
        self.theme_delivery.suspend();
        self.sessions.reset();
        self.badge_list_at = None;
        self.badge_views.clear();
        self.activity.stale();
        self.activity.clear_titles();
        let attached = continuous.then(|| self.shown_id().to_owned());
        let sidebar_epoch = self.sidebar_state.on_reconnect();
        let (tx, epoch) = (self.msg_tx.clone(), self.sessions.epoch());
        self.rt.spawn(async move {
            if let Some(proof) = proof
                && proof.await.is_err()
            {
                return;
            }
            let Ok((mut attach, resumed)) = attachments.reconnect(connection, client_since).await else { return };
            // Other sessions can be read only once this has answered.
            let list_at = Instant::now();
            let sessions = session::attach_all_on_connection(&ctl, connection).await;
            // A replacement client can inherit detached dial blocks, but
            // block.close needs the session subscription restored first.
            if let Ok((list, _)) = &sessions {
                Self::transfer_reconnect_ready(&ctl, connection, list);
                let _ = tx.send(Msg::ForwardCleanupReady(connection));
            }
            if !restore_cancelled {
                let mut attach_outcome = None;
                let view = attach
                    .recover_shown(restoring, resumed, &mut attach_outcome)
                    .await
                    .map_err(|e| format!("reattaching: {e:#}"));
                let (shown, lease) = attach.recovered_attachment();
                let _ = tx.send(Msg::RecoveredView {
                    control_id,
                    connection,
                    session: shown.to_owned(),
                    lease,
                    restoring,
                    view,
                    attach_outcome,
                });
            }
            drop(attach);
            if !ctl.is_up() || ctl.connection() != connection {
                return;
            }
            match sessions {
                Ok((list, seq)) => {
                    let ids = list.iter().map(|e| e.id.clone()).collect();
                    let _ = tx.send(Msg::Sessions(list, seq, epoch, list_at));
                    read_activity(ctl, tx, connection, ids, sidebar_epoch, attached).await;
                }
                Err(e) => {
                    let _ = tx.send(Msg::Status(format!("watching sessions: {e:#}")));
                }
            }
        });
    }
}

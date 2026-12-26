//! Applies control connection events to the attached session and the
//! connection's own state.

use std::time::Instant;

use rex_core::control;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::host;

use super::{App, BARE_HTTP_NOTICE, COMMANDS_NOT_RUN, Overlay, Recovery, desktop_notification, relative_focus};

impl App {
    pub(super) fn on_control(&mut self, event: control::Event) -> Option<String> {
        match event {
            control::Event::Server { connection, seq, event, received_at } => match event["type"].as_str() {
                Some("client_prompt_requested") => {
                    self.request_script_question(connection, &event["payload"], received_at)
                }
                Some("client_prompt_ended") => self.end_script_question(connection, &event["payload"]),
                Some("client_perform_requested") if event["payload"]["action"] == rex_core::open_request::ACTION => {
                    self.on_open_requested(connection, &event["payload"], received_at)
                }
                Some(kind @ ("client_call_requested" | "client_perform_requested")) => {
                    let message = if kind == "client_call_requested" {
                        "This client does not support cross-server calls."
                    } else {
                        "This client does not support that action."
                    };
                    if let Some(reply) = rex_core::prompt::decline_interactive_request(&event, message) {
                        drop(self.attachment.control().request_on_connection(connection, "client.reply", reply));
                    }
                }
                _ => return self.on_server_event(connection, seq, &event),
            },
            control::Event::Lost(why) => self.on_lost(why),
            control::Event::Back { resumed, connection } => self.on_back(connection, resumed),
            control::Event::Gone(why) => return Some(why.to_string()),
        }
        None
    }

    pub(super) fn drain_control(&mut self, events: &mut mpsc::UnboundedReceiver<control::Event>) -> Option<String> {
        for _ in 0..events.len() {
            if let Ok(event) = events.try_recv()
                && let Some(reason) = self.on_control(event)
            {
                return Some(reason);
            }
        }
        None
    }

    pub(super) fn on_server_event(&mut self, connection: u64, seq: u64, ev: &Value) -> Option<String> {
        // Events are ordered, including on a socket whose Back was superseded
        // before we could use it. Destruction still ends the displayed session.
        if connection >= self.attachment.generation()
            && ev["type"] == "session_destroyed"
            && ev["payload"]["session_id"] == self.attachment.session()
        {
            return (!self.locally_destroyed(connection)).then(|| "the session was destroyed".into());
        }
        if !self.accepts(connection) {
            return None;
        }
        if ev["type"] != "event_dropped" {
            self.note_repair_event(connection, seq, ev);
        }
        match ev["type"].as_str() {
            Some("event_dropped") => self.recover_dropped_event(connection, seq, ev),
            Some("hosts_changed") => self.pane_hosts_changed(connection, seq, ev),
            Some("block_creators_changed" | "keymap_changed") => self.invalidate_pane_commands(),
            // A timed-out attach can join after an inventory has already reported it absent.
            Some("session_event") if ev["payload"]["event"]["type"] == "client_connected" => {
                let event = &ev["payload"]["event"]["payload"];
                if let Some(id) = ev["payload"]["session_id"].as_str()
                    && self
                        .attachment
                        .control()
                        .client_on_connection(connection)
                        .is_some_and(|client| event["client_id"] == client)
                    && self.attach_attempts.joined(&self.attachment, connection, id)
                {
                    self.reconcile_extra_attachments();
                }
            }
            Some("session_destroyed") => {
                if let Some(id) = ev["payload"]["session_id"].as_str() {
                    self.attachment.forget_destroyed(id);
                    if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
                        self.dirty |= picker.remove_session(id);
                    }
                    self.attach_attempts.note_destroyed(connection, id);
                }
            }
            // Changes to a session being switched to arrive before its view.
            Some("session_event") if ev["payload"]["event"]["type"] == "session_view_changed" => {
                let session = ev["payload"]["session_id"].as_str().unwrap_or_default();
                let rev = ev["payload"]["event"]["payload"]["revision"].as_u64();
                if self.attachment.note_change(connection, session, rev.unwrap_or(0))
                    || (rev.is_none() && session == self.attachment.session() && !self.attachment.is_closed())
                {
                    self.clipboard.cancel();
                    self.dirty = true;
                    if !self.navigation.pending() {
                        self.refresh_view(connection);
                    }
                }
            }
            Some("session_event") if ev["payload"]["session_id"] == self.attachment.session() => {
                let inner = &ev["payload"]["event"];
                match inner["type"].as_str() {
                    Some("block_event") => self.on_block_event(connection, seq, &inner["payload"]),
                    Some("block_availability_changed") => self.on_block_availability(connection, &inner["payload"]),
                    Some("block_closed") => {
                        if let Some(b) = inner["payload"]["block_id"].as_str() {
                            self.forget_pane_availability(connection, b);
                            self.forget_pane(b);
                            self.activity.close(b);
                            self.forward_block_closed(b);
                            self.dirty = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        None
    }

    fn on_block_event(&mut self, connection: u64, seq: u64, ev: &Value) {
        let fields = &ev["payload"];
        match ev["name"].as_str() {
            Some("clipboard_written") => {
                if let Some(text) = self.on_clipboard_written(connection, ev) {
                    self.copy(text);
                }
            }
            Some(name @ ("program_status_changed" | "program_status_removed")) => {
                if self.attachment.accepted_on(connection)
                    && let Some(block) = ev["block_id"].as_str()
                {
                    self.dirty |= self.activity.event(block, name, fields, seq);
                }
            }
            Some("bell") => {
                let Some(block) = ev["block_id"].as_str() else { return };
                let active = self.attachment.raw_view()["active_window_id"].as_str().unwrap_or_default();
                if let Some(id) = self.attachment.view().window_of(block).and_then(|w| w.id())
                    && id != active
                {
                    self.bells.insert(id.to_owned());
                    self.dirty = true;
                }
            }
            Some("desktop_notification") => {
                let (pane, title, body) = desktop_notification(ev);
                if self.notify_throttle.admit(pane, Instant::now()) {
                    host::notify(title, body);
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_lost(&mut self, why: String) {
        self.status.take_if(|notice| notice == BARE_HTTP_NOTICE);
        self.invalidate_pane_commands();
        self.cancel_rearrangement();
        self.end_relative_focus(relative_focus::KEYS_UNCONFIRMED);
        self.held_keys.clear();
        self.clipboard.clear_view();
        self.retire_active_forwards();
        self.reset_script_questions();
        self.transfer_lost();
        self.cancel_open_for_context_change();
        self.attachment.lost(why);
        self.pane_hosts.reset(None);
        self.pointer_lost();
        if matches!(self.overlay, Some(Overlay::Sessions(_))) {
            self.overlay = None;
            self.connection_changed();
        }
        self.clear_pending_resize();
        self.clear_pending_split();
        self.discard_shell_create();
        self.display.on_control_lost();
        self.check_float();
        self.reset_navigation();
        self.attach_attempts.interrupt_selection();
        self.dirty = true;
    }

    pub(super) fn prepare_control_back(&mut self, connection: u64) {
        self.end_relative_focus(relative_focus::KEYS_UNCONFIRMED);
        self.held_keys.clear();
        self.clipboard.clear_view();
        self.reset_navigation();
        if self.attachment.generation() != connection {
            self.clear_pending_split();
            self.discard_shell_create();
            self.retire_active_forwards();
        }
        self.clean_retired_forwards();
        self.reset_script_questions();
    }

    /// Events sent while disconnected are lost, so the view is read again.
    /// A new client has to attach again and take back the terminals, which
    /// passed to other clients or none while it was gone.
    pub(super) fn on_back(&mut self, connection: u64, resumed: bool) {
        let Some(recovery) = self.accept_control_back(connection, resumed) else { return };
        if matches!(self.overlay, Some(Overlay::Commands { .. })) {
            self.ensure_server_version();
        }
        // The view still on screen is the authority until another arrives.
        self.settle_pane_availability(connection);
        if matches!(&self.overlay, Some(Overlay::Sessions(picker)) if picker.connection != connection) {
            self.overlay = None;
            if self.status.as_deref() != Some(COMMANDS_NOT_RUN) {
                self.connection_changed();
            }
        }
        if let Some(Overlay::Activity(picker)) = &mut self.overlay {
            picker.restart(self.attachment.endpoint().to_owned(), self.attachment.session().to_owned());
        }
        self.reconcile_extra_attachments();
        self.dirty = true;
        match recovery {
            Recovery::Closed => return,
            Recovery::RefreshView => {
                self.refresh_view(connection);
                return;
            }
            Recovery::Reattach => {}
        }
        // A fresh client cannot establish that its panes are the ones that
        // received the presses, even if their IDs also exist on this server.
        self.forget_pointer_targets(|_| true);
        // What the old client asked of each terminal went with it.
        self.pane_sizing.new_attachment();
        self.terminals.fresh_client_defaults();
        let seq = self.attach_attempts.start_recovery(self.attachment.session());
        self.open_session(connection, seq, self.attachment.session().to_owned(), false);
    }
}

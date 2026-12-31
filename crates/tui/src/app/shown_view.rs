//! Applies views of the shown session and resets per-session pane state when it changes.

use super::*;

impl App {
    pub(super) fn show_session(&mut self, connection: u64, seq: u64, session_id: String, view: Value) {
        self.finish_script_question(Answer::Cancelled, Some("Session changed"));
        self.cancel_open_for_context_change();
        if let Some(Overlay::Commands { context, .. }) = &mut self.overlay {
            context.connection = None;
        }
        self.attach_attempts.showing(&session_id);
        let previous = self.attachment.show_opened(connection, session_id, view);
        self.observe_pane_hosts(connection);
        if previous.id != self.attachment.session() {
            self.recent_panes.clear();
        }
        self.note_focus_view();
        self.settle_pane_availability(connection);
        if previous.id != self.attachment.session() {
            self.pane_sizing.new_attachment();
            self.retire_active_forwards();
            self.clean_retired_forwards();
            match self.attach_attempts.leave_shown(&self.attachment, connection, seq, previous.id, previous.closed) {
                LeftShown::Done => {}
                LeftShown::Reconcile => self.reconcile_extra_attachments(),
                LeftShown::Detach(detach) => self.submit_detach(detach),
            }
        }
        self.reset_panes();
        let client = self.attachment.control().client_on_connection(connection);
        self.pane_sizing.observe_view(client.as_deref(), self.attachment.view());
        rex_core::fs_transfer::reconnect_ready(
            self.attachment.control(),
            connection,
            [self.attachment.session().to_owned()],
        );
        self.display.on_session_replaced_or_closed();
        self.prefix = None;
        self.prev = None;
        self.sync_activity(connection, false);
        self.send_theme();
        if self.attachment.shown_has_newer_announcement() {
            self.refresh_view(connection);
        }
    }

    pub(super) fn reset_panes(&mut self) {
        self.input.cancel_text_drops();
        self.cancel_rearrangement();
        self.end_relative_focus(super::relative_focus::KEYS_UNCONFIRMED);
        self.display.layout_changed();
        self.clear_pending_resize();
        self.clear_pending_split();
        self.discard_shell_create();
        self.forget_pointer_targets(|_| true);
        self.pointer_lost();
        self.clipboard.clear_view();
        self.leave_copy_mode();
        self.copy_leader = false;
        self.held_keys.clear();
        self.terminals.reset_session();
        self.bells.clear();
        self.activity.clear();
        self.painted_tabs = StatusTabs::default();
        self.selection = None;
        self.drag = None;
    }

    pub(super) fn forget_pane(&mut self, block: &str) {
        self.open_pane_closed(block);
        self.forget_pointer_targets(|target| target == block);
        self.clipboard.close_block(block);
        self.terminals.forget(block);
        self.forget_held_keys(block);
    }

    pub(super) fn refresh_view(&mut self, connection: u64) {
        let (ctl, tx, s) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        if self.attachment.shown_has_newer_announcement() {
            let Some(read) = self.attachment.begin_refresh() else { return };
            self.display.begin_refresh();
            self.input.invalidate_unaddressed_keys();
            self.tasks.spawn(async move {
                let reply = read.run(&ctl, connection, &s).await;
                let _ = tx.send(AppMsg::Refreshed { connection, session_id: s, reply });
            });
            return;
        }
        self.tasks.spawn(async move {
            let view = read_view(&ctl, connection, &s).await.ok();
            let _ = tx.send(AppMsg::View { connection, session_id: s, view });
        });
    }

    pub(super) fn on_view_reply(&mut self, connection: u64, view: Option<Value>) {
        if let Some(view) = view.map(session::unwrap_view).filter(Value::is_object) {
            self.on_view(connection, view);
        } else if self.attachment.view_reply_failed(connection) {
            self.dirty = true;
        }
    }

    pub(super) fn on_view(&mut self, connection: u64, view: Value) {
        let attachment::ViewDecision::Apply(update) =
            self.attachment.consider_view(connection, view, self.navigation.pending())
        else {
            return;
        };
        // A read can beat the corresponding session_view_changed event.
        if !self.display.awaiting_view_paint()
            && let Some(painted) = self.display.painted_focus()
            && Some(painted) != session::focused_block(update.raw_view()).as_deref()
        {
            self.display.begin_refresh();
            self.input.invalidate_unaddressed_keys();
        }
        let terminals: HashSet<_> = session::blocks(update.raw_view())
            .filter(|block| session::is_terminal(block))
            .filter_map(|block| block["block_id"].as_str())
            .collect();
        self.terminals.retain_terminals(&terminals);
        self.held_keys.retain(
            |_, press| !matches!(press, KeyPress::Terminal { block, .. } if !terminals.contains(block.as_str())),
        );
        if update.layout_changed() {
            self.display.layout_changed();
        }
        self.forget_pointer_targets(|block| !terminals.contains(block));
        let effects = self.attachment.apply_view(update);
        self.observe_pane_hosts(connection);
        self.note_focus_view();
        self.settle_pane_availability(connection);
        self.relative_focus_viewed();
        self.cancel_ineligible_clipboard();
        self.check_recovered_mouse_modes();
        self.check_resume();
        self.sync_activity(connection, effects.recovered);
        if effects.recovered {
            rex_core::fs_transfer::reconnect_ready(
                self.attachment.control(),
                connection,
                [self.attachment.session().to_owned()],
            );
            // Even an unchanged view must reach the screen before creates can use it.
            self.prev = None;
        }
        let client = self.attachment.control().client_on_connection(connection);
        self.pane_sizing.observe_view(client.as_deref(), self.attachment.view());
        self.send_theme();
        self.dirty = true;
        if effects.reread {
            self.refresh_view(connection);
        }
    }

    pub(super) fn sync_activity(&mut self, connection: u64, recovered: bool) {
        for (block, read) in self.activity.sync(self.attachment.view(), recovered) {
            self.read_activity_status(connection, block, read);
        }
    }

    pub(super) fn read_activity_status(&mut self, connection: u64, block: String, read: u64) {
        let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
        let session = self.attachment.session().to_owned();
        self.tasks.spawn(async move {
            let sample = activity::read_status(&ctl, connection, &session, &block, Duration::from_secs(15)).await;
            let _ = tx.send(AppMsg::ProgramStatus { connection, block, read, sample });
        });
    }
}

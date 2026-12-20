use super::*;
use rex_core::session::close;

pub(super) const CLOSE_UNCONFIRMED: &str = "Close unconfirmed. Check the session.";
pub(super) const UNDO_UNCONFIRMED: &str = "Undo unconfirmed. Check the session.";

#[derive(Default)]
pub(super) struct Closing {
    pub(super) pending: bool,
    ending: Option<(u64, String)>,
    confirmation: u64,
}

pub(super) struct ConfirmSession {
    pub(super) id: u64,
    connection: u64,
    session: String,
    label: String,
}

pub(super) enum CloseTarget {
    Pane,
    Window,
    Session,
}

pub(super) enum Action {
    Close { session: String, whole_session: bool },
    Undo { navigation: u64 },
}

impl App {
    pub(super) fn close_target(&mut self, target: CloseTarget, context: CommandContext) {
        let Some(connection) = self.close_connection(context) else { return };
        let session = self.attachment.session();
        if !matches!(target, CloseTarget::Session) && self.display.painted_revision() != self.attachment.revision() {
            self.status = Some("View changed. Check the target and try again.".into());
            return;
        }
        match target {
            CloseTarget::Pane => {
                if let Some(block) = self.focused_block() {
                    let payload = json!({"session_id": session, "block_id": block});
                    self.submit_close(connection, "block.close", payload, false);
                }
            }
            CloseTarget::Window => {
                if let Some(window) = self.attachment.view().active_window_id() {
                    let payload = json!({"session_id": session, "window_id": window});
                    self.submit_close(connection, "session.close_window", payload, false);
                }
            }
            CloseTarget::Session => {
                if self.transfer.running() {
                    self.transfer_details();
                    return;
                }
                self.closing.confirmation += 1;
                self.show_overlay(Overlay::CloseSession(ConfirmSession {
                    id: self.closing.confirmation,
                    connection,
                    session: session.to_owned(),
                    label: self.attachment.raw_view()["label"]
                        .as_str()
                        .unwrap_or(session)
                        .replace(char::is_control, " "),
                }));
            }
        }
    }

    fn close_connection(&mut self, context: CommandContext) -> Option<u64> {
        let Some(connection) = context
            .connection
            .filter(|&connection| self.display.displayed() == Some(connection) && self.accepts(connection))
        else {
            self.connection_changed();
            return None;
        };
        if self.closing.pending || self.attach_attempts.switch_pending() {
            self.status = Some("Wait for the current close, undo or session switch.".into());
            return None;
        }
        Some(connection)
    }

    pub(super) fn confirm_close(&mut self, confirm: ConfirmSession, key: KeyEvent, input: InputTarget) {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter
                if key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && input == InputTarget::CloseSession(confirm.id) =>
            {
                let context = CommandContext { connection: Some(confirm.connection), layout_epoch: None };
                if self.attachment.session() != confirm.session || self.attachment.is_closed() {
                    self.status = Some("Session changed. Choose Close Session again.".into());
                } else if let Some(connection) = self.close_connection(context) {
                    self.submit_close(connection, "session.destroy", json!({"session_id": confirm.session}), true);
                }
            }
            _ => self.overlay = Some(Overlay::CloseSession(confirm)),
        }
    }

    fn submit_close(&mut self, connection: u64, method: &str, payload: Value, whole_session: bool) {
        let ctl = self.attachment.control();
        let Ok(payload) = close::undoable(ctl, connection, payload) else {
            self.status = Some(connection_status(ctl, connection, "Could not prepare an undoable close."));
            return;
        };
        let session = self.attachment.session().to_owned();
        if whole_session {
            self.closing.ending = Some((connection, session.clone()));
        }
        self.status = Some("Closing…".into());
        self.submit_close_action(connection, method, payload, Action::Close { session, whole_session });
    }

    pub(super) fn undo_close(&mut self, context: CommandContext) {
        if self.transfer.running() {
            self.transfer_details();
        } else if let Some(connection) = self.close_connection(context) {
            self.status = Some("Reopening…".into());
            self.submit_close_action(
                connection,
                close::UNDO_METHOD,
                json!({}),
                Action::Undo { navigation: self.attach_attempts.selection_serial() },
            );
        }
    }

    fn submit_close_action(&mut self, connection: u64, method: &str, payload: Value, action: Action) {
        self.reset_navigation();
        self.closing.pending = true;
        let reply = self.attachment.control().request_on_connection(connection, method, payload);
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = tx.send(AppMsg::CloseFinished { connection, action, reply: reply.await });
        });
    }

    pub(super) fn finish_close(&mut self, connection: u64, action: Action, reply: Result<Value>) {
        self.closing.pending = false;
        match action {
            Action::Close { session, whole_session } => {
                if whole_session && reply.is_ok() && session == self.attachment.session() {
                    self.show_closed_session();
                }
                let unknown = reply.as_ref().is_err_and(control::is_outcome_unknown);
                if whole_session && !unknown {
                    self.closing.ending = None;
                }
                let closed = whole_session && session == self.attachment.session() && self.attachment.is_closed();
                self.status = Some(match reply {
                    Ok(_) if whole_session => "Session closed".into(),
                    Ok(_) => format!("Closed · {} to undo", self.bindings.shortcut(Command::UndoClose)),
                    Err(_) if unknown && closed => "Session closed".into(),
                    Err(_) if unknown => CLOSE_UNCONFIRMED.into(),
                    Err(_) => connection_status(self.attachment.control(), connection, "Rex refused the close."),
                });
                if session == self.attachment.session() && !self.attachment.is_closed() && self.accepts(connection) {
                    self.refresh_view(connection);
                }
            }
            Action::Undo { navigation } => match close::restored(reply) {
                Ok(Some(close::Restored { session, window, block })) => {
                    self.status = Some("Reopened".into());
                    if self.accepts(connection) && navigation == self.attach_attempts.selection_serial() {
                        if session == self.attachment.session() && !self.attachment.is_closed() {
                            match (block, window) {
                                (Some(block), _) => self.forget_pane(&block),
                                (None, Some(window)) => {
                                    let blocks: Vec<_> = self
                                        .attachment
                                        .view()
                                        .window(&window)
                                        .into_iter()
                                        .flat_map(|window| window.blocks())
                                        .filter_map(|block| block.id().map(str::to_owned))
                                        .collect();
                                    for block in blocks {
                                        self.forget_pane(&block);
                                    }
                                }
                                (None, None) => {
                                    self.closing.ending = None;
                                    self.show_closed_session();
                                }
                            }
                            if !self.attachment.is_closed() {
                                self.refresh_view(connection);
                                return;
                            }
                        }
                        self.switch_to_session(session, None, connection);
                    } else if !self.accepts(connection) {
                        self.status = Some(format!(
                            "Reopened. Press {} to find the session.",
                            self.bindings.shortcut(Command::Sessions)
                        ));
                    }
                }
                Ok(None) => self.status = Some("Nothing to reopen".into()),
                Err(error) if control::is_outcome_unknown(&error) => {
                    self.status = Some(UNDO_UNCONFIRMED.into());
                    if !self.attachment.is_closed() && self.accepts(connection) {
                        self.refresh_view(connection);
                    }
                }
                Err(_) => {
                    self.status = Some(connection_status(
                        self.attachment.control(),
                        connection,
                        "Could not reopen the closed item.",
                    ));
                }
            },
        }
    }

    pub(super) fn locally_destroyed(&mut self, connection: u64) -> bool {
        if self.attachment.is_closed() {
            return true;
        }
        let local = self.closing.ending.as_ref().is_some_and(|(sent, session)| {
            session == self.attachment.session()
                && (*sent == connection || self.attachment.control().same_client_on_event(*sent, connection))
        });
        if local {
            self.closing.ending = None;
            self.show_closed_session();
            self.status = Some("Session closed".into());
        }
        local
    }

    pub(super) fn show_closed_session(&mut self) {
        if self.attachment.is_closed() {
            return;
        }
        let session = self.attachment.session();
        self.attach_attempts.close_shown(session);
        self.finish_script_question(Answer::Cancelled, Some("Session closed"));
        self.cancel_open_for_context_change();
        self.retire_active_forwards();
        self.clean_retired_forwards();
        self.overlay = None;
        self.reset_panes();
        self.attachment.close_shown();
        self.observe_pane_hosts(self.attachment.generation());
        self.clear_pane_availability();
        self.display.on_session_replaced_or_closed();
        self.prefix = None;
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests;

pub(super) fn draw_confirm_session(f: &mut Frame, area: Rect, confirm: &ConfirmSession) -> bool {
    let w = area.w.min(58);
    let h = area.h.min(6);
    let rect = Rect { x: (area.w - w) / 2, y: (area.h - h) / 2, w, h };
    let bg = ui::picker_box(f, rect, "Close Session");
    let style = Cell { fg: Color::White, bg, ..Cell::default() };
    let width = w.saturating_sub(4);
    let rows = [
        format!("Close “{}”?", confirm.label),
        "An empty session can lose held panes.".into(),
        "Enter close · Esc cancel".into(),
    ];
    for (row, line) in rows.iter().enumerate().take(usize::from(h.saturating_sub(2))) {
        f.put_clipped(rect.x + 2, rect.y + 1 + row as u16, width, line, &style);
    }
    w >= 42 && h >= 5
}

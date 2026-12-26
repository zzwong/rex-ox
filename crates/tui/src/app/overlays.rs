//! Opens overlays and routes keys to the open one.

use super::*;
use crate::command_menu::Choice as MenuChoice;

pub(super) enum PromptKind {
    Rename { connection: u64, workspace: u64, session: String, window: Option<String> },
    NewSession { picker: u64, connection: u64 },
}

impl PromptKind {
    pub(super) fn rename(app: &App, connection: u64, window: Option<String>) -> Self {
        Self::Rename {
            connection,
            workspace: app.display.workspace(),
            session: app.attachment.session().to_owned(),
            window,
        }
    }

    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Rename { window: Some(_), .. } => "name window",
            Self::Rename { window: None, .. } => "name session",
            PromptKind::NewSession { .. } => "new session",
        }
    }
}

impl App {
    pub(super) fn on_overlay_key(
        &mut self,
        k: KeyEvent,
        committed: Option<&str>,
        target: InputTarget,
    ) -> Option<String> {
        self.poll_session_picker();
        let overlay = self.overlay.take()?;
        let received = target.connection();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match overlay {
            Overlay::CloseSession(confirm) => self.confirm_close(confirm, k, target),
            Overlay::ConfirmPaste(confirm) => self.confirm_paste(confirm, k, target),
            Overlay::Float(adjust) => self.float_key(adjust, k, received),
            Overlay::Commands { mut menu, context } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter if k.modifiers.is_empty() && k.kind == KeyEventKind::Press => {
                    if let Some(MenuChoice::Pane(index)) = menu.chosen() {
                        self.run_pane_command(menu, index, context, target);
                        return None;
                    }
                    if let Some(MenuChoice::Local(command)) = menu.chosen() {
                        if !matches!(command, Command::Detach | Command::Help)
                            && !context.connection.is_some_and(|connection| {
                                received == Some(connection)
                                    && self.display.displayed() == received
                                    && self.accepts(connection)
                            })
                        {
                            self.connection_changed();
                            return None;
                        }
                        return self.command(
                            command,
                            CommandContext { layout_epoch: target.layout_epoch(), ..context },
                            k.kind,
                        );
                    }
                    self.overlay = Some(Overlay::Commands { menu, context });
                }
                KeyCode::Tab if k.modifiers.is_empty() && k.kind == KeyEventKind::Press => {
                    self.toggle_pane_commands(menu, context, target);
                }
                _ => {
                    menu.key(k, committed, &self.bindings);
                    self.overlay = Some(Overlay::Commands { menu, context });
                }
            },
            Overlay::PanePicker(picker) => self.rearrangement_key(picker, k, committed, target),
            Overlay::Transfer(panel) => self.transfer_key(panel, k, committed, received),
            Overlay::Prompt { kind, mut text } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter
                    if matches!((&kind, target),
                        (PromptKind::NewSession { picker, .. }, InputTarget::SessionPicker { id, .. }) if *picker == id) =>
                {
                    // Keep the draft when Enter was typed on the screen that opened it.
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                KeyCode::Enter => self.submit_prompt(kind, text.trim().to_owned(), target),
                KeyCode::Backspace => {
                    text_edit::backspace(&mut text);
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                KeyCode::Char('u') if ctrl => self.overlay = Some(Overlay::Prompt { kind, text: String::new() }),
                KeyCode::Char('c') if ctrl => {}
                KeyCode::Char(c) if !ctrl => {
                    text.push_str(&text_edit::key_text(c, committed, &mut [0; 4]));
                    self.overlay = Some(Overlay::Prompt { kind, text });
                }
                _ => self.overlay = Some(Overlay::Prompt { kind, text }),
            },
            Overlay::Resume(mut resume) => {
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => return None,
                    KeyCode::Char('c') if ctrl => return None,
                    KeyCode::Up | KeyCode::Char('k') => resume.scroll = resume.scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        if let Some(limit) = resume.scroll_limit(self.pane_area()) {
                            resume.scroll = (resume.scroll + 1).min(limit);
                        }
                    }
                    _ => {}
                }
                self.overlay = Some(Overlay::Resume(resume));
            }
            Overlay::Ports(picker) => self.ports_key(picker, k, target),
            Overlay::Sessions(picker) => self.session_picker_key(picker, k, committed, target),
            Overlay::Activity(mut picker) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Char('c') if ctrl => {}
                KeyCode::Enter if k.modifiers.is_empty() => {
                    if let Some((connection, choice)) = picker.chosen() {
                        self.switch_from_target(
                            choice.target.session.clone(),
                            Some(OpenTarget::Activity(choice)),
                            connection,
                            received,
                        );
                    } else {
                        self.overlay = Some(Overlay::Activity(picker));
                    }
                }
                _ => {
                    picker.key(k, committed);
                    self.overlay = Some(Overlay::Activity(picker));
                }
            },
            opening @ Overlay::TargetOpening { .. } => self.overlay = Some(opening),
            Overlay::Open => {
                self.overlay = Some(Overlay::Open);
                self.on_open_key(k, target);
            }
        }
        None
    }

    pub(super) fn submit_prompt(&mut self, kind: PromptKind, text: String, received: InputTarget) {
        match kind {
            PromptKind::Rename { connection, workspace, session, window } => {
                // A switch away and back can show the same session ID in a new workspace.
                if self.display.workspace() != workspace || self.attachment.session() != session {
                    self.status = Some("Session changed. Start the rename again.".into());
                    return;
                }
                if !self.painted_connection(connection, received.connection()) {
                    return;
                }
                // An empty label restores the name Rex generated.
                if let Some(window) = window {
                    self.call_on(
                        connection,
                        "session.set_window_label",
                        json!({"session_id": session, "window_id": window, "label": text}),
                    );
                } else {
                    self.call_on(connection, "session.set_label", json!({"session_id": session, "label": text}));
                }
            }
            PromptKind::NewSession { picker, connection } => {
                let failed = "Could not create the session. Check the session list and try again.";
                let expected = InputTarget::NewSessionPrompt { picker, connection };
                if received != expected || self.display.target() != expected || !self.accepts(connection) {
                    self.connection_changed();
                    return;
                }
                let Some(action) = self.prepare_creation(connection, failed) else { return };
                let (ctl, tx) = (self.attachment.control().clone(), self.msg_tx.clone());
                let label = (!text.is_empty()).then_some(text.as_str());
                let create = action.with(CreateSession::shell(label, None));
                self.reset_navigation();
                // A new session has no ID to head for until it exists.
                let seq = self.attach_attempts.begin(None);
                self.tasks.spawn(async move {
                    let mut reconcile = false;
                    let msg = match create.session_id().await {
                        Ok(session_id) => AppMsg::SessionCreated { connection, seq, session_id },
                        Err(e) => {
                            let unconfirmed = is_create_unconfirmed(&e);
                            let status = if unconfirmed {
                                reconcile = true;
                                "Session not confirmed. Check the session list.".into()
                            } else {
                                create_failure(&ctl, connection, failed, &e)
                            };
                            AppMsg::SwitchFailed {
                                seq,
                                report_if_stale: unconfirmed || status == CONNECTION_CHANGED,
                                status,
                            }
                        }
                    };
                    let _ = tx.send(msg);
                    if reconcile {
                        session::reconcile_session_list(&ctl, connection).await;
                    }
                });
            }
        }
    }

    pub(super) fn modal_opened(&mut self) {
        // Stop local autoscroll, but keep reported presses routed to their pane.
        self.drag = None;
        self.dirty = true;
    }

    pub(super) fn show_overlay(&mut self, overlay: Overlay) {
        self.overlay = Some(overlay);
        self.modal_opened();
    }
}

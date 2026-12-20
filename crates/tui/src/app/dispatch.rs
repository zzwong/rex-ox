//! Carries out a bound `Command` as a local action or a Rex request.

use rex_core::focus_direction::Direction;

use super::*;

impl App {
    pub(super) fn prepare_creation(&mut self, connection: u64, failed: &'static str) -> Option<CreateAction> {
        match self.attachment.control().prepare_creation(connection) {
            Ok(action) => {
                // Input to the new pane or the create's source must not overtake keys held for a focus move.
                self.end_relative_focus(super::relative_focus::KEYS_UNCONFIRMED);
                Some(action)
            }
            Err(_) => {
                self.status = Some(connection_status(self.attachment.control(), connection, failed));
                self.dirty = true;
                None
            }
        }
    }

    pub(super) fn create_in_session<T: ShellCreate + 'static>(
        &mut self,
        context: CommandContext,
        input: T,
        kind: ShellKind,
    ) {
        let Some(connection) = context
            .connection
            .filter(|&connection| self.display.displayed() == Some(connection) && self.accepts(connection))
        else {
            self.connection_changed();
            return;
        };
        let Some(action) = self.prepare_creation(connection, kind.refused()) else { return };
        let create = action.with(input);
        if let Some(source) = self
            .pending_pointer_focus()
            .map(str::to_owned)
            .or_else(|| self.focused_block())
            .filter(|block| self.is_terminal(block))
        {
            self.start_shell_create(connection, source, kind, create);
            return;
        }
        self.reset_navigation();
        let (ctl, tx, session_id) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        self.tasks.spawn(async move {
            if let Err(error) = create.shell_revision(None, None).await {
                let unknown = is_create_unconfirmed(&error);
                let status = if unknown {
                    kind.unconfirmed().into()
                } else {
                    create_failure(&ctl, connection, kind.refused(), &error)
                };
                let _ = tx.send(AppMsg::Status(status));
                if unknown && let Ok(view) = read_view(&ctl, connection, &session_id).await {
                    let _ = tx.send(AppMsg::View { connection, session_id, view: Some(view) });
                }
            }
        });
    }

    pub(super) fn command(&mut self, command: Command, context: CommandContext, kind: KeyEventKind) -> Option<String> {
        if self.hold_shell_command(command, context, kind) {
            return None;
        }
        self.dispatch_command(command, context, kind)
    }

    pub(super) fn dispatch_command(
        &mut self,
        command: Command,
        context: CommandContext,
        kind: KeyEventKind,
    ) -> Option<String> {
        if self.attachment.is_closed()
            && !matches!(
                command,
                Command::Detach
                    | Command::Sessions
                    | Command::Hosts
                    | Command::Activity
                    | Command::UndoClose
                    | Command::Help
            )
        {
            self.status = Some(format!(
                "Press {} to undo or {} to choose a session.",
                self.bindings.shortcut(Command::UndoClose),
                self.bindings.shortcut(Command::Sessions),
            ));
            return None;
        }
        let direction = |direction| FocusRequest::Direction { direction, wrap: true };
        let (method, payload) = match command {
            Command::Detach => {
                if !self.transfer.running() {
                    return Some("detached".into());
                }
                self.transfer_details();
                return None;
            }
            Command::Upload => {
                self.open_transfer(transfer::Direction::Upload, context.connection);
                return None;
            }
            Command::Download => {
                self.open_transfer(transfer::Direction::Download, context.connection);
                return None;
            }
            Command::TransferStatus => {
                self.transfer_details();
                return None;
            }
            Command::ScriptQuestion => {
                self.open_script_question(context.connection);
                return None;
            }
            Command::Navigate(direction) => {
                self.navigate(direction, context);
                return None;
            }
            Command::ResizePane(direction) => {
                self.resize_pane(context, direction);
                return None;
            }
            Command::NewFloat => {
                self.new_float(context);
                return None;
            }
            Command::FocusFloat => {
                self.focus_float(context);
                return None;
            }
            Command::AdjustFloat => {
                self.adjust_float(context);
                return None;
            }
            Command::SwapPanes => {
                self.open_rearrangement(rearrange::Action::Swap, context);
                return None;
            }
            Command::MovePane => {
                self.open_rearrangement(rearrange::Action::Move, context);
                return None;
            }
            Command::BalanceSplits => {
                self.open_rearrangement(rearrange::Action::Balance, context);
                return None;
            }
            Command::CopyMode => {
                self.enter_copy_mode();
                return None;
            }
            Command::FocusLeft => return self.dispatch_relative_focus(context, direction(Direction::Left)),
            Command::FocusRight => return self.dispatch_relative_focus(context, direction(Direction::Right)),
            Command::FocusUp => return self.dispatch_relative_focus(context, direction(Direction::Up)),
            Command::FocusDown => return self.dispatch_relative_focus(context, direction(Direction::Down)),
            Command::NextPane => return self.dispatch_relative_focus(context, FocusRequest::NextPane { wrap: true }),
            Command::NextWindow => {
                return self.dispatch_relative_focus(context, FocusRequest::NextWindow { wrap: true });
            }
            Command::PreviousWindow => {
                return self.dispatch_relative_focus(context, FocusRequest::PreviousWindow { wrap: true });
            }
            Command::Window(index) => {
                let windows = self.attachment.raw_view()["windows"].as_array()?;
                let id = windows.get(index)?["window_id"].as_str()?;
                self.focus_pointer_window(id.to_owned());
                return None;
            }
            Command::NewWindow => {
                self.create_in_session(
                    context,
                    NewWindow::new(self.attachment.session(), session::shell_layout(None)),
                    ShellKind::Window,
                );
                return None;
            }
            Command::SplitRight | Command::SplitDown => {
                self.split_pane(context, command);
                return None;
            }
            Command::Zoom => ("session.zoom_block", json!({"session_id": self.attachment.session()})),
            Command::ClosePane | Command::CloseWindow | Command::CloseSession => {
                if kind == KeyEventKind::Press {
                    let target = match command {
                        Command::ClosePane => closing::CloseTarget::Pane,
                        Command::CloseWindow => closing::CloseTarget::Window,
                        _ => closing::CloseTarget::Session,
                    };
                    self.close_target(target, context);
                }
                return None;
            }
            Command::UndoClose => {
                if kind == KeyEventKind::Press {
                    self.undo_close(context);
                }
                return None;
            }
            Command::NameWindow | Command::NameSession => {
                let connection = self.attachment.generation();
                if !self.painted_connection(connection, context.connection) {
                    return None;
                }
                let (window, text) = if matches!(command, Command::NameWindow) {
                    let win = self.active_window()?;
                    let text = if ui::has_default_label(win) { "" } else { win["label"].as_str()? };
                    (Some(win["window_id"].as_str()?.to_owned()), text)
                } else {
                    (None, self.attachment.raw_view()["label"].as_str().unwrap_or_default())
                };
                let kind = PromptKind::rename(self, connection, window);
                self.show_overlay(Overlay::Prompt { kind, text: text.to_owned() });
                return None;
            }
            Command::ProgramResume => {
                self.open_resume(context);
                return None;
            }
            Command::Listeners => {
                self.open_ports(context);
                return None;
            }
            Command::ReviewLink => {
                self.review_open_offer();
                return None;
            }
            Command::Sessions => {
                self.open_sessions();
                return None;
            }
            Command::Hosts => {
                self.open_hosts();
                return None;
            }
            Command::Activity => {
                self.open_activity();
                return None;
            }
            Command::Help => {
                self.ensure_server_version();
                self.show_overlay(Overlay::Commands { menu: Menu::default(), context });
                return None;
            }
            Command::SendPrefix => {
                self.follow_focused();
                self.send_key(&self.bindings.prefix_event(), &KeyInfo::default(), context.connection);
                return None;
            }
        };
        if let Some(connection) = context.connection.filter(|&connection| self.accepts(connection)) {
            self.call_on(connection, method, payload);
        } else {
            self.connection_changed();
        }
        None
    }

    fn dispatch_relative_focus(&mut self, context: CommandContext, request: FocusRequest) -> Option<String> {
        if let Some(connection) = context.connection.filter(|&connection| self.accepts(connection)) {
            self.request_relative_focus(connection, request);
        } else {
            self.connection_changed();
        }
        None
    }
}

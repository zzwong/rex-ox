//! Draws one frame, records the paint and publishes the input target.

use super::*;

impl App {
    pub(super) fn ensure_stream(&mut self, block: &str) {
        self.terminals.ensure_terminal(
            block,
            self.is_terminal(block),
            terminal_start(&self.attachment, &self.data_tx, block),
        );
    }

    fn view_has_no_windows(&self) -> bool {
        let view = self.attachment.view();
        match view.raw().get("windows") {
            Some(windows) => windows.as_array().is_some_and(Vec::is_empty),
            // Rex omits the empty list. A partial view without a list is not enough.
            None => {
                view.session_id() == Some(self.attachment.session())
                    && view.raw()["revision"].is_u64()
                    && view.raw()["active_window_id"].is_null()
            }
        }
    }

    pub(super) fn render(&mut self, rich_output: bool, synchronized: bool) -> Result<()> {
        self.render_frame(&mut stdout(), rich_output, synchronized)
    }

    #[cfg(test)]
    pub(super) fn render_to(&mut self, out: &mut impl Write) -> Result<()> {
        self.render_frame(out, false, false)
    }

    pub(super) fn render_frame(&mut self, out: &mut impl Write, rich_output: bool, synchronized: bool) -> Result<()> {
        self.check_copy_mode();
        self.check_float();
        self.check_ports();
        self.dirty = false;
        let (w, h) = self.size;
        if w == 0 || h == 0 {
            self.clipboard.clear_view();
            return Ok(());
        }
        if let Some(active) = self.attachment.raw_view()["active_window_id"].as_str() {
            self.bells.remove(active);
        }
        let mut f = Frame::new(w, h);
        let area = self.pane_area();
        let focused = self.focused_block();
        let mut placement = self.active_window().map(|win| place_window(win, area)).unwrap_or_default();
        placement.add_pane_headings(|block, width| self.pane_host_heading(block, width));

        draw_window(&mut f, &placement, area, focused.as_deref(), |block, rect, f| {
            self.render_pane(block, rect, f, focused.as_deref() == Some(block), rich_output);
        });
        if self.attachment.is_closed() {
            ui::placeholder(
                &mut f,
                area,
                "Session closed",
                &format!(
                    "{} to undo · {} for sessions",
                    self.bindings.shortcut(Command::UndoClose),
                    self.bindings.shortcut(Command::Sessions),
                ),
            );
        } else if self.current_input_view().is_some()
            && !self.navigation.pending()
            && !self.attachment.shown_has_newer_announcement()
            && self.view_has_no_windows()
        {
            ui::placeholder(
                &mut f,
                area,
                "No windows in this session",
                &format!(
                    "{} for a new window · {} for sessions",
                    self.bindings.shortcut(Command::NewWindow),
                    self.bindings.shortcut(Command::Sessions),
                ),
            );
        }
        let tabs = if h > 1 { self.draw_status(&mut f, h - 1) } else { StatusTabs::default() };
        let connection = self.accepts(self.attachment.generation()).then_some(self.attachment.generation());
        let server_info = self.server_info_line();
        let mut confirm_visible = false;
        let mut ports_target = None;
        match &mut self.overlay {
            Some(Overlay::Commands { menu, .. }) => menu.draw(&mut f, area, &self.bindings, &server_info),
            Some(Overlay::PanePicker(picker)) => picker.draw(&mut f, area),
            Some(Overlay::ConfirmPaste(confirm)) => confirm_visible = confirm.draw(&mut f, area),
            Some(Overlay::CloseSession(confirm)) => {
                confirm_visible = closing::draw_confirm_session(&mut f, area, confirm)
            }
            Some(Overlay::Sessions(picker)) => {
                picker.draw(&mut f, area, self.attachment.view(), self.attachment.session())
            }
            Some(Overlay::Activity(picker)) => {
                f.cursor = None;
                picker.draw(&mut f, area, connection, self.attachment.session());
            }
            Some(Overlay::Ports(picker)) => {
                if picker.draw(&mut f, area, &self.forwarding) {
                    ports_target = Some(picker.input_target());
                }
            }
            Some(Overlay::Resume(view)) => {
                // A newer session view may have moved focus while the lookup was in flight.
                let awaiting_view = self.attachment.newer_announced(&view.session, self.attachment.revision());
                draw_resume(&mut f, area, view, awaiting_view);
            }
            Some(Overlay::Transfer(panel)) => panel.draw(&mut f, area, &self.transfer, self.attachment.endpoint()),
            _ => {}
        }

        let open_offer = self.draw_open_offer(&mut f, area);
        if let Some(picker) = &self.host_picker {
            picker.draw(&mut f, area, self.attachment.endpoint(), self.attachment.control().resolved_fallback());
        }
        let question_view = (!self.attachment.is_closed() && !self.attachment.shown_has_newer_announcement())
            .then(|| self.attachment.view());
        self.script_questions.draw(&mut f, question_view);
        f.draw(self.prev.as_ref(), out, rich_output, synchronized)?;
        if let Some(picker) = &mut self.host_picker {
            picker.mark_painted(w >= 10 && area.h >= 3);
        }
        self.painted_tabs = tabs;
        self.prev = Some(f);
        self.placement = placement;
        self.navigation.painted(self.attachment.raw_view(), self.attachment.session());
        let displayed = if self.attachment.is_closed() { connection } else { self.current_input_view() };
        self.display.frame_drawn(displayed, self.attachment.revision());
        let focused = focused.filter(|block| self.placement.panes().any(|(id, _)| id == block));
        if displayed.is_some() {
            self.display.refreshed_view_drawn(focused.as_deref(), !self.attachment.shown_has_newer_announcement());
        }
        self.finish_painted_split();
        self.finish_painted_shell_create();
        self.clipboard.painted_block = focused;
        self.cancel_ineligible_clipboard();
        if self.display.displayed().is_some()
            && self.overlay.is_none()
            && self.host_picker.is_none()
            && let Some(active) = self.attachment.view().active_window()
        {
            self.activity.see(active);
        }
        let painted = match &self.overlay {
            Some(Overlay::Transfer(panel)) if !panel.can_confirm() => None,
            Some(Overlay::Activity(_)) => connection,
            _ => self.display.displayed(),
        };
        let connection = painted.filter(|&connection| self.accepts(connection));
        let target = if let Some(stamp) = self.script_questions.open_stamp() {
            InputTarget::ScriptQuestion(stamp)
        } else if let Some(Overlay::PanePicker(picker)) = &self.overlay {
            picker.input_target()
        } else if let Some(Overlay::ConfirmPaste(confirm)) = &self.overlay {
            if confirm_visible && connection.is_some() {
                InputTarget::ConfirmPaste(confirm.id)
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::CloseSession(confirm)) = &self.overlay {
            if confirm_visible && connection.is_some() {
                InputTarget::CloseSession(confirm.id)
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::Sessions(picker)) = &self.overlay {
            let connection = (picker.visible() && self.accepts(picker.connection)).then_some(picker.connection);
            InputTarget::SessionPicker { id: picker.id, paint: picker.paint, connection }
        } else if let Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, connection }, .. }) = &self.overlay
        {
            if h > 1 && self.accepts(*connection) {
                InputTarget::NewSessionPrompt { picker: *picker, connection: *connection }
            } else {
                InputTarget::Pane(None)
            }
        } else if let Some(Overlay::TargetOpening { kind: OpeningKind::Search(picker), .. }) = &self.overlay {
            InputTarget::SessionPicker { id: *picker, paint: 0, connection: None }
        } else if let (Some(connection), Some(offer)) = (connection, open_offer) {
            InputTarget::OpenReview { connection, offer }
        } else if let Some(connection) = connection.filter(|_| {
            !self.attachment.is_closed()
                && matches!(self.overlay, None | Some(Overlay::Open | Overlay::Commands { .. }))
                && self.host_picker.is_none()
                && self.copy_mode.is_none()
        }) {
            InputTarget::Layout { connection, epoch: self.display.epoch() }
        } else {
            ports_target.unwrap_or(InputTarget::Pane(connection))
        };
        self.display.publish_target(target)?;
        Ok(())
    }

    pub(super) fn render_pane(&mut self, block: &str, rect: Rect, f: &mut Frame, focused: bool, forward_links: bool) {
        if let Some(b) = self.attachment.view().block(block)
            && !session::is_terminal(b.raw())
        {
            let kind = b.raw()["flavor"].as_str().unwrap_or_default();
            let p = rex_core::block_view::Interface::of_row(b.raw())
                .presentation(session::custom_block_label(self.attachment.raw_view(), block));
            if let Some(availability) = self.pane_availability(block) {
                ui::unavailable(f, rect, &p.title, &availability.details(false));
                return;
            }
            let text = p.placeholder.unwrap_or_else(|| rex_core::block_view::unavailable(kind));
            ui::placeholder(f, rect, &p.title, &text);
            return;
        }
        let unavailable = self.pane_availability(block);
        self.ensure_stream(block);
        self.request_size(block, rect);
        let pending = Cell { fg: Color::DarkGrey, ..Cell::default() };
        let surface = self.terminals.surface(block);
        if let Some(availability) = unavailable.as_ref().filter(|_| surface.as_ref().is_none_or(|s| !s.pane().ready()))
        {
            ui::unavailable(f, rect, "", &availability.details(true));
            return;
        }
        let Some(mut surface) = surface else {
            f.put_clipped(rect.x, rect.y, rect.w, "connecting…", &pending);
            return;
        };
        if !surface.pane().ready() {
            let msg = surface.pane().error.as_deref().unwrap_or("loading…");
            f.put_clipped(rect.x, rect.y, rect.w, msg, &pending);
            return;
        }
        let cursor = surface.draw(f, rect, forward_links);
        if let Some(copy) = &mut self.copy_mode
            && copy.mode.block == *block
        {
            surface.draw_copy(copy, f, rect);
            self.dirty |= copy.mode.search_busy();
            // Pane badges must not cover a search hit or the copy cursor.
            return;
        }
        if focused && unavailable.is_none() {
            f.cursor = cursor;
        }
        let badge = |f: &mut Frame, y: u16, note: &str| {
            let offset = rect.w.saturating_sub(note.chars().count() as u16);
            let style = Cell { fg: Color::Black, bg: Color::Yellow, ..Cell::default() };
            let badge = Rect { x: rect.x + offset, y, w: rect.w - offset, h: 1 };
            ui::fill(f, badge, style.bg);
            f.put_clipped(badge.x, y, badge.w, note, &style);
        };
        let pane = surface.pane();
        if let Some(availability) = &unavailable {
            let note = format!("{}: {}", rex_core::availability::HEADING, availability.reason_sentence());
            badge(f, rect.y, &format!(" {} ", ui::truncate(&note, rect.w.saturating_sub(2) as usize)));
        } else if let Some(code) = pane.exit_code {
            badge(f, rect.y, &format!(" exited {code} "));
        } else if let Some(why) = &pane.error {
            badge(f, rect.y, &format!(" {} ", ui::truncate(why, rect.w.saturating_sub(2) as usize)));
        }
        if let Some((above, history)) = pane.scrolled() {
            badge(f, rect.y + rect.h - 1, &format!(" ↑ {above} of {history} "));
        }
    }

    pub(super) fn request_size(&mut self, block: &str, r: Rect) {
        // A resize calls the block, which can't take one while unavailable; the next layout offers it again.
        if self.pane_availability(block).is_some() {
            return;
        }
        let Some(connection) = self.current_input_view() else { return };
        let ctl = self.attachment.control();
        let view = self.attachment.view();
        if self.attachment.is_closed()
            || self.attachment.shown_has_newer_announcement()
            || !self.terminals.attempt_size(connection, block, (r.w, r.h), || {
                self.pane_sizing.needs_claim(ctl.client_on_connection(connection).as_deref(), view, block)
            })
        {
            return;
        }
        let args = json!({"columns": r.w, "rows": r.h});
        if let Some(reconcile) = self.pane_sizing.resize(ctl, connection, view, self.attachment.session(), block, args)
        {
            let (tx, session_id) = (self.msg_tx.clone(), self.attachment.session().to_owned());
            self.tasks.spawn(async move {
                if let Some(view) = reconcile.await {
                    let _ = tx.send(AppMsg::View { connection, session_id, view: Some(view) });
                }
            });
        }
    }
}

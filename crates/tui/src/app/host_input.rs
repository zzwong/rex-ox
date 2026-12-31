//! Routes host input to the surface painted when it arrived and sends pane keys through `TerminalInput`.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LocalKeyTarget {
    ScriptQuestion(u64),
    SessionPicker(u64),
    NewSessionPrompt(u64),
    PanePicker(u64),
    Ports(u64),
    HostPicker,
    Overlay(Discriminant<Overlay>),
    CopyMode,
    Scrollback,
}

pub(super) enum KeyPress {
    Local(LocalKeyTarget),
    Terminal {
        hold: KeyHold,
        block: String,
        name: String,
        unshifted: u32,
    },
    /// Held until Rex confirms the pane a relative focus request moved to.
    Relative {
        name: String,
        unshifted: u32,
    },
}

impl App {
    pub(super) fn on_resize(&mut self, w: u16, h: u16) {
        if let Some(Overlay::Commands { menu, .. }) = &mut self.overlay {
            menu.invalidate();
        }
        if matches!(&self.overlay, Some(Overlay::Transfer(panel)) if panel.can_confirm()) {
            self.display.clear_pane_target();
        }
        if self.size != (w, h) {
            self.display.layout_changed();
            if let Some(Overlay::PanePicker(picker)) = &mut self.overlay {
                picker.invalidate(&mut self.rearrangement_serial);
            }
        }
        self.size = (w, h);
        if let Some(Overlay::Sessions(picker)) = &mut self.overlay {
            picker.unpaint();
        }
        let area = self.pane_area();
        if let Some(Overlay::Resume(view)) = &mut self.overlay
            && view.scroll != 0
            && let Some(limit) = view.scroll_limit(area)
        {
            view.scroll = view.scroll.min(limit);
        }
        self.prev = None;
        self.dirty = true;
    }

    pub(super) fn on_input(&mut self, received: Received) -> Option<String> {
        // Focus and color reports describe the outer terminal, not the
        // workspace or modal that owned the keyboard when they arrived.
        match received.input {
            Input::Event(Event::FocusLost) => {
                self.cancel_ineligible_clipboard();
                return None;
            }
            Input::Event(Event::FocusGained) => {
                self.ask_theme(false);
                return None;
            }
            Input::Osc(body) => {
                if let Some(replies) = self.theme_replies.as_mut() {
                    if replies.len() < host::MAX_COLOR_REPLIES {
                        replies.push(body);
                    }
                } else {
                    self.accept_startup_background(&body);
                }
                return None;
            }
            Input::Attributes => {
                if let Some(replies) = self.theme_replies.take() {
                    let theme = host::theme_from(replies.iter().map(String::as_str));
                    // A completed refresh with a background supersedes startup.
                    if theme.as_ref().is_some_and(|theme| theme["background"] != "") {
                        self.startup_background_until = None;
                    }
                    self.update_theme(theme);
                    if std::mem::take(&mut self.theme_again) {
                        self.ask_theme(true);
                    }
                }
                return None;
            }
            Input::SchemeChanged => {
                self.ask_theme(true);
                return None;
            }
            _ => {}
        }
        let result = self.on_workspace_input(received);
        self.cancel_ineligible_clipboard();
        result
    }

    fn on_workspace_input(&mut self, received: Received) -> Option<String> {
        if received.workspace != self.display.reader_generation() {
            // A release still belongs to the original press. Never dispatch a
            // fresh command or a press from before the new pane was painted.
            if self.display.earlier_frame(received.workspace)
                && received.target.connection().is_none_or(|c| self.display.displayed() == Some(c))
            {
                match &received.input {
                    Input::Key(k, info) if k.kind == KeyEventKind::Release => {
                        if let Some(code) = self.kitty_code(info) {
                            self.route_key_event(code, k, info, received.target);
                        }
                    }
                    Input::Event(Event::Mouse(m)) => self.release_reported_button(*m),
                    Input::Key(..) | Input::Event(Event::Paste(_)) => self.note_refresh_refusal(),
                    _ => {}
                }
            }
            return None;
        }
        if (matches!(received.input, Input::PasteTooLarge)
            || matches!(&received.input, Input::Event(Event::Paste(text)) if text.len() > 1 << 20))
            && self.reject_large_paste(&received)
        {
            return None;
        }
        if let Input::Event(Event::Mouse(m)) = &received.input {
            self.release_reported_button(*m);
        }
        self.expire_script_question();
        if let Input::Key(k, info) = &received.input
            && let Some(code) = self.kitty_code(info)
            && !self.route_key_event(code, k, info, received.target)
        {
            return None;
        }
        if let Some(stamp) = self.script_questions.open_stamp() {
            if received.target == InputTarget::ScriptQuestion(stamp) {
                match received.input {
                    Input::Key(k, info) if k.kind != KeyEventKind::Release => {
                        self.script_question_key(k, info.text.as_deref());
                    }
                    Input::Event(Event::Paste(text)) => self.script_question_paste(&text),
                    _ => {}
                }
            }
            return None;
        }
        let current = match received.target {
            InputTarget::PanePicker { id, .. }
                if matches!(received.input, Input::Key(..) | Input::Event(Event::Paste(_) | Event::Mouse(_))) =>
            {
                matches!(&self.overlay, Some(Overlay::PanePicker(picker)) if picker.id == id)
            }
            InputTarget::PanePicker { .. } => true,
            InputTarget::ConfirmPaste(id) => {
                matches!(&self.overlay, Some(Overlay::ConfirmPaste(confirm)) if confirm.id == id)
            }
            InputTarget::CloseSession(id) => {
                matches!(&self.overlay, Some(Overlay::CloseSession(confirm)) if confirm.id == id)
            }
            InputTarget::SessionPicker { id, .. } => match &self.overlay {
                Some(Overlay::Sessions(picker)) => picker.id == id,
                Some(Overlay::TargetOpening { kind: OpeningKind::Search(picker), .. }) => *picker == id,
                Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, .. }, .. }) => *picker == id,
                _ => false,
            },
            InputTarget::NewSessionPrompt { picker, .. } => {
                matches!(&self.overlay, Some(Overlay::Prompt { kind: PromptKind::NewSession { picker: id, .. }, .. }) if *id == picker)
            }
            InputTarget::Ports { .. }
                if matches!(received.input, Input::Key(..) | Input::Event(Event::Paste(_) | Event::Mouse(_))) =>
            {
                matches!(&self.overlay, Some(Overlay::Ports(picker)) if picker.accepts_input(&received))
            }
            InputTarget::Ports { .. } => true,
            target => target.is_pane(),
        };
        if !current {
            return None;
        }
        let ev = match received.input {
            Input::Key(k, info) if k.kind != KeyEventKind::Release => {
                return self.on_key(k, &info, received.target);
            }
            Input::Key(..) => return None,
            Input::Event(ev) => ev,
            Input::PasteTooLarge | Input::Osc(_) | Input::Attributes | Input::SchemeChanged => unreachable!(),
        };
        match ev {
            Event::Paste(text) if self.host_picker.is_none() => {
                if let Some(copy) = &mut self.copy_mode {
                    if let Some(pane) = self.terminals.pane(&copy.mode.block) {
                        copy.paste(&text, pane);
                        self.dirty = true;
                    }
                } else if let Some(Overlay::Prompt { text: t, .. }) = self.overlay.as_mut() {
                    t.extend(text.chars().filter(|c| !c.is_control()));
                    self.dirty = true;
                } else if let Some(Overlay::Sessions(picker)) = self.overlay.as_mut() {
                    picker.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::Activity(picker)) = self.overlay.as_mut() {
                    picker.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::Commands { menu, .. }) = self.overlay.as_mut() {
                    menu.paste(&text);
                    self.dirty = true;
                } else if let Some(Overlay::PanePicker(picker)) = self.overlay.as_mut() {
                    if matches!(received.target, InputTarget::PanePicker { .. }) {
                        picker.paste(&text, &mut self.rearrangement_serial);
                        self.dirty = true;
                    }
                } else if let Some(Overlay::Transfer(panel)) = self.overlay.as_mut() {
                    panel.paste(&text);
                    self.dirty = true;
                } else if self.overlay.is_none() {
                    self.paste(text, received.target.connection());
                }
            }
            Event::Mouse(m) if self.host_picker.is_none() && self.overlay.is_none() && self.copy_mode.is_none() => {
                use crossterm::event::MouseEventKind::{Down, ScrollDown, ScrollLeft, ScrollRight, ScrollUp};
                let same_target = received.target == self.display.target();
                let fresh = matches!(m.kind, Down(_) | ScrollUp | ScrollDown | ScrollLeft | ScrollRight);
                // A repaint can put terminal content where the user clicked a heading.
                if !fresh || (same_target && received.target.layout_epoch() == Some(self.display.epoch())) {
                    self.on_mouse(m);
                } else {
                    let local_view = same_target
                        && matches!(received.target, InputTarget::Pane(_))
                        && self.current_input_view().is_none()
                        && self.prev.is_some();
                    self.on_unstamped_mouse(m, local_view);
                }
            }
            _ => {}
        }
        None
    }

    fn reject_large_paste(&mut self, received: &Received) -> bool {
        let terminal = received.target.is_pane()
            && self.host_picker.is_none()
            && self.overlay.is_none()
            && self.copy_mode.is_none()
            && self.script_questions.open_stamp().is_none();
        let extended = terminal
            && received.target.connection().is_some_and(|connection| {
                self.terminal_input_block()
                    .and_then(|block| self.attachment.view().block(&block))
                    .is_some_and(|row| rex_core::paste::accepts_text_drop(self.attachment.control(), connection, row))
            });
        if extended && !matches!(received.input, Input::PasteTooLarge) {
            return false;
        }
        if terminal {
            self.oversized_paste_for_relative_focus();
        }
        let notice = if extended { "Paste rejected (2 MiB limit)" } else { "Paste rejected (1 MiB limit)" };
        self.paste_refused_until = Some((Instant::now() + Duration::from_secs(3), notice));
        self.dirty = true;
        true
    }

    pub(super) fn kitty_code(&self, info: &KeyInfo) -> Option<u32> {
        info.kitty_code.filter(|_| self.host_key_events)
    }

    fn local_key_target(&mut self, target: InputTarget, k: &KeyEvent) -> Option<LocalKeyTarget> {
        if let Some(stamp) = self.script_questions.open_stamp() {
            return (target == InputTarget::ScriptQuestion(stamp)).then_some(LocalKeyTarget::ScriptQuestion(stamp));
        }
        if let Some(Overlay::Sessions(picker)) = &self.overlay {
            return matches!(target, InputTarget::SessionPicker { id, .. } if id == picker.id)
                .then_some(LocalKeyTarget::SessionPicker(picker.id));
        }
        if let Some(Overlay::PanePicker(picker)) = &self.overlay {
            return matches!(target, InputTarget::PanePicker { id, .. } if id == picker.id)
                .then_some(LocalKeyTarget::PanePicker(picker.id));
        }
        if let Some(Overlay::Ports(picker)) = &self.overlay
            && let InputTarget::Ports { picker: id, .. } = target
            && picker.input_target() == target
        {
            return Some(LocalKeyTarget::Ports(id));
        }
        if let Some(Overlay::Prompt { kind: PromptKind::NewSession { picker, connection }, .. }) = &self.overlay {
            return (target == (InputTarget::NewSessionPrompt { picker: *picker, connection: *connection }))
                .then_some(LocalKeyTarget::NewSessionPrompt(*picker));
        }
        if !target.is_pane() {
            return None;
        }
        if self.host_picker.is_some() {
            return Some(LocalKeyTarget::HostPicker);
        }
        if let Some(overlay) = &self.overlay {
            return Some(LocalKeyTarget::Overlay(std::mem::discriminant(overlay)));
        }
        self.check_copy_mode();
        if self.copy_mode.is_some() {
            return Some(LocalKeyTarget::CopyMode);
        }
        (self.prefix.is_none() && !self.copy_leader && self.scrollback_page(k).is_some())
            .then_some(LocalKeyTarget::Scrollback)
    }

    /// A held key stays on the press's route even if focus or a local mode changes.
    /// The return value allows presses and local repeats to continue through normal dispatch.
    fn route_key_event(&mut self, code: u32, k: &KeyEvent, info: &KeyInfo, target: InputTarget) -> bool {
        match k.kind {
            KeyEventKind::Press => {
                self.held_keys.remove(&code);
                if let Some(local) = self.local_key_target(target, k) {
                    self.held_keys.insert(code, KeyPress::Local(local));
                }
                true
            }
            KeyEventKind::Repeat => match self.held_keys.get(&code) {
                Some(KeyPress::Local(original)) => {
                    let original = *original;
                    Some(original) == self.local_key_target(target, k)
                }
                Some(KeyPress::Terminal { hold, name, unshifted, block }) => {
                    if self.display.awaiting_view_paint()
                        && (self.display.slow_refresh() || self.clipboard.painted_block.as_ref() != Some(block))
                    {
                        self.note_refresh_refusal();
                        return false;
                    }
                    let Some(mut key) = keys::to_rex(k, info) else { return false };
                    key.key.clone_from(name);
                    key.unshifted = *unshifted;
                    if !self.queues_earlier() {
                        hold.repeat(key.to_json(), &[]);
                        return false;
                    }
                    let block = block.clone();
                    self.queue_earlier_repeat(code, block, key);
                    false
                }
                Some(KeyPress::Relative { name, unshifted }) => {
                    if let Some(mut key) = keys::to_rex(k, info) {
                        key.key.clone_from(name);
                        key.unshifted = *unshifted;
                        self.hold_relative(Some(code), k.kind, key);
                    }
                    false
                }
                None => false,
            },
            KeyEventKind::Release => {
                match (self.held_keys.remove(&code), keys::to_rex(k, info)) {
                    (Some(KeyPress::Terminal { hold, name, unshifted, block }), Some(mut key)) => {
                        key.key = name;
                        key.unshifted = unshifted;
                        self.release_earlier_press(code, block, hold, key);
                    }
                    (Some(KeyPress::Relative { name, unshifted }), Some(mut key)) => {
                        key.key = name;
                        key.unshifted = unshifted;
                        self.hold_relative(Some(code), k.kind, key);
                    }
                    _ => {}
                }
                false
            }
        }
    }

    pub(super) fn on_key(&mut self, k: KeyEvent, info: &KeyInfo, target: InputTarget) -> Option<String> {
        if self.status.take().is_some() {
            self.dirty = true;
        }
        if let Some(picker) = &mut self.host_picker {
            match picker.key(k, self.attachment.endpoint()) {
                Step::Stay => {}
                Step::Close => {
                    self.host_picker = None;
                }
                Step::CurrentSessions => {
                    self.host_picker = None;
                    self.open_sessions();
                }
            }
            self.dirty = true;
            return None;
        }
        if self.overlay.is_some() {
            self.dirty = true;
            return self.on_overlay_key(k, info.text.as_deref(), target);
        }
        self.check_copy_mode();
        if self.copy_mode.is_some() {
            self.on_copy_key(k, info);
            return None;
        }
        if std::mem::take(&mut self.copy_leader) {
            if k.code == KeyCode::Char('[') && k.modifiers.is_empty() {
                self.enter_copy_mode();
            }
            self.dirty = true;
            return None;
        }
        if self.prefix.is_none() && copy_mode::is_gui_leader(&k) {
            self.copy_leader = true;
            self.dirty = true;
            return None;
        }
        let is_prefix = self.bindings.is_prefix(k);
        let connection = target.connection();
        if let Some(mut context) = self.prefix.take() {
            self.dirty = true;
            context.connection = context.connection.filter(|&prefix| Some(prefix) == connection);
            context.layout_epoch = context.layout_epoch.filter(|&prefix| Some(prefix) == target.layout_epoch());
            if let Some(command) = self.bindings.lookup(k) {
                return self.command(command, context, k.kind);
            }
            if k.code != KeyCode::Esc {
                self.status = Some(format!("Unknown command · {} help", self.bindings.shortcut(Command::Help)));
            }
            return None;
        }
        if is_prefix {
            self.prefix = Some(CommandContext { connection, layout_epoch: target.layout_epoch() });
            self.dirty = true;
            return None;
        }
        if let Some((block, up)) = self.scrollback_page(&k) {
            self.scroll_page(&block, up);
            return None;
        }
        self.follow_focused();
        self.send_key(&k, info, connection);
        None
    }

    pub(super) fn enter_copy_mode(&mut self) {
        self.clear_selection();
        self.copy_mode = self.focused_block().and_then(|block| self.terminals.surface(&block)?.enter_copy(&block));
        self.modal_opened();
    }

    pub(super) fn leave_copy_mode(&mut self) {
        if let Some(copy) = self.copy_mode.take() {
            if let Some(mut surface) = self.terminals.surface(&copy.mode.block) {
                surface.leave_copy(copy);
            }
            self.dirty = true;
        }
    }

    pub(super) fn check_copy_mode(&mut self) {
        if let Some(copy) = &self.copy_mode
            && (self.focused_block().as_deref() != Some(copy.mode.block.as_str())
                || !self.terminals.pane(&copy.mode.block).is_some_and(|pane| copy.same_screen(pane)))
        {
            self.leave_copy_mode();
        }
    }

    fn on_copy_key(&mut self, k: KeyEvent, info: &KeyInfo) {
        let Some(copy) = &mut self.copy_mode else { return };
        let Some(mut surface) = self.terminals.surface(&copy.mode.block) else { return };
        match surface.copy_key(copy, k, info) {
            Outcome::Stay => {}
            Outcome::Leave => self.leave_copy_mode(),
            Outcome::Copy(text) => {
                self.leave_copy_mode();
                self.copy(&text);
            }
        }
        self.dirty = true;
    }

    /// Programs that take over scrolling get Shift+Page Up and Down themselves.
    fn scrollback_page(&self, k: &KeyEvent) -> Option<(String, bool)> {
        let up = match (k.modifiers, k.code) {
            (KeyModifiers::SHIFT, KeyCode::PageUp) => true,
            (KeyModifiers::SHIFT, KeyCode::PageDown) => false,
            _ => return None,
        };
        let block = self.focused_block()?;
        matches!(self.terminals.pane(&block)?.wheel(), Wheel::Scrollback).then_some((block, up))
    }

    pub(super) fn scroll_page(&mut self, block: &str, up: bool) {
        let rows = self.placement.content_rect(block).map_or(1, |r| r.h.max(2) - 1);
        if let Some(mut surface) = self.terminals.surface(block) {
            surface.scroll(if up { -(rows as isize) } else { rows as isize });
            self.dirty = true;
        }
    }

    /// Typing goes to the bottom of the focused pane, where the program is.
    pub(super) fn follow_focused(&mut self) {
        self.clear_selection();
        if let Some(block) = self.focused_block()
            && let Some(mut surface) = self.terminals.surface(&block)
            && (!surface.pane().ready() || surface.pane().scrolled().is_some())
        {
            surface.scroll_to_bottom();
            self.dirty = true;
        }
    }

    pub(super) fn terminal_input_block(&self) -> Option<String> {
        if self.navigation.holds_input() {
            return None;
        }
        let block = if let Some(block) = self.shell_creates.source() {
            // Rex can focus the new shell before its creation reply reaches us.
            block.to_owned()
        } else if let Some(block) = self.pending_pointer_focus() {
            block.to_owned()
        } else if self.relative_focus.is_some() {
            return None;
        } else if let Some(target) = &self.navigation.painted_target {
            // A peer can move Rex focus before the updated view is painted.
            if target.session != self.attachment.session() || !self.display.displayed().is_some_and(|c| self.accepts(c))
            {
                return None;
            }
            target.pane.clone()
        } else {
            self.focused_block()?
        };
        self.is_terminal(&block).then_some(block)
    }

    pub(super) fn reject_refresh_input(&mut self) -> bool {
        if self.relative_floor_refuses_input() {
            self.note_refresh_refusal();
            return true;
        }
        if !self.display.awaiting_view_paint() {
            return false;
        }
        if !self.display.slow_refresh() && self.same_painted_terminal() {
            return false;
        }
        self.note_refresh_refusal();
        true
    }

    fn same_painted_terminal(&self) -> bool {
        self.clipboard.painted_block.as_ref().is_some_and(|block| self.terminal_input_block().as_ref() == Some(block))
    }

    fn note_refresh_refusal(&mut self) {
        self.status.get_or_insert_with(|| "Input not sent while refreshing the session.".into());
        self.dirty = true;
    }

    pub(super) fn send_key(&mut self, k: &KeyEvent, info: &KeyInfo, connection: Option<u64>) {
        if self.hold_relative_key(k, info, connection) {
            return;
        }
        if self.reject_refresh_input() {
            return;
        }
        let Some(key) = keys::to_rex(k, info) else { return };
        let Some(connection) = connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c)) else {
            self.status = Some(KEY_NOT_SENT.into());
            self.dirty = true;
            return;
        };
        let Some(block) = self.terminal_input_block() else { return };
        if let Some(code) = self.kitty_code(info) {
            if let Some(hold) =
                self.input.hold_key_on_connection(connection, self.attachment.session(), &block, key.to_json(), code)
            {
                self.held_keys
                    .insert(code, KeyPress::Terminal { hold, block, name: key.key, unshifted: key.unshifted });
            }
        } else if self.display.awaiting_view_paint()
            || self.shell_creates.pending()
            || self.pending_pointer_focus().is_some()
            || self.paste_pending(connection, &block)
            || self.navigation.painted_target.is_some()
        {
            // Rex can move focus to the new shell before the TUI paints it.
            self.input.key_to_block_on_connection(connection, self.attachment.session(), &block, key.to_json(), &[]);
        } else {
            self.input.focused_key_on_connection(connection, self.attachment.session(), &block, key.to_json(), &[]);
        }
    }

    pub(super) fn forget_held_keys(&mut self, block: &str) {
        self.relative_target_lost(block);
        self.held_keys.retain(|_, press| !matches!(press, KeyPress::Terminal { block: held, .. } if held == block));
    }
}

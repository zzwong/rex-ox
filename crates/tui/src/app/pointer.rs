use std::collections::{BTreeMap, HashMap};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ghostty_vt::{key::Mods, mouse};
use rex_core::{
    input::{MouseHold, MouseRelease, PasteReservation},
    pane::{MouseMode, PanePoint, Wheel},
    session::{FocusRequest, PaneResize},
};
use serde_json::{Value, json};

use super::{App, AppMsg, Drag, Overlay, PASTE_NOT_SENT, Rect, read_view};

mod confirmation;
pub(super) use confirmation::ConfirmPaste;

#[cfg(test)]
mod tests;

const WHEEL_ROWS: usize = 3;
const MAX_PENDING: usize = 64;
const MAX_PASTE_BYTES: usize = 16 << 20;
const REPORT_BUTTONS: [MouseButton; 3] = [MouseButton::Left, MouseButton::Right, MouseButton::Middle];

#[derive(Default)]
pub(super) struct Pointer {
    capture: Option<Capture>,
    releases: Vec<Release>,
    mode_checks: HashMap<String, u64>,
    next_id: u64,
    focus_id: u64,
    focus: HashMap<u64, Focus>,
    pastes: BTreeMap<u64, PasteOrder>,
}

struct Capture {
    block: String,
    mode: MouseMode,
    held: [Option<Held>; 3],
}

struct Held {
    hold: MouseHold,
    cell: (u16, u16),
    press_id: u64,
    recovery_mode: Option<MouseMode>,
}

struct Release {
    block: String,
    mode: MouseMode,
    recoverable: bool,
    connection: u64,
    report: MouseRelease,
}

struct Focus {
    block: String,
    pastes: Vec<PendingPaste>,
}

struct PendingPaste {
    slot: PasteReservation,
    text: String,
    confirmed: bool,
}

struct PasteOrder {
    block: String,
    connection: u64,
    other_panes: HashMap<String, PasteReservation>,
}

pub(super) struct FocusReply {
    id: u64,
    connection: u64,
    result: anyhow::Result<Option<Value>>,
}

pub(super) struct ModeReply {
    block: String,
    id: u64,
    connection: u64,
    mode: Option<MouseMode>,
}

impl Capture {
    fn cancel(&self) {
        for held in self.held.iter().flatten() {
            held.hold.cancel();
        }
    }
}

impl Pointer {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

impl App {
    pub(super) fn on_mouse(&mut self, event: MouseEvent) {
        let (x, y) = (event.column, event.row);
        let mods = mouse_mods(event.modifiers);
        match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.mouse_wheel(x, y, event.kind == MouseEventKind::ScrollUp, mods);
            }
            MouseEventKind::Down(button) => self.mouse_down(x, y, button, event.modifiers),
            MouseEventKind::Drag(MouseButton::Left) if self.drag.is_some() => match &mut self.drag {
                Some(Drag::Border { border, sent }) => {
                    let pos = if border.direction == "horizontal" { x } else { y };
                    if *sent != Some(pos)
                        && let Some(ratio) = border.ratio_at(pos)
                    {
                        *sent = Some(pos);
                        let payload = border.resize(ratio).payload(self.attachment.session());
                        self.call(PaneResize::METHOD, payload);
                    }
                }
                Some(Drag::Select { block, at }) => {
                    if let Some(rect) = self.placement.content_rect(block)
                        && let Some(mut surface) = self.terminals.surface(block)
                    {
                        *at = pane_point(rect, x, y);
                        surface.select_drag(*at);
                        self.dirty = true;
                    }
                }
                None => {}
            },
            MouseEventKind::Drag(_) | MouseEventKind::Moved if self.pointer.capture.is_some() => {
                self.move_mouse_capture(x, y, mods);
            }
            MouseEventKind::Moved if self.drag.is_none() && !event.modifiers.contains(KeyModifiers::SHIFT) => {
                if let Some((block, rect)) = self.pane_at(x, y) {
                    let bytes = self.encode_report(&block, mouse::Action::Motion, None, mods, false, cell(rect, x, y));
                    self.write_pointer(&block, &bytes);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(Drag::Select { block, at }) = self.drag.take() {
                    let at = self.pointer_rect(&block).map_or(at, |rect| pane_point(rect, x, y));
                    match self.terminals.surface(&block).and_then(|mut surface| surface.select_release(at)) {
                        Some(text) => self.copy(&text),
                        None => self.selection = None,
                    }
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    pub(super) fn on_unstamped_mouse(&mut self, event: MouseEvent, local_view: bool) {
        let (x, y) = (event.column, event.row);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) if local_view && self.drag.is_none() => {
                if self.size.1 > 1 && y == self.size.1 - 1 && x < self.painted_tabs.session_end {
                    self.open_sessions();
                } else if let Some((block, rect)) = self.pane_at(x, y) {
                    self.clear_selection();
                    self.begin_pointer_selection(block, pane_point(rect, x, y));
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if local_view => {
                if let Some((block, _)) = self.pane_at(x, y)
                    && let Some(mut surface) = self.terminals.surface(&block)
                {
                    let rows = WHEEL_ROWS as isize;
                    surface.scroll(if event.kind == MouseEventKind::ScrollUp { -rows } else { rows });
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn mouse_down(&mut self, x: u16, y: u16, button: MouseButton, modifiers: KeyModifiers) {
        if let Some(block) = self.placement.pane_heading_at(x, y) {
            if button == MouseButton::Left && self.drag.is_none() {
                let block = block.to_owned();
                self.clear_selection();
                self.focus_pointer_pane(&block);
            }
            return;
        }
        let shift = modifiers.contains(KeyModifiers::SHIFT);
        if !shift && let Some(capture) = &self.pointer.capture {
            let block = capture.block.clone();
            if let Some(rect) = self.pointer_rect(&block) {
                self.press_mouse_report(block, cell(rect, x, y), button, mouse_mods(modifiers));
            }
            return;
        }
        if self.drag.is_some() && button == MouseButton::Left {
            return;
        }
        if self.drag.is_none() {
            self.clear_selection();
        }
        if y == self.size.1.saturating_sub(1) {
            self.click_status(x);
            return;
        }
        self.dirty |= self.status.take().is_some();
        if button == MouseButton::Left
            && let Some(border) = self.placement.border_at(x, y)
        {
            self.drag = Some(Drag::Border { border: border.clone(), sent: None });
            return;
        }
        let Some((block, rect)) = self.pane_at(x, y) else { return };
        self.focus_pointer_pane(&block);
        if !shift && self.terminals.pane(&block).is_some_and(|pane| pane.mouse_tracking()) {
            self.press_mouse_report(block, cell(rect, x, y), button, mouse_mods(modifiers));
        } else if button == MouseButton::Left {
            self.begin_pointer_selection(block, pane_point(rect, x, y));
        }
    }

    fn begin_pointer_selection(&mut self, block: String, at: PanePoint) {
        let Some(mut surface) = self.terminals.surface(&block) else { return };
        surface.select_press(at, self.clock.elapsed());
        self.selection = Some(block.clone());
        self.drag = Some(Drag::Select { block, at });
        self.dirty = true;
    }

    fn mouse_wheel(&mut self, x: u16, y: u16, up: bool, mods: Mods) {
        if self.placement.pane_heading_at(x, y).is_some() {
            return;
        }
        let target = match &self.pointer.capture {
            Some(capture) => self.pointer_rect(&capture.block).map(|rect| (capture.block.clone(), rect)),
            None => self.pane_at(x, y),
        };
        let Some((block, rect)) = target else { return };
        let Some(mut surface) = self.terminals.surface(&block) else { return };
        match surface.pane().wheel() {
            Wheel::Report => {
                let button = if up { mouse::Button::Four } else { mouse::Button::Five };
                let bytes = surface.encode_mouse(mouse::Action::Press, Some(button), mods, false, cell(rect, x, y));
                self.write_pointer(&block, &bytes);
            }
            Wheel::Arrows => {
                let keys = surface.pane().arrow(up).repeat(WHEEL_ROWS);
                self.write_pointer(&block, keys.as_bytes());
            }
            Wheel::Scrollback => {
                surface.scroll(if up { -(WHEEL_ROWS as isize) } else { WHEEL_ROWS as isize });
                self.dirty = true;
            }
        }
    }

    fn pointer_rect(&self, block: &str) -> Option<Rect> {
        self.placement.content_rect(block)
    }

    fn write_pointer(&mut self, block: &str, bytes: &[u8]) {
        if !bytes.is_empty()
            && !self.navigation.holds_input()
            && self.accepts(self.attachment.generation())
            && self.is_terminal(block)
            && !self.pointer.mode_checks.contains_key(block)
            && self.order_after_pastes(block)
        {
            self.input.write_on_connection(self.attachment.generation(), self.attachment.session(), block, bytes);
        }
    }

    fn mouse_mode(&self, block: &str) -> Option<MouseMode> {
        MouseMode::of_terminal(self.terminals.pane(block)?.terminal()?)
    }

    fn encode_report(
        &mut self,
        block: &str,
        action: mouse::Action,
        button: Option<mouse::Button>,
        mods: Mods,
        pressed: bool,
        cell: (u16, u16),
    ) -> Vec<u8> {
        self.terminals
            .surface(block)
            .map_or_else(Vec::new, |mut surface| surface.encode_mouse(action, button, mods, pressed, cell))
    }

    fn press_mouse_report(&mut self, block: String, cell: (u16, u16), button: MouseButton, mods: Mods) {
        let connection = self.attachment.generation();
        self.pointer.releases.retain(|release| release.report.pending());
        if self.navigation.holds_input()
            || !self.accepts(connection)
            || !self.is_terminal(&block)
            || self.pointer.mode_checks.contains_key(&block)
            || self.pointer.releases.len() >= MAX_PENDING
        {
            return;
        }
        let index = button_index(button);
        if self.pointer.capture.as_ref().is_some_and(|capture| {
            capture.held[index].is_some()
                || capture.held.iter().flatten().any(|held| held.hold.connection() != connection)
        }) {
            return;
        }
        let Some(mode) = self.mouse_mode(&block) else { return };
        let bytes = self.encode_report(&block, mouse::Action::Press, Some(mouse_button(button)), mods, true, cell);
        if bytes.is_empty() || !self.order_after_pastes(&block) {
            return;
        }
        if let Some(hold) = self.input.mouse_press(connection, self.attachment.session(), &block, bytes) {
            let press_id = self.pointer.next_id();
            let capture = self.pointer.capture.get_or_insert_with(|| Capture { block, mode, held: Default::default() });
            capture.held[index] = Some(Held { hold, cell, press_id, recovery_mode: Some(mode) });
        }
    }

    fn move_mouse_capture(&mut self, x: u16, y: u16, mods: Mods) {
        let Some(capture) = &self.pointer.capture else { return };
        let block = capture.block.clone();
        let Some(rect) = self.pointer_rect(&block) else { return };
        let at = cell(rect, x, y);
        let capture = self.pointer.capture.as_mut().unwrap();
        for held in capture.held.iter_mut().flatten() {
            held.cell = at;
        }
        let index = capture
            .held
            .iter()
            .enumerate()
            .filter_map(|(index, held)| Some((held.as_ref()?.press_id, index)))
            .max()
            .unwrap()
            .1;
        let bytes = self.encode_report(
            &block,
            mouse::Action::Motion,
            Some(mouse_button(REPORT_BUTTONS[index])),
            mods,
            true,
            at,
        );
        let hold = &self.pointer.capture.as_ref().unwrap().held[index].as_ref().unwrap().hold;
        if !bytes.is_empty() && self.accepts(hold.connection()) && self.order_after_pastes(&block) {
            self.pointer.capture.as_ref().unwrap().held[index].as_ref().unwrap().hold.motion(bytes);
        }
    }

    // An overlay can consume ordinary input after the press. Mouse-up still
    // belongs to the terminal that got the press.
    pub(super) fn release_reported_button(&mut self, event: MouseEvent) {
        let MouseEventKind::Up(button) = event.kind else { return };
        let Some(capture) = &mut self.pointer.capture else { return };
        let Some(held) = capture.held[button_index(button)].take() else { return };
        let block = capture.block.clone();
        let capture_mode = capture.mode;
        let pressed = capture.held.iter().any(Option::is_some);
        if !pressed {
            self.pointer.capture = None;
        }
        let Some(mode) = self.mouse_mode(&block).filter(|mode| capture_mode.same_encoding(*mode)) else {
            held.hold.cancel();
            return;
        };
        let connection = held.hold.connection();
        let live = self.accepts(connection);
        let recoverable = held.recovery_mode == Some(mode);
        if !self.is_terminal(&block) || (!live && !recoverable) {
            held.hold.cancel();
            return;
        }
        let at = self.pointer_rect(&block).map_or(held.cell, |rect| cell(rect, event.column, event.row));
        let bytes = self.encode_report(
            &block,
            mouse::Action::Release,
            Some(mouse_button(button)),
            mouse_mods(event.modifiers),
            pressed,
            at,
        );
        if bytes.is_empty() {
            return;
        }
        let (report, write) = held.hold.prepare_release(bytes);
        if let Some(write) = write.filter(|_| live) {
            if self.order_after_pastes(&block) {
                write.submit();
            } else {
                write.discard_after_failure();
            }
        }
        if report.pending() {
            self.pointer.releases.push(Release { block, mode, recoverable, connection, report });
            self.check_recovered_mouse_modes();
        }
    }

    pub(super) fn forget_pointer_targets(&mut self, removed: impl Fn(&str) -> bool) {
        if self.pointer.capture.as_ref().is_some_and(|capture| removed(&capture.block)) {
            self.pointer.capture.take().unwrap().cancel();
        }
        self.pointer.releases.retain(|release| {
            if removed(&release.block) {
                release.report.cancel_gesture();
                return false;
            }
            release.report.pending()
        });
        if let Some(Overlay::ConfirmPaste(confirm)) = &self.overlay
            && self.pointer.pastes.get(&confirm.id).is_some_and(|paste| removed(&paste.block))
        {
            self.overlay = None;
        }
        self.pointer.focus.retain(|_, focus| !removed(&focus.block));
        self.pointer.mode_checks.retain(|block, _| !removed(block));
        for paste in self.pointer.pastes.values_mut() {
            paste.other_panes.retain(|block, _| !removed(block));
        }
    }

    pub(super) fn check_mouse_mode(&mut self, block: &str) {
        let captured = self.pointer.capture.as_ref().filter(|capture| capture.block == block);
        if captured.is_none() && !self.pointer.releases.iter().any(|release| release.block == block) {
            return;
        }
        let mode = self.mouse_mode(block);
        if let Some(capture) = self.pointer.capture.as_mut().filter(|capture| capture.block == block) {
            if mode.is_some_and(|mode| capture.mode.same_encoding(mode)) {
                for held in capture.held.iter_mut().flatten() {
                    held.recovery_mode = held.recovery_mode.filter(|&original| Some(original) == mode);
                }
            } else {
                self.pointer.capture.take().unwrap().cancel();
            }
        }
        let live = self.accepts(self.attachment.generation()).then_some(self.attachment.generation());
        self.pointer.releases.retain_mut(|release| {
            if release.block == block && Some(release.mode) != mode {
                if live != Some(release.connection) || !mode.is_some_and(|mode| release.mode.same_encoding(mode)) {
                    release.report.cancel_gesture();
                    return false;
                }
                release.recoverable = false;
            }
            release.report.pending()
        });
    }

    pub(super) fn pointer_lost(&mut self) {
        if matches!(self.overlay, Some(Overlay::ConfirmPaste(_))) {
            self.overlay = None;
        }
        self.pointer.focus.clear();
        self.pointer.mode_checks.clear();
        self.pointer.pastes.clear();
    }

    pub(super) fn check_recovered_mouse_modes(&mut self) {
        let connection = self.attachment.generation();
        if !self.accepts(connection)
            || !self.attachment.accepted_on(connection)
            || self.attachment.shown_has_newer_announcement()
        {
            return;
        }
        self.pointer.releases.retain(|release| {
            if release.connection != connection && !release.recoverable {
                release.report.cancel_gesture();
                return false;
            }
            release.report.pending()
        });
        let blocks: Vec<_> = self
            .pointer
            .releases
            .iter()
            .filter(|release| release.connection != connection)
            .map(|release| release.block.clone())
            .collect();
        for block in blocks {
            if self.pointer.mode_checks.contains_key(&block) {
                continue;
            }
            let id = self.pointer.next_id();
            self.pointer.mode_checks.insert(block.clone(), id);
            let request = self.attachment.control().request_on_connection(
                connection,
                "block.method",
                json!({"session_id": self.attachment.session(), "block_id": block, "method": "modes", "args": {}}),
            );
            let tx = self.msg_tx.clone();
            self.tasks.spawn(async move {
                let mode = request.await.ok().and_then(|reply| MouseMode::of_response(&reply));
                let _ = tx.send(AppMsg::MouseMode(ModeReply { block, id, connection, mode }));
            });
        }
    }

    pub(super) fn mouse_mode_replied(&mut self, ModeReply { block, id, connection, mode }: ModeReply) {
        if !self.accepts(connection) || self.pointer.mode_checks.get(&block) != Some(&id) {
            return;
        }
        self.pointer.mode_checks.remove(&block);
        if self.attachment.shown_has_newer_announcement() {
            return;
        }
        let valid = self.attachment.accepted_on(connection)
            && self.pointer.pastes.is_empty()
            && self.is_terminal(&block)
            && mode.is_some()
            && self.mouse_mode(&block) == mode;
        let mut recover = Vec::new();
        for release in &self.pointer.releases {
            if release.block == block && release.connection != connection {
                if valid && Some(release.mode) == mode {
                    recover.push(&release.report);
                } else {
                    release.report.cancel_gesture();
                }
            }
        }
        MouseRelease::recover_batch(connection, &recover);
        self.pointer.releases.retain(|release| release.report.pending());
    }

    pub(super) fn pending_pointer_focus(&self) -> Option<&str> {
        self.pointer.focus.get(&self.pointer.focus_id).map(|focus| focus.block.as_str())
    }

    pub(super) fn supersede_pointer_focus(&mut self) {
        // A different navigation action changes the target for future pastes.
        // Pastes already waiting keep their original focus request.
        self.pointer.focus_id = 0;
    }

    fn focus_pointer_pane(&mut self, block: &str) {
        let current = self.pending_pointer_focus().map(str::to_owned).or_else(|| self.focused_block());
        if current.as_deref() != Some(block) {
            self.request_pointer_focus(block.to_owned(), FocusRequest::Block(block.to_owned()));
        }
    }

    pub(super) fn focus_pointer_window(&mut self, window: String) {
        let block = self.attachment.view().window(&window).and_then(|w| w.focused_block_id()).map(str::to_owned);
        let request = FocusRequest::Window(window);
        if let Some(block) = block {
            self.request_pointer_focus(block, request);
        } else {
            if self.accepts(self.attachment.generation()) {
                self.shell_creates.follow_pointer_focus();
            }
            let connection = self.attachment.control().connection();
            let payload = request.payload(self.attachment.session());
            self.end_relative_focus(super::relative_focus::KEYS_UNCONFIRMED);
            self.reset_navigation();
            self.call_on(connection, request.method(), payload);
        }
    }

    fn request_pointer_focus(&mut self, block: String, focus: FocusRequest) {
        let connection = self.attachment.generation();
        if !self.accepts(connection) {
            return;
        }
        if self.pointer.focus.len() >= MAX_PENDING {
            self.status = Some("Focus is waiting for Rex".into());
            self.dirty = true;
            return;
        }
        // A deliberate focus change takes over input routing, not the create's directory lookup.
        self.shell_creates.follow_pointer_focus();
        self.end_relative_focus(super::relative_focus::KEYS_UNCONFIRMED);
        self.reset_navigation();
        let id = self.pointer.next_id();
        self.pointer.focus_id = id;
        self.pointer.focus.insert(id, Focus { block, pastes: Vec::new() });
        let (ctl, tx, session) =
            (self.attachment.control().clone(), self.msg_tx.clone(), self.attachment.session().to_owned());
        let request = ctl.request_on_connection(connection, focus.method(), focus.payload(&session));
        self.tasks.spawn(async move {
            let result = match request.await {
                Ok(_) => Ok(read_view(&ctl, connection, &session).await.ok()),
                Err(error) => Err(error),
            };
            let _ = tx.send(AppMsg::PointerFocus(FocusReply { id, connection, result }));
        });
    }

    pub(super) fn pointer_focus_replied(&mut self, FocusReply { id, connection, result }: FocusReply) {
        let Some(focus) = self.pointer.focus.remove(&id) else { return };
        if !self.accepts(connection) {
            return;
        }
        match result {
            Ok(view) => {
                if view.is_some() {
                    self.on_view_reply(connection, view);
                }
                if self.is_terminal(&focus.block) {
                    for paste in focus.pastes {
                        let recheck = self.bindings.confirm_multiline_paste && paste.slot.recheck_brackets(&paste.text);
                        let slot = if paste.confirmed || recheck {
                            let Some(pane) = self.terminals.pane(&focus.block) else { continue };
                            let Some(slot) = paste.slot.with_current_mode(pane) else { continue };
                            if !paste.confirmed && !slot.bracketed() {
                                self.status = Some("Paste cancelled. Bracketed paste turned off.".into());
                                self.dirty = true;
                                continue;
                            }
                            slot
                        } else {
                            paste.slot
                        };
                        slot.fill(&paste.text);
                    }
                }
            }
            Err(error) => {
                if matches!(&self.overlay, Some(Overlay::ConfirmPaste(confirm)) if confirm.focus == Some(id)) {
                    self.overlay = None;
                }
                self.status = Some(format!("Could not confirm focus: {error:#}"));
            }
        }
    }

    pub(super) fn paste(&mut self, text: String, connection: Option<u64>) {
        if self.refuse_paste_for_relative_focus() || self.reject_refresh_input() {
            return;
        }
        let Some(connection) = connection.filter(|&c| self.display.displayed() == Some(c) && self.accepts(c)) else {
            self.status = Some(if self.current_input_view().is_none() {
                "Paste was dropped while the Rex server was disconnected".into()
            } else {
                PASTE_NOT_SENT.into()
            });
            self.dirty = true;
            return;
        };
        if self.status.as_deref() == Some(PASTE_NOT_SENT) {
            self.status = None;
            self.dirty = true;
        }
        self.follow_focused();
        let Some(block) = self.terminal_input_block() else { return };
        let bracketed = self.terminals.pane(&block).is_some_and(rex_core::pane::Pane::bracketed_paste);
        let pending = self.shell_creates.source().is_none() && self.pending_pointer_focus().is_some();
        if pending {
            let pastes = self.pointer.focus.values().flat_map(|focus| &focus.pastes);
            if pastes.clone().count() >= MAX_PENDING
                || pastes.map(|paste| paste.text.len()).sum::<usize>() + text.len() > MAX_PASTE_BYTES
            {
                self.status = Some("Paste was dropped while waiting for focus".into());
                self.dirty = true;
                return;
            }
        }
        if !self.order_after_pastes(&block) {
            return;
        }
        let Some(mut slot) =
            self.input.reserve_paste_on_connection(connection, self.attachment.session(), &block, bracketed)
        else {
            return;
        };
        slot.allow_text_drop(self.attachment.view().block(&block));
        let done = slot.completion();
        let id = self.pointer.next_id();
        self.pointer.pastes.insert(id, PasteOrder { block, connection, other_panes: HashMap::new() });
        let tx = self.msg_tx.clone();
        self.tasks.spawn(async move {
            let _ = done.await;
            let _ = tx.send(AppMsg::PointerPasteFinished(id));
        });
        let focus = pending.then_some(self.pointer.focus_id);
        if self.bindings.confirm_multiline_paste
            && let Some(warning) = rex_core::paste::warning(&text, slot.bracketed())
        {
            self.show_overlay(Overlay::ConfirmPaste(ConfirmPaste { id, focus, warning, slot, text }));
        } else {
            self.send_paste(focus, PendingPaste { slot, text, confirmed: false });
        }
    }

    fn send_paste(&mut self, focus: Option<u64>, paste: PendingPaste) {
        // The focus reply and the user's decision can arrive in either order.
        if let Some(focus) = focus.and_then(|id| self.pointer.focus.get_mut(&id)) {
            focus.pastes.push(paste);
        } else {
            paste.slot.fill(&paste.text);
        }
    }

    pub(super) fn paste_pending(&self, connection: u64, block: &str) -> bool {
        self.pointer.pastes.values().any(|paste| paste.connection == connection && paste.block == block)
    }

    pub(super) fn pointer_paste_finished(&mut self, id: u64) {
        self.pointer.pastes.remove(&id);
    }

    fn order_after_pastes(&mut self, block: &str) -> bool {
        // The destination already has the paste in its input lane. A report
        // to a different pane needs a slot in that lane until the paste ends.
        for paste in self.pointer.pastes.values_mut() {
            if paste.connection != self.attachment.generation()
                || paste.block == block
                || paste.other_panes.contains_key(block)
            {
                continue;
            }
            let Some(slot) = self.input.reserve_paste_on_connection(
                self.attachment.generation(),
                self.attachment.session(),
                block,
                false,
            ) else {
                return false;
            };
            paste.other_panes.insert(block.to_owned(), slot);
        }
        true
    }

    pub(super) fn clear_selection(&mut self) {
        if let Some(block) = self.selection.take() {
            if let Some(mut surface) = self.terminals.surface(&block) {
                surface.clear_selection();
            }
            self.dirty = true;
        }
    }

    /// Keeps a selection drag held past a pane's edge scrolling.
    pub(super) fn autoscroll(&mut self) {
        if let Some(Drag::Select { block, at }) = &self.drag
            && let Some(mut surface) = self.terminals.surface(block)
            && surface.select_autoscroll(*at)
        {
            self.dirty = true;
        }
    }

    fn pane_at(&self, x: u16, y: u16) -> Option<(String, Rect)> {
        self.placement.content_at(x, y).map(|(id, rect)| (id.to_owned(), rect))
    }

    /// A click on a window tab switches to that window; one on the session
    /// name opens the session list.
    pub(super) fn click_status(&mut self, x: u16) {
        let tabs = &self.painted_tabs;
        self.dirty |= self.status.take().is_some();
        if x < tabs.session_end {
            self.open_sessions();
        } else if let Some(tab) = tabs.windows.iter().find(|tab| tab.span.contains(&x)) {
            self.focus_pointer_window(tab.id.clone());
        }
    }
}

fn pane_point(r: Rect, x: u16, y: u16) -> PanePoint {
    PanePoint { x: i32::from(x) - i32::from(r.x), y: i32::from(y) - i32::from(r.y), at_top: r.y == 0 }
}

fn cell(rect: Rect, x: u16, y: u16) -> (u16, u16) {
    let (x, y) = rect.clamp(x, y);
    (x - rect.x, y - rect.y)
}

fn button_index(button: MouseButton) -> usize {
    REPORT_BUTTONS.iter().position(|&candidate| candidate == button).unwrap()
}

fn mouse_mods(m: KeyModifiers) -> Mods {
    let mut mods = Mods::empty();
    for (k, g) in [
        (KeyModifiers::SHIFT, Mods::SHIFT),
        (KeyModifiers::ALT, Mods::ALT),
        (KeyModifiers::CONTROL, Mods::CTRL),
        (KeyModifiers::SUPER, Mods::SUPER),
    ] {
        if m.contains(k) {
            mods |= g;
        }
    }
    mods
}

fn mouse_button(b: MouseButton) -> mouse::Button {
    match b {
        MouseButton::Left => mouse::Button::Left,
        MouseButton::Right => mouse::Button::Right,
        MouseButton::Middle => mouse::Button::Middle,
    }
}

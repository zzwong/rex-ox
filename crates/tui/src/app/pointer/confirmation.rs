use rex_core::{input::PasteReservation, paste::Warning};
use unicode_width::UnicodeWidthStr as _;

use super::PendingPaste;
use crate::app::{
    App, Cell, Color, Frame, InputTarget, KeyCode, KeyEvent, KeyEventKind, Overlay, Rect, script_questions, ui,
};

pub(in crate::app) struct ConfirmPaste {
    pub(in crate::app) id: u64,
    pub(super) focus: Option<u64>,
    pub(super) warning: Warning,
    pub(super) slot: PasteReservation,
    pub(super) text: String,
}

impl App {
    pub(in crate::app) fn confirm_paste(&mut self, confirm: ConfirmPaste, key: KeyEvent, target: InputTarget) {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Char('p')
                if key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && target == InputTarget::ConfirmPaste(confirm.id) =>
            {
                if let Some(paste) = self.pointer.pastes.get(&confirm.id)
                    && self.accepts(paste.connection)
                    && self.is_terminal(&paste.block)
                    && let Some(pane) = self.terminals.pane(&paste.block)
                    && let Some(slot) = confirm.slot.with_current_mode(pane)
                {
                    self.send_paste(confirm.focus, PendingPaste { slot, text: confirm.text, confirmed: true });
                }
            }
            _ => self.overlay = Some(Overlay::ConfirmPaste(confirm)),
        }
    }
}

impl ConfirmPaste {
    pub(in crate::app) fn draw(&self, f: &mut Frame, area: Rect) -> bool {
        let w = area.w.min(60);
        let width = w.saturating_sub(4);
        let mut rows = script_questions::wrapped(&self.warning.question(), width, usize::MAX);
        let choices = "p Paste · Esc Cancel";
        if choices.width() <= usize::from(width) {
            rows.push(choices.into());
        } else {
            rows.extend(["p Paste".into(), "Esc Cancel".into()]);
        }
        let h = rows.len() as u16 + 2;
        f.cursor = None;
        if h > area.h || rows.iter().any(|row| row.width() > usize::from(width)) {
            let notice = "Enlarge terminal · Esc cancel";
            let lines = script_questions::wrapped(notice, area.w, usize::from(area.h));
            ui::fill(f, area, Color::Reset);
            for (row, line) in lines.iter().enumerate().take(usize::from(area.h)) {
                f.put_clipped(area.x, area.y + row as u16, area.w, line, &Cell::default());
            }
            return false;
        }
        let rect = Rect { x: (area.w - w) / 2, y: (area.h - h) / 2, w, h };
        let title = "Bracketed paste was off";
        let title = if title.width() <= usize::from(width) { title } else { "Paste" };
        let bg = ui::picker_box(f, rect, title);
        let style = Cell { fg: Color::White, bg, ..Cell::default() };
        for (row, line) in rows.iter().enumerate() {
            f.put_clipped(rect.x + 2, rect.y + 1 + row as u16, width, line, &style);
        }
        true
    }
}
